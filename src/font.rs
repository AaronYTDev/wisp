//! Font discovery (via fontconfig's `fc-match`, or `fontscan` without it) and glyph rasterization.
use crate::boxdraw;
use crate::config::{FontSetup, Ligatures};
use memmap2::Mmap;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use swash::shape::ShapeContext;
use swash::scale::{Render, ScaleContext, Source, StrikeWith, image::Content};
use swash::zeno::{Angle, Transform};
use swash::{CacheKey, FontRef, NormalizedCoord};

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

pub struct Glyph {
    pub left: i32,
    pub top: i32,
    pub w: usize,
    pub h: usize,
    /// RGBA when `color`, otherwise one coverage byte per pixel.
    pub color: bool,
    pub data: Vec<u8>,
}

struct Face {
    data: Mmap,
    offset: u32,
    key: CacheKey,
    coords: Vec<NormalizedCoord>,
    embolden: bool,
    skew: bool,
}

impl Face {
    fn font(&self) -> FontRef<'_> { FontRef { data: &self.data, offset: self.offset, key: self.key } }
}

/// Glyphs of a piece of text that was shaped as a whole: the cell each belongs to, its place and offset.
pub type Shaped = Rc<Vec<(usize, u32, i32, i32)>>;
/// Shaped pieces kept; text that changes all the time must not fill the memory.
const SHAPED: usize = 4096;
/// How many glyphs are kept. Output with ever new characters would fill the memory otherwise.
const GLYPHS: usize = 8192;

pub struct Fonts {
    setup: FontSetup,
    px: f32,
    pub cell_w: usize,
    pub cell_h: usize,
    pub baseline: i32,
    pub stroke: usize,
    /// Distance from the top of the cell, and thickness.
    pub underline: (usize, usize),
    pub strike: (usize, usize),
    box_stroke: usize,
    /// How much of each level of coverage is used.
    curve: Option<Box<[u8; 256]>>,
    shaper: ShapeContext,
    shaped: [HashMap<String, Shaped>; 4],
    by_id: HashMap<(usize, u16), u32>,
    /// Fonts of `symbols` by name.
    named: HashMap<String, Option<usize>>,
    faces: Vec<Face>,
    /// Face index for regular / bold / italic / bold italic, looked up on first use.
    styles: [Option<usize>; 4],
    emoji: Option<Option<usize>>,
    ctx: ScaleContext,
    glyphs: Vec<Option<Glyph>>,
    ascii: [[u32; 128]; 4],
    cache: HashMap<u32, u32>,
}

/// A font as fontconfig describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found { pub file: PathBuf, pub index: u32, pub weight: f32, pub slant: f32, pub vars: Vec<(String, f32)> }

/// Answers to `find`, and whether they are from an earlier run. Zooming needs no other process.
type Answers = HashMap<String, Arc<OnceLock<(Option<Found>, bool)>>>;
static FOUND: LazyLock<Mutex<Answers>> = LazyLock::new(Default::default);
/// Answers written down by an earlier run. Asking takes longer than all the rest of the start, so these
/// are used at once and checked by `verify` when there is time. After that, they are not used any more.
static WRITTEN: LazyLock<Mutex<HashMap<String, Found>>> = LazyLock::new(|| Mutex::new(cache_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| t.lines().filter_map(read_line).collect()).unwrap_or_default()));

fn hold<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

fn cache_file() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    Some(dir.join("wisp/fonts"))
}

fn read_line(line: &str) -> Option<(String, Found)> {
    let v: Vec<&str> = line.split('\t').collect();
    let [pattern, file, index, weight, slant, vars] = v[..] else { return None };
    Some((pattern.into(), Found { file: file.into(), index: index.parse().ok()?, weight: weight.parse().ok()?, slant: slant.parse().ok()?, vars: read_vars(vars) }))
}
fn write_line(pattern: &str, f: &Found) -> Option<String> {
    let vars = f.vars.iter().map(|(t, n)| format!("{t}={n}")).collect::<Vec<_>>().join(",");
    let line = format!("{pattern}\t{}\t{}\t{}\t{}\t{vars}", f.file.to_str()?, f.index, f.weight, f.slant);
    (line.matches('\t').count() == 5 && !line.contains('\n')).then_some(line)
}
fn read_vars(s: &str) -> Vec<(String, f32)> { s.split(',').filter_map(|v| { let (t, n) = v.split_once('=')?; Some((t.into(), n.parse().ok()?)) }).collect() }

