//! What is drawn over a pane for a moment: search, lists, letters to choose by, and questions.
use crate::config::{self, ACTIONS, Action, Config, Hint};
use crate::render::{Cell, Palette, mix};
use alacritty_terminal::index::Point;
use alacritty_terminal::term::cell::Flags;

pub enum Pick { Do(Action), Tab(u64) }
pub struct Choice { pub label: String, pub note: String, pub pick: Pick }
pub struct Mark { pub from: Point, pub to: Point, pub text: String, pub keys: String }

pub enum Popup {
    Search { query: String, found: bool, pattern: bool, place: String },
    List { title: &'static str, all: Vec<Choice>, query: String, at: usize },
    /// Every mark is chosen by typing its keys.
    Hints { marks: Vec<Mark>, typed: String, what: Hint },
    Panes { typed: String },
    Rename(String),
    Unicode(String),
    /// Runs something once it is answered with yes.
    Ask { text: String, then: Then },
}
pub enum Then { Paste(String), Reply(u64, String), /** Sends keys that were held back to their panes. */ Type(Vec<(u64, Vec<u8>)>), Save(std::path::PathBuf, String) }

/// Short keys for `n` things, all of the same length.
pub fn letters(n: usize, from: &str) -> Vec<String> {
    let c: Vec<char> = from.chars().collect();
    let mut all = vec![String::new()];
    while all.len() < n && all[0].len() < 5 { all = all.iter().flat_map(|a| c.iter().map(move |c| format!("{a}{c}"))).collect(); }
    if all[0].is_empty() { all = c.iter().map(|c| c.to_string()).collect(); }
    all.truncate(n);
    all
}

/// Every action with the keys it is on.
pub fn palette(cfg: &Config) -> Vec<Choice> {
    let mut keys: Vec<(String, &Action)> = cfg.keys.iter().map(|(k, a)| (config::key_name(k), a)).collect();
    keys.extend(cfg.sequences.iter().map(|(k, a)| (k.iter().map(config::key_name).collect::<Vec<_>>().join(" > "), a)));
    keys.sort_by(|a, b| (a.0.len(), &a.0).cmp(&(b.0.len(), &b.0)));
    let note = |a: &Action| keys.iter().filter(|k| k.1 == a).map(|k| k.0.clone()).take(2).collect::<Vec<_>>().join(", ");
    let mut out: Vec<Choice> = ACTIONS.iter().filter(|a| !["none", "palette", "pass", "end_mode"].contains(a)).filter_map(|n| { let a = config::parse_action(n)?; Some(Choice { label: n.replace('_', " "), note: note(&a), pick: Pick::Do(a) }) }).collect();
    for (n, l) in config::LAYOUTS { out.push(Choice { label: format!("layout {n}"), note: String::new(), pick: Pick::Do(Action::SetLayout(l)) }); }
    let mut own: Vec<&String> = cfg.actions.keys().collect();
    own.sort();
    for n in own { let a = cfg.actions[n].clone(); out.push(Choice { label: n.replace('_', " "), note: note(&a), pick: Pick::Do(a) }); }
    out
}

/// Choices that have every word of the query, those that start with it first.
pub fn matching<'a>(all: &'a [Choice], query: &str) -> Vec<&'a Choice> {
    let q = query.to_lowercase();
    let mut v: Vec<&Choice> = all.iter().filter(|c| { let l = c.label.to_lowercase(); q.split_whitespace().all(|w| l.contains(w)) }).collect();
    v.sort_by_key(|c| !c.label.to_lowercase().starts_with(q.trim()));
    v
}

pub fn unicode(code: &str) -> Option<char> { u32::from_str_radix(code.trim_start_matches("U+").trim_start_matches("u+"), 16).ok().and_then(char::from_u32).filter(|c| !c.is_control()) }

/// The screen of one pane, to draw on.
pub struct Sheet<'a> { pub cells: &'a mut [Cell], pub cols: usize, pub rows: usize, pub offset: i32, pub pal: &'a Palette }

