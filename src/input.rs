//! Turns key presses and mouse actions into the byte sequences programs expect.
use alacritty_terminal::term::TermMode;
use winit::keyboard::{Key, KeyCode, KeyLocation, ModifiersState, NamedKey, PhysicalKey};

pub fn key(key: &Key, text: Option<&str>, mods: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    let (shift, alt, ctrl) = (mods.shift_key(), mods.alt_key(), mods.control_key());
    let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let esc = |s: &str| Some(if alt { format!("\x1b{s}") } else { s.into() }.into_bytes());
    let letter = |c: char, app: bool| Some(match (m, app) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{m}{c}"),
    }.into_bytes());
    let tilde = |n: u8| Some(if m == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{m}~") }.into_bytes());
    let app = mode.contains(TermMode::APP_CURSOR);
    if let Key::Named(n) = key {
        use NamedKey::*;
        match n {
            Enter => return esc("\r"),
            Tab if shift => return esc("\x1b[Z"),
            Tab => return esc("\t"),
            Escape => return esc("\x1b"),
            Backspace => return esc(if ctrl { "\x08" } else { "\x7f" }),
            Space if ctrl => return esc("\0"),
            ArrowUp => return letter('A', app), ArrowDown => return letter('B', app),
            ArrowRight => return letter('C', app), ArrowLeft => return letter('D', app),
            Home => return letter('H', app), End => return letter('F', app),
            Insert => return tilde(2), Delete => return tilde(3),
            PageUp => return tilde(5), PageDown => return tilde(6),
            F1 => return letter('P', true), F2 => return letter('Q', true),
            F3 => return letter('R', true), F4 => return letter('S', true),
            F5 => return tilde(15), F6 => return tilde(17), F7 => return tilde(18), F8 => return tilde(19),
            F9 => return tilde(20), F10 => return tilde(21), F11 => return tilde(23), F12 => return tilde(24),
            _ => {}
        }
    }
    if mods.super_key() { return None; }
    esc(text.filter(|t| !t.is_empty())?)
}

/// A key event for programs that turned on Kitty's keyboard protocol.
pub struct KeyPress<'a> {
    pub key: &'a Key,
    /// The key without any modifiers applied.
    pub base: &'a Key,
    pub text: Option<&'a str>,
    pub location: KeyLocation,
    pub physical: PhysicalKey,
    /// 1 press, 2 repeat, 3 release
    pub event: u8,
}

pub fn is_modifier(key: &Key) -> bool {
    use NamedKey::*;
    matches!(key, Key::Named(Shift | Control | Alt | AltGraph | Super | Meta | Hyper | CapsLock | NumLock | ScrollLock))
}

/// The character a key has on a US keyboard, for shortcuts on other layouts.
fn us_layout(k: PhysicalKey) -> Option<char> {
    use KeyCode::*;
    let PhysicalKey::Code(code) = k else { return None };
    const KEYS: [(KeyCode, char); 47] = [
        (KeyA, 'a'), (KeyB, 'b'), (KeyC, 'c'), (KeyD, 'd'), (KeyE, 'e'), (KeyF, 'f'), (KeyG, 'g'), (KeyH, 'h'), (KeyI, 'i'),
        (KeyJ, 'j'), (KeyK, 'k'), (KeyL, 'l'), (KeyM, 'm'), (KeyN, 'n'), (KeyO, 'o'), (KeyP, 'p'), (KeyQ, 'q'), (KeyR, 'r'),
        (KeyS, 's'), (KeyT, 't'), (KeyU, 'u'), (KeyV, 'v'), (KeyW, 'w'), (KeyX, 'x'), (KeyY, 'y'), (KeyZ, 'z'),
        (Digit0, '0'), (Digit1, '1'), (Digit2, '2'), (Digit3, '3'), (Digit4, '4'), (Digit5, '5'), (Digit6, '6'), (Digit7, '7'),
        (Digit8, '8'), (Digit9, '9'), (Minus, '-'), (Equal, '='), (BracketLeft, '['), (BracketRight, ']'), (Backslash, '\\'),
        (Semicolon, ';'), (Quote, '\''), (Backquote, '`'), (Comma, ','), (Period, '.'), (Slash, '/'),
    ];
    KEYS.iter().find(|e| e.0 == code).map(|e| e.1)
}

