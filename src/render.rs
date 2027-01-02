//! CPU renderer. The terminal is copied into a flat cell buffer, compared with the previous
//! frame, and only rows that changed are repainted and sent to the display.
use crate::config::{Ligatures, Theme, Unfocused, contrast};
use crate::diacritics::DIACRITICS;
use crate::font::{BOLD, Fonts, Glyph, ITALIC};
use crate::gfx::{Draw, Run};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{Term, color::Colors};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};

#[derive(Clone, Copy, PartialEq)]
pub struct Cell {
    pub c: char,
    /// Combining marks drawn over `c`.
    pub marks: [char; 2],
    /// 0xRRGGBB
    pub fg: u32,
    /// Premultiplied 0xAARRGGBB
    pub bg: u32,
    pub line_color: u32,
    pub flags: Flags,
    pub cursor: CursorShape,
}

pub struct Palette {
    pub colors: [u32; 269], pub theme: Theme, pub alpha: u32, bold_is_bright: bool, dim: u32, min_contrast: f32,
    /// Backgrounds that are see-through like the default one.
    transparent: Vec<u32>,
    see_through: bool, cursor_alpha: u32, cursor_invert: bool,
    readable: std::cell::RefCell<std::collections::HashMap<(u32, u32), u32>>,
}

pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 255) * (255 - t) + ((b >> s) & 255) * t + 127) / 255 << s;
    ch(16) | ch(8) | ch(0)
}

impl Palette {
    pub fn new(cfg: &crate::config::Config, focused: bool) -> Self {
        let (theme, dim) = (&cfg.theme, (cfg.dim * 255.0) as u32);
        let mut p = [0u32; 269];
        p[..16].copy_from_slice(&theme.ansi);
        let step = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
        for i in 0..216u32 { p[16 + i as usize] = step(i / 36) << 16 | step(i / 6 % 6) << 8 | step(i % 6); }
        for i in 0..24u32 { p[232 + i as usize] = (8 + i * 10) * 0x010101; }
        if theme.more.generate { generate(theme, &mut p); }
        for (i, c) in &theme.more.indexed { p[*i as usize] = *c; }
        p[NamedColor::Foreground as usize] = theme.fg;
        p[NamedColor::Background as usize] = theme.bg;
        p[NamedColor::Cursor as usize] = theme.cursor;
        for i in 0..8 { p[NamedColor::DimBlack as usize + i] = mix(theme.ansi[i], theme.bg, dim); }
        p[NamedColor::BrightForeground as usize] = theme.fg;
        p[NamedColor::DimForeground as usize] = mix(theme.fg, theme.bg, dim);
        // softbuffer has no see-through windows on a Mac.
        let opacity = if cfg!(target_os = "macos") { 1.0 } else { cfg.opacity * if focused { 1.0 } else { cfg.unfocused_opacity } };
        Palette { colors: p, theme: theme.clone(), alpha: (opacity * 255.0).round() as u32, see_through: cfg.opacity_everywhere && opacity < 1.0, cursor_alpha: (cfg.cursor_opacity * 255.0).round() as u32, cursor_invert: cfg.cursor_invert, bold_is_bright: cfg.bold_is_bright, dim, min_contrast: cfg.min_contrast, transparent: cfg.transparent.clone(), readable: Default::default() }
    }

    /// Moves `fg` toward white or black until it stands out enough from `bg`.
    fn readable(&self, fg: u32, bg: u32) -> u32 {
        if let Some(c) = self.readable.borrow().get(&(fg, bg)) { return *c; }
        let to = if contrast(0xffffff, bg) >= contrast(0, bg) { 0xffffff } else { 0 };
        let c = (0..=16).map(|i| mix(fg, to, i * 255 / 16)).find(|c| contrast(*c, bg) >= self.min_contrast).unwrap_or(to);
        let mut all = self.readable.borrow_mut();
        if all.len() > 50_000 { all.clear(); }
        all.insert((fg, bg), c);
        c
    }

