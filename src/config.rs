//! Configuration. Every value is read leniently: a bad entry produces a warning
//! and falls back to its default, so a typo can never lock you out.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use toml::{Table, Value};
use winit::keyboard::{ModifiersState, NamedKey};

pub const DEFAULT_CONFIG: &str = include_str!("../assets/default.toml");

macro_rules! themes { ($($n:literal),* $(,)?) => {
    &[$(($n, include_str!(concat!("../themes/", $n, ".toml")))),*]
} }
const BUILTIN: &[(&str, &str)] = themes![
    "wisp", "catppuccin-mocha", "catppuccin-latte", "gruvbox-dark", "nord",
    "dracula", "tokyo-night", "solarized-dark", "rose-pine",
    "catppuccin-macchiato", "catppuccin-frappe", "gruvbox-light", "solarized-light", "everforest-dark", "kanagawa", "one-dark",
    "monokai", "github-dark", "github-light", "ayu-dark", "tokyo-night-storm", "rose-pine-moon", "rose-pine-dawn",
];
/// Follows the colors of the Serpantinum desktop shell, which makes them from the wallpaper with Matugen.
pub const SERPANTINUM: &str = "serpantinum";
pub const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

/// Whether the desktop is light or dark, or 0 while that is not known.
pub static DESKTOP: AtomicU8 = AtomicU8::new(0);
pub const LIGHT: u8 = 1;
pub const DARK: u8 = 2;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Theme {
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub selection: u32,
    pub accent: u32,
    pub ansi: [u32; 16],
    /// Colors that follow from those above unless they are set.
    pub more: Extra,
}

macro_rules! extra { ($($name:ident),*) => {
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Extra { $(pub $name: Option<u32>,)* /** Colors 16 to 255. */ pub indexed: Vec<(u8, u32)>, /** Make those 240 from the theme. */ pub generate: bool }
    /// Names of the colors that are optional.
    pub const EXTRA: &[&str] = &[$(stringify!($name)),*];
    impl Extra { pub fn by_name(&self, n: &str) -> Option<u32> { match n { $(stringify!($name) => self.$name,)* _ => None } } }
    fn read_extra(s: &mut Section, e: &mut Extra) { $(s.get(stringify!($name), "a color like \"#ff8800\"", &mut e.$name, |v| parse_color(v.as_str()?).map(Some));)* }
} }
extra!(cursor_text, selection_text, url, bell, tab_bar, tab, tab_text, tab_active, tab_active_text, border, border_active, border_bell, scrollbar, scrollbar_track,
    mark1, mark1_text, mark2, mark2_text, mark3, mark3_text);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorStyle { Block, Beam, Underline }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabBar { Auto, Always, Never }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge { Top, Bottom, Left, Right }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabStyle { Flat, Separator, Powerline, Slant, Round, Fade }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align { Left, Center, Right }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AfterClose { Near, Left, Right, Last }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NewPlace { After, Before, First, Last }
/// Shape of the cursor while the window or pane is not focused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unfocused { Hollow, Same, Block, Beam, Underline, None }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum When { Never, Scrolled, Hover, Always }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ligatures { Off, Cursor, On }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Borders { Between, All, None }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit { Cover, Contain, Stretch, Tile, Mirror, Center }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start { Normal, Maximized, Fullscreen, Remember }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Access { Ask, Allow, Deny }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout { Splits, Tall, Fat, Grid, Columns, Rows, Stack }
pub const LAYOUTS: [(&str, Layout); 7] = [("splits", Layout::Splits), ("tall", Layout::Tall), ("fat", Layout::Fat), ("grid", Layout::Grid), ("columns", Layout::Columns), ("rows", Layout::Rows), ("stack", Layout::Stack)];
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir { Left, Right, Up, Down }

/// How glyphs are chosen and drawn. A change makes wisp load its fonts again.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSetup {
    pub family: String, pub bold: String, pub italic: String, pub bold_italic: String, pub line_height: f32, pub cell_width: f32, pub baseline: f32,
    /// Characters that always come from a certain font.
    pub symbols: Vec<(u32, u32, String)>, pub wide_symbols: bool, pub ligatures: Ligatures, pub features: Vec<(String, u16)>,
    pub underline_position: f32, pub underline_thickness: f32, pub strike_position: f32, pub strike_thickness: f32, pub box_thickness: f32,
    pub undercurl: String, pub underline_gaps: bool, pub gamma: f32, pub contrast: f32,
    /// Draw borders and blocks without the font, and make bold and italic for fonts that have none.
    pub draw_boxes: bool, pub fake_styles: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scrollbar { pub show: When, pub click: bool, pub width: usize, pub hover_width: usize, pub gap: usize, pub radius: usize, pub min_length: usize, pub opacity: f32, pub track_opacity: f32 }

#[derive(Clone, Debug, PartialEq)]
pub struct Background { /** Colors from one side to the other. */ pub gradient: Vec<u32>, pub gradient_angle: usize, pub image: String, pub fit: Fit, pub tint: f32, pub logo: String, pub logo_position: String, pub logo_opacity: f32, pub logo_size: f32 }

