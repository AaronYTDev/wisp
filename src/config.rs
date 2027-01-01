//! Configuration. Every value is read leniently: a bad entry produces a warning
//! and falls back to its default, so a typo can never lock you out.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use toml::{Table, Value};
use winit::keyboard::{ModifiersState, NamedKey};

pub const DEFAULT_CONFIG: &str = include_str!("../assets/default.toml");

macro_rules! themes { ($($n:literal),* $(,)?) => {
    &[$(($n, include_str!(concat!("../themes/", $n, ".toml")))),*]
} }
const BUILTIN: &[(&str, &str)] = themes![
    "wisp", "catppuccin-mocha", "catppuccin-latte", "gruvbox-dark", "nord",
    "dracula", "tokyo-night", "solarized-dark", "rose-pine",
];
/// Follows the colors of the Serpantinum desktop shell, which makes them from the wallpaper with Matugen.
pub const SERPANTINUM: &str = "serpantinum";
pub const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub selection: u32,
    pub accent: u32,
    pub ansi: [u32; 16],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorStyle { Block, Beam, Underline }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabBar { Auto, Always, Never }

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None, Copy, Paste, PasteSelection, NewTab, CloseTab, NextTab, PrevTab, Tab(usize),
    MoveTabLeft, MoveTabRight, NewWindow, ZoomIn, ZoomOut, ZoomReset, ScrollUp, ScrollDown,
    PageUp, PageDown, ScrollTop, ScrollBottom, Clear, Search, Fullscreen, NextTheme,
    EditConfig, ReloadConfig, Send(String), Run(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BindKey { Char(char), Named(NamedKey) }

#[derive(Clone, Debug)]
pub struct Config {
    pub theme_name: String,
    pub theme: Theme,
    pub shell: Option<Vec<String>>,
    pub font_family: String,
    pub font_size: f32,
    pub line_height: f32,
    pub bold_is_bright: bool,
    pub columns: usize,
    pub rows: usize,
    pub padding: usize,
    pub opacity: f32,
    pub decorations: bool,
    pub tab_bar: TabBar,
    pub max_fps: u32,
    pub cursor: CursorStyle,
    pub blink: bool,
    pub history: usize,
    pub wheel_lines: f32,
    pub copy_on_select: bool,
    pub bell: bool,
    pub confirm_close: bool,
    pub images: bool,
    /// Megabytes of image data kept per screen.
    pub image_memory: usize,
    pub tab_buttons: bool,
    pub env: HashMap<String, String>,
    pub keys: HashMap<(ModifiersState, BindKey), Action>,
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("wisp/config.toml")
}

/// Where whish is: wisp's own shell, which is a separate program.
pub fn find_whish() -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Started from a menu, wisp may not have ~/.local/bin in its PATH.
    let near = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from));
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin"));
    std::env::split_paths(&path).chain(near).chain(home).map(|d| d.join("whish")).find(|p| is_program(p)).and_then(|p| p.into_os_string().into_string().ok())
}
pub fn is_program(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn themes_dir(config: &Path) -> PathBuf {
    config.parent().unwrap_or(Path::new(".")).join("themes")
}

pub fn theme_names(config: &Path) -> Vec<String> {
    let mut v: Vec<String> = BUILTIN.iter().map(|t| t.0.to_string()).collect();
    if serpantinum_palette().is_file() { v.push(SERPANTINUM.into()); }
    let mut own: Vec<String> = std::fs::read_dir(themes_dir(config)).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".toml").map(String::from))
        .filter(|n| !v.contains(n)).collect();
    own.sort();
    v.extend(own);
    v
}

pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    let n = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(n),
        3 => Some(((n >> 8) & 15) * 0x110000 + ((n >> 4) & 15) * 0x1100 + (n & 15) * 0x11),
        _ => None,
    }
}

/// Lookup helper that records a warning for wrong types, bad values and unknown keys.
struct Section<'a> { name: &'a str, table: Table, warn: &'a mut Vec<String> }

