//! The mouse: tab bar, selections, links, scrolling and the user's own buttons.
use super::*;
use crate::config::Button;
use crate::input;
use crate::text;
use alacritty_terminal::index::{Column, Line, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use winit::event::{MouseButton, MouseScrollDelta};

impl App {
    /// Row and column of a pane under the pointer, and which half of the cell it is on.
    fn locate_in(&self, p: &Pane) -> (usize, usize, Side) {
        let g = p.geo;
        let (x, y) = ((self.mouse.0 - g.x as f64).max(0.0), (self.mouse.1 - g.y as f64).max(0.0));
        let col = x as usize / self.fonts.cell_w;
        let side = if col >= g.cols || x as usize % self.fonts.cell_w >= self.fonts.cell_w / 2 { Side::Right } else { Side::Left };
        ((y as usize / self.fonts.cell_h).min(g.rows - 1), col.min(g.cols - 1), side)
    }
    fn locate(&self) -> (usize, usize, Side) { self.locate_in(self.pane()) }
    fn pane_at(&self) -> Option<usize> { self.tab().panes.iter().position(|p| p.area.is_some_and(|a| a.contains(self.mouse.0, self.mouse.1))) }

    /// Tells the program in a pane about the mouse. Returns whether it wants the mouse.
    fn report(&self, pane: usize, button: u8, motion: bool, pressed: bool) -> bool {
        let p = &self.tab().panes[pane];
        let mode = *p.term.lock().mode();
        if !mode.intersects(TermMode::MOUSE_MODE) || self.mods.shift_key() { return false; }
        let wanted = !motion || mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && button != 3);
        if wanted {
            let (row, col, _) = self.locate_in(p);
            p.write(input::mouse(button, motion, pressed, col, row, self.mods, mode));
        }
        true
    }

    fn on_bar(&self) -> bool { let a = self.bar_area(self.tabs.len()); a.h > 0 && a.contains(self.mouse.0, self.mouse.1) }

    fn hit(&self) -> Option<Hit> {
        if !self.on_bar() { return None; }
        let a = self.bar_area(self.tabs.len());
        let (row, col) = ((self.mouse.1 as usize - a.y) / self.line_h(), (self.mouse.0 as usize - a.x) / self.fonts.cell_w);
        if self.bar_is_column() { self.tab_layout().hit_column(row, col, self.bar_cells_size().1) } else { self.tab_layout().hit(col) }
    }

    /// The active pane's scrollbar, if the pointer is where it is or would be.
    fn scroller_at(&self) -> Option<draw::Scroller> {
        let p = self.pane();
        let a = p.area?;
        let c = &self.cfg.scrollbar;
        if !a.contains(self.mouse.0, self.mouse.1) || self.mouse.0 < a.right().saturating_sub(self.scaled(c.hover_width + c.gap)) as f64 { return None; }
        let term = p.term.lock();
        let history = if term.mode().contains(TermMode::ALT_SCREEN) { 0 } else { term.grid().history_size() };
        self.scroller(a, p.geo, term.grid().display_offset(), history, true)
    }

    /// Scrolls so that the scrollbar's handle starts at this height.
    fn drag_scroller(&mut self, grab: f64) {
        let p = self.pane();
        let Some(a) = p.area else { return };
        let mut term = p.term.lock();
        let (offset, history) = (term.grid().display_offset(), term.grid().history_size());
        let Some(s) = self.scroller(a, p.geo, offset, history, true) else { return };
        let room = (s.bottom - s.top).saturating_sub(s.to - s.from).max(1);
        let part = ((self.mouse.1 - grab - s.top as f64) / room as f64).clamp(0.0, 1.0);
        let want = ((1.0 - part) * history as f64).round() as i32;
        term.scroll_display(Scroll::Delta(want - offset as i32));
        drop(term);
        self.dirty = true;
    }

    fn update_hover(&mut self) {
        let hit = self.hit();
        let bar = self.drag == Drag::None && self.button.is_none() && self.scroller_at().is_some();
        if hit == self.hover && bar == self.bar_hover { return; }
        self.hover = hit;
        self.bar_hover = bar;
        self.dirty = true;
        self.update_pointer();
    }

    pub(super) fn update_pointer(&self) {
        let own = |n: &str| n.parse().unwrap_or(CursorIcon::Text);
        let icon = match self.hover {
            Some(Hit::Close(_) | Hit::New | Hit::Before | Hit::After) => CursorIcon::Pointer,
            _ if self.on_bar() || (self.bar_hover && self.cfg.scrollbar.click) => CursorIcon::Default,
            _ if self.link.is_some() => CursorIcon::Pointer,
            _ if self.tabs.get(self.active).is_some_and(|t| t.pane().term.lock().mode().intersects(TermMode::MOUSE_MODE)) => own(&self.cfg.mouse.pointer_grabbed),
            _ => own(&self.cfg.mouse.pointer),
        };
        if let Some(w) = &self.window { w.set_cursor(icon); }
    }

    pub(super) fn show_pointer(&mut self, on: bool) {
        if on == self.pointer_hidden && let Some(w) = &self.window { w.set_cursor_visible(on); self.pointer_hidden = !on; }
        self.hide_at = (on && self.cfg.mouse.hide_after > 0.0).then(|| Instant::now() + Duration::from_secs_f32(self.cfg.mouse.hide_after));
    }

    pub(super) fn mouse_left(&mut self) {
        self.mouse = (-1.0, -1.0);
        self.update_hover();
    }

    fn bar_button(&mut self, pressed: bool, code: u8, el: &ActiveEventLoop) {
        let hit = self.hit();
        let down = if pressed { self.pressed = hit; hit } else { self.pressed.take() };
        match (hit, code, pressed) {
            (Some(Hit::Tab(i)), 0, true) => {
                let now = Instant::now();
                let twice = self.clicks.0 == 1 && self.clicks.2 == (usize::MAX, i) && now - self.clicks.1 < Duration::from_millis(self.cfg.mouse.click_interval as u64);
                self.clicks = (!twice as u8, now, (usize::MAX, i), 0);
                self.select_tab(i);
                if twice { self.pressed = None; self.act(config::Action::RenameTab, el); }
            }
            // Closing waits for the release, so a slip can still be undone by moving away.
            (Some(Hit::Close(i)), 0, false) if down == hit => self.ask_close_tab(i, el),
            (Some(Hit::Tab(i) | Hit::Close(i)), 1, true) => self.ask_close_tab(i, el),
            (Some(Hit::New), 0, false) if down == hit => if let Err(e) = self.new_tab(None, None) { self.say(e) },
            (Some(Hit::Before), 0, true) => self.select_tab(self.active.saturating_sub(1)),
            (Some(Hit::After), 0, true) => self.select_tab(self.active + 1),
            _ => {}
        }
        if !self.tabs.is_empty() { self.update_hover(); }
    }

    /// The user's own action for a button. Programs that use the mouse come first, unless Shift is held.
    fn own_button(&self, pane: usize, clicks: u8, b: Button) -> Option<config::Action> {
        if self.cfg.mouse_keys.is_empty() { return None; }
        let taken = self.tab().panes[pane].term.lock().mode().intersects(TermMode::MOUSE_MODE);
        if taken && !self.mods.shift_key() { return None; }
        let get = |m: ModifiersState| self.cfg.mouse_keys.get(&(m, clicks, b)).cloned();
        get(self.mods).or_else(|| taken.then(|| get(self.mods - ModifiersState::SHIFT)).flatten())
    }

    pub(super) fn mouse_button(&mut self, pressed: bool, button: MouseButton, el: &ActiveEventLoop) {
        let (code, own) = match button { MouseButton::Left => (0, Button::Left), MouseButton::Middle => (1, Button::Middle), MouseButton::Right => (2, Button::Right), MouseButton::Back => (128, Button::Back), MouseButton::Forward => (129, Button::Forward), _ => return };
        if if pressed { self.on_bar() } else { self.pressed.is_some() } { return self.bar_button(pressed, code, el); }
        // Always finish a drag here, even if the program enabled the mouse meanwhile.
        if !pressed && code == 0 && self.drag != Drag::None {
            let select = matches!(self.drag, Drag::Select { .. });
            self.drag = Drag::None;
            self.button = None;
            self.dirty = true;
            if let Some(t) = self.selected().filter(|_| select) {
                if self.cfg.copy_on_select { self.set_clipboard(t.clone(), false); }
                self.set_clipboard(t, true);
            }
            return;
        }
        if !pressed && self.button != Some(code) { return; }
        if pressed {
            let Some(i) = self.pane_at() else { return };
            if i != self.tab().active { self.focus_pane(i); }
        }
        self.button = pressed.then_some(code);
        if pressed && code == 0 && self.cfg.scrollbar.click && let Some(s) = self.scroller_at() {
            let y = self.mouse.1;
            let grab = if y >= s.from as f64 && y < s.to as f64 { y - s.from as f64 } else { (s.to - s.from) as f64 / 2.0 };
            self.drag = Drag::Bar(grab);
            return self.drag_scroller(grab);
        }
        if pressed && code == 0 && self.link_key() && let Some((_, _, url)) = self.link.clone() {
            self.button = None;
            return self.open(&url);
        }
        let (row, col, side) = self.locate();
        if pressed {
            let now = Instant::now();
            let repeat = self.clicks.3 == code && now - self.clicks.1 < Duration::from_millis(self.cfg.mouse.click_interval as u64) && self.clicks.2 == (row, col);
            self.clicks = (if repeat { self.clicks.0 % 3 + 1 } else { 1 }, now, (row, col), code);
            if let Some(a) = self.own_button(self.tab().active, self.clicks.0, own) { self.button = None; return self.act(a, el); }
        }
        if code > 2 { self.button = None; return; }
        if self.report(self.tab().active, code, false, pressed) || !pressed { return; }
        match code {
            0 => {
                let mut term = self.pane().term.lock();
                let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
                let kind = match self.clicks.0 {
                    2 => SelectionType::Semantic,
                    3 => SelectionType::Lines,
                    _ if self.mods.alt_key() => SelectionType::Block,
                    _ => SelectionType::Simple,
                };
                if self.mods.shift_key() && let Some(s) = &mut term.selection { s.update(p, side); }
                else { term.selection = Some(Selection::new(kind, p, side)); }
                drop(term);
                self.drag = Drag::Select { from: self.mouse, moved: self.cfg.mouse.drag_start == 0 };
                self.dirty = true;
            }
            1 => self.paste(true),
            _ => {}
        }
    }

    /// Selects what is under the pointer, for actions.
    pub(super) fn select_here(&mut self, a: &config::Action) {
        let (row, col, side) = self.locate();
        let mut term = self.pane().term.lock();
        let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
        let range = |a: Point, b: Point, kind| { let mut s = Selection::new(kind, a, Side::Left); s.update(b, Side::Right); s };
        let last = term.last_column();
        let new = match a {
            config::Action::SelectWord => Some(range(p, p, SelectionType::Semantic)),
            config::Action::SelectLine => Some(range(p, p, SelectionType::Lines)),
            config::Action::SelectAll => Some(range(Point::new(term.topmost_line(), Column(0)), Point::new(term.bottommost_line(), last), SelectionType::Simple)),
            config::Action::SelectOutput => text::outputs(&term).into_iter().find(|o| (o.0..=o.1).contains(&p.line.0)).map(|(a, b)| range(Point::new(Line(a), Column(0)), Point::new(Line(b), last), SelectionType::Simple)),
            _ => { let mut s = term.selection.take(); if let Some(s) = &mut s { s.update(p, side); } s }
        };
        term.selection = new;
        drop(term);
        self.dirty = true;
        if let Some(t) = self.selected() { self.set_clipboard(t, true); }
    }

    pub(super) fn mouse_moved(&mut self) {
        self.update_hover();
        if let Some(Hit::Tab(_)) = self.pressed {
            // Dragging a tab moves it.
            if let Some(Hit::Tab(to) | Hit::Close(to)) = self.hover && to != self.active {
                let t = self.tabs.remove(self.active);
                self.tabs.insert(to, t);
                self.active = to;
                self.select_tab(to);
                self.pressed = Some(Hit::Tab(to));
            }
            return;
        }
        if let Drag::Bar(grab) = self.drag { return self.drag_scroller(grab); }
        if self.on_bar() && self.drag == Drag::None && self.button.is_none() { return self.update_link(); }
        if let Drag::Select { from, moved } = self.drag {
            if !moved && (self.mouse.0 - from.0).hypot(self.mouse.1 - from.1) < self.scaled(self.cfg.mouse.drag_start) as f64 { return; }
            self.drag = Drag::Select { from, moved: true };
            let (row, col, side) = self.locate();
            let p = self.pane();
            let (oy, g) = (p.geo.y as f64, p.geo);
            let mut term = p.term.lock();
            // Dragging past the edge scrolls.
            if self.mouse.1 < oy { term.scroll_display(Scroll::Delta(1)); }
            else if self.mouse.1 > oy + (g.rows * self.fonts.cell_h) as f64 { term.scroll_display(Scroll::Delta(-1)); }
            let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
            if let Some(s) = &mut term.selection { s.update(p, side); }
            drop(term);
            self.dirty = true;
            return;
        }
        let at = self.pane_at();
        if self.button.is_none() && at != Some(self.tab().active) {
            let Some(i) = at.filter(|_| self.cfg.panes.focus_follows_mouse && self.popup.is_none()) else { return self.update_link() };
            self.focus_pane(i);
        }
        let (row, col, _) = self.locate();
        if self.cell == (row, col) { return; }
        self.cell = (row, col);
        self.report(self.tab().active, self.button.unwrap_or(3), true, true);
        self.update_link();
    }

    pub(super) fn scroll(&mut self, delta: MouseScrollDelta, el: &ActiveEventLoop) {
        self.wheel += match delta {
            MouseScrollDelta::LineDelta(_, y) => y * self.cfg.wheel_lines,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / self.fonts.cell_h as f32 * self.cfg.touch_speed,
        };
        let lines = self.wheel.trunc() as i32;
        if lines == 0 { return; }
        self.wheel -= lines as f32;
        if self.on_bar() {
            let to = if lines > 0 { self.active.saturating_sub(1) } else { (self.active + 1).min(self.tabs.len() - 1) };
            if to != self.active { self.select_tab(to); }
            return self.update_hover();
        }
        let up = lines > 0;
        // Programs expect one report per notch and apply their own step.
        let notches = (lines.unsigned_abs() as f32 / self.cfg.wheel_lines.max(1.0)).ceil() as u32;
        let i = self.pane_at().unwrap_or(self.tab().active);
        if let Some(a) = self.own_button(i, 1, if up { Button::WheelUp } else { Button::WheelDown }) {
            for _ in 0..notches { if !self.tabs.is_empty() { self.act(a.clone(), el); } }
            return;
        }
        let p = &self.tab().panes[i];
        let mode = *p.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !self.mods.shift_key() {
            for _ in 0..notches { self.report(i, if up { 64 } else { 65 }, false, true); }
        } else if self.cfg.wheel_in_programs && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !self.mods.shift_key() {
            let key: &[u8] = match (up, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA", (true, false) => b"\x1b[A", (false, true) => b"\x1bOB", (false, false) => b"\x1b[B",
            };
            p.write(key.repeat(lines.unsigned_abs() as usize));
        } else {
            p.term.lock().scroll_display(Scroll::Delta(lines));
            self.dirty = true;
        }
    }

    /// Whether the key that opens links is held: Ctrl, and on macOS also Cmd.
    fn link_key(&self) -> bool { self.mods.control_key() || (cfg!(target_os = "macos") && self.mods.super_key()) }

    /// While that key is held, finds the link under the pointer, including ones wrapped over lines.
    pub(super) fn update_link(&mut self) {
        let here = self.pane_at() == Some(self.tab().active);
        let new = if self.link_key() && here && self.cfg.mouse.links { self.link_at() } else { None };
        if new != self.link {
            self.link = new;
            self.update_pointer();
            self.dirty = true;
        }
    }

    pub(super) fn link_at(&self) -> Option<(Point, Point, String)> {
        let (row, col, _) = self.locate();
        let m = &self.cfg.mouse;
        let term = self.pane().term.lock();
        let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
        if let Some(h) = term.grid()[p].hyperlink().filter(|h| !h.uri().is_empty()) {
            return m.prefixes.iter().any(|s| h.uri().starts_with(s.as_str())).then(|| (p, p, h.uri().to_string()));
        }
        let (from, to) = (term.line_search_left(p), term.line_search_right(p));
        let cols = term.columns();
        let count = ((to.line - from.line).0 as usize + 1) * cols;
        if count > 20_000 { return None; }
        let at = |i: usize| Point::new(Line(from.line.0 + (i / cols) as i32), Column(i % cols));
        let text: Vec<char> = (0..count).map(|i| term.grid()[at(i)].c).collect();
        let (a, b) = input::find_url(&text, (p.line - from.line).0 as usize * cols + col, &m.prefixes, &m.not_in_links)?;
        Some((at(a), at(b), text[a..=b].iter().collect()))
    }

    /// Opens a link with the program for links.
    pub(super) fn open(&mut self, url: &str) {
        let mut c = self.cfg.mouse.open_with.clone();
        if cfg!(target_os = "macos") && c[0] == "xdg-open" { c[0] = "open".into(); }
        if let Err(e) = spawn(Command::new(&c[0]).args(&c[1..]).arg(url)) { self.say(format!("{}: {e}", c[0])); }
    }
}