fn written(pattern: &str) -> Option<Found> { hold(&WRITTEN).get(pattern).filter(|f| f.file.exists()).cloned() }

fn find(pattern: &str) -> Option<Found> {
    let slot = hold(&FOUND).entry(pattern.into()).or_default().clone();
    slot.get_or_init(|| match written(pattern) { Some(f) => (Some(f), true), None => (ask(pattern), false) }).0.clone()
}

/// Forgets which fonts were found, in case others were installed since.
pub fn forget() { hold(&WRITTEN).clear(); hold(&FOUND).clear(); }

/// Looks for the fonts every window needs while the rest of wisp starts.
pub fn prepare(setup: &FontSetup) {
    for p in [0, BOLD].map(|style| pattern(setup, style)) { if written(&p).is_none() { std::thread::spawn(move || find(&p)); } }
}

/// Asks again about fonts from an earlier run, and writes all answers down for the next one.
/// Returns whether any font is another one now.
pub fn verify() -> bool {
    let known: Vec<_> = hold(&FOUND).iter().filter_map(|(p, a)| a.get().map(|a| (p.clone(), a.clone()))).collect();
    let now: Vec<_> = known.iter().map(|(p, (old, early))| (p, if *early { ask(p) } else { old.clone() })).collect();
    let changed = now.iter().zip(&known).any(|(n, k)| n.1 != k.1.0);
    let mut all = std::mem::take(&mut *hold(&WRITTEN));
    let before = all.clone();
    for (p, f) in now { match f { Some(f) => { all.insert(p.clone(), f); } None => { all.remove(p); } } }
    if changed { hold(&FOUND).clear(); }
    // Every strange character adds an entry, so start over at some point.
    if all.len() > 300 { all.clear(); }
    if all != before && let Some(file) = cache_file() {
        let mut lines: Vec<String> = all.iter().filter_map(|(p, f)| write_line(p, f)).collect();
        lines.sort();
        if let Some(d) = file.parent() { let _ = std::fs::create_dir_all(d); }
        // Other windows may be reading it.
        let new = file.with_extension(std::process::id().to_string());
        let _ = std::fs::write(&new, lines.join("\n") + "\n").and_then(|_| std::fs::rename(&new, &file));
    }
    changed
}

fn pattern(setup: &FontSetup, style: u8) -> String {
    let own = [&setup.family, &setup.bold, &setup.italic, &setup.bold_italic][style as usize & 3];
    if !own.is_empty() && style != 0 { return own.clone(); }
    format!("{}{}{}", setup.family, if style & BOLD != 0 { ":bold" } else { "" }, if style & ITALIC != 0 { ":italic" } else { "" })
}

fn ask(pattern: &str) -> Option<Found> {
    if cfg!(target_os = "macos") { return crate::fontscan::find(pattern); }
    let Ok(out) = Command::new("fc-match").args(["-f", "%{file}\n%{index}\n%{weight}\n%{slant}\n%{fontvariations}", pattern]).output() else { return crate::fontscan::find(pattern) };
    let out = String::from_utf8(out.stdout).ok()?;
    let mut lines = out.split('\n');
    Some(Found {
        file: lines.next().filter(|f| !f.is_empty())?.into(),
        index: lines.next()?.parse().unwrap_or(0),
        // Weight is a range such as "[0 200]" for variable fonts: they embolden themselves.
        weight: lines.next().unwrap_or("").parse().unwrap_or(200.0),
        slant: lines.next().unwrap_or("").parse().unwrap_or(0.0),
        vars: read_vars(lines.next().unwrap_or("")),
    })
}

