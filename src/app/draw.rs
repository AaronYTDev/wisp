//! Drawing the window. Only rows that changed are painted again.
use super::*;
use crate::config::{Fit, TabStyle, When};
use crate::decode::{self, Source};
use crate::gfx::Draw;
use crate::popup::{Sheet, letters};
use crate::render::{self, Canvas, Frame, View, mix};
use alacritty_terminal::term::cell::Flags;
use softbuffer::Rect;
use std::hash::{DefaultHasher, Hash, Hasher};

/// The scrollbar in pixels.
#[derive(Clone, Copy, Hash, Debug)]
pub(super) struct Scroller { pub x0: usize, pub x1: usize, pub top: usize, pub bottom: usize, pub from: usize, pub to: usize }

/// What was learned about a pane before painting it.
struct Ready { clear: u32, images: Vec<Draw>, scroller: Option<Scroller>, trail: Option<((f32, f32), (f32, f32))>, title: Vec<Cell>, covered: bool }

fn rect(x: usize, y: usize, w: usize, h: usize) -> Rect {
    let n = |v: usize| NonZeroU32::new(v as u32).unwrap_or(NonZeroU32::MIN);
    Rect { x: x as u32, y: y as u32, width: n(w), height: n(h) }
}

impl App {
    pub(super) fn tab_layout(&self) -> TabLayout {
        let (rows, cols) = self.bar_cells_size();
        if self.bar_is_column() { return TabLayout::column(rows, self.tabs.len(), self.active, self.cfg.tab_buttons); }
        let t = &self.cfg.tabs;
        let margin = t.margin.min(cols / 4);
        let mut l = TabLayout::new(cols - margin * 2, self.tabs.len(), self.active, self.cfg.tab_buttons, t.max_width, t.align);
        l.shift += margin;
        l
    }

    fn bar_color(&self) -> u32 { let th = &self.pal.theme; th.more.tab_bar.unwrap_or(mix(th.bg, th.fg, 22)) }

    /// The name of a tab, without the cells around it, and where its title starts.
    fn label(&self, i: usize) -> (Vec<char>, usize, bool) {
        let title = self.tab_title(i);
        // Shells often title themselves "user@host: dir"; only the end tells tabs apart.
        let short = title.split_once(':').filter(|(a, b)| a.contains('@') && !a.contains(' ') && !b.trim().is_empty()).map_or(title.as_str(), |(_, b)| b.trim());
        let t = &self.cfg.tabs;
        let template = if i == self.active && !t.active_title.is_empty() { &t.active_title } else { &t.title };
        // The mark is not allowed in titles, so it finds the right place.
        let mut label: Vec<char> = self.expand(template, i, self.tabs[i].active, &format!("\u{1}{short}")).chars().collect();
        let at = label.iter().position(|c| *c == '\u{1}');
        label.retain(|c| *c != '\u{1}');
        // The end of a long path says more than its start.
        (label, at.unwrap_or(0), at.is_some() && template.ends_with("{title}") && short.starts_with(['/', '~']))
    }