    /// Default background with opacity applied.
    pub fn clear(&self, bg: u32) -> u32 { self.alpha << 24 | mix(0, bg, self.alpha) }
    pub fn cell(&self, c: char, fg: u32, bg: u32) -> Cell {
        Cell { c, marks: ['\0'; 2], fg, bg, line_color: fg, flags: Flags::empty(), cursor: CursorShape::Hidden }
    }

    fn index(&self, i: usize, over: &Colors) -> u32 {
        over[i].map_or(self.colors[i], |c| (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32)
    }

    fn resolve(&self, c: Color, flags: Flags, over: &Colors) -> u32 {
        let (bold, dim) = (flags.contains(Flags::BOLD), flags.contains(Flags::DIM));
        match c {
            Color::Spec(c) => {
                let c = (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32;
                if dim { mix(c, self.theme.bg, self.dim) } else { c }
            }
            Color::Named(n) => {
                let n = if dim { n.to_dim() } else if bold && self.bold_is_bright { n.to_bright() } else { n };
                self.index(n as usize, over)
            }
            Color::Indexed(i) => {
                let i = if i < 8 && bold && !dim && self.bold_is_bright { i + 8 } else { i };
                let c = self.index(i as usize, over);
                if dim { mix(c, self.theme.bg, self.dim) } else { c }
            }
        }
    }
}

pub struct View<'a> {
    pub focused: bool,
    pub cursor_visible: bool,
    /// Underlined link, as an inclusive range of points.
    pub link: Option<(Point, Point)>,
    pub link_flags: Flags,
    /// Underline links that programs make, even without the mouse on them.
    pub show_links: bool,
    pub unfocused: Unfocused,
    /// Text colored on request, with its number from 0.
    pub marks: &'a mut [(usize, RegexSearch)],
    /// How much of the text's color is lost, from 0 to 255.
    pub fade: u32,
    /// The bell's color and its strength, from 0 to 255.
    pub flash: Option<(u32, u32)>,
}

/// Makes colors 16 to 255 from the theme: a cube between its colors, and steps from its background to its text.
fn generate(t: &Theme, p: &mut [u32; 269]) {
    // Corners of the cube by red, green and blue.
    let corner = [t.bg, t.ansi[4], t.ansi[2], t.ansi[6], t.ansi[1], t.ansi[5], t.ansi[3], t.fg];
    let at = |v: u32| v * 51;
    for i in 0..216u32 {
        let (r, g, b) = (at(i / 36), at(i / 6 % 6), at(i % 6));
        let edge = |k: usize| mix(corner[k], corner[k + 1], b);
        p[16 + i as usize] = mix(mix(edge(0), edge(2), g), mix(edge(4), edge(6), g), r);
    }
    for i in 0..24u32 { p[232 + i as usize] = mix(t.bg, t.fg, (i + 1) * 255 / 25); }
}

/// Marks the cell a block cursor is on. Wrapping means nothing once cells are copied.
const HERE: Flags = Flags::WRAPLINE;

/// Text cells with this character show a piece of an image (Kitty's Unicode placeholders).
const PLACEHOLDER: char = '\u{10eeee}';
/// Images at or below this z-index go under colored cell backgrounds too.
const UNDER_BACKGROUND: i32 = -1_073_741_824;

/// Reads one placeholder cell. Omitted parts continue from the cell on the left.
fn placeholder(cell: &alacritty_terminal::term::cell::Cell, row: i32, col: i32, prev: Option<Run>) -> Run {
    let number = |c: Color| match c {
        Color::Spec(c) => (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32,
        Color::Indexed(i) => i as u32,
        Color::Named(n) => if (n as usize) < 16 { n as u32 } else { 0 },
    };
    let mark = |i: usize| cell.zerowidth().and_then(|z| z.get(i)).and_then(|c| DIACRITICS.binary_search(&(*c as u32)).ok()).map(|v| v as i32);
    let (low, pid) = (number(cell.fg), cell.underline_color().map_or(0, number));
    let left = prev.filter(|p| p.row == row && p.col + p.n == col && p.id & 0xff_ffff == low && p.pid == pid);
    let (prow, pcol, high) = match (mark(0), mark(1), mark(2)) {
        (None, ..) => left.map_or((0, 0, 0), |p| (p.prow, p.pcol + p.n, p.id >> 24)),
        (Some(r), None, _) => left.filter(|p| p.prow == r).map_or((r, 0, 0), |p| (r, p.pcol + p.n, p.id >> 24)),
        (Some(r), Some(c), None) => (r, c, left.filter(|p| p.prow == r && p.pcol + p.n == c).map_or(0, |p| p.id >> 24)),
        (Some(r), Some(c), Some(h)) => (r, c, h as u32),
    };
    Run { row, col, n: 1, id: high << 24 | low, pid, prow, pcol }
}

pub struct Frame {
    /// The cursor's row and column.
    pub cursor: (usize, usize),
    /// Default background, which may have been changed by a program.
    pub clear: u32,
    pub runs: Vec<Run>,
}

/// Copies the visible part of the terminal into `out`. Runs under the terminal lock, so it does
/// no drawing.
pub fn snapshot<T: EventListener>(term: &Term<T>, pal: &Palette, view: &mut View, out: &mut Vec<Cell>) -> Frame {
    out.clear();
    let mut marked: Vec<(usize, Match)> = vec![];
    if !view.marks.is_empty() {
        let offset = term.grid().display_offset() as i32;
        let (from, to) = (Point::new(Line(-offset), Column(0)), Point::new(Line(term.screen_lines() as i32 - 1 - offset), term.last_column()));
        for (n, re) in view.marks.iter_mut() { marked.extend(RegexIter::new(from, to, alacritty_terminal::index::Direction::Right, term, re).take(5000).map(|m| (*n, m))); }
    }
    let more = &pal.theme.more;
    let mark_bg = [more.mark1.unwrap_or(pal.theme.ansi[6]), more.mark2.unwrap_or(pal.theme.ansi[3]), more.mark3.unwrap_or(pal.theme.ansi[5])];
    let mark_fg = [more.mark1_text.unwrap_or(pal.theme.bg), more.mark2_text.unwrap_or(pal.theme.bg), more.mark3_text.unwrap_or(pal.theme.bg)];
    let mut runs: Vec<Run> = vec![];
    let content = term.renderable_content();
    let (grid, over) = (term.grid(), content.colors);
    let (rows, cols, offset) = (term.screen_lines(), term.columns(), content.display_offset as i32);
    let default_bg = pal.index(NamedColor::Background as usize, over);
    let clear = pal.clear(default_bg);
    for row in 0..rows {
        let line = Line(row as i32 - offset);
        let cells = &grid[line];
        for col in 0..cols {
            let cell = &cells[Column(col)];
            let f = cell.flags;
            let mut fg = pal.resolve(cell.fg, f, over);
            let plain_bg = cell.bg == Color::Named(NamedColor::Background);
            let bg_rgb = if plain_bg { default_bg } else { pal.resolve(cell.bg, Flags::empty(), over) };
            let mut bg = if plain_bg { clear } else { 0xff00_0000 | bg_rgb };
            if f.contains(Flags::INVERSE) { bg = 0xff00_0000 | fg; fg = bg_rgb; }
            let point = Point::new(line, Column(col));
            if !marked.is_empty() && let Some((n, _)) = marked.iter().find(|(_, m)| m.contains(&point)) { (fg, bg) = (mark_fg[*n], 0xff00_0000 | mark_bg[*n]); }
            if bg >> 24 == 255 && (pal.see_through || (!pal.transparent.is_empty() && pal.transparent.contains(&(bg & 0xff_ffff)))) { bg = pal.clear(bg & 0xff_ffff); }
            if content.selection.is_some_and(|s| s.contains(point)) {
                bg = 0xff00_0000 | pal.theme.selection;
                if fg == pal.theme.selection || f.contains(Flags::INVERSE) { fg = pal.theme.fg; }
                if let Some(c) = more.selection_text { fg = c; }
            }
            if pal.min_contrast > 1.0 { fg = pal.readable(fg, if bg == clear { default_bg } else { bg & 0xff_ffff }); }
            if view.fade > 0 { fg = mix(fg, if bg == clear { default_bg } else { bg & 0xff_ffff }, view.fade); }
            let mut o = Cell { c: cell.c, marks: ['\0'; 2], fg, bg, line_color: fg, flags: f - Flags::WRAPLINE, cursor: CursorShape::Hidden };
            if f.intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) || o.c == '\t' { o.c = ' '; }
            if cell.c == PLACEHOLDER {
                o.c = ' ';
                o.flags -= Flags::ALL_UNDERLINES;
                let r = placeholder(cell, row as i32, col as i32, runs.last().copied());
                match runs.last_mut() {
                    Some(p) if p.row == r.row && p.col + p.n == r.col && (p.id, p.pid, p.prow, p.pcol + p.n) == (r.id, r.pid, r.prow, r.pcol) => p.n += 1,
                    _ => runs.push(r),
                }
            } else if let Some(z) = cell.zerowidth() {
                // Joiners and variation selectors have no shape of their own.
                let marks = z.iter().filter(|c| !matches!(**c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}'));
                for (slot, c) in o.marks.iter_mut().zip(marks) { *slot = *c; }
            }
            if f.intersects(Flags::ALL_UNDERLINES) && let Some(u) = cell.underline_color() {
                o.line_color = pal.resolve(u, Flags::empty(), over);
            }
            if view.link.is_some_and(|(a, b)| a <= point && point <= b) { o.flags |= view.link_flags; if let Some(c) = more.url { o.line_color = c; } }
            else if view.show_links && cell.hyperlink().is_some_and(|l| !l.uri().is_empty()) { o.flags |= view.link_flags; if let Some(c) = more.url { o.line_color = c; } }
            if let Some((c, n)) = view.flash { o.bg = if o.bg == clear { pal.clear(mix(default_bg, c, n)) } else { 0xff00_0000 | mix(o.bg & 0xff_ffff, c, n) }; }
            out.push(o);
        }
    }

    let p = content.cursor.point;
    let (row, col) = ((p.line.0 + offset).max(0) as usize, p.column.0.min(cols - 1));
    if view.cursor_visible && content.cursor.shape != CursorShape::Hidden && row < rows {
        let color = pal.index(NamedColor::Cursor as usize, over);
        let shape = if view.focused { content.cursor.shape } else { match view.unfocused {
            Unfocused::Hollow => CursorShape::HollowBlock, Unfocused::Same => content.cursor.shape, Unfocused::Block => CursorShape::Block, Unfocused::Beam => CursorShape::Beam, Unfocused::Underline => CursorShape::Underline, Unfocused::None => CursorShape::Hidden,
        } };
        let i = row * cols + col;
        let (under, ink) = (if out[i].bg == clear { default_bg } else { out[i].bg & 0xff_ffff }, out[i].fg);
        let color = mix(under, if pal.cursor_invert { ink } else { color }, pal.cursor_alpha);
        if shape == CursorShape::Block {
            let wide = out[i].flags.contains(Flags::WIDE_CHAR) && col + 1 < cols;
            for c in &mut out[i..=i + wide as usize] {
                let text = if pal.cursor_invert { under } else { more.cursor_text.unwrap_or(default_bg) };
                let text = mix(c.fg, text, pal.cursor_alpha);
                c.fg = text;
                c.line_color = text;
                c.bg = 0xff00_0000 | color;
                c.flags |= HERE;
            }
        } else {
            out[i].cursor = shape;
            out[i].line_color = color;
        }
    }
    Frame { cursor: (row.min(rows - 1), col), clear, runs }
}

pub struct Canvas<'a> {
    pub px: &'a mut [u32], pub w: usize, pub h: usize,
    /// Nothing is drawn left and right of these columns of pixels.
    pub clip: (usize, usize),
    /// The color that shows `back` instead, a picture of the size of the window.
    pub clear: u32,
    pub back: Option<&'a [u32]>,
    pub thick: f32,
}

impl Canvas<'_> {
    pub fn fill(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, color: u32) {
        let (x0, x1) = (x0.max(self.clip.0), x1.min(self.clip.1).min(self.w));
        if x0 >= x1 { return; }
        if color == self.clear && let Some(b) = self.back {
            for y in y0..y1.min(self.h) { let r = y * self.w + x0..y * self.w + x1; self.px[r.clone()].copy_from_slice(&b[r]); }
            return;
        }
        for y in y0..y1.min(self.h) { self.px[y * self.w + x0..y * self.w + x1].fill(color); }
    }