/// Encodes a key per https://sw.kovidgoyal.net/kitty/keyboard-protocol/
pub fn kitty_key(k: &KeyPress, mods: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    use NamedKey::*;
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let disambiguate = all || mode.contains(TermMode::DISAMBIGUATE_ESC_CODES);
    let events = mode.contains(TermMode::REPORT_EVENT_TYPES);
    let release = k.event == 3;
    if release && !events { return None; }
    if is_modifier(k.key) && !all { return None; }
    let plain = mods.is_empty();
    let simple = match k.key { Key::Named(Enter) => Some("\r"), Key::Named(Tab) => Some("\t"), Key::Named(Backspace) => Some("\x7f"), _ => None };
    if let Some(s) = simple && !all {
        if release { return None; }
        if plain { return Some(s.into()); }
    }
    if !disambiguate && !release {
        // Only event types were asked for: keys with text and Escape stay as they always were.
        let text = simple.is_some() || matches!(k.key, Key::Named(Escape | Space) | Key::Character(_));
        if text { return key(k.key, k.text, mods, mode); }
    }
    let typed = k.text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
    let typed = typed.filter(|_| (mods - ModifiersState::SHIFT).is_empty());
    if !all && !release && let Some(t) = typed { return Some(t.into()); }

    let mut m = mods.shift_key() as u8 + 2 * mods.alt_key() as u8 + 4 * mods.control_key() as u8 + 8 * mods.super_key() as u8;
    // A modifier key's own event counts it as held on press, and as let go on release.
    let bit = match k.key { Key::Named(Shift) => 1, Key::Named(Alt) => 2, Key::Named(Control) => 4, Key::Named(Super | Meta) => 8, _ => 0 };
    if release { m &= !bit } else { m |= bit }

    let right = k.location == KeyLocation::Right;
    let side = |left: u32| if right { left + 6 } else { left };
    let (mut code, mut end, mut alternates) = (0, 'u', String::new());
    if k.location == KeyLocation::Numpad {
        code = match k.key {
            Key::Character(c) => match c.chars().next()? {
                d @ '0'..='9' => 57399 + d as u32 - '0' as u32,
                '.' | ',' => 57409, '/' => 57410, '*' => 57411, '-' => 57412, '+' => 57413, '=' => 57415, _ => 0,
            },
            Key::Named(n) => match n {
                Enter => 57414, ArrowLeft => 57417, ArrowRight => 57418, ArrowUp => 57419, ArrowDown => 57420, PageUp => 57421,
                PageDown => 57422, Home => 57423, End => 57424, Insert => 57425, Delete => 57426, Clear => 57427, _ => 0,
            },
            _ => 0,
        };
    }
    if code == 0 {
        (code, end) = match k.key {
            Key::Named(n) => match n {
                Escape => (27, 'u'), Enter => (13, 'u'), Tab => (9, 'u'), Backspace => (127, 'u'), Space => (32, 'u'),
                Insert => (2, '~'), Delete => (3, '~'), PageUp => (5, '~'), PageDown => (6, '~'),
                ArrowUp => (1, 'A'), ArrowDown => (1, 'B'), ArrowRight => (1, 'C'), ArrowLeft => (1, 'D'), Home => (1, 'H'), End => (1, 'F'),
                F1 => (1, 'P'), F2 => (1, 'Q'), F3 => (13, '~'), F4 => (1, 'S'), F5 => (15, '~'), F6 => (17, '~'), F7 => (18, '~'),
                F8 => (19, '~'), F9 => (20, '~'), F10 => (21, '~'), F11 => (23, '~'), F12 => (24, '~'),
                F13 => (57376, 'u'), F14 => (57377, 'u'), F15 => (57378, 'u'), F16 => (57379, 'u'), F17 => (57380, 'u'), F18 => (57381, 'u'),
                F19 => (57382, 'u'), F20 => (57383, 'u'), F21 => (57384, 'u'), F22 => (57385, 'u'), F23 => (57386, 'u'), F24 => (57387, 'u'),
                CapsLock => (57358, 'u'), ScrollLock => (57359, 'u'), NumLock => (57360, 'u'), PrintScreen => (57361, 'u'),
                Pause => (57362, 'u'), ContextMenu => (57363, 'u'), Shift => (side(57441), 'u'), Control => (side(57442), 'u'),
                Alt => (side(57443), 'u'), Super | Meta => (side(57444), 'u'), AltGraph => (57453, 'u'),
                _ => return None,
            },
            _ => {
                let one = |k: &Key| match k { Key::Character(s) => { let mut c = s.chars(); c.next().filter(|_| c.next().is_none()) } _ => None };
                let base = one(k.base).or(one(k.key))?;
                let base = base.to_lowercase().next().unwrap_or(base);
                if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
                    let shifted = one(k.key).filter(|c| mods.shift_key() && *c != base).map(|c| (c as u32).to_string()).unwrap_or_default();
                    match us_layout(k.physical).filter(|c| *c != base) {
                        Some(us) => alternates = format!(":{shifted}:{}", us as u32),
                        None if !shifted.is_empty() => alternates = format!(":{shifted}"),
                        None => {}
                    }
                }
                (base as u32, 'u')
            }
        };
    }
    let mut mid = String::new();
    if m != 0 || (events && k.event != 1) { mid = format!(";{}", m + 1); }
    if events && k.event != 1 { mid += &format!(":{}", k.event); }
    if all && !release && end == 'u' && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT) && let Some(t) = typed {
        let codes: Vec<String> = t.chars().map(|c| (c as u32).to_string()).collect();
        mid += &format!("{};{}", if mid.is_empty() { ";" } else { "" }, codes.join(":"));
    }
    // "CSI A" is short for "CSI 1 A".
    let number = if code == 1 && mid.is_empty() { String::new() } else { code.to_string() };
    Some(format!("\x1b[{number}{alternates}{mid}{end}").into_bytes())
}