    fn bar_cells(&self) -> Vec<Cell> {
        let (th, set) = (&self.pal.theme, &self.cfg.tabs);
        let (rows, cols) = self.bar_cells_size();
        let column = self.bar_is_column();
        let bar = self.bar_color();
        let plain = matches!(set.style, TabStyle::Flat | TabStyle::Separator);
        let (active, active_fg) = (th.more.tab_active.unwrap_or(if plain { th.bg } else { th.accent }), th.more.tab_active_text.unwrap_or(if plain { th.accent } else { th.bg }));
        let muted = th.more.tab_text.unwrap_or(mix(th.bg, th.fg, 150));
        let idle = th.more.tab.unwrap_or(if plain { bar } else { mix(th.bg, th.fg, 48) });
        let mut out = vec![self.pal.cell(' ', th.fg, 0xff00_0000 | bar); cols * rows];
        let lay = self.tab_layout();
        let mut put = |at: usize, c: char, fg: u32, bg: u32, flags: Flags| if let Some(cell) = out.get_mut(at) { *cell = self.pal.cell(c, fg, 0xff00_0000 | bg); cell.flags |= flags; };
        let none = Flags::empty();
        let lit = |h: Hit, normal: u32, hover: u32| if self.hover == Some(h) { hover } else { normal };
        if !column && lay.first > 0 { put(lay.shift, '<', lit(Hit::Before, muted, th.fg), bar, none); }
        if let Some(at) = lay.after { put(lay.shift + at + 1, '>', lit(Hit::After, muted, th.fg), bar, none); }
        if let Some(at) = lay.new {
            let bg = lit(Hit::New, bar, mix(th.bg, th.fg, 60));
            let start = if column { at * cols } else { lay.shift + at };
            for k in 0..3 { put(start + k, if k == 1 { '+' } else { ' ' }, lit(Hit::New, muted, th.fg), bg, none); }
        }
        let width = if column { cols } else { lay.width };
        let back = |i: usize| if i == self.active { active } else { idle };
        for i in lay.first..lay.first + lay.shown {
            let on = i == self.active;
            let fg = if on { active_fg } else if self.hover == Some(Hit::Tab(i)) { th.fg } else { muted };
            let bg = back(i);
            let flags = if if on { set.active_bold } else { set.bold } { Flags::BOLD } else { none } | if if on { set.active_italic } else { set.italic } { Flags::ITALIC } else { none };
            let start = if column { (i - lay.first) * cols } else { lay.shift + lay.start + (i - lay.first) * width };
            for at in start..start + width { put(at, ' ', fg, bg, none); }
            let next = if !column && i + 1 < lay.first + lay.shown { back(i + 1) } else { bar };
            let end = start + width - 1;
            match set.style {
                TabStyle::Flat => {}
                TabStyle::Separator => if !column && i + 1 < lay.first + lay.shown { put(end, set.separator.chars().next().unwrap_or(' '), mix(bar, th.fg, 70), bg, none); },
                // Between two tabs of the same color only the outline shows.
                TabStyle::Powerline => if bg == next { put(end, '\u{e0b1}', mix(bg, th.fg, 90), bg, none) } else { put(end, '\u{e0b0}', bg, next, none) },
                TabStyle::Slant => if bg == next { put(end, '╱', mix(bg, th.fg, 90), bg, none) } else { put(end, '\u{e0bc}', bg, next, none) },
                TabStyle::Round => { put(start, '\u{e0b6}', bg, bar, none); put(end, '\u{e0b4}', bg, bar, none); }
                TabStyle::Fade => { put(start, ' ', fg, mix(bar, bg, 120), none); put(end, ' ', fg, mix(bar, bg, 120), none); }
            }
            if lay.close && width >= 5 {
                let at = start + width - 2 - !plain as usize;
                let hot = self.hover == Some(Hit::Close(i));
                let red = th.ansi[1];
                if hot { for k in at - 1..=at + 1 { put(k, ' ', th.bg, red, none); } }
                put(at, 'x', if hot { th.bg } else { mix(bg, fg, 170) }, if hot { red } else { bg }, none);
            }
            let (label, keep, path) = self.label(i);
            let bell = self.tabs[i].bell.then(|| set.bell.chars().next()).flatten();
            let room = width.saturating_sub(if lay.close { 4 } else { 2 } + !plain as usize);
            let (length, path) = (label.len(), path && keep + 2 < room);
            for k in 0..length.min(room) {
                let skip = if path { length.saturating_sub(room) } else { 0 };
                let dots = length > room && k == if path { keep } else { room - 1 };
                let ch = if dots { '…' } else { label[if k < keep { k } else { k + skip }] };
                put(start + 1 + k, ch, if k < keep && Some(ch) == bell { th.more.bell.unwrap_or(th.ansi[3]) } else { fg }, bg, flags);
            }
        }
        out
    }