#[derive(Clone, Debug, PartialEq)]
pub struct Tabs {
    pub edge: Edge, pub style: TabStyle, pub align: Align, pub after_close: AfterClose, pub title: String, pub active_title: String, pub separator: String, pub max_width: usize, pub min_tabs: usize,
    pub side_width: usize, pub active_bold: bool, pub active_italic: bool, pub bold: bool, pub italic: bool, pub bell: String, pub activity: String, pub new_at_end: bool, pub margin: usize,
    /// Pixels above and below the text.
    pub padding: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Panes {
    pub layouts: Vec<Layout>, pub borders: Borders, pub border_width: usize, pub gap: usize, pub dim: f32, pub place: NewPlace, pub main_size: f32, pub main_count: usize,
    pub mirrored: bool, pub step: f32, pub titles: bool, pub title: String, pub letters: String, pub focus_follows_mouse: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mouse {
    pub hide_after: f32, pub hide_typing: bool, pub links: bool, pub link_style: String, pub link_always: bool, pub open_with: Vec<String>, pub prefixes: Vec<String>, pub not_in_links: String,
    pub word_characters: String, pub click_interval: usize, pub pointer: String, pub pointer_grabbed: String, pub trim: bool, pub drag_start: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bell { pub urgent: bool, pub sound: String, pub flash: f32, pub command: String }

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None, Copy, Paste, PasteSelection, NewTab, CloseTab, NextTab, PrevTab, Tab(usize),
    MoveTabLeft, MoveTabRight, NewWindow, ZoomIn, ZoomOut, ZoomReset, ScrollUp, ScrollDown,
    PageUp, PageDown, ScrollTop, ScrollBottom, Clear, Search, Fullscreen, NextTheme,
    EditConfig, ReloadConfig, Send(String), Run(String),
    // Panes
    Split(Option<Dir>, String), ClosePane, NextPane, PrevPane, LastPane, Focus(Dir), MovePane(Dir), PaneForward, PaneBackward, Resize(Dir), EqualPanes, ZoomPane, NextLayout, SetLayout(Layout), RotateSplit, PaneToTab, SelectPane, Broadcast,
    // Tabs and windows
    NewTabWith(String), ReopenTab, CopyMode, SaveSession(String), LastTab, SelectTab, RenameTab, CloseOtherTabs, CloseOtherPanes, CloseWindow, Maximize, ToggleTitleBar, ToggleTabBar, Session(String),
    // History and the clipboard
    HalfUp, HalfDown, PromptUp, PromptDown, ShowHistory, ShowOutput, CopyOutput, SelectAll, CopyOrInterrupt, CopyColors, ClearHistory, ClearScreen, Reset, CopyTo(String), PasteFrom(String),
    // Mouse
    OpenLink, SelectWord, SelectLine, SelectOutput, ExtendSelection,
    // The rest
    OpacityUp, OpacityDown, Opacity(f32), Hints(Hint, String), Unicode, Palette, Signal(i32), Mark(usize, String), Unmark, Theme(String), Set(String), Mode(String), EndMode, Many(Vec<Action>), Pass,
}
/// What to do with text chosen by its letters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hint { Open, Copy, Insert }

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BindKey { Char(char), Named(NamedKey) }
pub type Press = (ModifiersState, BindKey);

/// Mouse buttons for `[mouse_keys]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button { Left, Middle, Right, Back, Forward, WheelUp, WheelDown }

#[derive(Clone, Debug)]
pub struct Config {
    pub theme_name: String,
    /// Themes used instead while the desktop is light or dark; empty uses `theme`.
    pub theme_light: String,
    pub theme_dark: String,
    pub theme: Theme,
    pub shell: Option<Vec<String>>,
    pub font: FontSetup,
    pub font_size: f32,
    /// Least contrast between text and what is behind it, 1 for any.
    pub min_contrast: f32,
    pub dim: f32,
    pub bold_is_bright: bool,
    pub columns: usize,
    pub rows: usize,
    /// Top, right, bottom and left.
    pub padding: [usize; 4],
    pub blur: bool,
    pub start: Start,
    pub position: Option<(i32, i32)>,
    pub resize_in_steps: bool,
    pub title: String,
    pub class: String,
    /// Background colors of programs that become see-through too.
    pub transparent: Vec<u32>,
    pub back: Background,
    pub tabs: Tabs,
    pub panes: Panes,
    pub scrollbar: Scrollbar,
    pub mouse: Mouse,
    pub ring: Bell,
    pub opacity: f32,
    /// Times the opacity while the window is not focused.
    pub unfocused_opacity: f32,
    /// Background colors of programs are as see-through as the window.
    pub opacity_everywhere: bool,
    /// Room that is left over goes on all sides of the text.
    pub balance_padding: bool,
    /// Show the number of columns and rows while the window changes its size.
    pub show_size: bool,
    /// Where new terminals start: "current", "home" or a folder.
    pub directory: String,
    pub decorations: bool,
    pub tab_bar: TabBar,
    pub max_fps: u32,
    pub cursor: CursorStyle,
    pub blink: bool,
    pub blink_interval: usize,
    /// Seconds without a key after which it stops, 0 for never.
    pub blink_stop: f32,
    pub unfocused: Unfocused,
    pub cursor_thickness: f32,
    pub cursor_opacity: f32,
    /// The cursor swaps the colors of the text under it.
    pub cursor_invert: bool,
    /// Milliseconds the trail of the cursor lasts, 0 for none.
    pub trail: usize,
    pub trail_from: usize,
    pub history: usize,
    pub wheel_lines: f32,
    pub touch_speed: f32,
    /// Shows the history, which it gets as its input.
    pub pager: Vec<String>,
    pub scroll_on_output: bool,
    pub scroll_on_key: bool,
    /// The wheel sends arrow keys to programs such as `less`.
    pub wheel_in_programs: bool,
    pub copy_clears: bool,
    pub typing_clears: bool,
    /// What the Option key of a Mac does: "none", "left", "right" or "both" act as Alt.
    pub option_as_alt: String,
    pub copy_on_select: bool,
    pub confirm_close: bool,
    pub confirm_paste: bool,
    pub confirm_danger: bool,
    pub confirm_words: Vec<String>,
    pub paste_trim: bool,
    pub clipboard_read: Access,
    pub clipboard_write: bool,
    pub notifications: bool,
    /// Seconds a command has to run before its end is announced, 0 for never.
    pub notify_after: usize,
    pub hold: bool,
    pub term: String,
    pub editor: String,
    pub session: String,
    pub remote: bool,
    pub hooks: HashMap<String, String>,
    pub images: bool,
    /// Megabytes of image data kept per screen.
    pub image_memory: usize,
    pub tab_buttons: bool,
    pub env: HashMap<String, String>,
    pub keys: HashMap<Press, Action>,
    /// Actions of the user's own.
    pub actions: HashMap<String, Action>,
    /// Keys pressed one after the other.
    pub sequences: Vec<(Vec<Press>, Action)>,
    pub sequence_timeout: f32,
    pub modes: HashMap<String, HashMap<Press, Action>>,
    pub remap: Vec<(ModifiersState, ModifiersState)>,
    /// Modifiers, number of clicks and button.
    pub mouse_keys: HashMap<(ModifiersState, u8, Button), Action>,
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
    fn text(&mut self, key: &str, out: &mut String) { self.get(key, "text in quotes", out, |v| v.as_str().map(String::from)); }
    /// A command such as `"less -R"` or `["less", "-R"]`.
    fn words(&mut self, key: &str, out: &mut Vec<String>) {
        self.get(key, "a command like [\"less\", \"-R\"]", out, |v| match v { Value::String(s) => Some(s.split_whitespace().map(String::from).collect()), v => strings(v) }.filter(|l: &Vec<String>| !l.is_empty()));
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

fn strings(v: &Value) -> Option<Vec<String>> { v.as_array()?.iter().map(|a| a.as_str().map(String::from)).collect() }

fn read_colors(s: &mut Section, t: &mut Theme) {
    read_extra(s, &mut t.more);
    s.bool("generate_256", &mut t.more.generate);
    for i in 16..=255u8 {
        let key = format!("color{i}");
        if s.table.contains_key(&key) { let mut c = 0; s.color(&key, &mut c); t.more.indexed.push((i, c)); }
    }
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
        more: Extra::default(),
    })
}

/// Contrast ratio as defined by WCAG, from 1 to 21.
pub fn contrast(a: u32, b: u32) -> f32 {
    let lum = |c: u32| {
        let f = |shift: u32| { let v = (c >> shift & 255) as f32 / 255.0; if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
        0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0) + 0.05
    };
    let (a, b) = (lum(a), lum(b));
    a.max(b) / a.min(b)
}

pub fn load_theme(name: &str, config: &Path, warn: &mut Vec<String>) -> Theme {
    let mut theme = Theme { fg: 0xd7dae0, bg: 0x14161b, cursor: 0x8ab4f8, selection: 0x2f3a4f, accent: 0x8ab4f8, ansi: [0; 16], more: Extra::default() };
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
    "none", "copy", "paste", "paste_selection", "new_tab", "close_tab", "reopen_tab", "copy_mode", "save_session", "next_tab", "prev_tab", "move_tab_left", "move_tab_right",
    "new_window", "zoom_in", "zoom_out", "zoom_reset", "scroll_up", "scroll_down", "page_up", "page_down", "scroll_top",
    "scroll_bottom", "clear", "search", "fullscreen", "next_theme", "edit_config", "reload_config",
    "split", "split_left", "split_right", "split_up", "split_down", "close_pane", "next_pane", "prev_pane", "last_pane", "focus_left", "focus_right", "focus_up", "focus_down",
    "move_pane_left", "move_pane_right", "move_pane_up", "move_pane_down", "pane_forward", "pane_backward", "resize_left", "resize_right", "resize_up", "resize_down", "equal_panes",
    "zoom_pane", "next_layout", "rotate_split", "pane_to_tab", "select_pane", "broadcast", "last_tab", "select_tab", "rename_tab", "close_other_tabs", "close_other_panes", "close_window",
    "maximize", "toggle_title_bar", "toggle_tab_bar", "half_page_up", "half_page_down", "prompt_up", "prompt_down", "show_history", "show_output", "copy_output", "select_all",
    "copy_or_interrupt", "copy_colors", "clear_history", "clear_screen", "reset", "open_link", "select_word", "select_line", "select_output", "extend_selection", "opacity_up", "opacity_down",
    "hint_open", "hint_copy", "hint_insert", "hint_path", "hint_word", "hint_line", "hint_hash", "unicode", "palette", "unmark", "end_mode", "pass",
];
pub const PATH_HINT: &str = r"(~|\.{1,2}|[A-Za-z0-9_.-]+)?(/[A-Za-z0-9_.@%+=:-]+)+";
pub const HASH_HINT: &str = r"\b[0-9a-f]{7,64}\b";

/// Names of signals for `signal:`.
fn signal(n: &str) -> Option<i32> {
    Some(match n.trim_start_matches("SIG") { "INT" => libc::SIGINT, "TERM" => libc::SIGTERM, "KILL" => libc::SIGKILL, "HUP" => libc::SIGHUP, "QUIT" => libc::SIGQUIT, "STOP" => libc::SIGSTOP, "CONT" => libc::SIGCONT, "TSTP" => libc::SIGTSTP, "USR1" => libc::SIGUSR1, "USR2" => libc::SIGUSR2, "WINCH" => libc::SIGWINCH, n => return n.parse().ok().filter(|n| (1..=64).contains(n)) })
}

pub fn parse_action(s: &str) -> Option<Action> {
    use Action::*;
    if let Some(t) = s.strip_prefix("send:") { return Some(Send(t.into())); }
    if let Some(t) = s.strip_prefix("run:") { return Some(Run(t.into())); }
    if let Some(t) = s.strip_prefix("tab:") { return t.parse().ok().filter(|n| *n > 0).map(Tab); }
    if let Some((name, t)) = s.split_once(':') {
        let text = t.to_string();
        return Some(match name {
            "split" => Split(Option::None, text), "split_left" => Split(Some(Dir::Left), text), "split_right" => Split(Some(Dir::Right), text), "split_up" => Split(Some(Dir::Up), text), "split_down" => Split(Some(Dir::Down), text),
            "new_tab" => NewTabWith(text), "session" => Session(text), "save_session" => SaveSession(text), "copy_to" => CopyTo(text), "paste_from" => PasteFrom(text), "theme" => Theme(text), "mode" => Mode(text),
            "layout" => SetLayout(LAYOUTS.iter().find(|l| l.0 == t)?.1), "opacity" => Opacity(t.parse().ok().filter(|o| (0.0..=1.0).contains(o))?),
            "hint_open" => Hints(Hint::Open, text), "hint_copy" => Hints(Hint::Copy, text), "hint_insert" => Hints(Hint::Insert, text),
            "signal" => Signal(signal(t)?), "set" if t.contains('=') => Set(text),
            "mark" => { let (n, re) = t.split_once(':')?; Mark(n.parse().ok().filter(|n| (1..=3).contains(n))?, re.into()) }
            _ => return Option::None,
        });
    }
    Some(match s {
        "none" => None, "copy" => Copy, "paste" => Paste, "paste_selection" => PasteSelection,
        "new_tab" => NewTab, "close_tab" => CloseTab, "reopen_tab" => ReopenTab, "copy_mode" => CopyMode, "save_session" => SaveSession(String::new()), "next_tab" => NextTab, "prev_tab" => PrevTab,
        "move_tab_left" => MoveTabLeft, "move_tab_right" => MoveTabRight, "new_window" => NewWindow,
        "zoom_in" => ZoomIn, "zoom_out" => ZoomOut, "zoom_reset" => ZoomReset,
        "scroll_up" => ScrollUp, "scroll_down" => ScrollDown, "page_up" => PageUp, "page_down" => PageDown,
        "scroll_top" => ScrollTop, "scroll_bottom" => ScrollBottom, "clear" => Clear, "search" => Search,
        "fullscreen" => Fullscreen, "next_theme" => NextTheme, "edit_config" => EditConfig,
        "reload_config" => ReloadConfig,
        "split" => Split(Option::None, String::new()), "split_left" => Split(Some(Dir::Left), String::new()), "split_right" => Split(Some(Dir::Right), String::new()),
        "split_up" => Split(Some(Dir::Up), String::new()), "split_down" => Split(Some(Dir::Down), String::new()),
        "close_pane" => ClosePane, "next_pane" => NextPane, "prev_pane" => PrevPane, "last_pane" => LastPane,
        "focus_left" => Focus(Dir::Left), "focus_right" => Focus(Dir::Right), "focus_up" => Focus(Dir::Up), "focus_down" => Focus(Dir::Down),
        "move_pane_left" => MovePane(Dir::Left), "move_pane_right" => MovePane(Dir::Right), "move_pane_up" => MovePane(Dir::Up), "move_pane_down" => MovePane(Dir::Down),
        "pane_forward" => PaneForward, "pane_backward" => PaneBackward,
        "resize_left" => Resize(Dir::Left), "resize_right" => Resize(Dir::Right), "resize_up" => Resize(Dir::Up), "resize_down" => Resize(Dir::Down), "equal_panes" => EqualPanes,
        "zoom_pane" => ZoomPane, "next_layout" => NextLayout, "rotate_split" => RotateSplit, "pane_to_tab" => PaneToTab, "select_pane" => SelectPane, "broadcast" => Broadcast,
        "last_tab" => LastTab, "select_tab" => SelectTab, "rename_tab" => RenameTab, "close_other_tabs" => CloseOtherTabs, "close_other_panes" => CloseOtherPanes, "close_window" => CloseWindow,
        "maximize" => Maximize, "toggle_title_bar" => ToggleTitleBar, "toggle_tab_bar" => ToggleTabBar,
        "half_page_up" => HalfUp, "half_page_down" => HalfDown, "prompt_up" => PromptUp, "prompt_down" => PromptDown, "show_history" => ShowHistory, "show_output" => ShowOutput, "copy_output" => CopyOutput,
        "select_all" => SelectAll, "copy_or_interrupt" => CopyOrInterrupt, "copy_colors" => CopyColors, "clear_history" => ClearHistory, "clear_screen" => ClearScreen, "reset" => Reset,
        "open_link" => OpenLink, "select_word" => SelectWord, "select_line" => SelectLine, "select_output" => SelectOutput, "extend_selection" => ExtendSelection,
        "opacity_up" => OpacityUp, "opacity_down" => OpacityDown,
        "hint_open" => Hints(Hint::Open, String::new()), "hint_copy" => Hints(Hint::Copy, String::new()), "hint_insert" => Hints(Hint::Insert, String::new()),
        "hint_path" => Hints(Hint::Insert, PATH_HINT.into()), "hint_word" => Hints(Hint::Copy, r"\S+".into()), "hint_line" => Hints(Hint::Copy, r"\S.*\S".into()), "hint_hash" => Hints(Hint::Insert, HASH_HINT.into()),
        "unicode" => Unicode, "palette" => Palette, "unmark" => Unmark, "end_mode" => EndMode, "pass" => Pass,
        _ => return Option::None,
    })
}

/// A path as people write it, with `~` for the home folder.
pub fn home(p: &str) -> PathBuf {
    match (p.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with('/')), std::env::var_os("HOME")) { (Some(r), Some(h)) => PathBuf::from(h).join(r.trim_start_matches('/')), _ => p.into() }
}
/// The same for files that may lie beside the config.
pub fn beside(p: &str, config: &Path) -> PathBuf { config.parent().unwrap_or(Path::new("")).join(home(p)) }

/// A key the way it is written in the config.
pub fn key_name((m, k): &Press) -> String {
    let mut s = String::new();
    for (on, n) in [(m.control_key(), "ctrl+"), (m.alt_key(), "alt+"), (m.super_key(), "super+"), (m.shift_key(), "shift+")] { if on { s += n; } }
    s + &match k { BindKey::Char(c) => c.to_string(), BindKey::Named(n) => { let n = format!("{n:?}").to_lowercase(); n.strip_prefix("arrow").map(String::from).unwrap_or(n) } }
}

/// Keys pressed one after the other, as in "ctrl+a>c". `leader` stands for the modifiers in "mod+c".
pub fn parse_keys(s: &str, leader: &str) -> Option<Vec<Press>> {
    let one = |s: &str| match s.trim().strip_prefix("mod+") { Some(r) => parse_key(&format!("{leader}+{r}")), None => parse_key(s.trim()) };
    if let Some(k) = one(s) { return Some(vec![k]); }
    s.split('>').map(one).collect()
}

fn parse_mods(s: &str) -> Option<ModifiersState> { parse_key(&format!("{s}+a")).map(|k| k.0) }

fn parse_button(s: &str) -> Option<(ModifiersState, u8, Button)> {
    let (mods, name) = s.rsplit_once('+').map_or(("", s), |(m, n)| (m, n));
    let clicks = if mods.contains("double") { 2 } else if mods.contains("triple") { 3 } else { 1 };
    let mods = mods.split('+').filter(|m| !["", "double", "triple"].contains(m)).collect::<Vec<_>>().join("+");
    let mods = if mods.is_empty() { ModifiersState::empty() } else { parse_mods(&mods)? };
    Some((mods, clicks, match name { "left" => Button::Left, "middle" => Button::Middle, "right" => Button::Right, "back" => Button::Back, "forward" => Button::Forward, "wheel_up" => Button::WheelUp, "wheel_down" => Button::WheelDown, _ => return None }))
}

/// `"copy"`, or several such as `["copy", "scroll_bottom"]`. Names of the user's own come first.
fn read_action(v: &Value, own: &HashMap<String, Action>) -> Option<Action> {
    match v {
        Value::String(s) => own.get(s).cloned().or_else(|| parse_action(s)),
        Value::Array(a) => a.iter().map(|v| read_action(v, own)).collect::<Option<Vec<_>>>().map(Action::Many),
        _ => None,
    }
}

/// `"U+E0A0-U+E0D4"` or a single character.
fn parse_range(s: &str) -> Option<(u32, u32)> {
    let one = |s: &str| { let mut c = s.chars(); match (c.next(), c.next()) { (Some(x), None) => Some(x as u32), _ => u32::from_str_radix(s.trim().trim_start_matches("U+").trim_start_matches("u+"), 16).ok() } };
    match s.split_once('-').filter(|(a, _)| !a.is_empty()) { Some((a, b)) => Some((one(a)?, one(b)?)).filter(|(a, b)| a <= b), None => one(s).map(|c| (c, c)) }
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
        "f13" => F13, "f14" => F14, "f15" => F15, "f16" => F16, "f17" => F17, "f18" => F18, "f19" => F19, "f20" => F20, "f21" => F21, "f22" => F22, "f23" => F23, "f24" => F24,
        "menu" => ContextMenu, "print" => PrintScreen, "pause" => Pause,
        "volume_up" => AudioVolumeUp, "volume_down" => AudioVolumeDown, "mute" => AudioVolumeMute, "play" => MediaPlayPause, "next" => MediaTrackNext, "previous" => MediaTrackPrevious,
        "f7" => F7, "f8" => F8, "f9" => F9, "f10" => F10, "f11" => F11, "f12" => F12,
        _ => return None,
    };
    Some((mods, BindKey::Named(named)))
}