impl Section<'_> {
    fn bad(&mut self, key: &str, want: &str) {
        let dot = if self.name.is_empty() { "" } else { "." };
        self.warn.push(format!("{}{dot}{key}: expected {want}", self.name));
    }
    fn get<T>(&mut self, key: &str, want: &str, out: &mut T, f: impl Fn(&Value) -> Option<T>) {
        if let Some(v) = self.table.remove(key) {
            match f(&v) { Some(x) => *out = x, None => self.bad(key, want) }
        }
    }
    fn num(&mut self, key: &str, lo: f64, hi: f64, out: &mut f32) {
        self.get(key, &format!("a number from {lo} to {hi}"), out, |v| {
            let n = v.as_float().or(v.as_integer().map(|i| i as f64))?;
            (lo..=hi).contains(&n).then_some(n as f32)
        });
    }
    fn int(&mut self, key: &str, lo: i64, hi: i64, out: &mut usize) {
        self.get(key, &format!("a whole number from {lo} to {hi}"), out,
            |v| v.as_integer().filter(|n| (lo..=hi).contains(n)).map(|n| n as usize));
    }
    fn bool(&mut self, key: &str, out: &mut bool) { self.get(key, "true or false", out, Value::as_bool); }
    fn choice<T: Copy>(&mut self, key: &str, opts: &[(&str, T)], out: &mut T) {
        let want = opts.iter().map(|o| format!("{:?}", o.0)).collect::<Vec<_>>().join(" or ");
        self.get(key, &want, out, |v| opts.iter().find(|o| Some(o.0) == v.as_str()).map(|o| o.1));
    }
    fn color(&mut self, key: &str, out: &mut u32) {
        self.get(key, "a color like \"#ff8800\"", out, |v| parse_color(v.as_str()?));
    }
    fn finish(self) {
        for k in self.table.keys() {
            let dot = if self.name.is_empty() { "" } else { "." };
            self.warn.push(format!("unknown setting {}{dot}{k}", self.name));
        }
    }
}

fn section<'a>(root: &mut Table, name: &'a str, warn: &'a mut Vec<String>) -> Section<'a> {
    let table = match root.remove(name) {
        Some(Value::Table(t)) => t,
        Some(_) => { warn.push(format!("{name} must be a [{name}] section")); Table::new() }
        None => Table::new(),
    };
    Section { name, table, warn }
}

fn read_colors(s: &mut Section, t: &mut Theme) {
    s.color("foreground", &mut t.fg);
    s.color("background", &mut t.bg);
    s.color("cursor", &mut t.cursor);
    s.color("selection", &mut t.selection);
    s.color("accent", &mut t.accent);
    s.get("palette", "a list of 16 colors", &mut t.ansi, |v| {
        let c: Option<Vec<u32>> = v.as_array()?.iter().map(|c| parse_color(c.as_str()?)).collect();
        c?.try_into().ok()
    });
    for (i, n) in NAMES.iter().enumerate() {
        s.color(n, &mut t.ansi[i]);
        s.color(&format!("bright_{n}"), &mut t.ansi[i + 8]);
    }
}

/// Where Serpantinum keeps its current colors. It replaces this file whenever they change, both for
/// colors made from the wallpaper and for its fixed presets.
pub fn serpantinum_palette() -> PathBuf {
    let dir = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    dir("QS_STATE_DIR").unwrap_or_else(|| {
        dir("XDG_STATE_HOME").unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")).join(SERPANTINUM)
    }).join("matugen/palette.json")
}