    /// Cells of the line above a pane that names it.
    fn title_cells(&self, pane: usize) -> Vec<Cell> {
        let (th, t) = (&self.pal.theme, self.tab());
        let p = &t.panes[pane];
        let Some(area) = p.area.filter(|_| self.cfg.panes.titles && t.panes.len() > 1) else { return vec![] };
        let (fg, bg) = if pane == t.active { (th.more.tab_active_text.unwrap_or(th.accent), th.more.tab_active.unwrap_or(mix(th.bg, th.fg, 48))) } else { (th.more.tab_text.unwrap_or(mix(th.bg, th.fg, 150)), th.more.tab.unwrap_or(self.bar_color())) };
        let text = self.expand(&self.cfg.panes.title.replace("{index}", "{pane}"), self.active, pane, Self::pane_title(p));
        let text = format!("{}{text}", if p.bell { "! " } else { " " });
        let mut it = text.chars();
        (0..area.w / self.fonts.cell_w).map(|_| self.pal.cell(it.next().unwrap_or(' '), fg, 0xff00_0000 | bg)).collect()
    }

    /// The scrollbar of a pane that shows `offset` of `history` lines above its screen.
    pub(super) fn scroller(&self, area: Area, geo: Geo, offset: usize, history: usize, hover: bool) -> Option<Scroller> {
        let c = &self.cfg.scrollbar;
        let show = history > 0 && match c.show { When::Never => false, When::Always => true, When::Hover => hover, When::Scrolled => offset > 0 || hover };
        if !show { return None; }
        let x1 = area.right().saturating_sub(self.scaled(c.gap));
        let x0 = x1.saturating_sub(self.scaled(if hover { c.hover_width } else { c.width }).max(1)).max(area.x);
        let h = geo.rows * self.fonts.cell_h;
        let len = (h * geo.rows / (history + geo.rows)).max(self.scaled(c.min_length)).min(h);
        let from = geo.y + (h - len) * (history - offset.min(history)) / history;
        Some(Scroller { x0, x1, top: geo.y, bottom: geo.y + h, from, to: from + len })
    }

    pub(super) fn draw(&mut self) {
        self.dirty = false;
        if self.tabs.is_empty() { return; }
        let bar = if self.bar_area(self.tabs.len()).h > 0 { self.bar_cells() } else { vec![] };
        let titles = (0..self.tab().panes.len()).map(|i| self.title_cells(i)).collect();
        let a = self.active;
        // Out of the way, so that the rest of the window can be used while they are painted.
        let mut panes = std::mem::take(&mut self.tabs[a].panes);
        self.draw_panes(&mut panes, bar, titles);
        self.tabs[a].panes = panes;
    }

