//! Font discovery (via fontconfig's `fc-match`) and glyph rasterization.
use crate::boxdraw;
use memmap2::Mmap;
use std::collections::HashMap;
use std::process::Command;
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

pub struct Fonts {
    family: String,
    px: f32,
    pub cell_w: usize,
    pub cell_h: usize,
    pub baseline: i32,
    pub stroke: usize,
    faces: Vec<Face>,
    /// Face index for regular / bold / italic / bold italic, looked up on first use.
    styles: [Option<usize>; 4],
    emoji: Option<Option<usize>>,
    ctx: ScaleContext,
    glyphs: Vec<Option<Glyph>>,
    ascii: [[u32; 128]; 4],
    cache: HashMap<u32, u32>,
}

fn load(pattern: &str, style: u8) -> Option<Face> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}\n%{weight}\n%{slant}\n%{fontvariations}", pattern]).output().ok()?;
    let out = String::from_utf8(out.stdout).ok()?;
    let mut lines = out.split('\n');
    let file = std::fs::File::open(lines.next()?).ok()?;
    // SAFETY: font files are replaced, not modified in place, by package managers.
    let data = unsafe { Mmap::map(&file) }.ok()?;
    let index: u32 = lines.next()?.parse().unwrap_or(0);
    // Weight is a range such as "[0 200]" for variable fonts: they embolden themselves.
    let weight = lines.next().unwrap_or("").parse::<f32>().unwrap_or(200.0);
    let slant = lines.next().unwrap_or("").parse::<f32>().unwrap_or(0.0);
    let vars: Vec<(&str, f32)> = lines.next().unwrap_or("").split(',')
        .filter_map(|v| { let (t, n) = v.split_once('=')?; Some((t, n.parse().ok()?)) }).collect();
    let font = FontRef::from_index(&data, (index & 0xffff) as usize)?;
    let instance = (index >> 16) as usize;
    let coords = if !vars.is_empty() {
        font.variations().normalized_coords(vars.iter().copied()).collect()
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
    pub fn new(family: &str, px: f32, line_height: f32) -> Result<Fonts, String> {
        let face = load(family, 0).or_else(|| load("monospace", 0))
            .ok_or("no usable font found (is fontconfig's fc-match installed?)")?;
        let (font, m) = (face.font(), face.font().metrics(&face.coords).scale(px));
        let advance = font.glyph_metrics(&face.coords).scale(px).advance_width(font.charmap().map('0'));
        // Round both halves up, or low glyphs such as "_" lose their last pixel row.
        let (ascent, descent) = ((m.ascent + m.leading / 2.0).ceil(), (m.descent + m.leading / 2.0).ceil());
        let natural = ascent + descent;
        let cell_h = (natural * line_height).round().max(2.0);
        let baseline = (ascent + (cell_h - natural) / 2.0).round() as i32;
        Ok(Fonts {
            family: family.into(), px,
            cell_w: advance.round().max(1.0) as usize, cell_h: cell_h as usize, baseline,
            stroke: (px / 14.0).round().max(1.0) as usize,
            faces: vec![face], styles: [Some(0), None, None, None], emoji: None,
            ctx: ScaleContext::new(), glyphs: vec![], ascii: [[u32::MAX; 128]; 4], cache: HashMap::new(),
        })
    }

    pub fn get(&mut self, c: char, style: u8, cells: usize) -> Option<&Glyph> {
        let code = c as usize;
        let id = if code < 128 { self.ascii[style as usize][code] }
            else { self.cache.get(&(c as u32 | (style as u32) << 24)).copied().unwrap_or(u32::MAX) };
        let id = if id != u32::MAX { id } else {
            let g = boxdraw::draw(c, self.cell_w, self.cell_h, self.baseline, self.stroke)
                .or_else(|| self.rasterize(c, style, cells));
            self.glyphs.push(g);
            let id = self.glyphs.len() as u32 - 1;
            if code < 128 { self.ascii[style as usize][code] = id }
            else { self.cache.insert(c as u32 | (style as u32) << 24, id); }
            id
        };
        self.glyphs[id as usize].as_ref()
    }

    fn style_face(&mut self, style: u8) -> usize {
        if let Some(i) = self.styles[style as usize] { return i; }
        let pattern = format!("{}{}{}", self.family,
            if style & BOLD != 0 { ":bold" } else { "" }, if style & ITALIC != 0 { ":italic" } else { "" });
        let i = match load(&pattern, style) {
            Some(f) => { self.faces.push(f); self.faces.len() - 1 }
            None => 0,
        };
        self.styles[style as usize] = Some(i);
        i
    }

    fn find(&mut self, c: char, style: u8) -> Option<(usize, u16)> {
        let has = |f: &Face| Some(f.font().charmap().map(c)).filter(|g| *g != 0);
        if ('\u{1f300}'..='\u{1faff}').contains(&c) {
            if self.emoji.is_none() {
                self.emoji = Some(load("emoji", 0).map(|f| { self.faces.push(f); self.faces.len() - 1 }));
            }
            if let Some(Some(i)) = self.emoji && let Some(g) = has(&self.faces[i]) { return Some((i, g)); }
        }
        let i = self.style_face(style);
        if let Some(g) = has(&self.faces[i]) { return Some((i, g)); }
        if let Some(r) = self.faces.iter().enumerate().find_map(|(i, f)| Some((i, has(f)?))) { return Some(r); }
        let face = load(&format!("{}:charset={:x}", self.family, c as u32), 0)?;
        let g = has(&face)?;
        self.faces.push(face);
        Some((self.faces.len() - 1, g))
    }

    fn rasterize(&mut self, c: char, style: u8, cells: usize) -> Option<Glyph> {
        if c.is_whitespace() || c.is_control() { return None; }
        let Some((fi, gid)) = self.find(c, style) else {
            return Some(boxdraw::missing(self.cell_w * cells, self.cell_h, self.baseline));
        };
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
            let g = Glyph { left: img.placement.left, top: img.placement.top, w, h,
                color: img.content == Content::Color, data: img.data };
            if g.color { return Some(fit_color(g, max_w, self.cell_h, self.baseline)); }
            // Glyphs borrowed from another font may be too wide for the cell: shrink them once.
            if fi != 0 && !self.styles.contains(&Some(fi)) && w > max_w + 1 && size == self.px {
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