fn load(pattern: &str, style: u8) -> Option<Face> {
    let Found { file, index, weight, slant, vars } = find(pattern)?;
    let file = std::fs::File::open(file).ok()?;
    // SAFETY: font files are replaced, not modified in place, by package managers.
    let data = unsafe { Mmap::map(&file) }.ok()?;
    let font = FontRef::from_index(&data, (index & 0xffff) as usize)?;
    let instance = (index >> 16) as usize;
    let coords = if !vars.is_empty() {
        font.variations().normalized_coords(vars.iter().map(|v| (v.0.as_str(), v.1))).collect()
    } else if instance > 0 {
        font.instances().nth(instance - 1).map(|i| i.normalized_coords().collect()).unwrap_or_default()
    } else { vec![] };
    let (offset, key) = (font.offset, font.key);
    Some(Face {
        offset, key, coords, data,
        embolden: style & BOLD != 0 && weight < 150.0,
        skew: style & ITALIC != 0 && slant == 0.0,
    })
}

impl Fonts {
    pub fn new(setup: &FontSetup, px: f32) -> Result<Fonts, String> {
        let face = load(&setup.family, 0).or_else(|| load("monospace", 0))
            .ok_or("no usable font found (is fontconfig's fc-match installed?)")?;
        let (font, m) = (face.font(), face.font().metrics(&face.coords).scale(px));
        let advance = font.glyph_metrics(&face.coords).scale(px).advance_width(font.charmap().map('0'));
        // Round both halves up, or low glyphs such as "_" lose their last pixel row.
        let (ascent, descent) = ((m.ascent + m.leading / 2.0).ceil(), (m.descent + m.leading / 2.0).ceil());
        let natural = ascent + descent;
        let cell_h = (natural * setup.line_height).round().max(2.0);
        let baseline = (ascent + (cell_h - natural) / 2.0 + setup.baseline).round() as i32;
        let line = |k: f32| (px / 14.0 * k).round().max(1.0) as usize;
        let place = |y: f32, t: usize| (y.max(0.0) as usize).min((cell_h as usize).saturating_sub(t));
        let (stroke, under, strike) = (line(1.0), line(setup.underline_thickness), line(setup.strike_thickness));
        let curve = (setup.gamma != 1.0 || setup.contrast != 0.0).then(|| Box::new(std::array::from_fn(|i| {
            let a = (i as f32 / 255.0).powf(1.0 / setup.gamma);
            ((a + setup.contrast * a * (1.0 - a)).clamp(0.0, 1.0) * 255.0).round() as u8
        })));
        Ok(Fonts {
            setup: setup.clone(), px,
            cell_w: (advance * setup.cell_width).round().max(1.0) as usize, cell_h: cell_h as usize, baseline, stroke,
            underline: (place(baseline as f32 + stroke as f32 + 1.0 + setup.underline_position, under), under), strike: (place(baseline as f32 * 0.7 + setup.strike_position, strike), strike),
            box_stroke: line(setup.box_thickness), curve, shaper: ShapeContext::new(), shaped: Default::default(), by_id: HashMap::new(), named: HashMap::new(),
            faces: vec![face], styles: [Some(0), None, None, None], emoji: None,
            ctx: ScaleContext::new(), glyphs: vec![], ascii: [[u32::MAX; 128]; 4], cache: HashMap::new(),
        })
    }

    /// Starts over when there are too many glyphs. Their numbers are only good until then.
    fn make_room(&mut self) {
        if self.glyphs.len() < GLYPHS { return; }
        self.glyphs.clear();
        self.cache.clear();
        self.by_id.clear();
        self.shaped.iter_mut().for_each(HashMap::clear);
        self.ascii = [[u32::MAX; 128]; 4];
    }

    pub fn get(&mut self, c: char, style: u8, cells: usize) -> Option<&Glyph> {
        let code = c as usize;
        let key = c as u32 | (style as u32) << 24 | (cells.min(2) as u32 - 1) << 26;
        let id = if code < 128 { self.ascii[style as usize][code] }
            else { self.cache.get(&key).copied().unwrap_or(u32::MAX) };
        let id = if id != u32::MAX { id } else {
            self.make_room();
            let g = self.setup.draw_boxes.then(|| boxdraw::draw(c, self.cell_w, self.cell_h, self.baseline, self.box_stroke)).flatten()
                .or_else(|| self.rasterize(c, style, cells));
            self.glyphs.push(g);
            let id = self.glyphs.len() as u32 - 1;
            if code < 128 { self.ascii[style as usize][code] = id }
            else { self.cache.insert(key, id); }
            id
        };
        self.glyphs[id as usize].as_ref()
    }