    fn draw_panes(&mut self, panes: &mut [Pane], bar: Vec<Cell>, titles: Vec<Vec<Cell>>) {
        let now = Instant::now();
        let (cw, ch) = (self.fonts.cell_w, self.fonts.cell_h);
        let active = self.tabs[self.active].active;
        let names = match &self.popup { Some(Popup::Panes { typed }) => letters(panes.len(), &self.cfg.panes.letters).into_iter().map(|l| (l.starts_with(typed.as_str())).then(|| l[typed.len()..].to_string())).collect(), _ => vec![] };
        let link_flags = match self.cfg.mouse.link_style.as_str() { "none" => Flags::empty(), "double" => Flags::DOUBLE_UNDERLINE, "curly" => Flags::UNDERCURL, "dotted" => Flags::DOTTED_UNDERLINE, "dashed" => Flags::DASHED_UNDERLINE, _ => Flags::UNDERLINE };
        let bell_color = self.pal.theme.more.bell.unwrap_or(self.pal.theme.fg);
        let mut next: Option<Instant> = None;
        let mut soon = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        let mut ready: Vec<Option<Ready>> = vec![];
        let mut cursor_at = None;
        for (i, (p, title)) in panes.iter_mut().zip(titles).enumerate() {
            let Some(area) = p.area else { ready.push(None); continue };
            let here = i == active;
            let strength = p.flash.map(|t| 1.0 - t.elapsed().as_secs_f32() / self.cfg.ring.flash.max(0.01)).filter(|s| *s > 0.0);
            if strength.is_none() { p.flash = None; } else { soon(now); }
            let mut view = View {
                focused: self.focused && here, cursor_visible: self.blink_on || !(self.focused && here), link: self.link.as_ref().filter(|_| here).map(|l| (l.0, l.1)),
                link_flags, show_links: self.cfg.mouse.link_always, unfocused: self.cfg.unfocused, marks: &mut p.marks, fade: if here { 0 } else { (self.cfg.panes.dim * 255.0) as u32 },
                flash: strength.map(|s| (bell_color, (s * 90.0) as u32)),
            };
            // Clear the flag before reading, so output arriving during the copy asks for another frame.
            p.pending.store(false, Ordering::Release);
            let term = p.term.lock();
            let (cols, rows) = (term.columns(), term.screen_lines());
            let Frame { cursor, clear, runs } = render::snapshot(&term, &self.pal, &mut view, &mut p.cells);
            let copying = term.mode().contains(TermMode::VI);
            let seen = copying || term.mode().contains(TermMode::SHOW_CURSOR);
            let blinking = term.cursor_style().blinking && seen;
            let (offset, history) = (term.grid().display_offset(), term.grid().history_size());
            let (mut images, frame) = pty::lock(&p.gfx).collect(offset as i32, rows as i32, cols as i32, &runs);
            let history = if term.mode().contains(TermMode::ALT_SCREEN) { 0 } else { history };
            drop(term);
            if let Some(t) = frame { soon(t); }
            let scroller = self.scroller(area, p.geo, offset, history, here && (self.bar_hover || matches!(self.drag, Drag::Bar(_))));
            let mut trail = None;
            if here {
                cursor_at = Some((p.geo.x + cursor.1 * cw, p.geo.y + cursor.0 * ch));
                let tired = self.cfg.blink_stop > 0.0 && self.last_key.elapsed().as_secs_f32() > self.cfg.blink_stop;
                if !(blinking && self.focused) || tired { self.blink_at = None; self.blink_on = true; }
                else if self.blink_at.is_none() { self.blink_at = Some(now + Duration::from_millis(self.cfg.blink_interval as u64)); }
                if self.cfg.trail > 0 {
                    let to = ((p.geo.x + cursor.1 * cw) as f32, (p.geo.y + cursor.0 * ch) as f32);
                    let part = |since: Instant| { let t = (since.elapsed().as_secs_f32() * 1000.0 / self.cfg.trail as f32).min(1.0); 1.0 - (1.0 - t) * (1.0 - t) };
                    let place = |(from, since): ((f32, f32), Instant)| { let t = part(since); (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t) };
                    if let Some((id, old)) = self.cursor_was && id == p.id && offset == 0 && old != cursor && old.0.abs_diff(cursor.0).max(old.1.abs_diff(cursor.1)) >= self.cfg.trail_from {
                        self.trail = Some((((p.geo.x + old.1 * cw) as f32, (p.geo.y + old.0 * ch) as f32), now));
                    }
                    if !seen || offset > 0 || !self.focused || self.cursor_was.is_some_and(|c| c.0 != p.id) { self.trail = None; }
                    self.cursor_was = Some((p.id, cursor));
                    if self.trail.is_some_and(|t| part(t.1) >= 1.0) { self.trail = None; }
                    if let Some(t) = self.trail { trail = Some((place(t), to)); soon(now); }
                }
            }

            // Popups, messages and letters are just cells on top.
            let mut sheet = Sheet { cells: &mut p.cells, cols, rows, offset: offset as i32, pal: &self.pal };
            let mut covered = false;
            if let Some(Some(n)) = names.get(i) { sheet.big(n); images.clear(); }
            if here {
                // The text of such a link can claim to lead elsewhere, so show where it goes.
                let target = self.link.as_ref().filter(|l| l.0 == l.1).map(|l| &l.2);
                match (&self.popup, &self.message, &self.mode) {
                    (Some(pop), ..) if !matches!(pop, Popup::Panes { .. }) => { sheet.popup(pop); if matches!(pop, Popup::List { .. }) { images.clear(); } covered = !matches!(pop, Popup::Hints { .. }); }
                    _ if target.is_some() => { sheet.line(&format!(" {}", target.map_or("", |t| t)), self.pal.theme.accent); covered = true; }
                    (_, Some((m, _)), _) => { sheet.line(&format!(" {m}"), self.pal.theme.accent); covered = true; }
                    _ if copying && cursor.0 + 1 < rows => { sheet.line(" copy   v V Ctrl+V: select   y: copy   /: find   h j k l w b e 0 $ g G: move   Esc: leave", self.pal.theme.accent); covered = true; }
                    (_, _, Some(m)) => { sheet.line(&format!(" {m}   Esc: leave this mode"), self.pal.theme.accent); covered = true; }
                    _ => {}
                }
            }
            p.signs.clear();
            p.signs.extend((0..rows).map(|row| {
                let mut h = DefaultHasher::new();
                let mut any = false;
                for d in images.iter().filter(|d| d.covers(row as i32, ch as i32)) { d.sign(row as i32, ch as i32, &mut h); any = true; }
                let y = p.geo.y + row * ch;
                if let Some(s) = &scroller {
                    any = true;
                    (s.x0, s.x1, s.from.clamp(y, y + ch), s.to.clamp(y, y + ch)).hash(&mut h);
                }
                if let Some((a, b)) = trail && (y as f32) < a.1.max(b.1) + ch as f32 && (y + ch) as f32 > a.1.min(b.1) { any = true; (a.0.to_bits(), a.1.to_bits()).hash(&mut h); }
                if any { h.finish() | 1 } else { 0 }
            }));
            ready.push(Some(Ready { clear, images, scroller, trail, title, covered }));
        }
        self.animate_at = next;

        let n = panes.len();
        let bar_area = self.bar_area(self.tabs.len());
        let (bar_color, line_h, content) = (self.bar_color(), self.line_h(), self.content(self.tabs.len()));
        let (bar_cols, border, free) = (self.bar_cells_size().1, self.border(n), if n > 1 { self.scaled(self.cfg.panes.gap) } else { 0 });
        let title_h = if self.cfg.panes.titles && n > 1 { ch } else { 0 };
        let (radius, sb) = (self.scaled(self.cfg.scrollbar.radius) as f32, self.cfg.scrollbar.clone());
        let th = self.pal.theme.clone();
        let (Some(surface), Some(window)) = (&mut self.surface, &self.window) else { return };
        if let Some(at) = cursor_at && at != self.ime_at {
            self.ime_at = at;
            window.set_ime_cursor_area(PhysicalPosition::new(at.0 as i32, at.1 as i32), PhysicalSize::new(cw as u32, ch as u32));
        }

        let (w, h) = self.size;
        let Ok(mut buf) = surface.buffer_mut() else { return };
        // Age 1 means the buffer still holds the previous frame, so partial updates are safe.
        let full = self.full || buf.age() != 1;
        if buf.len() != w * h { return; }
        let plain = self.pal.clear(th.bg);
        let back = self.back.as_deref().filter(|b| b.len() == w * h);
        let mut canvas = Canvas { px: &mut buf, w, h, clip: (0, w), clear: plain, back, thick: self.cfg.cursor_thickness };
        let mut damage: Vec<Rect> = vec![];
        if full { canvas.fill(0, 0, w, h, plain); }
        if bar_area.h > 0 && (full || bar != self.old_bar) {
            canvas.back = None;
            canvas.fill(bar_area.x, bar_area.y, bar_area.right(), bar_area.bottom(), 0xff00_0000 | bar_color);
            for (r, row) in bar.chunks(bar_cols).enumerate() {
                let y = bar_area.y + r * line_h;
                // Extend each cell's background over the bar's extra height.
                for (i, c) in row.iter().enumerate() { canvas.fill(bar_area.x + i * cw, y, bar_area.x + (i + 1) * cw, y + line_h, c.bg); }
                // The edges of tabs are as high as the bar.
                let mut row = row.to_vec();
                let edges: Vec<(usize, Cell)> = row.iter().enumerate().filter(|(_, c)| matches!(c.c, '\u{e0b0}'..='\u{e0bf}' | '╱' | '│')).map(|(i, c)| (i, *c)).collect();
                for (i, _) in &edges { row[*i].c = ' '; }
                canvas.row(&mut self.fonts, &row, bar_area.x, y + self.cfg.tabs.padding);
                for (i, c) in edges { canvas.shape(c.c, (bar_area.x + i * cw, y), (cw, line_h), self.fonts.stroke, c.fg); }
            }
            canvas.back = back;
            damage.push(rect(bar_area.x, bar_area.y, bar_area.w, bar_area.h));
        }
        if full && border > 0 {
            // The active pane's border comes last, so that it is whole.
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by_key(|i| (*i == active, panes[*i].bell));
            canvas.back = None;
            for i in order {
                let Some(a) = panes[i].area else { continue };
                let c = if panes[i].bell { th.more.border_bell.unwrap_or(th.ansi[3]) } else if i == active { th.more.border_active.unwrap_or(th.accent) } else { th.more.border.unwrap_or(mix(th.bg, th.fg, 60)) };
                let c = 0xff00_0000 | c;
                let out = (free + border) as i32;
                let (x0, y0, x1, y1) = (a.x as i32 - out, a.y as i32 - out, a.right() as i32 + out, a.bottom() as i32 + out);
                let b = border as i32;
                for (l, t, r, e) in [(x0, y0, x1, y0 + b), (x0, y1 - b, x1, y1), (x0, y0, x0 + b, y1), (x1 - b, y0, x1, y1)] {
                    let fit = |v: i32, lo: usize, hi: usize| v.clamp(lo as i32, hi as i32) as usize;
                    canvas.fill(fit(l, content.x, content.right()), fit(t, content.y, content.bottom()), fit(r, content.x, content.right()), fit(e, content.y, content.bottom()), c);
                }
            }
            canvas.back = back;
        }

        for (p, r) in panes.iter_mut().zip(ready) {
            let (Some(a), Some(r)) = (p.area, r) else { continue };
            let Geo { x: ox, y: oy, .. } = p.geo;
            let rows = p.signs.len();
            let cols = p.cells.len() / rows.max(1);
            canvas.h = a.bottom().min(h);
            canvas.clip = (a.x, a.right().min(w));
            canvas.clear = r.clear;
            if full || r.title != p.old_title {
                canvas.back = None;
                if let Some(c) = r.title.first() { canvas.fill(a.x, a.y, a.right(), a.y + title_h, c.bg); }
                canvas.row(&mut self.fonts, &r.title, a.x, a.y);
                canvas.back = back;
                if title_h > 0 { damage.push(rect(a.x, a.y, a.w, title_h)); }
            }
            let whole = full || p.cells.len() != p.old_cells.len() || p.signs.len() != p.old_signs.len() || r.clear != p.old_clear;
            if whole {
                if !full || r.clear != plain { canvas.fill(a.x, a.y + title_h, a.right(), a.bottom(), r.clear); }
                damage.push(rect(a.x, a.y, a.w, a.h));
            }
            for row in 0..rows {
                let cells = row * cols..(row + 1) * cols;
                if !whole && p.cells[cells.clone()] == p.old_cells[cells.clone()] && p.signs[row] == p.old_signs[row] { continue; }
                let y = oy + row * ch;
                if y >= canvas.h { break; }
                // Slanted glyphs may have leaned into the margins.
                if !whole {
                    canvas.fill(a.x, y, ox, y + ch, r.clear);
                    canvas.fill(ox + cols * cw, y, a.right(), y + ch, r.clear);
                }
                // The search prompt and messages cover images too.
                let under = !(r.covered && row + 1 == rows);
                let here: Vec<&Draw> = r.images.iter().filter(|d| under && d.covers(row as i32, ch as i32)).collect();
                if here.is_empty() { canvas.row(&mut self.fonts, &p.cells[cells], ox, y); } else { canvas.row_with_images(&mut self.fonts, &p.cells[cells], ox, y, &here, oy, r.clear); }
                if let Some((from, to)) = r.trail { canvas.sweep(from, to, (cw as f32, ch as f32), (y, y + ch), th.cursor, 0.6); }
                if let Some(s) = &r.scroller {
                    let (track, color) = (th.more.scrollbar_track.unwrap_or(th.fg), th.more.scrollbar.unwrap_or(th.fg));
                    if sb.track_opacity > 0.0 { canvas.shade((s.x0, s.top, s.x1, s.bottom), (y, y + ch), track, sb.track_opacity, 0.0); }
                    canvas.shade((s.x0, s.from, s.x1, s.to), (y, y + ch), color, sb.opacity, radius);
                }
                if whole { continue; }
                let row_h = ch.min(canvas.h - y);
                match damage.last_mut() {
                    Some(d) if d.x as usize == a.x && d.width.get() as usize == a.w && d.y as usize + d.height.get() as usize == y => d.height = d.height.saturating_add(row_h as u32),
                    _ => damage.push(rect(a.x, y, a.w, row_h)),
                }
            }
            std::mem::swap(&mut p.cells, &mut p.old_cells);
            std::mem::swap(&mut p.signs, &mut p.old_signs);
            p.old_title = r.title;
            p.old_clear = r.clear;
        }
        if full { damage = vec![rect(0, 0, w, h)]; }
        // If this fails, the next frame must not rely on what was painted now.
        let shown = damage.is_empty() || buf.present_with_damage(&damage).is_ok();
        self.old_bar = bar;
        self.full = !shown;
        self.last_frame = Some(now);
    }

