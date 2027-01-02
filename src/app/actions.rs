//! The keyboard, and everything keys and the palette can do.
use super::*;
use crate::config::{Action, BindKey, Dir, Hint};
use crate::guard;
use crate::input;
use crate::layout::neighbor;
use crate::popup::{self, Choice, Mark, Pick, Then, letters};
use crate::pty::Screen;
use crate::text;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::RegexIter;
use alacritty_terminal::vte::ansi::{ClearMode, Handler};
#[cfg(not(target_os = "macos"))]
use arboard::{GetExtLinux, LinuxClipboardKind, SetExtLinux};
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

/// The line the cursor is in, with all its rows, unless a program uses the whole screen.
fn typed_line<T>(term: &term::Term<T>) -> Option<String> {
    if term.mode().contains(TermMode::ALT_SCREEN) { return None; }
    let (grid, cols) = (term.grid(), term.columns());
    let (mut from, mut to) = (grid.cursor.point.line, grid.cursor.point.line);
    let goes_on = |l: Line| grid[l][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    while from > term.topmost_line() && goes_on(from - 1) && (to - from) < 50 { from -= 1; }
    while to < term.bottommost_line() && goes_on(to) && (to - from) < 50 { to += 1; }
    Some((from.0..=to.0).flat_map(|l| (0..cols).map(move |c| (l, c))).map(|(l, c)| grid[Line(l)][Column(c)].c).collect())
}

/// The most matches of a search that are counted.
const MATCHES: usize = 1000;

impl App {
    // ---- Clipboard ----------------------------------------------------------------------------

    fn clipboard(&mut self) -> Option<&mut Clipboard> {
        if self.clipboard.is_none() { self.clipboard = Clipboard::new().ok(); }
        self.clipboard.as_mut()
    }

    pub(super) fn set_clipboard(&mut self, text: String, primary: bool) {
        if text.is_empty() { return; }
        // A Mac has one clipboard, so wisp keeps the selection to itself there.
        #[cfg(target_os = "macos")]
        if primary { self.buffers.insert("\0primary".into(), text); } else if let Some(c) = self.clipboard() { let _ = c.set_text(text); }
        #[cfg(not(target_os = "macos"))]
        if let Some(c) = self.clipboard() { let _ = c.set().clipboard(if primary { LinuxClipboardKind::Primary } else { LinuxClipboardKind::Clipboard }).text(text); }
    }

    pub(super) fn get_clipboard(&mut self, primary: bool) -> Option<String> {
        #[cfg(target_os = "macos")]
        return if primary { self.buffers.get("\0primary").cloned() } else { self.clipboard()?.get_text().ok() };
        #[cfg(not(target_os = "macos"))]
        self.clipboard()?.get().clipboard(if primary { LinuxClipboardKind::Primary } else { LinuxClipboardKind::Clipboard }).text().ok()
    }

    /// The selected text, if there is any.
    pub(super) fn selected(&self) -> Option<String> {
        let t = self.pane().term.lock().selection_to_string().filter(|t| !t.is_empty())?;
        Some(if self.cfg.mouse.trim { t.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n") } else { t })
    }

    pub(super) fn paste(&mut self, primary: bool) { if let Some(t) = self.get_clipboard(primary) { self.paste_text(t); } }

    fn paste_text(&mut self, mut text: String) {
        if self.cfg.paste_trim { text.truncate(text.trim_end().len()); }
        // Shells run a line as soon as it ends, unless they know it was pasted.
        let why = (self.cfg.confirm_danger && text.contains(['\n', '\r'])).then(|| text.lines().find_map(|l| guard::danger(l, &self.cfg.confirm_words))).flatten();
        if let Some(why) = why {
            self.popup = Some(Popup::Ask { text: format!("{why}. Paste it anyway?"), then: Then::Paste(text) });
            self.dirty = true;
        } else if self.cfg.confirm_paste && text.chars().any(|c| c.is_control() && c != '\t') {
            let (lines, first) = (text.lines().count(), text.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).take(40).collect::<String>());
            self.popup = Some(Popup::Ask { text: format!("Paste {lines} lines, from \"{first}\"?"), then: Then::Paste(text) });
            self.dirty = true;
        } else { self.paste_now(&text); }
    }
    fn paste_now(&mut self, text: &str) {
        for p in self.targets() {
            let mut term = p.term.lock();
            term.scroll_display(Scroll::Bottom);
            let mode = *term.mode();
            drop(term);
            p.write(input::paste(text, mode));
        }
        self.dirty = true;
    }

    /// The panes that get what is typed.
    fn targets(&self) -> Vec<&Pane> { let t = self.tab(); if t.broadcast { t.panes.iter().collect() } else { vec![t.pane()] } }

    // ---- Actions ------------------------------------------------------------------------------

    pub(super) fn act(&mut self, a: Action, el: &ActiveEventLoop) {
        if self.tabs.is_empty() { return; }
        let n = self.tabs.len();
        let scroll = |app: &mut App, s: Scroll| { app.pane().term.lock().scroll_display(s); app.dirty = true; };
        let half = (self.pane().geo.rows / 2).max(1) as i32;
        match a {
            Action::None | Action::Pass => {}
            Action::Many(all) => for a in all { self.act(a, el); },
            Action::Copy => if let Some(t) = self.selected() {
                self.set_clipboard(t, false);
                if self.cfg.copy_clears { self.pane().term.lock().selection = None; self.dirty = true; }
            },
            Action::CopyOrInterrupt => match self.selected() {
                Some(t) => { self.set_clipboard(t, false); self.pane().term.lock().selection = None; self.dirty = true; }
                None => self.type_bytes(vec![3]),
            },
            Action::CopyColors => {
                let term = self.pane().term.lock();
                let t = term.selection.as_ref().and_then(|s| s.to_range(&term)).map(|r| text::colored(&term, r.start, r.end));
                drop(term);
                if let Some(t) = t { self.set_clipboard(t, false); }
            }
            Action::CopyTo(name) => if let Some(t) = self.selected() { self.buffers.insert(name, t); },
            Action::PasteFrom(name) => if let Some(t) = self.buffers.get(&name).cloned() { self.paste_text(t); },
            Action::Paste => self.paste(false),
            Action::PasteSelection => self.paste(true),
            Action::NewTab => if let Err(e) = self.new_tab(None, None) { self.say(e) },
            Action::NewTabWith(s) => if let Err(e) = self.new_tab(shell_line(&s), None) { self.say(e) },
            Action::ReopenTab => match self.closed.pop() {
                Some((name, dir)) => match self.new_tab(None, dir) { Ok(()) => { self.tabs[self.active].name = name; self.update_title(); } Err(e) => self.say(e) },
                None => self.say("no closed tab to open again"),
            },
            Action::CopyMode => { self.pane().term.lock().toggle_vi_mode(); self.dirty = true; }
            Action::SaveSession(f) => self.save_session(&f),
            Action::CloseTab => self.ask_close_tab(self.active, el),
            Action::NextTab => self.select_tab((self.active + 1) % n),
            Action::PrevTab => self.select_tab((self.active + n - 1) % n),
            Action::LastTab => if let Some(i) = self.recent.get(1).and_then(|r| self.tabs.iter().position(|t| t.id == *r)) { self.select_tab(i); },
            Action::Tab(i) => self.select_tab(i - 1),
            Action::MoveTabLeft => self.move_tab(self.active.wrapping_sub(1)),
            Action::MoveTabRight => self.move_tab(self.active + 1),
            Action::RenameTab => self.open_popup(Popup::Rename(self.tab().name.clone().unwrap_or_default())),
            Action::SelectTab => {
                let all = (0..n).map(|i| Choice { label: format!("{} {}", i + 1, self.tab_title(i)), note: self.tabs[i].pane().program().unwrap_or_default(), pick: Pick::Tab(self.tabs[i].id) }).collect();
                self.open_popup(Popup::List { title: "tab", all, query: String::new(), at: self.active });
            }
            Action::CloseOtherTabs => {
                let (keep, busy) = (self.tab().id, self.tabs.iter().enumerate().filter(|(i, _)| *i != self.active).find_map(|(_, t)| t.busy()));
                if let Some(name) = busy && !self.confirmed(u64::MAX) { return self.say(format!("{name} is still running. Close again to end it.")); }
                while let Some(i) = self.tabs.iter().position(|t| t.id != keep) { self.close_tab(i, el); }
            }
            Action::CloseWindow => self.ask_exit(el),
            Action::NewWindow => {
                let mut cmd = Command::new(exe());
                cmd.arg("-c").arg(&self.args.config);
                for o in &self.args.overrides { cmd.args(["-o", o]); }
                if let Some(d) = self.cwd() { cmd.arg("-d").arg(d); }
                if let Err(e) = spawn(&mut cmd) { self.say(format!("new window: {e}")); }
            }
            Action::Session(f) => if let Err(e) = self.open_session(&f) { self.say(e) },

            Action::Split(dir, run) => if let Err(e) = self.split(dir, shell_line(&run), None) { self.say(e) },
            Action::ClosePane => self.ask_close_pane(el),
            Action::CloseOtherPanes => {
                let (keep, t) = (self.pane().id, self.tab());
                let busy = t.panes.iter().filter(|p| p.id != keep).find_map(Pane::busy);
                if let Some(name) = busy && !self.confirmed(u64::MAX - 1) { return self.say(format!("{name} is still running. Close again to end it.")); }
                while let Some(i) = self.tab().panes.iter().position(|p| p.id != keep) { self.close_pane(self.active, i, el); }
            }
            Action::NextPane | Action::PrevPane => { let (k, i) = (self.tab().panes.len(), self.tab().active); self.focus_pane(if a == Action::NextPane { (i + 1) % k } else { (i + k - 1) % k }); }
            Action::LastPane => if let Some(i) = self.tab().recent.get(1).and_then(|r| self.tab().panes.iter().position(|p| p.id == *r)) { self.focus_pane(i); },
            Action::Focus(d) => if let Some(i) = self.beside(d) { self.focus_pane(i); },
            Action::MovePane(d) => if let Some(i) = self.beside(d) { self.swap_panes(i); },
            Action::PaneForward | Action::PaneBackward => { let (k, i) = (self.tab().panes.len(), self.tab().active); self.swap_panes(if a == Action::PaneForward { (i + 1) % k } else { (i + k - 1) % k }); }
            Action::Resize(d) => {
                let c = self.cfg.panes.clone();
                let t = &mut self.tabs[self.active];
                if t.panes.len() > 1 { let ids = t.ids(); t.plan.resize(&ids, t.active, d, c.step, &c); self.relayout(); }
            }
            Action::EqualPanes => { let c = self.cfg.panes.clone(); self.tabs[self.active].plan.equal(&c); self.relayout(); }
            Action::ZoomPane => { let t = &mut self.tabs[self.active]; t.plan.zoomed = !t.plan.zoomed && t.panes.len() > 1; self.relayout(); }
            Action::NextLayout => {
                let l = &self.cfg.panes.layouts;
                let next = l[l.iter().position(|x| *x == self.tab().plan.layout).map_or(0, |i| (i + 1) % l.len())];
                self.act(Action::SetLayout(next), el);
            }
            Action::SetLayout(l) => {
                let p = &mut self.tabs[self.active].plan;
                (p.layout, p.zoomed) = (l, false);
                p.shares.fill(1.0);
                self.say(format!("layout: {}", config::LAYOUTS.iter().find(|x| x.1 == l).map_or("", |x| x.0)));
                self.relayout();
            }
            Action::RotateSplit => { let t = &mut self.tabs[self.active]; let id = t.pane().id; if let Some(n) = &mut t.plan.tree { n.rotate(id); } self.relayout(); }
            Action::PaneToTab => if self.tab().panes.len() > 1 {
                let (i, id) = (self.tab().active, self.take_id());
                let p = self.take_pane(self.active, i);
                self.after_pane_left(self.active);
                self.add_tab(id, p);
            },
            Action::SelectPane => if self.tab().panes.len() > 1 {
                // Panes that are not shown could not be chosen.
                self.tabs[self.active].plan.zoomed = false;
                self.relayout();
                self.open_popup(Popup::Panes { typed: String::new() });
            },
            Action::Broadcast => { let t = &mut self.tabs[self.active]; t.broadcast = !t.broadcast; let on = t.broadcast; self.say(if on { "typing into every pane of this tab" } else { "typing into one pane again" }); }

            Action::ZoomIn => { self.zoom += 1.0; self.reload_fonts(); }
            Action::ZoomOut => { self.zoom = (self.zoom - 1.0).max(4.0 - self.cfg.font_size); self.reload_fonts(); }
            Action::ZoomReset => { self.zoom = 0.0; self.reload_fonts(); }
            Action::ScrollUp => scroll(self, Scroll::Delta(1)),
            Action::ScrollDown => scroll(self, Scroll::Delta(-1)),
            Action::HalfUp => scroll(self, Scroll::Delta(half)),
            Action::HalfDown => scroll(self, Scroll::Delta(-half)),
            Action::PageUp => scroll(self, Scroll::PageUp),
            Action::PageDown => scroll(self, Scroll::PageDown),
            Action::ScrollTop => scroll(self, Scroll::Top),
            Action::ScrollBottom => scroll(self, Scroll::Bottom),
            Action::PromptUp | Action::PromptDown => {
                let mut term = self.pane().term.lock();
                let (offset, all) = (term.grid().display_offset() as i32, text::prompts(&term));
                let to = if a == Action::PromptUp { all.iter().rev().find(|l| **l < -offset).copied() } else { all.iter().find(|l| **l > -offset).copied() };
                match to {
                    Some(l) => term.scroll_display(Scroll::Delta(-l - offset)),
                    None if all.is_empty() => { drop(term); return self.say("No prompts found. whish marks them; other shells can send OSC 133."); }
                    None => if a == Action::PromptDown { term.scroll_display(Scroll::Bottom); },
                }
                drop(term);
                self.dirty = true;
            }
            Action::ShowHistory | Action::ShowOutput | Action::CopyOutput => {
                let term = self.pane().term.lock();
                let last = term.last_column();
                let t = if a == Action::ShowHistory { Some(text::colored(&term, Point::new(term.topmost_line(), Column(0)), Point::new(term.bottommost_line(), last)).trim_end().to_string()) }
                    else { text::outputs(&term).last().map(|(x, y)| { let (x, y) = (Point::new(Line(*x), Column(0)), Point::new(Line(*y), last)); if a == Action::ShowOutput { text::colored(&term, x, y) } else { term.bounds_to_string(x, y) } }) };
                drop(term);
                match t {
                    None => self.say("No command output found. whish marks it; other shells can send OSC 133."),
                    Some(t) if a == Action::CopyOutput => { self.set_clipboard(t, false); self.say("output copied"); }
                    Some(t) => if let Err(e) = self.show(&t) { self.say(e) },
                }
            }
            Action::Clear | Action::ClearHistory | Action::ClearScreen | Action::Reset => {
                let p = self.pane();
                let mut term = p.term.lock();
                let mut gfx = pty::lock(&p.gfx);
                let mut screen = Screen::new(&mut term, &mut gfx, &p.listener);
                if a == Action::Reset { screen.reset_state(); }
                if matches!(a, Action::Clear | Action::ClearScreen) { screen.clear_screen(ClearMode::All); }
                if matches!(a, Action::Clear | Action::ClearHistory) { screen.clear_screen(ClearMode::Saved); }
                drop((gfx, term));
                if a != Action::ClearHistory { p.write(&b"\x0c"[..]); }
                self.dirty = true;
            }
            Action::SelectAll | Action::SelectWord | Action::SelectLine | Action::SelectOutput | Action::ExtendSelection => self.select_here(&a),
            Action::OpenLink => if let Some((_, _, url)) = self.link_at() { self.open(&url); },

            Action::Search => self.open_popup(Popup::Search { query: String::new(), found: true, pattern: false, place: String::new() }),
            Action::Hints(what, re) => self.hints(what, &re),
            Action::Unicode => self.open_popup(Popup::Unicode(String::new())),
            Action::Palette => { let all = popup::palette(&self.cfg); self.open_popup(Popup::List { title: "do", all, query: String::new(), at: 0 }); }
            Action::Mark(n, re) => match RegexSearch::new(&re) {
                Ok(r) => { let t = &mut self.tabs[self.active]; let k = t.active; t.panes[k].marks.retain(|m| m.0 != n - 1); t.panes[k].marks.push((n - 1, r)); self.dirty = true; }
                Err(_) => self.say(format!("mark: {re:?} is not a pattern")),
            },
            Action::Unmark => { let t = &mut self.tabs[self.active]; let k = t.active; t.panes[k].marks.clear(); self.dirty = true; }
            Action::Signal(s) => if let Some(g) = self.pane().group() {
                // SAFETY: only sends a signal to the program in the foreground of this pane.
                unsafe { libc::kill(-g, s); }
            },

            Action::Fullscreen => if let Some(w) = &self.window { w.set_fullscreen(if w.fullscreen().is_some() { None } else { Some(Fullscreen::Borderless(None)) }); },
            Action::Maximize => if let Some(w) = &self.window { w.set_maximized(!w.is_maximized()); },
            Action::ToggleTitleBar => if let Some(w) = &self.window { w.set_decorations(!w.is_decorated()); },
            Action::ToggleTabBar => { self.cfg.tab_bar = if self.bar_area(n).h > 0 { TabBar::Never } else { TabBar::Always }; self.relayout(); }
            Action::OpacityUp => self.act(Action::Opacity((self.cfg.opacity + 0.05).min(1.0)), el),
            Action::OpacityDown => self.act(Action::Opacity((self.cfg.opacity - 0.05).max(0.0)), el),
            Action::Opacity(o) => { self.cfg.opacity = o; self.new_colors(); }
            Action::NextTheme => self.next_theme(),
            Action::Theme(t) => self.set_theme(&t),
            Action::Set(s) => {
                let key = |s: &str| s.split('=').next().unwrap_or("").trim().to_string();
                self.args.overrides.retain(|o| key(o) != key(&s));
                self.args.overrides.push(s);
                self.reload(false);
            }
            Action::EditConfig => self.open_settings(),
            Action::ReloadConfig => self.reload(true),
            Action::Mode(m) => if self.cfg.modes.contains_key(&m) { self.mode = Some(m); self.dirty = true; } else { self.say(format!("There is no [modes.{m}] in the config")); },
            Action::EndMode => { self.mode = None; self.dirty = true; }
            Action::Send(s) => for p in self.targets() { p.write(s.clone().into_bytes()); },
            Action::Run(s) => {
                let mut cmd = Command::new("sh");
                cmd.arg("-c").arg(&s);
                if let Some(d) = self.cwd() { cmd.current_dir(d); }
                if let Err(e) = spawn(&mut cmd) { self.say(format!("{s}: {e}")); }
            }
        }
    }

    fn beside(&self, d: Dir) -> Option<usize> { let t = self.tab(); neighbor(&t.panes.iter().map(|p| p.area).collect::<Vec<_>>(), t.active, d) }

    /// Lets the active pane and another trade places.
    fn swap_panes(&mut self, with: usize) {
        let t = &mut self.tabs[self.active];
        let (a, b) = (t.pane().id, t.panes[with].id);
        if t.plan.layout == config::Layout::Splits { if let Some(n) = &mut t.plan.tree { n.swap(a, b); } }
        else { t.panes.swap(t.active, with); t.active = with; }
        self.relayout();
    }

    // ---- Popups -------------------------------------------------------------------------------

    fn open_popup(&mut self, p: Popup) { self.popup = Some(p); self.dirty = true; }

    /// Puts letters on everything on the screen that fits a pattern, or on links.
    fn hints(&mut self, what: Hint, re: &str) {
        let term = self.pane().term.lock();
        let (offset, rows, cols) = (term.grid().display_offset() as i32, term.screen_lines() as i32, term.columns());
        let mut found: Vec<(Point, Point, String)> = vec![];
        if re.is_empty() {
            let m = &self.cfg.mouse;
            let at = |i: usize| Point::new(Line((i / cols) as i32 - offset), Column(i % cols));
            let mut text: Vec<char> = vec![];
            // A space stands between lines that are not one wrapped line, where cells[i] is the cell of a character.
            let mut cells = vec![];
            for i in 0..rows as usize * cols {
                let c = &term.grid()[at(i)];
                if let Some(h) = c.hyperlink().filter(|h| !h.uri().is_empty()) {
                    match found.last_mut() { Some(l) if l.2 == h.uri() && l.1 == at(i.saturating_sub(1)) => l.1 = at(i), _ => found.push((at(i), at(i), h.uri().into())) }
                    text.push(' ');
                } else { text.push(c.c); }
                cells.push(i);
                if i % cols == cols - 1 && !c.flags.contains(Flags::WRAPLINE) { text.push(' '); cells.push(i); }
            }
            let mut i = 0;
            while i < text.len() {
                match input::find_url(&text, i, &m.prefixes, &m.not_in_links) { Some((a, b)) if a == i => { found.push((at(cells[a]), at(cells[b]), text[a..=b].iter().collect())); i = b + 1; } _ => i += 1 }
            }
            found.retain(|f| m.prefixes.iter().any(|p| f.2.starts_with(p.as_str())));
        } else {
            let Ok(mut r) = RegexSearch::new(re) else { drop(term); return self.say(format!("{re:?} is not a pattern")) };
            let (from, to) = (Point::new(Line(-offset), Column(0)), Point::new(Line(rows - 1 - offset), term.last_column()));
            found.extend(RegexIter::new(from, to, Direction::Right, &term, &mut r).take(1000).map(|m| (*m.start(), *m.end(), term.bounds_to_string(*m.start(), *m.end()))));
        }
        drop(term);
        found.sort_by_key(|f| f.0);
        if found.is_empty() { return self.say("nothing found on the screen"); }
        let keys = letters(found.len(), &self.cfg.panes.letters);
        let marks = found.into_iter().zip(keys).map(|((from, to, text), keys)| Mark { from, to, text, keys }).collect();
        self.open_popup(Popup::Hints { marks, typed: String::new(), what });
    }

    /// Finds the next match and selects it, which also highlights it and lets it be copied.
    fn find(&mut self, dir: Direction, again: bool) {
        let Some(Popup::Search { query, pattern, .. }) = &self.popup else { return };
        let (query, pattern) = (query.clone(), *pattern);
        let mut term = self.pane().term.lock();
        let current = term.selection.as_ref().and_then(|x| x.to_range(&term));
        let escaped: String = query.chars().flat_map(|c| {
            let special = !pattern && c.is_ascii_punctuation();
            special.then_some('\\').into_iter().chain([c])
        }).collect();
        let bottom = Point::new(term.bottommost_line(), term.last_column());
        let origin = match (current, dir) {
            (Some(r), Direction::Left) if again => r.start.sub(&*term, Boundary::None, 1),
            (Some(r), Direction::Right) if again => r.end.add(&*term, Boundary::None, 1),
            _ => bottom,
        };
        let mut place = String::new();
        let hit = if query.is_empty() { None } else {
            RegexSearch::new(&escaped).ok().and_then(|mut re| {
                let side = if dir == Direction::Left { Side::Right } else { Side::Left };
                let hit = term.search_next(&mut re, origin, dir, side, None)?;
                // Counting a very long history would make typing slow.
                let all: Vec<Point> = RegexIter::new(Point::new(term.topmost_line(), Column(0)), bottom, Direction::Right, &term, &mut re).take(MATCHES).map(|m| *m.start()).collect();
                let more = if all.len() == MATCHES { "+" } else { "" };
                place = match all.iter().position(|p| p == hit.start()) { Some(i) => format!("{}/{}{more}", i + 1, all.len()), None => format!("{}{more}", all.len()) };
                Some(hit)
            })
        };
        let ok = hit.is_some() || query.is_empty();
        term.selection = hit.map(|m| {
            let mut sel = Selection::new(SelectionType::Simple, *m.start(), Side::Left);
            sel.update(*m.end(), Side::Right);
            term.scroll_to_point(*m.start());
            if term.mode().contains(TermMode::VI) { term.vi_goto_point(*m.start()); }
            sel
        });
        drop(term);
        if let Some(Popup::Search { found, place: p, .. }) = &mut self.popup { (*found, *p) = (ok, place); }
        self.dirty = true;
    }

    fn popup_key(&mut self, ev: &KeyEvent, el: &ActiveEventLoop) {
        self.dirty = true;
        let back = match &ev.logical_key {
            Key::Named(NamedKey::Escape) => { self.popup = None; return; }
            Key::Named(NamedKey::Enter) => {
                match self.popup.take() {
                    Some(p @ Popup::Search { .. }) => { self.popup = Some(p); self.find(if self.mods.shift_key() { Direction::Right } else { Direction::Left }, true); }
                    Some(Popup::Rename(t)) => { let t = t.trim(); self.tabs[self.active].name = (!t.is_empty()).then(|| t.into()); self.update_title(); }
                    Some(Popup::Unicode(t)) => if let Some(c) = popup::unicode(&t) { self.type_bytes(c.to_string().into_bytes()); },
                    Some(Popup::List { all, query, at, .. }) => {
                        let pick = popup::matching(&all, &query).get(at).map(|c| match &c.pick { Pick::Do(a) => Pick::Do(a.clone()), Pick::Tab(t) => Pick::Tab(*t) });
                        match pick { Some(Pick::Do(a)) => self.act(a, el), Some(Pick::Tab(id)) => if let Some(i) = self.tabs.iter().position(|t| t.id == id) { self.select_tab(i); }, None => {} }
                    }
                    other => self.popup = other,
                }
                return;
            }
            Key::Named(k @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) => {
                let up = *k == NamedKey::ArrowUp;
                match &mut self.popup {
                    Some(Popup::Search { .. }) => self.find(if up { Direction::Left } else { Direction::Right }, true),
                    Some(Popup::List { all, query, at, .. }) => { let n = popup::matching(all, query).len().max(1); *at = if up { (*at + n - 1) % n } else { (*at + 1) % n }; }
                    _ => {}
                }
                return;
            }
            Key::Named(NamedKey::Tab) if matches!(self.popup, Some(Popup::Search { .. })) => {
                if let Some(Popup::Search { pattern, .. }) = &mut self.popup { *pattern = !*pattern; }
                return self.find(Direction::Left, false);
            }
            Key::Named(NamedKey::Backspace) => true,
            _ if self.mods.control_key() || self.mods.alt_key() => return,
            _ => false,
        };
        if back {
            match &mut self.popup {
                Some(Popup::Search { query, .. }) => { query.pop(); self.find(Direction::Left, false); }
                Some(Popup::Rename(t) | Popup::Unicode(t) | Popup::Hints { typed: t, .. } | Popup::Panes { typed: t }) => { t.pop(); }
                Some(Popup::List { query, at, .. }) => { query.pop(); *at = 0; }
                _ => {}
            }
        } else if let Some(t) = &ev.text { self.popup_text(t, el); }
    }

    /// Text typed while a popup is open.
    pub(super) fn popup_text(&mut self, text: &str, _: &ActiveEventLoop) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if text.is_empty() { return; }
        self.dirty = true;
        match &mut self.popup {
            Some(Popup::Search { query, .. }) => { query.push_str(&text); self.find(Direction::Left, false); }
            Some(Popup::Rename(t)) => t.push_str(&text),
            Some(Popup::Unicode(t)) => t.extend(text.chars().filter(|c| c.is_ascii_hexdigit()).take(6usize.saturating_sub(t.len()))),
            Some(Popup::List { query, at, .. }) => { query.push_str(&text); *at = 0; }
            Some(Popup::Ask { .. }) => {
                let yes = text.eq_ignore_ascii_case("y");
                if !yes && !text.eq_ignore_ascii_case("n") { return; }
                let Some(Popup::Ask { then, .. }) = self.popup.take() else { return };
                match then {
                    _ if !yes => {}
                    Then::Paste(t) => self.paste_now(&t),
                    Then::Save(path, t) => self.write_session(&path, &t),
                    Then::Type(all) => {
                        for (id, b) in all { if let Some((i, k)) = self.find_pane(id) { self.tabs[i].panes[k].write(b); } }
                        self.after_typing();
                    }
                    Then::Reply(id, t) => if let Some((i, k)) = self.find_pane(id) { self.tabs[i].panes[k].write(t.into_bytes()); },
                }
            }
            Some(Popup::Hints { marks, typed, what }) => {
                let t = format!("{typed}{}", text.to_lowercase());
                if !marks.iter().any(|m| m.keys.starts_with(&t)) { return; }
                *typed = t;
                let Some(m) = marks.iter().position(|m| m.keys == *typed) else { return };
                let (text, what) = (marks.swap_remove(m).text, *what);
                self.popup = None;
                match what { Hint::Open => self.open(&text), Hint::Copy => self.set_clipboard(text, false), Hint::Insert => self.paste_text(text) }
            }
            Some(Popup::Panes { typed }) => {
                let t = format!("{typed}{}", text.to_lowercase());
                let keys = letters(self.tabs[self.active].panes.len(), &self.cfg.panes.letters);
                if !keys.iter().any(|k| k.starts_with(&t)) { return; }
                *typed = t.clone();
                if let Some(i) = keys.iter().position(|k| *k == t) { self.popup = None; self.focus_pane(i); }
            }
            None => {}
        }
    }

    // ---- Keyboard -----------------------------------------------------------------------------

    pub(super) fn remapped(&self, mut m: ModifiersState) -> ModifiersState {
        let old = m;
        for (from, _) in &self.cfg.remap { if old.contains(*from) { m -= *from; } }
        for (from, to) in &self.cfg.remap { if old.contains(*from) { m |= *to; } }
        m
    }

    /// The ways a key can be written in the config.
    fn presses(&self, ev: &KeyEvent) -> Vec<Press> {
        let one = |k: &Key| match k {
            Key::Character(s) => { let mut c = s.chars().flat_map(char::to_lowercase); c.next().filter(|_| c.next().is_none()) }
            _ => None,
        };
        if let Key::Named(n) = ev.logical_key { return vec![(self.mods, BindKey::Named(n))]; }
        // "ctrl+shift+=" matches the physical key; "ctrl++" matches the symbol it produces.
        let base = one(&ev.key_without_modifiers()).map(|c| (self.mods, BindKey::Char(c)));
        let symbol = one(&ev.logical_key).filter(|c| !c.is_alphanumeric()).map(|c| (self.mods - ModifiersState::SHIFT, BindKey::Char(c)));
        base.into_iter().chain(symbol).collect()
    }

    /// The action of a key. The second value tells that the key was used up without one.
    fn binding(&mut self, ev: &KeyEvent) -> (Option<Action>, bool) {
        if input::is_modifier(&ev.logical_key) { return (None, false); }
        let keys = self.presses(ev);
        if !self.cfg.sequences.is_empty() {
            let (n, before) = (self.typed.len(), !self.typed.is_empty());
            let next = self.cfg.sequences.iter().find_map(|(s, a)| (s.len() > n && s[..n] == self.typed[..] && keys.contains(&s[n])).then(|| (s[n].clone(), (s.len() == n + 1).then(|| a.clone()))));
            if let Some((k, done)) = next {
                if done.is_some() { self.typed.clear(); self.typed_until = None; return (done, true); }
                self.typed.push(k);
                self.typed_until = (self.cfg.sequence_timeout > 0.0).then(|| Instant::now() + Duration::from_secs_f32(self.cfg.sequence_timeout));
                return (None, true);
            }
            if before { self.typed.clear(); self.typed_until = None; return (None, true); }
        }
        if let Some(m) = self.mode.clone() {
            let a = self.cfg.modes.get(&m).and_then(|m| keys.iter().find_map(|k| m.get(k).cloned()));
            if a.is_none() && ev.logical_key == Key::Named(NamedKey::Escape) { return (Some(Action::EndMode), true); }
            return (a, true);
        }
        let a = keys.iter().find_map(|k| self.cfg.keys.get(k).cloned());
        // With a single pane there is nothing to move to, but the program may know the key.
        let alone = self.tab().panes.len() == 1;
        (a.filter(|a| *a != Action::Pass && !(alone && matches!(a, Action::Focus(_)))), false)
    }

    pub(super) fn key(&mut self, ev: KeyEvent, el: &ActiveEventLoop) {
        let pressed = ev.state == ElementState::Pressed;
        let swallowed = self.swallowed.iter().position(|k| *k == ev.physical_key);
        if !pressed && let Some(i) = swallowed { self.swallowed.swap_remove(i); return; }
        if pressed && !input::is_modifier(&ev.logical_key) {
            self.last_key = Instant::now();
            if self.cfg.mouse.hide_typing && !self.pointer_hidden { self.show_pointer(false); }
        }
        // Questions are answered, not skipped with a shortcut.
        let asked = matches!(self.popup, Some(Popup::Ask { .. }));
        let (action, used) = if pressed && !asked { self.binding(&ev) } else { (None, false) };
        if pressed && swallowed.is_none() && (action.is_some() || used || self.popup.is_some()) { self.swallowed.push(ev.physical_key); }
        if let Some(a) = action { return self.act(a, el); }
        if used { return; }
        if self.popup.is_some() { if pressed { self.popup_key(&ev, el); } return; }
        if self.pane().dead { if pressed && !input::is_modifier(&ev.logical_key) { self.swallowed.push(ev.physical_key); self.close_pane(self.active, self.tab().active, el); } return; }
        if self.pane().term.lock().mode().contains(TermMode::VI) {
            if pressed && !input::is_modifier(&ev.logical_key) { self.swallowed.push(ev.physical_key); self.copy_key(&ev); }
            return;
        }
        let why = if pressed && self.cfg.confirm_danger && ev.logical_key == Key::Named(NamedKey::Enter) { self.targets().iter().find_map(|p| typed_line(&p.term.lock()).and_then(|l| guard::danger(&l, &self.cfg.confirm_words))) } else { None };
        // Each program may have asked for keys in another form.
        let mut typed = false;
        let mut held = vec![];
        for p in self.targets() {
            let mode = *p.term.lock().mode();
            let b = if mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) {
                let base = ev.key_without_modifiers();
                let k = input::KeyPress { key: &ev.logical_key, base: &base, text: ev.text.as_deref(), location: ev.location, physical: ev.physical_key,
                    event: if !pressed { 3 } else if ev.repeat { 2 } else { 1 } };
                input::kitty_key(&k, self.mods, mode)
            } else if pressed { input::key(&ev.logical_key, ev.text_with_all_modifiers(), self.mods, mode) } else { None };
            let Some(b) = b else { continue };
            // Releases and lone modifiers must not disturb the selection or scroll position.
            if pressed && !input::is_modifier(&ev.logical_key) { typed = true; }
            if why.is_some() { held.push((p.id, b)); } else { p.write(b); }
        }
        if let Some(why) = why {
            self.swallowed.push(ev.physical_key);
            self.popup = Some(Popup::Ask { text: format!("{why}. Run it anyway?"), then: Then::Type(held) });
            self.dirty = true;
            return;
        }
        if typed { self.after_typing(); }
    }

    /// A key while the cursor moves over the text to copy some of it.
    fn copy_key(&mut self, ev: &KeyEvent) {
        use alacritty_terminal::vi_mode::ViMotion as M;
        let ctrl = self.mods.control_key();
        let page = self.pane().geo.rows as i32;
        self.dirty = true;
        let named = match &ev.logical_key { Key::Named(n) => Some(*n), _ => None };
        let c = match &ev.logical_key { Key::Character(s) => s.chars().next().unwrap_or(' '), _ => ' ' };
        let mut term = self.pane().term.lock();
        let motion = match (named, c) {
            (Some(NamedKey::ArrowLeft), _) | (_, 'h') => M::Left, (Some(NamedKey::ArrowRight), _) | (_, 'l') => M::Right,
            (Some(NamedKey::ArrowUp), _) | (_, 'k') => M::Up, (Some(NamedKey::ArrowDown), _) | (_, 'j') => M::Down,
            (Some(NamedKey::Home), _) | (_, '0') => M::First, (Some(NamedKey::End), _) | (_, '$') => M::Last, (_, '^') => M::FirstOccupied,
            (_, 'w') => M::SemanticRight, (_, 'b') if !ctrl => M::SemanticLeft, (_, 'e') => M::SemanticRightEnd, (_, 'W') => M::WordRight, (_, 'B') => M::WordLeft, (_, 'E') => M::WordRightEnd,
            (_, 'H') => M::High, (_, 'M') => M::Middle, (_, 'L') => M::Low, (_, '%') => M::Bracket, (_, '{') => M::ParagraphUp, (_, '}') => M::ParagraphDown,
            _ => {
                let by = match (named, c) {
                    (Some(NamedKey::PageUp), _) | (_, 'b') => -page, (Some(NamedKey::PageDown), _) => page, (_, 'f') if ctrl => page,
                    (_, 'u') if ctrl => -page / 2, (_, 'd') if ctrl => page / 2, (_, 'g') => i32::MIN / 2, (_, 'G') => i32::MAX / 2, _ => 0,
                };
                if by != 0 {
                    let at = term.vi_mode_cursor.point;
                    let line = (at.line.0 + by).clamp(term.topmost_line().0, term.bottommost_line().0);
                    term.vi_goto_point(Point::new(Line(line), at.column));
                    return;
                }
                let kind = match c { 'v' if ctrl => Some(SelectionType::Block), 'v' => Some(SelectionType::Simple), 'V' => Some(SelectionType::Lines), _ => None };
                if let Some(kind) = kind {
                    let mut s = Selection::new(kind, term.vi_mode_cursor.point, Side::Left);
                    s.include_all();
                    // The same key again ends the selection.
                    term.selection = if term.selection.as_ref().is_some_and(|o| o.ty == kind) { None } else { Some(s) };
                    return;
                }
                let copy = c == 'y' || named == Some(NamedKey::Enter);
                if copy || c == 'q' || named == Some(NamedKey::Escape) {
                    drop(term);
                    if copy && let Some(t) = self.selected() { self.set_clipboard(t, false); }
                    let mut term = self.pane().term.lock();
                    (term.selection, _) = (None, term.toggle_vi_mode());
                    term.scroll_display(Scroll::Bottom);
                } else if c == '/' { drop(term); self.open_popup(Popup::Search { query: String::new(), found: true, pattern: false, place: String::new() }); }
                return;
            }
        };
        term.vi_motion(motion);
    }

    pub(super) fn type_bytes(&mut self, bytes: Vec<u8>) {
        for p in self.targets() { p.write(bytes.clone()); }
        self.after_typing();
    }

    fn after_typing(&mut self) {
        let mut term = self.pane().term.lock();
        let (scrolled, selected) = (self.cfg.scroll_on_key && term.grid().display_offset() != 0, self.cfg.typing_clears && term.selection.take().is_some());
        if scrolled { term.scroll_display(Scroll::Bottom); }
        drop(term);
        if scrolled || selected || !self.blink_on { self.dirty = true; }
        self.blink_on = true;
        self.blink_at = None;
    }
}