    /// Blends a color over a rectangle with round corners.
    pub fn shade(&mut self, r: (usize, usize, usize, usize), ys: (usize, usize), color: u32, alpha: f32, radius: f32) {
        let (x0, y0, x1, y1) = r;
        let radius = radius.min((x1 - x0) as f32 / 2.0).min((y1 - y0) as f32 / 2.0);
        for y in y0.max(ys.0)..y1.min(ys.1).min(self.h) { for x in x0.max(self.clip.0)..x1.min(self.clip.1).min(self.w) {
            let d = |v: usize, a: usize, b: usize| { let v = v as f32 + 0.5; (a as f32 + radius - v).max(v - (b as f32 - radius)).max(0.0) };
            let cover = (radius - d(x, x0, x1).hypot(d(y, y0, y1)) + 0.5).clamp(0.0, 1.0);
            let a = if radius == 0.0 { alpha } else { alpha * cover };
            let p = &mut self.px[y * self.w + x];
            *p = over(*p, color, (a * 255.0) as u32);
        } }
    }

    /// Colors everything a rectangle of `size` passes on its way from `a` to `b`.
    pub fn sweep(&mut self, a: (f32, f32), b: (f32, f32), size: (f32, f32), ys: (usize, usize), color: u32, alpha: f32) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let range = |p: f32, from: f32, len: f32, d: f32| -> (f32, f32) {
            if d.abs() < 0.001 { return if p >= from && p < from + len { (0.0, 1.0) } else { (1.0, 0.0) }; }
            let (s, e) = ((p - from - len) / d, (p - from) / d);
            (s.min(e).max(0.0), s.max(e).min(1.0))
        };
        let (left, right) = (a.0.min(b.0).max(self.clip.0 as f32) as usize, ((a.0.max(b.0) + size.0).ceil().max(0.0) as usize).min(self.clip.1).min(self.w));
        for y in ys.0..ys.1.min(self.h) {
            let v = range(y as f32 + 0.5, a.1, size.1, dy);
            if v.0 > v.1 { continue; }
            for x in left..right {
                let u = range(x as f32 + 0.5, a.0, size.0, dx);
                if u.0.max(v.0) <= u.1.min(v.1) { let p = &mut self.px[y * self.w + x]; *p = over(*p, color, (alpha * 255.0) as u32); }
            }
        }
    }

    /// Draws one shape of a box drawing or powerline character at any size.
    pub fn shape(&mut self, c: char, (x, y): (usize, usize), (w, h): (usize, usize), stroke: usize, color: u32) {
        if let Some(g) = crate::boxdraw::draw(c, w, h, h as i32, stroke) { self.glyph(&g, x as i32, (y + h) as i32, (y, y + h), color); }
    }

    fn glyph(&mut self, g: &Glyph, x: i32, baseline: i32, clip: (usize, usize), fg: u32) {
        let (left, top) = (x + g.left, baseline - g.top);
        let sx0 = (self.clip.0 as i32 - left).max(0) as usize;
        let sx1 = (self.clip.1.min(self.w) as i32 - left).clamp(0, g.w as i32) as usize;
        if sx0 >= sx1 { return; }
        for sy in 0..g.h {
            let y = top + sy as i32;
            if y < clip.0 as i32 || y >= clip.1.min(self.h) as i32 { continue; }
            let at = y as usize * self.w + (left + sx0 as i32) as usize;
            let dst = &mut self.px[at..at + sx1 - sx0];
            if g.color {
                for (d, s) in dst.iter_mut().zip(g.data[(sy * g.w + sx0) * 4..].chunks_exact(4)) {
                    *d = over(*d, (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32, s[3] as u32);
                }
            } else {
                for (d, &a) in dst.iter_mut().zip(&g.data[sy * g.w + sx0..]) {
                    if a == 255 { *d = 0xff00_0000 | fg } else if a != 0 { *d = over(*d, fg, a as u32) }
                }
            }
        }
    }

    /// Paints one row of cells and the parts of images on it, bottom layer first.
    pub fn row_with_images(&mut self, fonts: &mut Fonts, cells: &[Cell], x0: usize, y0: usize, images: &[&Draw], oy: usize, clear: u32) {
        let (cw, ch) = (fonts.cell_w, fonts.cell_h);
        let layer = |canvas: &mut Self, from: i32, to: i32| for d in images.iter().filter(|d| (from..=to).contains(&d.z)) {
            canvas.image(d, (x0, oy), (y0, y0 + ch), (x0 as i32 + d.cols.0 * cw as i32, x0 as i32 + d.cols.1.min(cells.len() as i32) * cw as i32));
        };
        self.fill(x0, y0, x0 + cells.len() * cw, y0 + ch, clear);
        layer(self, i32::MIN, UNDER_BACKGROUND - 1);
        for (i, c) in cells.iter().enumerate().filter(|(_, c)| c.bg != clear) { self.fill(x0 + i * cw, y0, x0 + (i + 1) * cw, y0 + ch, c.bg); }
        layer(self, UNDER_BACKGROUND, -1);
        self.text(fonts, cells, x0, y0);
        layer(self, 0, i32::MAX);
    }

    pub fn image(&mut self, d: &Draw, origin: (usize, usize), ys: (usize, usize), xs: (i32, i32)) {
        let (left, top) = (origin.0 as i32 + d.x, origin.1 as i32 + d.y);
        let (x0, x1) = (left.max(xs.0).max(0), left.saturating_add(d.w).min(xs.1).min(self.w as i32).min(self.clip.1 as i32));
        let (y0, y1) = (top.max(ys.0 as i32), top.saturating_add(d.h).min(ys.1.min(self.h) as i32));
        if x0 >= x1 { return; }
        let (n, src) = ((x1 - x0) as usize, &d.img);
        for y in y0..y1 {
            let from = (src.sy + (y - top) as usize) * src.px.w + src.sx + (x0 - left) as usize;
            let to = y as usize * self.w + x0 as usize;
            let (s, d) = (&src.px.data[from..from + n], &mut self.px[to..to + n]);
            if src.px.opaque { d.copy_from_slice(s); } else { blend_row(d, s); }
        }
    }

    /// Paints one row of cells. Backgrounds go first so glyphs may lean into their neighbors.
    pub fn row(&mut self, fonts: &mut Fonts, cells: &[Cell], x0: usize, y0: usize) {
        let (cw, ch) = (fonts.cell_w, fonts.cell_h);
        let mut i = 0;
        while i < cells.len() {
            let run = cells[i..].iter().take_while(|c| c.bg == cells[i].bg).count();
            self.fill(x0 + i * cw, y0, x0 + (i + run) * cw, y0 + ch, cells[i].bg);
            i += run;
        }
        self.text(fonts, cells, x0, y0);
    }

    fn text(&mut self, fonts: &mut Fonts, cells: &[Cell], x0: usize, y0: usize) {
        let (cw, ch) = (fonts.cell_w, fonts.cell_h);
        let (base, t) = (y0 as i32 + fonts.baseline, fonts.stroke);
        let clip = (y0, y0 + ch);
        let style = |c: &Cell| if c.flags.contains(Flags::BOLD) { BOLD } else { 0 } | if c.flags.contains(Flags::ITALIC) { ITALIC } else { 0 };
        // Cells whose glyphs were drawn together with others.
        let mut done = vec![];
        let shapes = fonts.shapes();
        if shapes != Ligatures::Off {
            done.resize(cells.len(), false);
            let plain = |c: &Cell| c.c.is_ascii_graphic() && c.marks[0] == '\0' && (shapes == Ligatures::On || (c.cursor == CursorShape::Hidden && !c.flags.contains(HERE)));
            let (mut i, mut text) = (0, String::new());
            while i < cells.len() {
                let s = style(&cells[i]);
                let n = cells[i..].iter().take(128).take_while(|c| plain(c) && style(c) == s).count();
                if n > 0 {
                    text.clear();
                    text.extend(cells[i..i + n].iter().map(|c| c.c));
                    if let Some(list) = fonts.shape(&text, s) {
                        for (cell, id, dx, dy) in list.iter() { if let Some(g) = fonts.glyph(*id) { self.glyph(g, (x0 + (i + cell) * cw) as i32 + dx, base - dy, clip, cells[i + cell].fg); } }
                        done[i..i + n].fill(true);
                    }
                }
                i += n.max(1);
            }
        }
        for (i, c) in cells.iter().enumerate() {
            let x = x0 + i * cw;
            let style = style(c);
            let mut n = 1 + c.flags.contains(Flags::WIDE_CHAR) as usize;
            let cursor_n = n;
            if fonts.wide_symbols() && matches!(c.c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}') && cells.get(i + 1).is_some_and(|c| c.c == ' ') { n = 2; }
            if c.c != ' ' && !done.get(i).is_some_and(|d| *d) && let Some(g) = fonts.get(c.c, style, n) { self.glyph(g, x as i32, base, clip, c.fg); }
            for m in c.marks {
                if m == '\0' { break; }
                if let Some(g) = fonts.get(m, style, n) {
                    // Zero-width marks sit left of their origin, i.e. behind the letter's advance.
                    let dx = if g.left < 0 { cw * n } else { 0 };
                    self.glyph(g, (x + dx) as i32, base, clip, c.fg);
                }
            }
            if !(c.flags & (Flags::ALL_UNDERLINES | Flags::STRIKEOUT)).is_empty() {
                let (lc, x1) = (0xff00_0000 | c.line_color, x + cw);
                if c.flags.contains(Flags::STRIKEOUT) { let (sy, st) = (y0 + fonts.strike.0, fonts.strike.1); self.fill(x, sy, x1, sy + st, 0xff00_0000 | c.fg); }
                let (y, t) = (y0 + fonts.underline.0, fonts.underline.1);
                // Parts of letters such as g leave a gap in the line.
                let gaps: Vec<bool> = if fonts.underline_gaps() && c.c != ' ' && let Some(g) = fonts.get(c.c, style, n) && !g.color {
                    let (top, left) = (base - g.top, g.left);
                    (0..cw as i32).map(|px| (px - 1..=px + 1).any(|px| (y as i32 - 1..(y + t) as i32 + 1).any(|py| {
                        let (gx, gy) = (px - left, py - top);
                        gx >= 0 && gy >= 0 && (gx as usize) < g.w && (gy as usize) < g.h && g.data[gy as usize * g.w + gx as usize] > 60
                    }))).collect()
                } else { vec![] };
                let free = |px: usize| !gaps.get(px).is_some_and(|g| *g);
                if c.flags.contains(Flags::UNDERCURL) {
                    let (thick, dense) = fonts.undercurl();
                    let t = if thick { t + t.div_ceil(2) } else { t };
                    for px in (0..cw).filter(|px| free(*px)) {
                        let wave = ((px as f32 / cw as f32 * std::f32::consts::TAU * if dense { 2.0 } else { 1.0 }).sin() * 1.5).round() as i32;
                        let y = ((y as i32 + wave).max(y0 as i32) as usize).min(y0 + ch - t);
                        self.fill(x + px, y, x + px + 1, y + t, lc);
                    }
                } else if c.flags.intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE) {
                    let on = if c.flags.contains(Flags::DOTTED_UNDERLINE) { t } else { t * 3 };
                    for px in (0..cw).filter(|px| (x + px) % (on + t) < on && free(*px)) { self.fill(x + px, y, x + px + 1, y + t, lc); }
                } else if c.flags.intersects(Flags::UNDERLINE | Flags::DOUBLE_UNDERLINE) {
                    if gaps.is_empty() { self.fill(x, y, x1, y + t, lc); } else { for px in (0..cw).filter(|px| free(*px)) { self.fill(x + px, y, x + px + 1, y + t, lc); } }
                    if c.flags.contains(Flags::DOUBLE_UNDERLINE) {
                        let y2 = y.saturating_sub(t * 2);
                        self.fill(x, y2, x1, y2 + t, lc);
                    }
                }
            }
            let (cc, x1, y1) = (0xff00_0000 | c.line_color, x + cw * cursor_n, y0 + ch);
            let thick = ((t.max(2) as f32 * self.thick).round() as usize).clamp(1, cw);
            match c.cursor {
                CursorShape::Beam => self.fill(x, y0, x + thick, y1, cc),
                CursorShape::Underline => self.fill(x, y1 - thick, x1, y1, cc),
                CursorShape::HollowBlock => {
                    self.fill(x, y0, x1, y0 + t, cc);
                    self.fill(x, y1 - t, x1, y1, cc);
                    self.fill(x, y0, x + t, y1, cc);
                    self.fill(x1 - t, y0, x1, y1, cc);
                }
                _ => {}
            }
        }
    }
}