/// Pasted text must not be able to end bracketed paste early or press keys on its own.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    let clean: String = text.chars().filter(|c| !c.is_control() || matches!(c, '\r' | '\t')).collect();
    if mode.contains(TermMode::BRACKETED_PASTE) { format!("\x1b[200~{clean}\x1b[201~") } else { clean }.into_bytes()
}

/// `button`: 0-2 buttons, 3 none, 64/65 wheel. `motion` adds 32.
pub fn mouse(button: u8, motion: bool, pressed: bool, col: usize, row: usize, mods: ModifiersState, mode: TermMode) -> Vec<u8> {
    let extra = 4 * mods.shift_key() as u8 + 8 * mods.alt_key() as u8 + 16 * mods.control_key() as u8 + 32 * motion as u8;
    if mode.contains(TermMode::SGR_MOUSE) {
        return format!("\x1b[<{};{};{}{}", button + extra, col + 1, row + 1, if pressed { 'M' } else { 'm' }).into_bytes();
    }
    if col > 222 || row > 222 { return vec![]; }
    let b = if pressed { button } else { 3 } + extra;
    vec![0x1b, b'[', b'M', 32 + b, 33 + col as u8, 33 + row as u8]
}

/// Finds a web link covering character `at`, as inclusive character indexes.
pub fn find_url(text: &[char], at: usize, starts: &[String], not: &str) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || c.is_control() || "<>\"'`{}|\\^│".contains(c) || not.contains(c);
    if at >= text.len() || stop(text[at]) { return None; }
    let from = (0..at).rev().take_while(|&i| !stop(text[i])).last().unwrap_or(at);
    let mut to = (at..text.len()).take_while(|&i| !stop(text[i])).last()?;
    let start = (from..=at).rev().find(|&i| {
        starts.iter().any(|p| p.chars().enumerate().all(|(k, c)| text.get(i + k) == Some(&c)))
    })?;
    // Trailing punctuation and unmatched closing brackets belong to the sentence, not the link.
    loop {
        let count = |c| text[start..=to].iter().filter(|x| **x == c).count();
        let cut = match text[to] {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if !cut || to <= start { break; }
        to -= 1;
    }
    (at <= to).then_some((start, to))
}

#[cfg(test)]
mod tests {
    use super::*;
    const NONE: ModifiersState = ModifiersState::empty();

    #[test]
    fn keys() {
        let up = Key::Named(NamedKey::ArrowUp);
        let k = |k: &Key, t, m, mode| String::from_utf8(key(k, t, m, mode).unwrap()).unwrap();
        assert_eq!(k(&up, None, NONE, TermMode::NONE), "\x1b[A");
        assert_eq!(k(&up, None, NONE, TermMode::APP_CURSOR), "\x1bOA");
        assert_eq!(k(&up, None, ModifiersState::CONTROL, TermMode::APP_CURSOR), "\x1b[1;5A");
        assert_eq!(k(&Key::Character("c".into()), Some("\x03"), ModifiersState::CONTROL, TermMode::NONE), "\x03");
        assert_eq!(k(&Key::Character("b".into()), Some("b"), ModifiersState::ALT, TermMode::NONE), "\x1bb");
        assert_eq!(k(&Key::Named(NamedKey::F5), None, NONE, TermMode::NONE), "\x1b[15~");
    }