    fn style_face(&mut self, style: u8) -> usize {
        if let Some(i) = self.styles[style as usize] { return i; }
        let own = [&self.setup.family, &self.setup.bold, &self.setup.italic, &self.setup.bold_italic][style as usize & 3];
        // A font chosen for this style is used the way it is.
        let i = match load(&pattern(&self.setup, style), if own.is_empty() && self.setup.fake_styles { style } else { 0 }) {
            Some(f) => { self.faces.push(f); self.faces.len() - 1 }
            None => 0,
        };
        self.styles[style as usize] = Some(i);
        i
    }

    fn find(&mut self, c: char, style: u8) -> Option<(usize, u16)> {
        let has = |f: &Face| Some(f.font().charmap().map(c)).filter(|g| *g != 0);
        if let Some((.., name)) = self.setup.symbols.iter().find(|s| (s.0..=s.1).contains(&(c as u32))) {
            let i = match self.named.get(name) {
                Some(i) => *i,
                None => { let i = load(name, 0).map(|f| { self.faces.push(f); self.faces.len() - 1 }); self.named.insert(name.clone(), i); i }
            };
            if let Some(i) = i && let Some(g) = has(&self.faces[i]) { return Some((i, g)); }
        }
        if ('\u{1f300}'..='\u{1faff}').contains(&c) {
            if self.emoji.is_none() {
                self.emoji = Some(load("emoji", 0).map(|f| { self.faces.push(f); self.faces.len() - 1 }));
            }
            if let Some(Some(i)) = self.emoji && let Some(g) = has(&self.faces[i]) { return Some((i, g)); }
        }
        let i = self.style_face(style);
        if let Some(g) = has(&self.faces[i]) { return Some((i, g)); }
        if let Some(r) = self.faces.iter().enumerate().find_map(|(i, f)| Some((i, has(f)?))) { return Some(r); }
        let face = load(&format!("{}:charset={:x}", self.setup.family, c as u32), 0)?;
        let g = has(&face)?;
        self.faces.push(face);
        Some((self.faces.len() - 1, g))
    }

    fn rasterize(&mut self, c: char, style: u8, cells: usize) -> Option<Glyph> {
        if c.is_whitespace() || c.is_control() { return None; }
        let Some((fi, gid)) = self.find(c, style) else {
            return Some(boxdraw::missing(self.cell_w * cells, self.cell_h, self.baseline));
        };
        self.outline(fi, gid, cells, true)
    }

    /// Whether text has to be shaped as a whole.
    pub fn shapes(&self) -> Ligatures { if self.setup.ligatures == Ligatures::Off && !self.setup.features.is_empty() { Ligatures::On } else { self.setup.ligatures } }
    pub fn wide_symbols(&self) -> bool { self.setup.wide_symbols }
    pub fn undercurl(&self) -> (bool, bool) { (self.setup.undercurl.starts_with("thick"), self.setup.undercurl.ends_with("dense")) }
    pub fn underline_gaps(&self) -> bool { self.setup.underline_gaps }

    /// Shapes `text`, of which every character is in the font of `style` and takes one cell.
    pub fn shape(&mut self, text: &str, style: u8) -> Option<Shaped> {
        if let Some(s) = self.shaped[style as usize & 3].get(text) { return Some(s.clone()); }
        self.make_room();
        let fi = self.style_face(style);
        let face = &self.faces[fi];
        let map = face.font().charmap();
        if text.chars().any(|c| map.map(c) == 0) { return None; }
        let off = self.setup.ligatures == Ligatures::Off;
        let features = ["calt", "liga", "clig"].into_iter().filter(|_| off).map(|t| (t, 0u16)).chain(self.setup.features.iter().map(|f| (f.0.as_str(), f.1)));
        let mut shaper = self.shaper.builder(face.font()).size(self.px).features(features).normalized_coords(face.coords.iter().copied()).build();
        shaper.add_str(text);
        let mut out: Vec<(usize, u16, f32, f32)> = vec![];
        shaper.shape_with(|c| {
            let mut x = 0.0;
            for g in c.glyphs { out.push((c.source.start as usize, g.id, x + g.x, g.y)); x += g.advance; }
        });
        // The text is ASCII, so bytes are cells.
        let mut list = vec![];
        for (cell, gid, x, y) in out {
            let id = match self.by_id.get(&(fi, gid)) {
                Some(i) => *i,
                None => { let g = self.outline(fi, gid, 1, false); self.glyphs.push(g); let i = self.glyphs.len() as u32 - 1; self.by_id.insert((fi, gid), i); i }
            };
            list.push((cell, id, x.round() as i32, y.round() as i32));
        }
        let known = &mut self.shaped[style as usize & 3];
        if known.len() >= SHAPED { known.clear(); }
        let s = Rc::new(list);
        known.insert(text.into(), s.clone());
        Some(s)
    }
    pub fn glyph(&self, id: u32) -> Option<&Glyph> { self.glyphs.get(id as usize)?.as_ref() }