pub const DEFAULT_KEYS: &[(&str, &str)] = &[
    ("ctrl+shift+c", "copy"), ("ctrl+shift+v", "paste"), ("shift+insert", "paste_selection"),
    ("ctrl+shift+t", "new_tab"), ("ctrl+shift+w", "close_tab"), ("ctrl+shift+o", "reopen_tab"), ("ctrl+shift+space", "copy_mode"), ("ctrl+shift+n", "new_window"),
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
    ("ctrl+shift+enter", "split"), ("ctrl+shift+x", "close_pane"), ("ctrl+shift+]", "next_pane"), ("ctrl+shift+[", "prev_pane"),
    ("alt+shift+left", "focus_left"), ("alt+shift+right", "focus_right"), ("alt+shift+up", "focus_up"), ("alt+shift+down", "focus_down"),
    ("ctrl+shift+l", "next_layout"), ("ctrl+shift+z", "zoom_pane"), ("ctrl+shift+p", "palette"), ("ctrl+shift+e", "hint_open"), ("ctrl+shift+u", "unicode"),
    ("ctrl+shift+h", "show_history"), ("ctrl+shift+g", "show_output"), ("ctrl+shift+,", "prompt_up"), ("ctrl+shift+.", "prompt_down"),
    ("ctrl+shift+y", "next_theme"), ("ctrl+,", "edit_config"), ("ctrl+shift+r", "reload_config"),
    #[cfg(target_os = "macos")] ("super+c", "copy"),
    #[cfg(target_os = "macos")] ("super+v", "paste"),
    #[cfg(target_os = "macos")] ("super+t", "new_tab"),
    #[cfg(target_os = "macos")] ("super+shift+t", "reopen_tab"),
    #[cfg(target_os = "macos")] ("super+shift+]", "next_tab"),
    #[cfg(target_os = "macos")] ("super+shift+[", "prev_tab"),
    #[cfg(target_os = "macos")] ("super+w", "close_pane"),
    #[cfg(target_os = "macos")] ("super+n", "new_window"),
    #[cfg(target_os = "macos")] ("super+k", "clear"),
    #[cfg(target_os = "macos")] ("super+f", "search"),
    #[cfg(target_os = "macos")] ("super+,", "edit_config"),
    #[cfg(target_os = "macos")] ("super+a", "select_all"),
    #[cfg(target_os = "macos")] ("super+=", "zoom_in"),
    #[cfg(target_os = "macos")] ("super++", "zoom_in"),
    #[cfg(target_os = "macos")] ("super+-", "zoom_out"),
    #[cfg(target_os = "macos")] ("super+0", "zoom_reset"),
    #[cfg(target_os = "macos")] ("super+d", "split_right"),
    #[cfg(target_os = "macos")] ("super+shift+d", "split_down"),
    #[cfg(target_os = "macos")] ("super+]", "next_pane"),
    #[cfg(target_os = "macos")] ("super+[", "prev_pane"),
    #[cfg(target_os = "macos")] ("super+enter", "fullscreen"),
    #[cfg(target_os = "macos")] ("super+1", "tab:1"),
    #[cfg(target_os = "macos")] ("super+2", "tab:2"),
    #[cfg(target_os = "macos")] ("super+3", "tab:3"),
    #[cfg(target_os = "macos")] ("super+4", "tab:4"),
    #[cfg(target_os = "macos")] ("super+5", "tab:5"),
    #[cfg(target_os = "macos")] ("super+6", "tab:6"),
    #[cfg(target_os = "macos")] ("super+7", "tab:7"),
    #[cfg(target_os = "macos")] ("super+8", "tab:8"),
    #[cfg(target_os = "macos")] ("super+9", "tab:9"),
];