    // ---- The background picture ---------------------------------------------------------------

    /// Prepares the picture behind the text for the window's size.
    pub(super) fn load_back(&mut self) {
        let c = &self.cfg.back;
        if c.image.is_empty() && c.logo.is_empty() && c.gradient.is_empty() { self.back = None; return; }
        let (w, h) = self.size;
        let bg = self.pal.theme.bg;
        let mut out = vec![0xff00_0000 | bg; w * h];
        if c.gradient.len() > 1 {
            let (dy, dx) = (c.gradient_angle as f32).to_radians().sin_cos();
            // The corners are the ends, whatever the angle.
            let half = (w as f32 * dx.abs() + h as f32 * dy.abs()).max(1.0) / 2.0;
            let last = c.gradient.len() - 1;
            for (i, p) in out.iter_mut().enumerate() {
                let (x, y) = ((i % w) as f32 - w as f32 / 2.0, (i / w) as f32 - h as f32 / 2.0);
                let t = ((x * dx + y * dy) / half / 2.0 + 0.5).clamp(0.0, 1.0) * last as f32;
                let k = (t as usize).min(last - 1);
                *p = 0xff00_0000 | mix(c.gradient[k], c.gradient[k + 1], ((t - k as f32) * 255.0) as u32);
            }
        }
        let mut problem = None;
        let mut read = |name: &str| -> Option<Arc<Source>> {
            if name.is_empty() { return None; }
            let r = std::fs::read(config::beside(name, &self.args.config)).map_err(|e| e.to_string()).and_then(|b| decode::decode(&b, 512 << 20));
            match r { Ok(d) => d.frames.into_iter().next().map(|f| Source::raw(f.0)), Err(e) => { problem = Some(format!("{name}: {e}")); None } }
        };
        if let Some(s) = read(&c.image) { paint(&mut out, (w, h), &s, c.fit); }
        if c.tint > 0.0 { let t = (c.tint * 255.0) as u32; for p in &mut out { *p = mix(*p & 0xff_ffff, bg, t) | 0xff00_0000; } }
        if let Some(s) = read(&c.logo) {
            let (mut lw, mut lh) = (s.w as f32, s.h as f32);
            if c.logo_size > 0.0 { let k = w.min(h) as f32 * c.logo_size / lw.max(lh); (lw, lh) = (lw * k, lh * k); }
            let has = |n: &str| c.logo_position.split('-').any(|p| p == n);
            let at = |room: usize, len: f32, first: &str, last: &str| { let free = room as f32 - len; (if has(first) { 0.0 } else if has(last) { free } else { free / 2.0 }) as i64 };
            let (x, y) = (at(w, lw, "left", "right"), at(h, lh, "top", "bottom"));
            stamp(&mut out, (w, h), &s, (x, y), (lw.round().max(1.0) as u32, lh.round().max(1.0) as u32), (c.logo_opacity * 255.0) as u32);
        }
        for p in &mut out { *p = self.pal.clear(*p & 0xff_ffff); }
        self.back = Some(out);
        if let Some(p) = problem { self.say(p); }
    }
}