/// Uses the Material colors the way Serpantinum's own themes for other terminals do.
fn read_serpantinum(text: &str) -> Result<Theme, String> {
    let json: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let find = |name: &str| {
        let c = &json["colors"][name]["default"];
        parse_color(c["color"].as_str().or(c["hex"].as_str())?)
    };
    let get = |name: &str| find(name).ok_or(format!("color {name} is missing"));
    // Matugen itself has no terminal colors; Serpantinum then uses these instead.
    let term = |name: &str, other: &str| find(name).map_or_else(|| get(other), Ok);
    let (fg, bg, surface) = (get("on_surface")?, get("surface_container")?, get("surface_variant")?);
    let mut selection = get("secondary_container")?;
    // Serpantinum changes the color of selected text too. Wisp keeps it, so it must stay readable.
    if contrast(fg, selection) < 3.0 { selection = surface; }
    let primary = get("primary")?;
    Ok(Theme {
        fg, bg, selection, cursor: primary, accent: primary,
        ansi: [
            surface, get("error")?, term("term_green", "primary")?, term("term_yellow", "tertiary")?,
            term("term_blue", "secondary")?, term("term_magenta", "primary_container")?, term("term_cyan", "secondary_container")?, get("on_surface_variant")?,
            get("outline")?, get("error_container")?, term("term_bright_green", "primary_fixed")?, term("term_bright_yellow", "tertiary_fixed")?,
            term("term_bright_blue", "secondary_fixed")?, term("term_bright_magenta", "inverse_primary")?, term("term_bright_cyan", "tertiary_container")?, fg,
        ],
    })
}

/// Contrast ratio as defined by WCAG, from 1 to 21.
fn contrast(a: u32, b: u32) -> f32 {
    let lum = |c: u32| {
        let f = |shift: u32| { let v = (c >> shift & 255) as f32 / 255.0; if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
        0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0) + 0.05
    };
    let (a, b) = (lum(a), lum(b));
    a.max(b) / a.min(b)
}

pub fn load_theme(name: &str, config: &Path, warn: &mut Vec<String>) -> Theme {
    let mut theme = Theme { fg: 0xd7dae0, bg: 0x14161b, cursor: 0x8ab4f8, selection: 0x2f3a4f, accent: 0x8ab4f8, ansi: [0; 16] };
    let mut apply = |text: &str, warn: &mut Vec<String>| match text.parse::<Table>() {
        Ok(table) => {
            let label = format!("theme {name}");
            let mut s = Section { name: &label, table, warn };
            read_colors(&mut s, &mut theme);
            s.finish();
        }
        Err(e) => warn.push(format!("theme {name}: {}", e.message())),
    };
    apply(BUILTIN[0].1, warn);
    let plain = !name.contains('/');
    match std::fs::read_to_string(themes_dir(config).join(format!("{name}.toml"))) {
        Ok(text) if plain => apply(&text, warn),
        _ if name == SERPANTINUM => {
            let path = serpantinum_palette();
            match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| read_serpantinum(&t)) {
                Ok(t) => theme = t,
                Err(e) => warn.push(format!("theme {name}: {}: {e}", path.display())),
            }
        }
        _ => match BUILTIN.iter().find(|t| t.0 == name) {
            Some(t) => apply(t.1, warn),
            None => warn.push(format!("theme {name:?} not found")),
        },
    }
    theme
}

/// Every action without an argument, for menus.
pub const ACTIONS: &[&str] = &[
    "none", "copy", "paste", "paste_selection", "new_tab", "close_tab", "next_tab", "prev_tab", "move_tab_left", "move_tab_right",
    "new_window", "zoom_in", "zoom_out", "zoom_reset", "scroll_up", "scroll_down", "page_up", "page_down", "scroll_top",
    "scroll_bottom", "clear", "search", "fullscreen", "next_theme", "edit_config", "reload_config",
];

pub fn parse_action(s: &str) -> Option<Action> {
    use Action::*;
    if let Some(t) = s.strip_prefix("send:") { return Some(Send(t.into())); }
    if let Some(t) = s.strip_prefix("run:") { return Some(Run(t.into())); }
    if let Some(t) = s.strip_prefix("tab:") { return t.parse().ok().filter(|n| *n > 0).map(Tab); }
    Some(match s {
        "none" => None, "copy" => Copy, "paste" => Paste, "paste_selection" => PasteSelection,
        "new_tab" => NewTab, "close_tab" => CloseTab, "next_tab" => NextTab, "prev_tab" => PrevTab,
        "move_tab_left" => MoveTabLeft, "move_tab_right" => MoveTabRight, "new_window" => NewWindow,
        "zoom_in" => ZoomIn, "zoom_out" => ZoomOut, "zoom_reset" => ZoomReset,
        "scroll_up" => ScrollUp, "scroll_down" => ScrollDown, "page_up" => PageUp, "page_down" => PageDown,
        "scroll_top" => ScrollTop, "scroll_bottom" => ScrollBottom, "clear" => Clear, "search" => Search,
        "fullscreen" => Fullscreen, "next_theme" => NextTheme, "edit_config" => EditConfig,
        "reload_config" => ReloadConfig,
        _ => return Option::None,
    })
}

