//! Text taken out of a terminal: with its colors, and the output of single commands.
use crate::pty::{COMMAND, PROMPT};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use std::fmt::Write;

const STYLES: [(Flags, &str); 6] = [(Flags::BOLD, ";1"), (Flags::DIM, ";2"), (Flags::ITALIC, ";3"), (Flags::ALL_UNDERLINES, ";4"), (Flags::INVERSE, ";7"), (Flags::STRIKEOUT, ";9")];

fn style(c: &Cell) -> String {
    let mut s = "\x1b[0".to_string();
    for (f, code) in STYLES { if c.flags.intersects(f) { s += code; } }
    for (color, base) in [(c.fg, 30), (c.bg, 40)] {
        let _ = match color {
            Color::Named(n) if (n as usize) < 8 => write!(s, ";{}", base + n as usize),
            Color::Named(n) if (n as usize) < 16 => write!(s, ";{}", base + 52 + n as usize),
            Color::Named(n) if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&(n as usize)) => write!(s, ";{}", base + n as usize - NamedColor::DimBlack as usize),
            Color::Named(_) => Ok(()),
            Color::Indexed(i) => write!(s, ";{};5;{i}", base + 8),
            Color::Spec(c) => write!(s, ";{};2;{};{};{}", base + 8, c.r, c.g, c.b),
        };
    }
    s + "m"
}

/// The text from `a` to `b` with escape codes for its colors.
pub fn colored<T: EventListener>(term: &Term<T>, a: Point, b: Point) -> String {
    let (mut out, mut now) = (String::new(), "\x1b[0m".to_string());
    for line in a.line.0..=b.line.0 {
        let row = &term.grid()[Line(line)];
        let from = if line == a.line.0 { a.column.0 } else { 0 };
        let mut to = if line == b.line.0 { b.column.0 + 1 } else { term.columns() };
        let wrapped = row[term.last_column()].flags.contains(Flags::WRAPLINE);
        let blank = |c: &Cell| c.c == ' ' && style(c) == "\x1b[0m";
        if !wrapped { while to > from && blank(&row[Column(to - 1)]) { to -= 1; } }
        for c in (from..to).map(|i| &row[Column(i)]).filter(|c| !c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)) {
            let s = style(c);
            if s != now { out += &s; now = s; }
            out.push(c.c);
            out.extend(c.zerowidth().into_iter().flatten());
        }
        if line != b.line.0 && !wrapped { out.push('\n'); }
    }
    if now != "\x1b[0m" { out += "\x1b[0m"; }
    out
}

fn mark(c: &Cell, id: &str) -> bool { c.hyperlink().is_some_and(|h| h.uri().is_empty() && h.id() == id) }

/// Lines where a shell's prompt starts, oldest first. Needs a shell that marks its prompts.
pub fn prompts<T: EventListener>(term: &Term<T>) -> Vec<i32> {
    let mut before = false;
    (term.topmost_line().0..=term.bottommost_line().0).filter(|l| {
        let here = mark(&term.grid()[Line(*l)][Column(0)], PROMPT);
        let first = here && !before;
        // A prompt can have several lines. The one with a typed command is its last.
        before = here && !(0..term.columns()).any(|c| mark(&term.grid()[Line(*l)][Column(c)], COMMAND));
        first
    }).collect()
}

/// First and last line of what each command printed, oldest first.
pub fn outputs<T: EventListener>(term: &Term<T>) -> Vec<(i32, i32)> {
    let starts = prompts(term);
    let used = |l: i32| (0..term.columns()).any(|c| !term.grid()[Line(l)][Column(c)].c.is_whitespace());
    let typed = |l: i32| (0..term.columns()).any(|c| { let c = &term.grid()[Line(l)][Column(c)]; mark(c, PROMPT) || mark(c, COMMAND) });
    starts.iter().enumerate().filter_map(|(i, s)| {
        let end = starts.get(i + 1).map_or(term.bottommost_line().0, |n| n - 1);
        let from = (*s..=end).find(|l| !typed(*l))?;
        let to = (from..=end).rev().find(|l| used(*l))?;
        Some((from, to))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::cell::Hyperlink;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::{Handler, Processor};

    #[test]
    fn finds_outputs_and_keeps_colors() {
        let mut t = Term::new(Config::default(), &TermSize::new(20, 4), VoidListener);
        let mut p: Processor = Processor::new();
        for (cmd, out) in [("ls", "a\r\n\x1b[1;31mred\x1b[0m b\r\n"), ("true", ""), ("seq", "1\r\n2\r\n3\r\n")] {
            t.set_hyperlink(Some(Hyperlink::new(Some(PROMPT), String::new())).map(Into::into));
            p.advance(&mut t, b"$ ");
            t.set_hyperlink(Some(Hyperlink::new(Some(COMMAND), String::new())).map(Into::into));
            p.advance(&mut t, cmd.as_bytes());
            t.set_hyperlink(None);
            p.advance(&mut t, format!("\r\n{out}").as_bytes());
        }
        assert_eq!(prompts(&t).len(), 3);
        let o = outputs(&t);
        assert_eq!(o.len(), 2);
        let text = |(a, b): (i32, i32)| colored(&t, Point::new(Line(a), Column(0)), Point::new(Line(b), t.last_column()));
        assert_eq!(text(o[0]), "a\n\x1b[0;1;31mred\x1b[0m b");
        assert_eq!(text(o[1]), "1\n2\n3");
    }
}