fn merge(into: &mut Table, from: Table) {
    for (k, v) in from {
        match (into.get_mut(&k), v) {
            (Some(Value::Table(a)), Value::Table(b)) => merge(a, b),
            (_, v) => { into.insert(k, v); }
        }
    }
}

/// Reads the files named by `include`. What the config itself says comes before them, and later files before earlier ones.
fn include(root: &mut Table, config: &Path, warn: &mut Vec<String>) {
    let names = match root.remove("include") {
        None => return,
        Some(v) => v.as_str().map(|s| vec![s.to_string()]).or_else(|| strings(&v)).unwrap_or_else(|| { warn.push("include: expected a list of files".into()); vec![] }),
    };
    let mut all = Table::new();
    for n in names.iter().filter(|n| !n.is_empty()) {
        match std::fs::read_to_string(beside(n, config)).map_err(|e| e.to_string()).and_then(|t| t.parse::<Table>().map_err(|e| e.message().replace('\n', " "))) {
            Ok(mut t) => { if t.remove("include").is_some() { warn.push(format!("include {n}: an included file can't include others")); } merge(&mut all, t); }
            Err(e) => warn.push(format!("include {n}: {e}")),
        }
    }
    if all.is_empty() { return; }
    merge(&mut all, std::mem::take(root));
    *root = all;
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
        include(&mut root, path, &mut warn);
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
            theme_name: "wisp".into(), theme_light: String::new(), theme_dark: String::new(), theme: load_theme("wisp", Path::new(""), &mut vec![]), shell: None,
            font: FontSetup { family: "monospace".into(), bold: String::new(), italic: String::new(), bold_italic: String::new(), line_height: 1.0, cell_width: 1.0, baseline: 0.0,
                symbols: vec![], wide_symbols: false, ligatures: Ligatures::Off, features: vec![], underline_position: 0.0, underline_thickness: 1.0, strike_position: 0.0, strike_thickness: 1.0,
                box_thickness: 1.0, undercurl: "thin".into(), underline_gaps: false, gamma: 1.0, contrast: 0.0, draw_boxes: true, fake_styles: true },
            font_size: 11.0, min_contrast: 1.0, dim: 0.33, bold_is_bright: false,
            blur: false, start: Start::Normal, position: None, resize_in_steps: false, title: "{title}".into(), class: "wisp".into(), transparent: vec![],
            back: Background { gradient: vec![], gradient_angle: 90, image: String::new(), fit: Fit::Cover, tint: 0.0, logo: String::new(), logo_position: "bottom-right".into(), logo_opacity: 0.5, logo_size: 0.0 },
            tabs: Tabs { edge: Edge::Top, style: TabStyle::Flat, align: Align::Left, after_close: AfterClose::Near, title: "{bell}{activity}{progress}{status}{index} {title}".into(), active_title: String::new(), separator: "│".into(),
                max_width: 28, min_tabs: 2, side_width: 20, active_bold: false, active_italic: false, bold: false, italic: false, bell: "!".into(), activity: String::new(), new_at_end: false, margin: 0, padding: 4 },
            panes: Panes { layouts: LAYOUTS.iter().map(|l| l.1).collect(), borders: Borders::Between, border_width: 1, gap: 0, dim: 0.0, place: NewPlace::After, main_size: 0.5, main_count: 1,
                mirrored: false, step: 0.05, titles: false, title: "{index} {title}".into(), letters: "asdfghjklqwertyuiopzxcvbnm1234567890".into(), focus_follows_mouse: false },
            scrollbar: Scrollbar { show: When::Scrolled, click: true, width: 5, hover_width: 9, gap: 1, radius: 3, min_length: 24, opacity: 0.5, track_opacity: 0.0 },
            mouse: Mouse { hide_after: 0.0, hide_typing: false, links: true, link_style: "single".into(), link_always: false, open_with: vec!["xdg-open".into()], prefixes: ["https://", "http://", "mailto:"].map(String::from).to_vec(), not_in_links: String::new(),
                word_characters: String::new(), click_interval: 400, pointer: "text".into(), pointer_grabbed: "text".into(), trim: false, drag_start: 0 },
            ring: Bell { urgent: true, sound: String::new(), flash: 0.0, command: String::new() },
            blink_interval: 530, blink_stop: 0.0, unfocused: Unfocused::Hollow, cursor_thickness: 1.0, cursor_opacity: 1.0, cursor_invert: false, trail: 0, trail_from: 2, touch_speed: 1.0,
            pager: ["less", "-R", "+G"].map(String::from).to_vec(), scroll_on_output: false, scroll_on_key: true, wheel_in_programs: true, copy_clears: false, typing_clears: true, option_as_alt: "none".into(),
            confirm_paste: false, confirm_danger: true, confirm_words: vec![], paste_trim: false, clipboard_read: Access::Deny, clipboard_write: true, notifications: true, notify_after: 0, hold: false, term: "xterm-256color".into(), editor: String::new(),
            session: String::new(), remote: false, hooks: HashMap::new(),
            actions: HashMap::new(), sequences: vec![], sequence_timeout: 0.0, modes: HashMap::new(), remap: vec![], mouse_keys: HashMap::new(),
            columns: 100, rows: 30, padding: [8; 4], opacity: 1.0, unfocused_opacity: 1.0, opacity_everywhere: false, balance_padding: false, show_size: false, directory: "current".into(), decorations: true, tab_bar: TabBar::Auto, max_fps: 120,
            cursor: CursorStyle::Block, blink: false, history: 10000, wheel_lines: 3.0,
            copy_on_select: false, confirm_close: true, images: true, image_memory: 320, tab_buttons: true, env: HashMap::new(), keys: HashMap::new(),
        };

        let mut s = section(&mut root, "font", warn);
        let f = &mut c.font;
        s.text("family", &mut f.family);
        s.text("bold", &mut f.bold);
        s.text("italic", &mut f.italic);
        s.text("bold_italic", &mut f.bold_italic);
        s.num("size", 4.0, 128.0, &mut c.font_size);
        s.num("line_height", 0.5, 3.0, &mut f.line_height);
        s.num("cell_width", 0.5, 3.0, &mut f.cell_width);
        s.num("baseline", -50.0, 50.0, &mut f.baseline);
        s.choice("ligatures", &[("off", Ligatures::Off), ("cursor", Ligatures::Cursor), ("on", Ligatures::On)], &mut f.ligatures);
        s.get("features", "a list like [\"ss01\", \"-calt\", \"cv02=3\"]", &mut f.features, |v| strings(v)?.iter().map(|t| {
            let (name, n) = if let Some(n) = t.strip_prefix('-') { (n, 0) } else if let Some((n, v)) = t.split_once('=') { (n, v.parse().ok()?) } else { (t.trim_start_matches('+'), 1) };
            (name.len() == 4 && name.is_ascii()).then(|| (name.to_string(), n))
        }).collect());
        s.get("symbols", "a table like { \"U+E000-U+F8FF\" = \"Symbols Nerd Font\" }", &mut f.symbols, |v| v.as_table()?.iter().map(|(k, v)| { let (a, b) = parse_range(k)?; Some((a, b, v.as_str()?.to_string())) }).collect());
        s.bool("wide_symbols", &mut f.wide_symbols);
        s.num("underline_position", -50.0, 50.0, &mut f.underline_position);
        s.num("underline_thickness", 0.2, 10.0, &mut f.underline_thickness);
        s.num("strike_position", -50.0, 50.0, &mut f.strike_position);
        s.num("strike_thickness", 0.2, 10.0, &mut f.strike_thickness);
        s.num("box_thickness", 0.2, 10.0, &mut f.box_thickness);