pub fn parse_key(s: &str) -> Option<(ModifiersState, BindKey)> {
    let mut mods = ModifiersState::empty();
    let mut rest = s;
    // Splitting only on known modifier prefixes keeps "ctrl++" working.
    while let Some((m, tail)) = rest.split_once('+').filter(|(m, t)| !m.is_empty() && !t.is_empty()) {
        mods |= match m.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ModifiersState::CONTROL,
            "shift" => ModifiersState::SHIFT,
            "alt" => ModifiersState::ALT,
            "super" | "win" | "cmd" => ModifiersState::SUPER,
            _ => return None,
        };
        rest = tail;
    }
    let key = rest.trim().to_lowercase();
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) { return Some((mods, BindKey::Char(c))); }
    use NamedKey::*;
    let named = match key.as_str() {
        "plus" => return Some((mods, BindKey::Char('+'))),
        "minus" => return Some((mods, BindKey::Char('-'))),
        "equal" => return Some((mods, BindKey::Char('='))),
        "comma" => return Some((mods, BindKey::Char(','))),
        "enter" | "return" => Enter, "tab" => Tab, "space" => Space, "escape" | "esc" => Escape,
        "backspace" => Backspace, "delete" => Delete, "insert" => Insert, "home" => Home, "end" => End,
        "pageup" => PageUp, "pagedown" => PageDown, "up" => ArrowUp, "down" => ArrowDown,
        "left" => ArrowLeft, "right" => ArrowRight,
        "f1" => F1, "f2" => F2, "f3" => F3, "f4" => F4, "f5" => F5, "f6" => F6,
        "f7" => F7, "f8" => F8, "f9" => F9, "f10" => F10, "f11" => F11, "f12" => F12,
        _ => return None,
    };
    Some((mods, BindKey::Named(named)))
}

pub const DEFAULT_KEYS: &[(&str, &str)] = &[
    ("ctrl+shift+c", "copy"), ("ctrl+shift+v", "paste"), ("shift+insert", "paste_selection"),
    ("ctrl+shift+t", "new_tab"), ("ctrl+shift+w", "close_tab"), ("ctrl+shift+n", "new_window"),
    ("ctrl+tab", "next_tab"), ("ctrl+shift+tab", "prev_tab"),
    ("ctrl+pagedown", "next_tab"), ("ctrl+pageup", "prev_tab"),
    ("ctrl+shift+pageup", "move_tab_left"), ("ctrl+shift+pagedown", "move_tab_right"),
    ("alt+1", "tab:1"), ("alt+2", "tab:2"), ("alt+3", "tab:3"), ("alt+4", "tab:4"), ("alt+5", "tab:5"),
    ("alt+6", "tab:6"), ("alt+7", "tab:7"), ("alt+8", "tab:8"), ("alt+9", "tab:9"),
    ("ctrl+=", "zoom_in"), ("ctrl++", "zoom_in"), ("ctrl+-", "zoom_out"), ("ctrl+0", "zoom_reset"),
    ("ctrl+shift+up", "scroll_up"), ("ctrl+shift+down", "scroll_down"),
    ("shift+pageup", "page_up"), ("shift+pagedown", "page_down"),
    ("shift+home", "scroll_top"), ("shift+end", "scroll_bottom"),
    ("ctrl+shift+k", "clear"), ("ctrl+shift+f", "search"), ("f11", "fullscreen"),
    ("ctrl+shift+y", "next_theme"), ("ctrl+,", "edit_config"), ("ctrl+shift+r", "reload_config"),
];