/// Draws premultiplied pixels over others. Free of branches, so the compiler can vectorize it.
pub fn blend_row(dst: &mut [u32], src: &[u32]) {
    let div = |v: u32| ((v + 0x0080_0080 + (((v + 0x0080_0080) >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    for (d, &s) in dst.iter_mut().zip(src) {
        let inv = 255 - (s >> 24);
        *d = s + (div((*d & 0x00ff_00ff) * inv) | div(((*d >> 8) & 0x00ff_00ff) * inv) << 8);
    }
}

/// Blends opaque `src` with coverage `a` over a premultiplied pixel, two channels at a time.
#[inline]
fn over(dst: u32, src: u32, a: u32) -> u32 {
    let (src, inv) = (0xff00_0000 | src, 255 - a);
    let div = |v: u32| ((v + 0x0080_0080 + (((v + 0x0080_0080) >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    let rb = div((src & 0x00ff_00ff) * a + (dst & 0x00ff_00ff) * inv);
    let ag = div(((src >> 8) & 0x00ff_00ff) * a + ((dst >> 8) & 0x00ff_00ff) * inv);
    ag << 8 | rb
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blending_is_exact_at_the_ends() {
        assert_eq!(over(0xff102030, 0xffffff, 0), 0xff102030);
        assert_eq!(over(0x00000000, 0xffeedd, 255), 0xffffeedd);
        assert_eq!(over(0xffffffff, 0xffffff, 77), 0xffffffff);
        assert_eq!(mix(0x000000, 0xffffff, 255), 0xffffff);
        let mut row = [0xffffffff, 0xff102030, 0x80402010, 0];
        blend_row(&mut row, &[0x80808080, 0, 0xffaabbcc, 0x40102030]);
        assert_eq!(row, [0xffffffff, 0xff102030, 0xffaabbcc, 0x40102030]);
        assert!(DIACRITICS.is_sorted());
    }
}