/// Puts a picture of size `to` on `out` at a place that may be partly outside.
fn stamp(out: &mut [u32], (w, h): (usize, usize), s: &Source, at: (i64, i64), to: (u32, u32), opacity: u32) {
    // Nobody needs a picture many times the size of the window.
    if to.0 as usize * to.1 as usize > 200_000_000 { return; }
    let Some(img) = decode::scale(s, decode::Area { x: 0, y: 0, w: s.w, h: s.h }, to.0, to.1) else { return };
    for y in at.1.max(0)..(at.1 + to.1 as i64).min(h as i64) {
        for x in at.0.max(0)..(at.0 + to.0 as i64).min(w as i64) {
            let p = img.px.data[(img.sy + (y - at.1) as usize) * img.px.w + img.sx + (x - at.0) as usize];
            let d = &mut out[y as usize * w + x as usize];
            // The picture's colors are already multiplied by its alpha.
            let keep = 255 - (p >> 24) * opacity / 255;
            let c = |s: u32| ((p >> s & 255) * opacity + (*d >> s & 255) * keep) / 255;
            *d = 0xff00_0000 | c(16).min(255) << 16 | c(8).min(255) << 8 | c(0).min(255);
        }
    }
}

fn paint(out: &mut [u32], (w, h): (usize, usize), s: &Source, fit: Fit) {
    let (iw, ih) = (s.w as f32, s.h as f32);
    let (kx, ky) = (w as f32 / iw, h as f32 / ih);
    let size = match fit { Fit::Cover => { let k = kx.max(ky); (iw * k, ih * k) } Fit::Contain => { let k = kx.min(ky); (iw * k, ih * k) } Fit::Stretch => (w as f32, h as f32), _ => (iw, ih) };
    let (sw, sh) = (size.0.round().max(1.0) as u32, size.1.round().max(1.0) as u32);
    if matches!(fit, Fit::Tile | Fit::Mirror) {
        let Some(img) = s.pixels() else { return };
        for y in 0..h { for x in 0..w {
            let at = |v: usize, n: usize| { let k = v % n; if fit == Fit::Mirror && v / n % 2 == 1 { n - 1 - k } else { k } };
            let p = img.data[at(y, img.h) * img.w + at(x, img.w)];
            let d = &mut out[y * w + x];
            let keep = 255 - (p >> 24);
            let c = |s: u32| ((p >> s & 255) + (*d >> s & 255) * keep / 255).min(255);
            *d = 0xff00_0000 | c(16) << 16 | c(8) << 8 | c(0);
        } }
        return;
    }
    stamp(out, (w, h), s, ((w as i64 - sw as i64) / 2, (h as i64 - sh as i64) / 2), (sw, sh), 255);
}