fn merge(into: &mut Table, from: Table) {
    for (k, v) in from {
        match (into.get_mut(&k), v) {
            (Some(Value::Table(a)), Value::Table(b)) => merge(a, b),
            (_, v) => { into.insert(k, v); }
        }
    }
}

impl Config {
    /// The command for new tabs. `None` stands for the login shell.
    pub fn shell_command(&self) -> Option<Vec<String>> {
        match self.shell.as_deref() {
            None => find_whish().map(|w| vec![w]),
            Some([one]) if one == "login" => None,
            Some([first, rest @ ..]) if first == "whish" => find_whish().map(|w| [vec![w], rest.to_vec()].concat()),
            Some(all) => Some(all.to_vec()),
        }
    }

    /// Loads the file, then applies `-o key=value` overrides on top.
    /// `Err` means the file isn't valid TOML at all, so a running wisp can keep its old settings.
    pub fn load(path: &Path, overrides: &[String]) -> Result<(Config, Vec<String>), (String, Config)> {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let (mut root, error) = match text.parse::<Table>() {
            Ok(t) => (t, None),
            Err(e) => {
                let line = e.span().map_or(1, |s| text[..s.start.min(text.len())].matches('\n').count() + 1);
                (Table::new(), Some(format!("config line {line}: {}", e.message().replace('\n', " "))))
            }
        };
        let mut warn = vec![];
        for o in overrides {
            // Bare words are accepted as strings: -o theme=nord
            let quoted = o.split_once('=').map(|(k, v)| format!("{k}={v:?}")).unwrap_or_default();
            match o.parse::<Table>().or_else(|_| quoted.parse()) {
                Ok(t) => merge(&mut root, t),
                Err(_) => warn.push(format!("bad override {o:?}, use section.key=value")),
            }
        }
        let cfg = Self::from_table(root, path, &mut warn);
        match error { Some(e) => Err((e, cfg)), None => Ok((cfg, warn)) }
    }