    fn outline(&mut self, fi: usize, gid: u16, cells: usize, fit: bool) -> Option<Glyph> {
        let face = &self.faces[fi];
        let max_w = self.cell_w * cells;
        let mut size = self.px;
        loop {
            let mut scaler = self.ctx.builder(face.font()).size(size).hint(true)
                .normalized_coords(face.coords.iter().copied()).build();
            let mut r = Render::new(&[
                Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit),
                Source::Outline, Source::Bitmap(StrikeWith::BestFit),
            ]);
            if face.embolden { r.embolden(size / 28.0); }
            if face.skew { r.transform(Some(Transform::skew(Angle::from_degrees(12.0), Angle::ZERO))); }
            let img = r.render(&mut scaler, gid)?;
            let (w, h) = (img.placement.width as usize, img.placement.height as usize);
            if w == 0 || h == 0 { return None; }
            let mut data = img.data;
            if img.content == Content::Mask && let Some(c) = &self.curve { for a in &mut data { *a = c[*a as usize]; } }
            let g = Glyph { left: img.placement.left, top: img.placement.top, w, h,
                color: img.content == Content::Color, data };
            if g.color { return Some(fit_color(g, max_w, self.cell_h, self.baseline)); }
            // Glyphs borrowed from another font may be too wide for the cell: shrink them once.
            if fit && fi != 0 && !self.styles.contains(&Some(fi)) && w > max_w + 1 && size == self.px {
                size *= max_w as f32 / w as f32;
                continue;
            }
            return Some(g);
        }
    }
}

/// Scales a color glyph (emoji) to fit its cells and centers it. Averages with premultiplied alpha.
fn fit_color(g: Glyph, max_w: usize, cell_h: usize, baseline: i32) -> Glyph {
    let k = (max_w as f32 / g.w as f32).min(cell_h as f32 / g.h as f32).min(1.0);
    let (w, h) = (((g.w as f32 * k) as usize).max(1), ((g.h as f32 * k) as usize).max(1));
    let mut data = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let (y0, y1) = (y * g.h / h, ((y + 1) * g.h).div_ceil(h));
        for x in 0..w {
            let (x0, x1) = (x * g.w / w, ((x + 1) * g.w).div_ceil(w));
            let (mut sum, mut n) = ([0u32; 4], 0);
            for sy in y0..y1 { for sx in x0..x1 {
                let p = &g.data[(sy * g.w + sx) * 4..][..4];
                let a = p[3] as u32;
                for i in 0..3 { sum[i] += p[i] as u32 * a; }
                sum[3] += a;
                n += 1;
            } }
            let a = sum[3].max(1);
            data.extend([(sum[0] / a) as u8, (sum[1] / a) as u8, (sum[2] / a) as u8, (sum[3] / n) as u8]);
        }
    }
    Glyph { left: (max_w - w.min(max_w)) as i32 / 2, top: baseline - (cell_h - h) as i32 / 2, w, h, color: true, data }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answers_survive_being_written_down() {
        let f = Found { file: "/a b/c.ttf".into(), index: 65536, weight: 80.0, slant: 0.0, vars: vec![("wght".into(), 700.5)] };
        assert_eq!(read_line(&write_line("X:bold", &f).unwrap()), Some(("X:bold".into(), f.clone())));
        assert_eq!(write_line("X\tY", &f), None);
        for bad in ["", "a\tb", "a\tb\tc\td\te\tf"] { assert!(read_line(bad).is_none()); }
    }
}