s.get("undercurl", "\"thin\", \"thick\", \"thin-dense\" or \"thick-dense\"", &mut f.undercurl, |v| v.as_str().filter(|v| ["thin", "thick", "thin-dense", "thick-dense"].contains(v)).map(String::from));
        s.bool("underline_gaps", &mut f.underline_gaps);
        s.num("gamma", 0.3, 3.0, &mut f.gamma);
        s.num("contrast", 0.0, 1.0, &mut f.contrast);
        s.bool("draw_boxes", &mut f.draw_boxes);
        s.bool("fake_styles", &mut f.fake_styles);
        s.num("min_contrast", 1.0, 21.0, &mut c.min_contrast);
        s.num("dim", 0.0, 1.0, &mut c.dim);
        s.bool("bold_is_bright", &mut c.bold_is_bright);
        s.finish();

        let mut s = section(&mut root, "window", warn);
        s.int("columns", 10, 1000, &mut c.columns);
        s.int("rows", 3, 500, &mut c.rows);
        s.get("padding", "a number of pixels, [vertical, horizontal] or [top, right, bottom, left]", &mut c.padding, |v| {
            let n = |v: &Value| v.as_integer().filter(|n| (0..=200).contains(n)).map(|n| n as usize);
            match v.as_array() {
                None => n(v).map(|n| [n; 4]),
                Some(a) => match a.iter().map(n).collect::<Option<Vec<_>>>()?[..] { [a] => Some([a; 4]), [a, b] => Some([a, b, a, b]), [a, b, c] => Some([a, b, c, b]), [a, b, c, d] => Some([a, b, c, d]), _ => None },
            }
        });
        s.bool("blur", &mut c.blur);
        s.choice("start", &[("normal", Start::Normal), ("maximized", Start::Maximized), ("fullscreen", Start::Fullscreen), ("remember", Start::Remember)], &mut c.start);
        s.get("position", "a place like [100, 50]", &mut c.position, |v| match &v.as_array()?[..] { [x, y] => Some(Some((x.as_integer()? as i32, y.as_integer()? as i32))), [] => Some(None), _ => None });
        s.bool("resize_in_steps", &mut c.resize_in_steps);
        s.text("title", &mut c.title);
        s.text("class", &mut c.class);
        s.get("transparent", "a list of colors", &mut c.transparent, |v| strings(v)?.iter().map(|s| parse_color(s)).collect());
        s.num("opacity", 0.0, 1.0, &mut c.opacity);
        s.num("unfocused_opacity", 0.0, 1.0, &mut c.unfocused_opacity);
        s.bool("opacity_everywhere", &mut c.opacity_everywhere);
        s.bool("balance_padding", &mut c.balance_padding);
        s.bool("show_size", &mut c.show_size);
        s.get("directory", "\"current\", \"home\" or a folder", &mut c.directory, |v| v.as_str().filter(|d| !d.trim().is_empty()).map(String::from));
        s.bool("decorations", &mut c.decorations);
        s.choice("tab_bar", &[("auto", TabBar::Auto), ("always", TabBar::Always), ("never", TabBar::Never)], &mut c.tab_bar);
        s.bool("tab_buttons", &mut c.tab_buttons);
        s.text("session", &mut c.session);
        let mut fps = c.max_fps as usize;
        s.int("max_fps", 10, 1000, &mut fps);
        c.max_fps = fps as u32;
        s.finish();

        let mut s = section(&mut root, "cursor", warn);
        s.choice("style", &[("block", CursorStyle::Block), ("beam", CursorStyle::Beam), ("underline", CursorStyle::Underline)], &mut c.cursor);
        s.bool("blink", &mut c.blink);
        s.int("blink_interval", 50, 10_000, &mut c.blink_interval);
        s.num("blink_stop", 0.0, 86400.0, &mut c.blink_stop);
        s.choice("unfocused", &[("hollow", Unfocused::Hollow), ("same", Unfocused::Same), ("block", Unfocused::Block), ("beam", Unfocused::Beam), ("underline", Unfocused::Underline), ("none", Unfocused::None)], &mut c.unfocused);
        s.num("thickness", 0.5, 10.0, &mut c.cursor_thickness);
        s.num("opacity", 0.0, 1.0, &mut c.cursor_opacity);
        s.bool("invert", &mut c.cursor_invert);
        s.int("trail", 0, 2000, &mut c.trail);
        s.int("trail_from", 1, 1000, &mut c.trail_from);
        s.finish();

        let b = &mut c.back;
        let mut s = section(&mut root, "background", warn);
        s.get("gradient", "two or more colors like \"#1a1b26 #3b2a55\"", &mut b.gradient, |v| {
            let all = v.as_str()?.split_whitespace().map(parse_color).collect::<Option<Vec<u32>>>()?;
            (all.len() != 1).then_some(all)
        });
        s.int("gradient_angle", 0, 360, &mut b.gradient_angle);
        s.text("image", &mut b.image);
        s.choice("fit", &[("cover", Fit::Cover), ("contain", Fit::Contain), ("stretch", Fit::Stretch), ("tile", Fit::Tile), ("mirror", Fit::Mirror), ("center", Fit::Center)], &mut b.fit);
        s.num("tint", 0.0, 1.0, &mut b.tint);
        s.text("logo", &mut b.logo);
        s.get("logo_position", "a place like \"bottom-right\"", &mut b.logo_position, |v| v.as_str().filter(|p| p.split('-').all(|w| ["top", "bottom", "left", "right", "center"].contains(&w))).map(String::from));
        s.num("logo_opacity", 0.0, 1.0, &mut b.logo_opacity);
        s.num("logo_size", 0.0, 1.0, &mut b.logo_size);
        s.finish();

        let t = &mut c.tabs;
        let mut s = section(&mut root, "tabs", warn);
        s.choice("position", &[("top", Edge::Top), ("bottom", Edge::Bottom), ("left", Edge::Left), ("right", Edge::Right)], &mut t.edge);
        s.choice("style", &[("flat", TabStyle::Flat), ("separator", TabStyle::Separator), ("powerline", TabStyle::Powerline), ("slant", TabStyle::Slant), ("round", TabStyle::Round), ("fade", TabStyle::Fade)], &mut t.style);
        s.choice("align", &[("left", Align::Left), ("center", Align::Center), ("right", Align::Right)], &mut t.align);
        s.choice("after_close", &[("near", AfterClose::Near), ("left", AfterClose::Left), ("right", AfterClose::Right), ("last", AfterClose::Last)], &mut t.after_close);
        s.text("title", &mut t.title);
        s.text("active_title", &mut t.active_title);
        s.text("separator", &mut t.separator);
        s.int("max_width", 7, 200, &mut t.max_width);
        s.int("min_tabs", 1, 100, &mut t.min_tabs);
        s.int("side_width", 8, 100, &mut t.side_width);
        s.int("margin", 0, 100, &mut t.margin);
        s.int("padding", 0, 50, &mut t.padding);
        s.bool("active_bold", &mut t.active_bold);
        s.bool("active_italic", &mut t.active_italic);
        s.bool("bold", &mut t.bold);
        s.bool("italic", &mut t.italic);
        s.text("bell", &mut t.bell);
        s.text("activity", &mut t.activity);
        s.bool("new_at_end", &mut t.new_at_end);
        s.finish();

        let p = &mut c.panes;
        let mut s = section(&mut root, "panes", warn);
        s.get("layouts", "a list of layouts", &mut p.layouts, |v| strings(v)?.iter().map(|n| LAYOUTS.iter().find(|l| l.0 == n).map(|l| l.1)).collect::<Option<Vec<_>>>().filter(|l| !l.is_empty()));
        s.choice("borders", &[("between", Borders::Between), ("all", Borders::All), ("none", Borders::None)], &mut p.borders);
        s.int("border_width", 1, 50, &mut p.border_width);
        s.int("gap", 0, 200, &mut p.gap);
        s.num("dim", 0.0, 1.0, &mut p.dim);
        s.choice("new", &[("after", NewPlace::After), ("before", NewPlace::Before), ("first", NewPlace::First), ("last", NewPlace::Last)], &mut p.place);
        s.num("main_size", 0.1, 0.9, &mut p.main_size);
        s.int("main_count", 1, 20, &mut p.main_count);
        s.bool("mirrored", &mut p.mirrored);
        s.num("resize_step", 0.01, 0.5, &mut p.step);
        s.bool("titles", &mut p.titles);
        s.text("title", &mut p.title);
        s.get("letters", "at least two characters", &mut p.letters, |v| v.as_str().filter(|l| l.chars().count() > 1).map(String::from));
        s.bool("focus_follows_mouse", &mut p.focus_follows_mouse);
        s.finish();

        let b = &mut c.scrollbar;
        let mut s = section(&mut root, "scrollbar", warn);
        s.choice("show", &[("never", When::Never), ("scrolled", When::Scrolled), ("hover", When::Hover), ("always", When::Always)], &mut b.show);
        s.bool("click", &mut b.click);
        s.int("width", 1, 100, &mut b.width);
        s.int("hover_width", 1, 100, &mut b.hover_width);
        s.int("gap", 0, 100, &mut b.gap);
        s.int("radius", 0, 50, &mut b.radius);
        s.int("min_length", 4, 500, &mut b.min_length);
        s.num("opacity", 0.0, 1.0, &mut b.opacity);
        s.num("track_opacity", 0.0, 1.0, &mut b.track_opacity);
        s.finish();

        let m = &mut c.mouse;
        let mut s = section(&mut root, "mouse", warn);
        s.num("hide_after", 0.0, 3600.0, &mut m.hide_after);
        s.bool("hide_typing", &mut m.hide_typing);
        s.bool("links", &mut m.links);
        s.get("link_style", "\"none\", \"single\", \"double\", \"curly\", \"dotted\" or \"dashed\"", &mut m.link_style, |v| v.as_str().filter(|v| ["none", "single", "double", "curly", "dotted", "dashed"].contains(v)).map(String::from));
        s.bool("link_always", &mut m.link_always);
        s.words("open_with", &mut m.open_with);
        s.get("link_starts", "a list like [\"https://\"]", &mut m.prefixes, |v| strings(v).filter(|l| l.iter().all(|p| p.len() > 2)));
        s.text("not_in_links", &mut m.not_in_links);
        s.text("word_characters", &mut m.word_characters);
        s.int("click_interval", 50, 5000, &mut m.click_interval);
        let pointer = |v: &Value| v.as_str().filter(|v| v.parse::<winit::window::CursorIcon>().is_ok()).map(String::from);
        s.get("pointer", "the name of a pointer, like \"text\" or \"default\"", &mut m.pointer, pointer);
        s.get("pointer_grabbed", "the name of a pointer, like \"text\" or \"default\"", &mut m.pointer_grabbed, pointer);
        s.bool("trim", &mut m.trim);
        s.int("drag_start", 0, 100, &mut m.drag_start);
        s.finish();

        let b = &mut c.ring;
        let mut s = section(&mut root, "bell", warn);
        s.bool("urgent", &mut b.urgent);
        s.text("sound", &mut b.sound);
        s.num("flash", 0.0, 5.0, &mut b.flash);
        s.text("command", &mut b.command);
        s.finish();

        let mut s = section(&mut root, "scroll", warn);
        s.int("history", 0, 1_000_000, &mut c.history);
        s.num("wheel_lines", 0.1, 100.0, &mut c.wheel_lines);
        s.num("touch_speed", 0.1, 100.0, &mut c.touch_speed);
        s.words("pager", &mut c.pager);
        s.bool("on_output", &mut c.scroll_on_output);
        s.bool("on_key", &mut c.scroll_on_key);
        s.bool("in_programs", &mut c.wheel_in_programs);
        s.finish();

        let mut s = section(&mut root, "behavior", warn);
        s.bool("copy_on_select", &mut c.copy_on_select);
        s.bool("copy_clears", &mut c.copy_clears);
        s.bool("typing_clears", &mut c.typing_clears);
        // From before there was a section for the bell.
        s.choice("bell", &[("urgent", true), ("none", false)], &mut c.ring.urgent);
        s.bool("confirm_close", &mut c.confirm_close);
        s.bool("confirm_paste", &mut c.confirm_paste);
        s.bool("confirm_danger", &mut c.confirm_danger);
        s.get("confirm_words", "a list like [\"push --force\"]", &mut c.confirm_words, strings);
        s.bool("paste_trim", &mut c.paste_trim);
        s.choice("clipboard_read", &[("ask", Access::Ask), ("allow", Access::Allow), ("deny", Access::Deny)], &mut c.clipboard_read);
        s.bool("clipboard_write", &mut c.clipboard_write);
        s.bool("notifications", &mut c.notifications);
        s.int("notify_after", 0, 86400, &mut c.notify_after);
        s.bool("hold", &mut c.hold);
        s.get("term", "a name like \"xterm-256color\"", &mut c.term, |v| v.as_str().filter(|t| !t.is_empty()).map(String::from));
        s.text("editor", &mut c.editor);
        s.bool("remote_control", &mut c.remote);
        s.finish();

        let mut s = section(&mut root, "images", warn);
        s.bool("enabled", &mut c.images);
        s.int("memory", 16, 8192, &mut c.image_memory);
        s.finish();

        let s = section(&mut root, "env", warn);
        for (k, v) in s.table {
            c.env.insert(k, v.as_str().map_or_else(|| v.to_string(), String::from));
        }

        let mut s = section(&mut root, "hooks", warn);
        for k in ["start", "tab_opened", "tab_closed", "focus", "unfocus", "title", "command_done", "bell"] { let mut t = String::new(); s.text(k, &mut t); if !t.is_empty() { c.hooks.insert(k.into(), t); } }
        s.finish();

        let (mut defaults, mut leader) = (true, "ctrl+shift".to_string());
        let mut s = section(&mut root, "keyboard", warn);
        s.bool("default_keys", &mut defaults);
        s.get("mod", "modifiers like \"ctrl+shift\"", &mut leader, |v| v.as_str().filter(|m| parse_mods(m).is_some()).map(String::from));
        s.num("sequence_timeout", 0.0, 60.0, &mut c.sequence_timeout);
        s.get("option_as_alt", "\"none\", \"left\", \"right\" or \"both\"", &mut c.option_as_alt, |v| v.as_str().filter(|v| ["none", "left", "right", "both"].contains(v)).map(String::from));
        s.get("remap", "a table like { super = \"ctrl\" }", &mut c.remap, |v| v.as_table()?.iter().map(|(a, b)| Some((parse_mods(a)?, parse_mods(b.as_str()?)?))).collect());
        s.finish();

        if defaults { for (k, a) in DEFAULT_KEYS { c.keys.insert(parse_key(k).unwrap(), parse_action(a).unwrap()); } }
        let mut own = HashMap::new();
        let s = section(&mut root, "actions", warn);
        // One may use another, whichever comes first in the file.
        for _ in 0..3 { for (k, v) in &s.table { if let Some(a) = read_action(v, &own) { own.insert(k.clone(), a); } } }
        for (k, v) in &s.table { if !own.contains_key(k) { s.warn.push(format!("actions.{k}: unknown action {v}")); } }
        let s = section(&mut root, "keys", warn);
        for (k, v) in s.table {
            match (parse_keys(&k, &leader), read_action(&v, &own)) {
                (Some(mut k), Some(a)) => if k.len() == 1 { c.keys.insert(k.remove(0), a); } else { c.sequences.push((k, a)); },
                (None, _) => s.warn.push(format!("keys: can't understand key {k:?}")),
                _ => s.warn.push(format!("keys: unknown action {v} for {k:?}")),
            }
        }
        let s = section(&mut root, "modes", warn);
        for (name, v) in s.table {
            let mut keys = HashMap::new();
            let Value::Table(t) = v else { s.warn.push(format!("modes.{name} must be a [modes.{name}] section")); continue };
            for (k, v) in t {
                match (parse_keys(&k, &leader).filter(|k| k.len() == 1), read_action(&v, &own)) {
                    (Some(mut k), Some(a)) => { keys.insert(k.remove(0), a); }
                    (None, _) => s.warn.push(format!("modes.{name}: can't understand key {k:?}")),
                    _ => s.warn.push(format!("modes.{name}: unknown action {v} for {k:?}")),
                }
            }
            c.modes.insert(name, keys);
        }
        let s = section(&mut root, "mouse_keys", warn);
        for (k, v) in s.table {
            match (parse_button(&k), read_action(&v, &own)) {
                (Some(k), Some(a)) => { c.mouse_keys.insert(k, a); }
                (None, _) => s.warn.push(format!("mouse_keys: can't understand button {k:?}")),
                _ => s.warn.push(format!("mouse_keys: unknown action {v} for {k:?}")),
            }
        }

        c.actions = own;
        let colors = root.remove("colors");
        // `load` has read those files.
        root.remove("include");
        let mut s = Section { name: "", table: root, warn };
        s.get("theme", "a theme name", &mut c.theme_name, |v| v.as_str().map(String::from));
        s.text("theme_light", &mut c.theme_light);
        s.text("theme_dark", &mut c.theme_dark);
        match DESKTOP.load(Ordering::Relaxed) { LIGHT if !c.theme_light.is_empty() => c.theme_name = c.theme_light.clone(), DARK if !c.theme_dark.is_empty() => c.theme_name = c.theme_dark.clone(), _ => {} }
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
        assert_eq!(format!("{:?}", ((a.theme, a.font_size, a.columns, a.rows, a.padding), a.max_fps, a.history, (a.ring, a.tabs, a.panes, a.scrollbar, a.mouse, a.back, a.font, a.pager, a.clipboard_read, a.blink_interval, a.unfocused), a.confirm_close, a.images, a.image_memory, a.tab_buttons, (a.trail, a.trail_from, a.blink_stop, a.cursor_thickness, a.touch_speed, a.scroll_on_output, a.dim, a.min_contrast, (a.start, a.position, a.title, a.class)), (a.confirm_paste, a.paste_trim, a.clipboard_write, a.notifications, a.notify_after, a.hold, a.term, a.editor, a.session, a.remote, a.keys.len()))),
                   format!("{:?}", ((b.theme, b.font_size, b.columns, b.rows, b.padding), b.max_fps, b.history, (b.ring, b.tabs, b.panes, b.scrollbar, b.mouse, b.back, b.font, b.pager, b.clipboard_read, b.blink_interval, b.unfocused), b.confirm_close, b.images, b.image_memory, b.tab_buttons, (b.trail, b.trail_from, b.blink_stop, b.cursor_thickness, b.touch_speed, b.scroll_on_output, b.dim, b.min_contrast, (b.start, b.position, b.title, b.class)), (b.confirm_paste, b.paste_trim, b.clipboard_write, b.notifications, b.notify_after, b.hold, b.term, b.editor, b.session, b.remote, b.keys.len()))));
    }

    #[test]
    fn newer_settings_match_the_shipped_file() {
        let show = |c: Config| format!("{:?}", ((c.theme_light, c.theme_dark, c.unfocused_opacity, c.opacity_everywhere, c.balance_padding, c.show_size, c.directory), (c.cursor_opacity, c.cursor_invert, c.scroll_on_key, c.wheel_in_programs, c.copy_clears, c.typing_clears, c.option_as_alt)));
        assert_eq!(show(parse(DEFAULT_CONFIG).0), show(parse("").0));
        assert_eq!(parse("theme_light=1\n[window]\ndirectory=''\n[cursor]\nopacity=2\n[keyboard]\noption_as_alt='x'").1.len(), 4);
    }

    #[test]
    fn included_files_come_before_the_config() {
        let dir = std::env::temp_dir().join(format!("wisp-include-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.toml"), "[font]\nsize=20\nfamily='A'\n[window]\nrows=7").unwrap();
        std::fs::write(dir.join("b.toml"), "include='a.toml'\n[font]\nfamily='B'").unwrap();
        std::fs::write(dir.join("config.toml"), "include=['a.toml','b.toml','none.toml']\n[window]\nrows=9").unwrap();
        let (c, w) = Config::load(&dir.join("config.toml"), &["font.size=21".into()]).unwrap();
        assert_eq!((c.font_size, c.font.family.as_str(), c.rows), (21.0, "B", 9));
        assert_eq!(w.len(), 2, "{w:?}");
        std::fs::remove_dir_all(dir).unwrap();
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
    fn sequences_modes_and_own_actions() {
        let (c, w) = parse("[keyboard]\ndefault_keys=false\nmod='alt'\nremap={super='ctrl'}\n[actions]\nb=['a','copy']\na='send:x'\n[keys]\n'ctrl+a>c'='b'\n'mod+t'='new_tab:top'\n'ctrl+>'='copy'\n[modes.m]\n'left'='resize_left'\n[mouse_keys]\n'right'='paste'\n'ctrl+double+left'='open_link'\n'double+middle'='none'");
        assert_eq!(w, Vec::<String>::new());
        assert_eq!(c.sequences, [(vec![parse_key("ctrl+a").unwrap(), parse_key("c").unwrap()], Action::Many(vec![Action::Send("x".into()), Action::Copy]))]);
        assert_eq!((c.keys.len(), &c.keys[&parse_key("alt+t").unwrap()]), (2, &Action::NewTabWith("top".into())));
        assert_eq!(c.modes["m"][&parse_key("left").unwrap()], Action::Resize(Dir::Left));
        assert_eq!(c.mouse_keys[&(ModifiersState::CONTROL, 2, Button::Left)], Action::OpenLink);
        assert_eq!(c.remap, [(ModifiersState::SUPER, ModifiersState::CONTROL)]);
        for k in DEFAULT_KEYS { assert_eq!(parse_key(&key_name(&parse_key(k.0).unwrap())), parse_key(k.0), "{}", k.0); }
        assert_eq!(parse("[keys]\n'ctrl+a>'='copy'\n[mouse_keys]\n'up'='copy'\n[actions]\nx='y'\n[modes]\nz=1").1.len(), 4);
    }

    #[test]
    fn values_of_new_settings() {
        let (c, w) = parse("[font]\nfeatures=['ss01','-calt','cv02=3']\nsymbols={'U+E000-U+F8FF'='X','★'='Y'}\n[window]\npadding=[1,2]\nposition=[-3,4]\n[colors]\ncolor16='#010203'\nmark1='#111111'\ngenerate_256=true");
        assert_eq!(w, Vec::<String>::new());
        assert_eq!(c.font.features, [("ss01".into(), 1), ("calt".into(), 0), ("cv02".into(), 3)]);
        assert_eq!(c.font.symbols.len(), 2);
        assert_eq!((c.padding, c.position), ([1, 2, 1, 2], Some((-3, 4))));
        assert_eq!((&c.theme.more.indexed[..], c.theme.more.mark1, c.theme.more.generate), (&[(16, 0x010203)][..], Some(0x111111), true));
        assert_eq!(parse("[font]\nfeatures=['abcde']\nsymbols={'U+F-U+A'='X'}\n[window]\npadding=[1,2,3,4,5]\n[panes]\nlayouts=['x']\nletters='a'\n[mouse]\npointer='nope'").1.len(), 6);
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