    fn from_table(mut root: Table, path: &Path, warn: &mut Vec<String>) -> Config {
        let mut c = Config {
            theme_name: "wisp".into(), theme: load_theme("wisp", Path::new(""), &mut vec![]), shell: None,
            font_family: "monospace".into(), font_size: 11.0, line_height: 1.0, bold_is_bright: false,
            columns: 100, rows: 30, padding: 8, opacity: 1.0, decorations: true, tab_bar: TabBar::Auto, max_fps: 120,
            cursor: CursorStyle::Block, blink: false, history: 10000, wheel_lines: 3.0,
            copy_on_select: false, bell: true, confirm_close: true, images: true, image_memory: 320, tab_buttons: true, env: HashMap::new(), keys: HashMap::new(),
        };

        let mut s = section(&mut root, "font", warn);
        s.get("family", "a font name", &mut c.font_family, |v| v.as_str().map(String::from));
        s.num("size", 4.0, 128.0, &mut c.font_size);
        s.num("line_height", 0.5, 3.0, &mut c.line_height);
        s.bool("bold_is_bright", &mut c.bold_is_bright);
        s.finish();

        let mut s = section(&mut root, "window", warn);
        s.int("columns", 10, 1000, &mut c.columns);
        s.int("rows", 3, 500, &mut c.rows);
        s.int("padding", 0, 200, &mut c.padding);
        s.num("opacity", 0.0, 1.0, &mut c.opacity);
        s.bool("decorations", &mut c.decorations);
        s.choice("tab_bar", &[("auto", TabBar::Auto), ("always", TabBar::Always), ("never", TabBar::Never)], &mut c.tab_bar);
        s.bool("tab_buttons", &mut c.tab_buttons);
        let mut fps = c.max_fps as usize;
        s.int("max_fps", 10, 1000, &mut fps);
        c.max_fps = fps as u32;
        s.finish();

        let mut s = section(&mut root, "cursor", warn);
        s.choice("style", &[("block", CursorStyle::Block), ("beam", CursorStyle::Beam), ("underline", CursorStyle::Underline)], &mut c.cursor);
        s.bool("blink", &mut c.blink);
        s.finish();

        let mut s = section(&mut root, "scroll", warn);
        s.int("history", 0, 1_000_000, &mut c.history);
        s.num("wheel_lines", 0.1, 100.0, &mut c.wheel_lines);
        s.finish();

        let mut s = section(&mut root, "behavior", warn);
        s.bool("copy_on_select", &mut c.copy_on_select);
        s.choice("bell", &[("urgent", true), ("none", false)], &mut c.bell);
        s.bool("confirm_close", &mut c.confirm_close);
        s.finish();

        let mut s = section(&mut root, "images", warn);
        s.bool("enabled", &mut c.images);
        s.int("memory", 16, 8192, &mut c.image_memory);
        s.finish();

        let s = section(&mut root, "env", warn);
        for (k, v) in s.table {
            c.env.insert(k, v.as_str().map_or_else(|| v.to_string(), String::from));
        }

        for (k, a) in DEFAULT_KEYS {
            c.keys.insert(parse_key(k).unwrap(), parse_action(a).unwrap());
        }
        let s = section(&mut root, "keys", warn);
        for (k, v) in s.table {
            match (parse_key(&k), v.as_str().and_then(parse_action)) {
                (Some(k), Some(a)) => { c.keys.insert(k, a); }
                (None, _) => s.warn.push(format!("keys: can't understand key {k:?}")),
                _ => s.warn.push(format!("keys: unknown action {v} for {k:?}")),
            }
        }

        let colors = root.remove("colors");
        let mut s = Section { name: "", table: root, warn };
        s.get("theme", "a theme name", &mut c.theme_name, |v| v.as_str().map(String::from));
        s.get("shell", "a program like \"fish\", or a command like [\"fish\", \"-l\"]", &mut c.shell, |v| match v {
            Value::String(p) => (!p.trim().is_empty()).then(|| Some(vec![p.clone()])),
            _ => v.as_array()?.iter().map(|a| a.as_str().map(String::from)).collect::<Option<Vec<_>>>()
                .filter(|v| !v.is_empty()).map(Some),
        });
        s.finish();
        c.theme = load_theme(&c.theme_name, path, warn);
        let mut root = Table::new();
        root.extend(colors.map(|v| ("colors".to_string(), v)));
        let mut s = section(&mut root, "colors", warn);
        read_colors(&mut s, &mut c.theme);
        s.finish();
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> (Config, Vec<String>) {
        let mut w = vec![];
        let c = Config::from_table(s.parse().unwrap(), Path::new("/nonexistent/config.toml"), &mut w);
        (c, w)
    }

    #[test]
    fn shipped_config_and_themes_are_clean() {
        assert_eq!(parse(DEFAULT_CONFIG).1, Vec::<String>::new());
        for (name, _) in BUILTIN {
            let (_, w) = parse(&format!("theme = {name:?}"));
            assert!(w.is_empty(), "{name}: {w:?}");
        }
    }

    #[test]
    fn default_config_file_matches_builtin_defaults() {
        let (a, b) = (parse(DEFAULT_CONFIG).0, parse("").0);
        assert_eq!(format!("{:?}", (a.theme, a.font_size, a.columns, a.rows, a.padding, a.max_fps, a.history, a.bell, a.confirm_close, a.images, a.image_memory, a.tab_buttons)),
                   format!("{:?}", (b.theme, b.font_size, b.columns, b.rows, b.padding, b.max_fps, b.history, b.bell, b.confirm_close, b.images, b.image_memory, b.tab_buttons)));
    }

    #[test]
    fn bad_values_warn_and_keep_defaults() {
        let (c, w) = parse("theme='nope'\n[font]\nsize='big'\nfoo=1\n[colors]\nred='zzz'\n[keys]\n'hyper+x'='copy'\n'ctrl+x'='fly'");
        assert_eq!(c.font_size, 11.0);
        assert_eq!(w.len(), 6, "{w:?}");
    }

    #[test]
    fn shells() {
        assert_eq!(parse("shell='login'").0.shell_command(), None);
        assert_eq!(parse("shell=['fish','-l']").0.shell_command().unwrap(), ["fish", "-l"]);
        assert_eq!(parse("").0.shell_command(), parse("shell='whish'").0.shell_command());
        assert_eq!(parse("shell=[]").1.len() + parse("shell=''").1.len(), 2);
    }

    #[test]
    fn keys() {
        assert_eq!(parse_key("ctrl++"), Some((ModifiersState::CONTROL, BindKey::Char('+'))));
        assert_eq!(parse_key("Ctrl+Shift+F5"), Some((ModifiersState::CONTROL | ModifiersState::SHIFT, BindKey::Named(NamedKey::F5))));
        let (c, _) = parse("[keys]\n'ctrl+shift+c'='none'\n'alt+g'='send:git\\n'");
        assert_eq!(c.keys[&parse_key("ctrl+shift+c").unwrap()], Action::None);
        assert_eq!(c.keys[&parse_key("alt+g").unwrap()], Action::Send("git\\n".into()));
    }

    #[test]
    fn serpantinum_colors() {
        let entry = |(n, c): &(&str, &str)| format!("\"{n}\":{{\"dark\":{{\"color\":\"#000000\"}},\"default\":{{\"color\":\"{c}\"}}}}");
        let json = |c: &[(&str, &str)]| format!("{{\"colors\":{{{}}},\"mode\":\"dark\"}}", c.iter().map(entry).collect::<Vec<_>>().join(","));
        let mut c = vec![
            ("on_surface", "#e0e0f0"), ("surface_container", "#1e1e28"), ("surface_variant", "#45464f"), ("secondary_container", "#3e4565"),
            ("primary", "#000001"), ("error", "#000002"), ("tertiary", "#000003"), ("secondary", "#000004"), ("primary_container", "#000005"),
            ("on_surface_variant", "#000007"), ("outline", "#000008"), ("error_container", "#000009"), ("primary_fixed", "#00000a"),
            ("tertiary_fixed", "#00000b"), ("secondary_fixed", "#00000c"), ("inverse_primary", "#00000d"), ("tertiary_container", "#00000e"),
        ];
        // Straight from Matugen.
        let t = read_serpantinum(&json(&c)).unwrap();
        assert_eq!((t.fg, t.bg, t.cursor, t.accent, t.selection), (0xe0e0f0, 0x1e1e28, 1, 1, 0x3e4565));
        assert_eq!(t.ansi, [0x45464f, 2, 1, 3, 4, 5, 0x3e4565, 7, 8, 9, 10, 11, 12, 13, 14, 0xe0e0f0]);
        // From a preset, which has terminal colors and may have a selection as bright as the text.
        c[3].1 = "#f9e2af";
        c.extend([("term_green", "#00ff00"), ("term_bright_cyan", "#00ffff")]);
        let t = read_serpantinum(&json(&c)).unwrap();
        assert_eq!((t.ansi[2], t.ansi[14], t.selection), (0x00ff00, 0x00ffff, 0x45464f));
        // Older files say "hex".
        assert_eq!(read_serpantinum(&json(&c).replace("\"color\"", "\"hex\"")).unwrap(), t);
        c.remove(0);
        assert_eq!(read_serpantinum(&json(&c)).unwrap_err(), "color on_surface is missing");
        for bad in ["", "{", "[]", "{\"colors\":3}"] { assert!(read_serpantinum(bad).is_err()); }
    }

    #[test]
    fn colors_override_theme() {
        let (c, _) = parse("theme='nord'\n[colors]\nbackground='#123'\nbright_red='#010203'");
        assert_eq!((c.theme.bg, c.theme.ansi[9], c.theme.fg), (0x112233, 0x010203, 0xd8dee9));
    }
}