impl Sheet<'_> {
    fn put(&mut self, row: usize, col: usize, text: &str, width: usize, fg: u32, bg: u32, bold: bool) {
        let mut it = text.chars();
        for k in 0..width {
            if col + k >= self.cols || row >= self.rows { return; }
            let mut c = self.pal.cell(it.next().unwrap_or(' '), fg, 0xff00_0000 | bg);
            if bold { c.flags |= Flags::BOLD; }
            self.cells[row * self.cols + col + k] = c;
        }
    }
    /// A line of text over the bottom row.
    pub fn line(&mut self, text: &str, color: u32) { self.put(self.rows - 1, 0, text, self.cols, self.pal.theme.bg, color, false); }

    /// A name in the middle of a pane, to choose it by.
    pub fn big(&mut self, name: &str) {
        let w = name.chars().count() + 4;
        let (row, col) = (self.rows / 2, self.cols.saturating_sub(w) / 2);
        for k in 0..3 { self.put((row + k).saturating_sub(1), col, &if k == 1 { format!("  {}", name.to_uppercase()) } else { String::new() }, w, self.pal.theme.bg, self.pal.theme.accent, true); }
    }

    pub fn popup(&mut self, p: &Popup) {
        let th = &self.pal.theme;
        let (accent, red) = (th.accent, th.ansi[1]);
        match p {
            Popup::Search { query, found, pattern, place } => self.line(&format!(" find{}: {query}▏ {place} {}", if *pattern { " pattern" } else { "" }, if *found { "  Enter: older  Shift+Enter: newer  Tab: text or pattern  Esc: close" } else { "  no match  Tab: text or pattern" }), if *found { accent } else { red }),
            Popup::Rename(t) => self.line(&format!(" name of this tab: {t}▏   Enter: keep, empty for its own  Esc: cancel"), accent),
            Popup::Unicode(t) => self.line(&format!(" character: U+{t}▏  {}   Enter: type it  Esc: cancel", unicode(t).map_or(String::new(), String::from)), accent),
            Popup::Ask { text, .. } => self.line(&format!(" {text}  y/n"), th.ansi[3]),
            Popup::Panes { .. } => {}
            Popup::Hints { marks, typed, .. } => {
                let (fg, bg) = (th.bg, th.accent);
                for m in marks.iter().filter(|m| m.keys.starts_with(typed.as_str())) {
                    let Some(row) = usize::try_from(m.from.line.0 + self.offset).ok().filter(|r| *r < self.rows) else { continue };
                    let (mut at, end) = (row * self.cols + m.from.column.0, (m.to.line.0 + self.offset).max(0) as usize * self.cols + m.to.column.0);
                    while at <= end && at < self.cells.len() { self.cells[at].flags |= Flags::UNDERLINE; self.cells[at].line_color = bg; at += 1; }
                    let rest = &m.keys[typed.len()..];
                    self.put(row, m.from.column.0, rest, rest.chars().count(), fg, bg, true);
                }
            }
            Popup::List { title, all, query, at } => {
                let (bg, fg, muted, lit) = (mix(th.bg, th.fg, 26), th.fg, mix(th.bg, th.fg, 140), mix(th.bg, th.accent, 90));
                let w = self.cols.saturating_sub(4).clamp(self.cols.min(10), 64);
                let (col, list) = ((self.cols - w) / 2, matching(all, query));
                let h = list.len().min(self.rows.saturating_sub(4)).min(14);
                let top = self.rows.saturating_sub(h + 2) / 4;
                self.put(top, col, &format!(" {title}: {query}▏"), w, accent, bg, true);
                let first = at.saturating_sub(h.saturating_sub(1));
                for (k, c) in list.iter().enumerate().skip(first).take(h) {
                    let b = if k == *at { lit } else { bg };
                    self.put(top + 1 + k - first, col, &format!("  {}", c.label), w, fg, b, false);
                    let n = c.note.chars().count();
                    if n + c.label.chars().count() + 5 < w { self.put(top + 1 + k - first, col + w - n - 1, &c.note, n, muted, b, false); }
                }
                if list.is_empty() { self.put(top + 1, col, "  nothing", w, muted, bg, false); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_for_choices_are_unique_and_complete() {
        for n in [0, 1, 4, 5, 20, 300] {
            let l = letters(n, "abcd");
            assert_eq!(l.len(), n);
            for (i, a) in l.iter().enumerate() { assert!(!a.is_empty() && l[..i].iter().all(|b| b != a && b.len() == a.len())); }
        }
        let c = Config::load(std::path::Path::new("/nonexistent"), &[]).unwrap_or_else(|e| panic!("{}", e.0)).0;
        let p = palette(&c);
        assert!(matching(&p, "new ta")[0].label == "new tab" && matching(&p, "new ta")[0].note.contains("ctrl+shift+t"));
        assert_eq!((unicode("1f600"), unicode("7"), unicode("zz"), unicode("d800")), (Some('😀'), None, None, None));
    }
}