    #[test]
    fn kitty_keyboard() {
        let go = |key: Key, base: &str, text: Option<&str>, event, m, mode| {
            let base = if base.is_empty() { key.clone() } else { Key::Character(base.into()) };
            let k = KeyPress { key: &key, base: &base, text, location: KeyLocation::Standard, physical: PhysicalKey::Code(KeyCode::KeyA), event };
            kitty_key(&k, m, mode).map(|b| String::from_utf8(b).unwrap())
        };
        let ch = |s: &str| Key::Character(s.into());
        let (d, ev) = (TermMode::DISAMBIGUATE_ESC_CODES, TermMode::REPORT_EVENT_TYPES);
        let all = d | ev | TermMode::REPORT_ALTERNATE_KEYS | TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_ASSOCIATED_TEXT;
        let (shift, ctrl) = (ModifiersState::SHIFT, ModifiersState::CONTROL);
        let is = |got: Option<String>, want: &str| assert_eq!(got.as_deref(), Some(want));
        is(go(ch("a"), "a", Some("a"), 1, NONE, d), "a");
        is(go(ch("A"), "a", Some("A"), 1, shift, d), "A");
        is(go(ch("a"), "a", Some("\x01"), 1, ctrl, d), "\x1b[97;5u");
        is(go(ch("A"), "a", Some("\x01"), 1, ctrl | shift, d), "\x1b[97;6u");
        is(go(Key::Named(NamedKey::Escape), "", None, 1, NONE, d), "\x1b[27u");
        is(go(Key::Named(NamedKey::Enter), "", Some("\r"), 1, NONE, d), "\r");
        is(go(Key::Named(NamedKey::Enter), "", Some("\r"), 1, shift, d), "\x1b[13;2u");
        is(go(Key::Named(NamedKey::ArrowUp), "", None, 1, NONE, d | TermMode::APP_CURSOR), "\x1b[A");
        is(go(Key::Named(NamedKey::ArrowUp), "", None, 3, NONE, d | ev), "\x1b[1;1:3A");
        is(go(ch("a"), "a", None, 3, NONE, d | ev), "\x1b[97;1:3u");
        assert_eq!(go(ch("a"), "a", None, 3, NONE, d), None);
        assert_eq!(go(Key::Named(NamedKey::Enter), "", None, 3, NONE, d | ev), None);
        is(go(ch("a"), "a", Some("a"), 1, NONE, all), "\x1b[97;;97u");
        is(go(ch("a"), "a", Some("a"), 1, ctrl, all), "\x1b[97;5u");
        is(go(ch("A"), "a", Some("A"), 1, shift, all), "\x1b[97:65;2;65u");
        is(go(ch("ф"), "ф", Some("ф"), 1, NONE, all), "\x1b[1092::97;;1092u");
        is(go(Key::Named(NamedKey::Shift), "", None, 1, NONE, all), "\x1b[57441;2u");
        assert_eq!(go(Key::Named(NamedKey::Shift), "", None, 1, NONE, d | ev), None);
    }

    #[test]
    fn paste_cannot_escape_brackets() {
        let out = paste("a\n\x1b[201~rm", TermMode::BRACKETED_PASTE);
        assert_eq!(out, b"\x1b[200~a\r[201~rm\x1b[201~");
    }

    #[test]
    fn mouse_encodings() {
        assert_eq!(mouse(0, false, true, 4, 9, NONE, TermMode::SGR_MOUSE), b"\x1b[<0;5;10M");
        assert_eq!(mouse(0, false, false, 0, 0, NONE, TermMode::NONE), b"\x1b[M#!!");
    }

    #[test]
    fn urls() {
        let f = |s: &str, at| { let t: Vec<char> = s.chars().collect(); find_url(&t, at, &["https://", "http://"].map(String::from), "").map(|(a, b)| t[a..=b].iter().collect::<String>()) };
        assert_eq!(f("see (https://a.io/x_(y)).", 10).as_deref(), Some("https://a.io/x_(y)"));
        assert_eq!(f("go http://b.c, ok", 5).as_deref(), Some("http://b.c"));
        assert_eq!(f("nothing here", 3), None);
    }
}
