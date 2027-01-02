//! `wisp config`: a settings editor that runs in the terminal. It edits the config file in place,
//! keeping comments, and every change is saved at once, so wisp shows it right away.
use crate::config::{self, ACTIONS, EXTRA, Config, DEFAULT_CONFIG, DEFAULT_KEYS, NAMES, parse_action, parse_color, parse_key, parse_keys};
use crate::tty::Tty;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// ---- What can be set --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bool,
    Int { lo: i64, hi: i64, step: i64 },
    Float { lo: f64, hi: f64, step: f64 },
    Choice(&'static [&'static str]),
    Theme,
    Font,
    Shell,
    Color,
    Text,
    /// Several words or commands, separated by spaces.
    Words,
    /// A color by name or number, for whish.
    Ink,
}

#[derive(Clone, Copy)]
struct Setting { section: &'static str, key: &'static str, label: &'static str, kind: Kind, help: &'static str }

const fn set(section: &'static str, key: &'static str, label: &'static str, kind: Kind, help: &'static str) -> Setting {
    Setting { section, key, label, kind, help }
}
const fn int(lo: i64, hi: i64, step: i64) -> Kind { Kind::Int { lo, hi, step } }
const fn float(lo: f64, hi: f64, step: f64) -> Kind { Kind::Float { lo, hi, step } }

const APPEARANCE: &[Setting] = &[
    set("", "theme", "Theme", Kind::Theme, "Color scheme. Add your own as NAME.toml in the themes folder beside the config file."),
    set("font", "family", "Font", Kind::Font, "Any installed font. \"monospace\" is your system's default."),
    set("font", "size", "Font size", float(4.0, 128.0, 0.5), "In points."),
    set("font", "line_height", "Line height", float(0.5, 3.0, 0.05), "1.2 adds 20% more space between lines."),
    set("font", "bold_is_bright", "Bold is bright", Kind::Bool, "Bold text also uses the bright colors."),
    set("", "theme_light", "Theme by day", Kind::Theme, "Used instead while the desktop is light. Delete it to always use the theme above."),
    set("", "theme_dark", "Theme by night", Kind::Theme, "Used instead while the desktop is dark. Delete it to always use the theme above."),
    set("window", "opacity", "Opacity", float(0.0, 1.0, 0.05), "Below 1.0 the background becomes see-through. Text stays solid."),
    set("window", "unfocused_opacity", "Opacity elsewhere", float(0.0, 1.0, 0.05), "Times the opacity while another window is used."),
    set("window", "opacity_everywhere", "All see-through", Kind::Bool, "Background colors of programs become see-through too."),
    set("window", "blur", "Blur", Kind::Bool, "Blurs what is behind a see-through window, where the desktop can do that."),
    set("window", "padding", "Padding", int(0, 200, 1), "Pixels around the text. The config file also takes [top, right, bottom, left]."),
    set("window", "balance_padding", "Balance padding", Kind::Bool, "Shares the room left over between all sides of the text."),
    set("background", "gradient", "Gradient", Kind::Text, "Two or more colors behind the text, such as #1a1b26 #3b2a55"),
    set("background", "gradient_angle", "Gradient angle", Kind::Int { lo: 0, hi: 360, step: 15 }, "0 goes to the right, 90 down."),
    set("background", "image", "Picture", Kind::Text, "A PNG, JPEG, GIF or WebP file behind the text, such as ~/Pictures/hills.jpg"),
    set("background", "fit", "Picture size", Kind::Choice(&["cover", "contain", "stretch", "tile", "mirror", "center"]), "How the picture fills the window."),
    set("background", "tint", "Picture tint", float(0.0, 1.0, 0.05), "How much of the background color covers the picture, so that text stays readable."),
    set("background", "logo", "Logo", Kind::Text, "A small picture in a corner, behind the text."),
    set("background", "logo_position", "Logo place", Kind::Choice(&["bottom-right", "bottom-left", "top-right", "top-left", "bottom", "top", "left", "right", "center"]), "Where the logo goes."),
    set("background", "logo_opacity", "Logo opacity", float(0.0, 1.0, 0.05), "0 hides it."),
    set("background", "logo_size", "Logo size", float(0.0, 1.0, 0.05), "Share of the window's shorter side, or 0 for its own size."),
    set("cursor", "style", "Cursor", Kind::Choice(&["block", "beam", "underline"]), "Shape of the cursor. Programs may change it."),
    set("cursor", "unfocused", "Cursor elsewhere", Kind::Choice(&["hollow", "same", "block", "beam", "underline", "none"]), "Its shape while the window or pane is not in use."),
    set("cursor", "thickness", "Cursor thickness", float(0.5, 10.0, 0.5), "Of the beam and the underline."),
    set("cursor", "opacity", "Cursor opacity", float(0.0, 1.0, 0.05), "Below 1.0 the text shows through."),
    set("cursor", "invert", "Invert cursor", Kind::Bool, "Swaps the colors of the text instead of using the cursor color."),
    set("cursor", "blink", "Cursor blinks", Kind::Bool, "Programs may change this too."),
    set("cursor", "blink_interval", "Blink speed", int(50, 10_000, 50), "Milliseconds on, and then off."),
    set("cursor", "blink_stop", "Stop blinking", float(0.0, 86400.0, 5.0), "Seconds without a key after which it stays on. 0 never stops."),
    set("cursor", "trail", "Cursor trail", int(0, 2000, 50), "Milliseconds a trail follows the cursor when it jumps. 0 turns it off."),
    set("cursor", "trail_from", "Trail from", int(1, 1000, 1), "Cells the cursor has to jump to leave a trail."),
];
const TEXT: &[Setting] = &[
    set("font", "ligatures", "Ligatures", Kind::Choice(&["off", "cursor", "on"]), "Joins signs such as => if the font can. \"cursor\" takes them apart under the cursor."),
    set("font", "features", "Font features", Kind::Words, "Such as ss01 cv02=3 -calt"),
    set("font", "bold", "Bold font", Kind::Text, "Another font for bold text. Empty uses the same family."),
    set("font", "italic", "Italic font", Kind::Text, "Another font for italic text."),
    set("font", "bold_italic", "Bold italic font", Kind::Text, "Another font for bold italic text."),
    set("font", "wide_symbols", "Wide symbols", Kind::Bool, "Icons may use the next cell too when it is empty."),
    set("font", "cell_width", "Cell width", float(0.5, 3.0, 0.05), "1.1 adds 10% more space between letters."),
    set("font", "baseline", "Move text", float(-50.0, 50.0, 1.0), "Pixels down, or up if negative."),
    set("font", "underline_position", "Move underline", float(-50.0, 50.0, 1.0), "Pixels down, or up if negative."),
    set("font", "underline_thickness", "Underline thickness", float(0.2, 10.0, 0.2), "1.0 is the usual thickness."),
    set("font", "underline_gaps", "Underline gaps", Kind::Bool, "The line stops where letters such as g cross it."),
    set("font", "undercurl", "Curly underline", Kind::Choice(&["thin", "thick", "thin-dense", "thick-dense"]), "Look of the wavy line under mistakes."),
    set("font", "strike_position", "Move strike", float(-50.0, 50.0, 1.0), "Pixels to move the line through struck text."),
    set("font", "strike_thickness", "Strike thickness", float(0.2, 10.0, 0.2), "1.0 is the usual thickness."),
    set("font", "box_thickness", "Box thickness", float(0.2, 10.0, 0.2), "Of lines that programs draw boxes with."),
    set("font", "draw_boxes", "Draw boxes", Kind::Bool, "Off takes lines and blocks from the font, which may leave gaps."),
    set("font", "fake_styles", "Fake styles", Kind::Bool, "Makes bold and italic for fonts that have none."),
    set("font", "gamma", "Text weight", float(0.3, 3.0, 0.1), "Above 1.0 text gets heavier, below it lighter."),
    set("font", "contrast", "Sharper text", float(0.0, 1.0, 0.1), "Strengthens the edges of letters."),
    set("font", "min_contrast", "Least contrast", float(1.0, 21.0, 0.5), "Changes text colors that are hard to read. 4.5 is easy to read, 1 changes nothing."),
    set("font", "dim", "Dim text", float(0.0, 1.0, 0.05), "How faint text marked as dim is."),
];
const WINDOW: &[Setting] = &[
    set("window", "tab_bar", "Tab bar", Kind::Choice(&["auto", "always", "never"]), "\"auto\" shows it once there are two tabs."),
    set("window", "tab_buttons", "Tab buttons", Kind::Bool, "An x on every tab closes it, and + opens a new one."),
    set("window", "decorations", "Title bar", Kind::Bool, "The frame your desktop draws around the window."),
    set("window", "title", "Window title", Kind::Text, "Parts: {title} {index} {program} {dir} {layout} {panes}"),
    set("window", "start", "New windows", Kind::Choice(&["normal", "maximized", "fullscreen", "remember"]), "\"remember\" opens them where and how the last one was closed."),
    set("window", "columns", "Columns", int(10, 1000, 1), "Width of new windows, in characters."),
    set("window", "rows", "Rows", int(3, 500, 1), "Height of new windows, in lines."),
    set("window", "resize_in_steps", "Resize in steps", Kind::Bool, "Whole lines and columns only, where the desktop can do that."),
    set("window", "show_size", "Show size", Kind::Bool, "Shows columns and rows while the window is resized."),
    set("window", "directory", "Start folder", Kind::Text, "Where new terminals start: current, home or a folder such as ~/src"),
    set("window", "session", "Session", Kind::Text, "A file with tabs and panes to open at the start; see the README."),
    set("window", "class", "Window class", Kind::Text, "The name desktops know new windows by, for their rules."),
    set("window", "max_fps", "Frame limit", int(10, 1000, 10), "Most redraws per second. Nothing is drawn while nothing changes."),
    set("scrollbar", "show", "Scrollbar", Kind::Choice(&["scrolled", "hover", "always", "never"]), "\"scrolled\" shows it above the newest line, and when the mouse is there."),
    set("scrollbar", "click", "Scrollbar drags", Kind::Bool, "The mouse can move it."),
    set("scrollbar", "width", "Scrollbar width", int(1, 100, 1), "In pixels."),
    set("scrollbar", "hover_width", "Width with mouse", int(1, 100, 1), "In pixels, while the mouse is on it."),
    set("scrollbar", "gap", "Scrollbar gap", int(0, 100, 1), "Pixels between it and the edge."),
    set("scrollbar", "radius", "Scrollbar corners", int(0, 50, 1), "How round they are."),
    set("scrollbar", "min_length", "Shortest handle", int(4, 500, 2), "In pixels."),
    set("scrollbar", "opacity", "Scrollbar opacity", float(0.0, 1.0, 0.1), "Of the handle."),
    set("scrollbar", "track_opacity", "Track opacity", float(0.0, 1.0, 0.1), "Of what is behind the handle."),
];
const TABS: &[Setting] = &[
    set("tabs", "position", "Tab bar side", Kind::Choice(&["top", "bottom", "left", "right"]), "Where the tab bar is."),
    set("tabs", "style", "Tab style", Kind::Choice(&["flat", "separator", "powerline", "slant", "round", "fade"]), "Look of the tabs."),
    set("tabs", "separator", "Tab separator", Kind::Text, "For the style \"separator\"."),
    set("tabs", "align", "Align tabs", Kind::Choice(&["left", "center", "right"]), "Where tabs are in a bar they don't fill."),
    set("tabs", "title", "Tab title", Kind::Text, "Parts: {index} {title} {bell} {activity} {progress} {status} {panes} {layout} {program} {dir}"),
    set("tabs", "active_title", "Active tab title", Kind::Text, "The same for the open tab. Empty uses the one above."),
    set("tabs", "bell", "Bell sign", Kind::Text, "Stands for {bell} when it rang in a tab."),
    set("tabs", "activity", "Activity sign", Kind::Text, "Stands for {activity} when something was printed in a tab. Empty is off."),
    set("tabs", "max_width", "Widest tab", int(7, 200, 1), "In characters."),
    set("tabs", "side_width", "Side bar width", int(8, 100, 1), "In characters, for a bar on the left or right."),
    set("tabs", "padding", "Bar padding", int(0, 50, 1), "Pixels above and below the text of the bar."),
    set("tabs", "margin", "Bar margin", int(0, 100, 1), "Characters free at both ends of the bar."),
    set("tabs", "min_tabs", "Show from", int(1, 100, 1), "Number of tabs from which \"auto\" shows the bar."),
    set("tabs", "active_bold", "Active bold", Kind::Bool, "Bold text on the open tab."),
    set("tabs", "active_italic", "Active italic", Kind::Bool, "Italic text on the open tab."),
    set("tabs", "bold", "Others bold", Kind::Bool, "Bold text on the other tabs."),
    set("tabs", "italic", "Others italic", Kind::Bool, "Italic text on the other tabs."),
    set("tabs", "after_close", "After closing", Kind::Choice(&["near", "left", "right", "last"]), "Which tab opens next. \"last\" is the one used before."),
    set("tabs", "new_at_end", "New tabs last", Kind::Bool, "Otherwise they open beside the current one."),
    set("panes", "layouts", "Layouts", Kind::Words, "Those ctrl+shift+l goes through, the first for new tabs: splits tall fat grid columns rows stack"),
    set("panes", "new", "New panes", Kind::Choice(&["after", "before", "first", "last"]), "Where they go if the key gives no direction."),
    set("panes", "borders", "Pane borders", Kind::Choice(&["between", "all", "none"]), "Lines around panes, when there are several."),
    set("panes", "border_width", "Border width", int(1, 50, 1), "In pixels."),
    set("panes", "gap", "Pane gap", int(0, 200, 1), "Pixels between panes and borders."),
    set("panes", "dim", "Dim other panes", float(0.0, 1.0, 0.05), "How much text fades in panes that are not in use."),
    set("panes", "titles", "Pane titles", Kind::Bool, "A line above every pane, when there are several."),
    set("panes", "title", "Pane title", Kind::Text, "Parts: {index} {title} {program} {dir}"),
    set("panes", "focus_follows_mouse", "Mouse picks pane", Kind::Bool, "Without a click."),
    set("panes", "resize_step", "Resize step", float(0.01, 0.5, 0.01), "Share of the tab that a key moves an edge by."),
    set("panes", "main_size", "Main pane size", float(0.1, 0.9, 0.05), "Share of the tab, in the layouts tall and fat."),
    set("panes", "main_count", "Main panes", int(1, 20, 1), "How many there are in the layouts tall and fat."),
    set("panes", "mirrored", "Mirror layouts", Kind::Bool, "Puts the main panes of tall and fat on the other side."),
    set("panes", "letters", "Choosing letters", Kind::Text, "Used to choose panes, links and other text."),
];
const BEHAVIOR: &[Setting] = &[
    set("scroll", "history", "Scrollback", int(0, 1_000_000, 1000), "Lines kept per pane."),
    set("scroll", "wheel_lines", "Wheel speed", float(0.1, 100.0, 1.0), "Lines per wheel notch."),
    set("scroll", "touch_speed", "Touchpad speed", float(0.1, 100.0, 0.1), "1.0 follows the fingers."),
    set("scroll", "on_output", "Jump to output", Kind::Bool, "New output scrolls back down."),
    set("scroll", "on_key", "Typing jumps down", Kind::Bool, "Typing scrolls back to the newest line."),
    set("scroll", "in_programs", "Wheel in programs", Kind::Bool, "The wheel sends arrow keys to programs such as less."),
    set("scroll", "pager", "Pager", Kind::Words, "Program that ctrl+shift+h shows the history with."),
    set("behavior", "copy_on_select", "Copy on select", Kind::Bool, "Selecting also copies to the main clipboard."),
    set("behavior", "copy_clears", "Copying deselects", Kind::Bool, "Copying ends the selection."),
    set("behavior", "typing_clears", "Typing deselects", Kind::Bool, "Typing ends the selection."),
    set("behavior", "confirm_close", "Confirm closing", Kind::Bool, "Ask before closing a tab where a program is running."),
    set("behavior", "confirm_paste", "Confirm pasting", Kind::Bool, "Ask before pasting several lines or control characters."),
    set("behavior", "confirm_danger", "Stop disasters", Kind::Bool, "Ask before a typed command that would ruin the system, such as rm -rf /"),
    set("behavior", "paste_trim", "Trim pastes", Kind::Bool, "Leaves out spaces and line breaks at the end."),
    set("behavior", "clipboard_read", "Programs read clipboard", Kind::Choice(&["deny", "ask", "allow"]), "Anything in the terminal can ask, also over ssh. \"allow\" gives it all you copied."),
    set("behavior", "clipboard_write", "Programs copy", Kind::Bool, "Programs may put text on the clipboard."),
    set("behavior", "notifications", "Notifications", Kind::Bool, "Programs may show messages on the desktop."),
    set("behavior", "notify_after", "Tell when done", int(0, 86400, 5), "Seconds a command has to run to be announced when it ends out of sight. 0 is off. Needs whish."),
    set("behavior", "hold", "Keep ended panes", Kind::Bool, "They stay until a key is pressed."),
    set("behavior", "remote_control", "Remote control", Kind::Bool, "Lets every program in wisp control it with: wisp do ACTION. That includes typing commands."),
    set("behavior", "term", "TERM", Kind::Text, "What programs take the terminal for. Others than xterm-256color can break them."),
    set("behavior", "editor", "Config editor", Kind::Text, "Opens the config instead of this menu, such as: nano"),
    set("bell", "urgent", "Bell flags", Kind::Bool, "Marks the window, tab or pane that rang."),
    set("bell", "flash", "Bell flashes", float(0.0, 5.0, 0.1), "Seconds the pane lights up. 0 is off."),
    set("bell", "sound", "Bell sound", Kind::Text, "A sound file to play."),
    set("bell", "command", "Bell command", Kind::Text, "Runs when the bell rings."),
    set("mouse", "links", "Links", Kind::Bool, "Ctrl+click opens them."),
    set("mouse", "link_always", "Show links", Kind::Bool, "Underlines links that programs make, without the mouse on them."),
    set("mouse", "link_style", "Link underline", Kind::Choice(&["single", "double", "curly", "dotted", "dashed", "none"]), "Its look."),
    set("mouse", "open_with", "Open links with", Kind::Words, "A program, such as: firefox --private-window"),
    set("mouse", "link_starts", "Links start with", Kind::Words, "Anything that starts like this is a link."),
    set("mouse", "not_in_links", "Not in links", Kind::Text, "More characters that end a link."),
    set("mouse", "word_characters", "Parts of words", Kind::Text, "Characters that a double click takes along, such as : or |"),
    set("mouse", "click_interval", "Double click", int(50, 5000, 50), "Most milliseconds between the clicks."),
    set("mouse", "drag_start", "Drag distance", int(0, 100, 1), "Pixels the mouse has to move before it selects."),
    set("mouse", "trim", "Trim selections", Kind::Bool, "Leaves out spaces at the ends of copied lines."),
    set("mouse", "hide_typing", "Hide while typing", Kind::Bool, "Hides the mouse pointer."),
    set("mouse", "hide_after", "Hide pointer after", float(0.0, 3600.0, 1.0), "Seconds without moving it. 0 never hides it."),
    set("mouse", "pointer", "Pointer", Kind::Choice(&["text", "default", "crosshair", "cell"]), "Its shape over text."),
    set("mouse", "pointer_grabbed", "Pointer in programs", Kind::Choice(&["text", "default", "crosshair", "cell"]), "Its shape over programs that use the mouse."),
    set("keyboard", "default_keys", "Default keys", Kind::Bool, "Off leaves only the keys you set."),
    set("keyboard", "mod", "Key \"mod\"", Kind::Text, "What mod stands for in keys such as mod+t."),
    set("keyboard", "sequence_timeout", "Sequence time", float(0.0, 60.0, 0.5), "Seconds for the next key of a sequence such as ctrl+a>c. 0 waits."),
    set("keyboard", "option_as_alt", "Option is Alt", Kind::Choice(&["none", "left", "right", "both"]), "macOS only: which Option keys act as Alt instead of typing signs."),
    set("", "include", "More files", Kind::Words, "Files with settings beside this one. What is set here comes before them."),
    set("images", "enabled", "Images", Kind::Bool, "Let programs show pictures. Try it with: wisp img FILE"),
    set("images", "memory", "Image memory", int(16, 8192, 16), "Megabytes of image data kept per screen."),
];
const COLORS: &[(&str, &str)] = &[("foreground", "Text"), ("background", "Background"), ("cursor", "Cursor"), ("selection", "Selection"), ("accent", "Active tab, messages"),
    ("cursor_text", "Text under the cursor"), ("selection_text", "Selected text"), ("url", "Links"), ("bell", "Bell"), ("tab_bar", "Tab bar"), ("tab", "Tab"), ("tab_text", "Tab text"), ("tab_active", "Active tab"), ("tab_active_text", "Active tab text"),
    ("border", "Pane border"), ("border_active", "Active pane border"), ("border_bell", "Border after bell"), ("scrollbar", "Scrollbar"), ("scrollbar_track", "Scrollbar track"),
    ("mark1", "Mark 1"), ("mark1_text", "Mark 1 text"), ("mark2", "Mark 2"), ("mark2_text", "Mark 2 text"), ("mark3", "Mark 3"), ("mark3_text", "Mark 3 text")];
const SHELL: Setting = set("", "shell", "Shell", Kind::Shell, "Program for new tabs. whish is made for wisp and asks before dangerous commands.");
/// Settings of whish, which has a file of its own. Their sections start with "whish".
const WHISH: &[Setting] = &[
    set("whish.guard", "level", "Ask before danger", Kind::Choice(&["normal", "strict", "off"]), "Asks before rm, a fork bomb and the like. \"strict\" also asks before replacing files."),
    set("whish.guard", "ask", "Also ask about", Kind::Words, "More commands to ask about. Quote those of several words: 'docker rm' 'kubectl delete'"),
    set("whish.guard", "allow", "Never ask about", Kind::Words, "Commands to run without asking, such as 'git push -f'. The worst are always asked about."),
    set("whish.guard", "trust", "Trusted on GitHub", Kind::Words, "Accounts whose scripts run without asking, unless there is something dangerous in them."),
    set("whish.prompt", "format", "Prompt", Kind::Text, "Parts: {dir} {path} {user} {host} {git} {venv} {jobs} {time} {status} {symbol} {newline} {red} {bold} {reset}"),
    set("whish.prompt", "symbol", "Prompt symbol", Kind::Text, "Stands for {symbol}. It turns red after a command that failed."),
    set("whish.prompt", "title", "Name tabs", Kind::Bool, "Tabs show the folder or the running command."),
    set("whish.editor", "suggestions", "Suggestions", Kind::Bool, "Shows the rest of an earlier command in grey. Right takes it."),
    set("whish.editor", "highlight", "Color commands", Kind::Bool, "Colors what you type, so that a command that does not exist stands out."),
    set("whish", "auto_cd", "Go to folders", Kind::Bool, "The name of a folder alone goes there, without cd."),
    set("whish", "greeting", "Greeting", Kind::Text, "Text shown in new tabs."),
    set("whish", "path", "Program folders", Kind::Words, "Searched for programs before those in $PATH."),
    set("whish", "shared_path", "Share PATH", Kind::Bool, "Also uses the folders that the setup files of bash, zsh and fish add to PATH."),
    set("whish.history", "size", "History", int(0, 1_000_000, 1000), "Commands to remember. 0 turns it off."),
    set("whish.history", "ignore_space", "Space keeps secret", Kind::Bool, "Commands that start with a space are not remembered."),
    set("whish.colors", "command", "Command color", Kind::Ink, INK), set("whish.colors", "error", "Unknown command", Kind::Ink, INK), set("whish.colors", "string", "Quoted text", Kind::Ink, INK),
    set("whish.colors", "option", "Options", Kind::Ink, INK), set("whish.colors", "suggestion", "Suggestion", Kind::Ink, INK),
];
const INK: &str = "A name of the theme, like green or bright_black, or a color like #ff8800.";
const WHISH_CONFIG: &str = include_str!("../assets/whish.toml");
const PAGES: [&str; 9] = ["Appearance", "Text", "Window", "Tabs, panes", "Behavior", "Colors", "Keys", "Environment", "Shell"];
const KEYS_PAGE: usize = 6;
const SHELL_PAGE: usize = 8;
const LOGIN: &str = "login shell";
const OTHER: &str = "another command...";

/// The section in the file of whish, if the setting belongs there.
fn of_whish(section: &str) -> Option<&str> { if section == "whish" { Some("") } else { section.strip_prefix("whish.") } }

fn whish_path() -> PathBuf { config::default_path().parent().and_then(Path::parent).unwrap_or(Path::new("")).join("whish/config.toml") }

/// Shells on this computer, by name, each only once.
fn shells() -> Vec<String> {
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let more = ["bash", "fish", "zsh", "nu", "elvish", "xonsh", "ksh"];
    let dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
    let all = listed.lines().map(|l| l.trim().to_string()).filter(|l| l.starts_with('/')).chain(more.iter().filter_map(|n| dirs.iter().map(|d| d.join(n)).find(|p| config::is_program(p))).map(|p| p.to_string_lossy().into_owned()));
    let mut out: Vec<String> = vec![];
    for p in all {
        let name = p.rsplit('/').next().unwrap_or("").to_string();
        if !["sh", "rbash", "whish", "tmux", "screen", "nologin", "false"].contains(&name.as_str()) && config::is_program(Path::new(&p)) && !out.iter().any(|o| o.ends_with(&format!("/{name}"))) { out.push(p); }
    }
    out
}

/// One line of the current page.
enum Row { Setting(Setting), Color(String, String), Key(String, String, bool), Env(String, String), Alias(String, String), Add(&'static str) }

// ---- The config file --------------------------------------------------------------------------

struct Doc { path: PathBuf, text: String, doc: DocumentMut, error: Option<String>, undo: Vec<String>, saves: usize }

impl Doc {
    fn open(path: &Path) -> std::io::Result<Doc> {
        if !path.exists() {
            if let Some(dir) = path.parent() { std::fs::create_dir_all(dir.join("themes"))?; }
            std::fs::write(path, DEFAULT_CONFIG)?;
        }
        let mut d = Doc { path: path.into(), text: String::new(), doc: DocumentMut::new(), error: None, undo: vec![], saves: 0 };
        d.set_text(std::fs::read_to_string(path)?);
        Ok(d)
    }

    /// For a file that may not exist yet. It is only made when something in it changes.
    fn open_later(path: &Path, template: &str) -> Doc {
        let mut d = Doc { path: path.into(), text: String::new(), doc: DocumentMut::new(), error: None, undo: vec![], saves: 0 };
        d.set_text(std::fs::read_to_string(path).unwrap_or(template.into()));
        d
    }

    fn set_text(&mut self, text: String) {
        match text.parse::<DocumentMut>() {
            Ok(d) => { self.doc = d; self.error = None; }
            Err(e) => {
                let line = e.span().map_or(1, |s| text[..s.start.min(text.len())].matches('\n').count() + 1);
                self.error = Some(format!("Line {line}: {}", e.message().lines().next().unwrap_or("not valid TOML")));
            }
        }
        self.text = text;
    }

    /// Picks up changes made by other programs. Returns whether there were any.
    fn refresh(&mut self) -> bool {
        match std::fs::read_to_string(&self.path) {
            Ok(t) if t != self.text => { self.set_text(t); self.undo.clear(); true }
            _ => false,
        }
    }

    /// Replaces the file in one step, so that nobody ever sees half of it.
    fn write(&mut self, text: String) -> Result<(), String> {
        let real = self.path.canonicalize().unwrap_or_else(|_| self.path.clone());
        let temp = real.with_file_name(format!(".wisp-config-{}", std::process::id()));
        if let Some(d) = real.parent() { let _ = std::fs::create_dir_all(d); }
        let swap = || -> std::io::Result<()> {
            std::fs::write(&temp, &text)?;
            if let Ok(m) = std::fs::metadata(&real) { std::fs::set_permissions(&temp, m.permissions())?; }
            std::fs::rename(&temp, &real)
        };
        if swap().is_err() {
            let _ = std::fs::remove_file(&temp);
            std::fs::write(&real, &text).map_err(|e| format!("Cannot save: {e}"))?;
        }
        self.set_text(text);
        Ok(())
    }

    fn save(&mut self) -> Result<(), String> {
        let text = self.doc.to_string();
        if text == self.text { return Ok(()); }
        let old = self.text.clone();
        self.write(text)?;
        self.undo.push(old);
        self.saves += 1;
        Ok(())
    }

    fn table(&self, section: &str) -> Option<&dyn TableLike> {
        if section.is_empty() { Some(self.doc.as_table()) } else { self.doc.get(section)?.as_table_like() }
    }
    fn get(&self, section: &str, key: &str) -> Option<&Value> { self.table(section)?.get(key)?.as_value() }

    /// Sets or, with `None`, removes a value.
    fn put(&mut self, section: &str, key: &str, value: Option<Value>) -> Result<(), String> {
        self.refresh();
        if let Some(e) = &self.error { return Err(e.clone()); }
        let Some(value) = value else { self.remove(section, key); return self.save() };
        let table: &mut dyn TableLike = if section.is_empty() { self.doc.as_table_mut() } else {
            self.doc.entry(section).or_insert_with(|| Item::Table(Table::new())).as_table_like_mut()
                .ok_or_else(|| format!("\"{section}\" is not a section in your config file"))?
        };
        match table.get_mut(key).and_then(Item::as_value_mut) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = value;
                *old.decor_mut() = decor;
            }
            None => { table.insert(key, Item::Value(value)); }
        }
        self.save()
    }

    fn remove(&mut self, section: &str, key: &str) {
        let Some(table) = (if section.is_empty() { Some(self.doc.as_table_mut() as &mut dyn TableLike) } else { self.doc.get_mut(section).and_then(Item::as_table_like_mut) }) else { return };
        let keys: Vec<String> = table.iter().map(|(k, _)| k.to_string()).collect();
        let above = table.key(key).and_then(|k| k.leaf_decor().prefix()).and_then(|p| p.as_str()).unwrap_or("").to_string();
        table.remove(key);
        if !above.contains('#') { return; }
        // Comments above the line belong to the file, not to the value: hand them to what follows.
        let next = keys.iter().skip_while(|k| *k != key).nth(1).filter(|k| table.get(k).is_some_and(|i| i.is_value())).cloned();
        if let Some(n) = next && let Some(mut k) = table.key_mut(&n) {
            let own = k.leaf_decor().prefix().and_then(|p| p.as_str()).unwrap_or("").to_string();
            k.leaf_decor_mut().set_prefix(above + &own);
            return;
        }
        let at = if section.is_empty() { None } else { self.doc.get(section).and_then(Item::as_table).and_then(Table::position) };
        let after = self.doc.iter().filter_map(|(k, i)| Some((i.as_table()?.position()?, k.to_string()))).filter(|(p, _)| at.is_none_or(|a| *p > a)).min();
        if let Some((_, k)) = after && let Some(t) = self.doc.get_mut(&k).and_then(Item::as_table_mut) {
            let own = t.decor().prefix().and_then(|p| p.as_str()).unwrap_or("").to_string();
            t.decor_mut().set_prefix(above + &own);
        } else {
            let own = self.doc.trailing().as_str().unwrap_or("").to_string();
            self.doc.set_trailing(above + &own);
        }
    }
}

/// The value as shown to people: strings without quotes, lists as a command line.
fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.value().clone(),
        Value::Array(a) => a.iter().map(|v| quote(&plain(v))).collect::<Vec<_>>().join(" "),
        v => v.clone().decorated("", "").to_string(),
    }
}

fn quote(s: &str) -> String {
    if !s.is_empty() && !s.contains(|c: char| c.is_whitespace() || "'\"\\".contains(c)) { s.into() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// Splits a command line at spaces, except inside quotes.
fn words(s: &str) -> Result<Vec<String>, String> {
    let (mut out, mut word, mut open) = (vec![], None::<String>, None);
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (open, c) {
            (Some(q), c) if c == q => open = None,
            (None, '\'' | '"') => { open = Some(c); word.get_or_insert_default(); }
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(chars.next()),
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    if open.is_some() { return Err("A quote is not closed".into()); }
    out.extend(word);
    Ok(out)
}

/// Turns typed text into a value. `Ok(None)` means "back to the default".
fn parse_value(kind: Kind, text: &str) -> Result<Option<Value>, String> {
    let t = text.trim();
    if t.is_empty() { return Ok(None); }
    Ok(Some(match kind {
        Kind::Int { lo, hi, .. } => t.parse::<i64>().ok().filter(|n| (lo..=hi).contains(n)).ok_or(format!("Enter a whole number from {lo} to {hi}"))?.into(),
        Kind::Float { lo, hi, .. } => t.replace(',', ".").parse::<f64>().ok().filter(|n| (lo..=hi).contains(n)).ok_or(format!("Enter a number from {lo} to {hi}"))?.into(),
        Kind::Color => {
            let c = if t.starts_with('#') { t.to_string() } else { format!("#{t}") };
            parse_color(&c).ok_or("Enter a color like #ff8800")?;
            c.into()
        }
        Kind::Shell => match words(t)? { w if w.len() == 1 => w[0].as_str().into(), w => Value::Array(w.into_iter().collect::<Array>()) },
        Kind::Words => Value::Array(words(t)?.into_iter().collect::<Array>()),
        // Spaces around it can be wanted, as in a prompt.
        Kind::Text => text.into(),
        Kind::Ink => {
            let name = t.to_lowercase();
            if !COLOR_KEYS.contains(&name.as_str()) && !(t.len() == 7 && parse_color(t).is_some()) { return Err("Enter a name like green or bright_black, or a color like #ff8800".into()); }
            name.into()
        }
        _ => t.into(),
    }))
}

// ---- Input ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum In { Char(char), Ctrl(char), Enter, Esc, Tab, BackTab, Up, Down, Left, Right, Home, End, PageUp, PageDown, Backspace, Delete, Click(usize, usize), Wheel(bool) }

/// Takes complete keys off the front of `buf`. With `flush`, a lone ESC counts as the Escape key.
fn keys(buf: &mut Vec<u8>, flush: bool) -> Vec<In> {
    let (mut out, mut at) = (vec![], 0);
    while at < buf.len() {
        let b = &buf[at..];
        let (key, n) = match b[0] {
            0x1b if b.len() == 1 => if flush { (Some(In::Esc), 1) } else { break },
            0x1b if b[1] == b'[' || b[1] == b'O' => {
                let Some(len) = b[2..].iter().position(|c| (0x40..=0x7e).contains(c)).map(|i| i + 3) else { if flush { at = buf.len(); } break };
                let args = String::from_utf8_lossy(&b[2..len - 1]).to_string();
                let key = match (b[len - 1], args.split(';').next().unwrap_or("")) {
                    (b'A', _) => Some(In::Up), (b'B', _) => Some(In::Down), (b'C', _) => Some(In::Right), (b'D', _) => Some(In::Left),
                    (b'H', _) | (b'~', "1" | "7") => Some(In::Home), (b'F', _) | (b'~', "4" | "8") => Some(In::End),
                    (b'~', "5") => Some(In::PageUp), (b'~', "6") => Some(In::PageDown), (b'~', "3") => Some(In::Delete), (b'Z', _) => Some(In::BackTab),
                    (b'M', a) if a.starts_with('<') => {
                        let v: Vec<usize> = args[1..].split(';').filter_map(|n| n.parse().ok()).collect();
                        match v[..] { [0, x, y] => Some(In::Click(x.max(1) - 1, y.max(1) - 1)), [64, ..] => Some(In::Wheel(true)), [65, ..] => Some(In::Wheel(false)), _ => None }
                    }
                    _ => None,
                };
                (key, len)
            }
            0x1b => (None, 2),
            b'\r' | b'\n' => (Some(In::Enter), 1),
            b'\t' => (Some(In::Tab), 1),
            8 | 127 => (Some(In::Backspace), 1),
            c @ 1..=26 => (Some(In::Ctrl((c + 96) as char)), 1),
            0..=31 => (None, 1),
            c => {
                let n = match c { 0xf0.. => 4, 0xe0.. => 3, 0xc0.. => 2, _ => 1 };
                if b.len() < n { if flush { at = buf.len(); } break }
                (std::str::from_utf8(&b[..n]).ok().and_then(|s| s.chars().next()).map(In::Char), n)
            }
        };
        out.extend(key);
        at += n;
    }
    buf.drain(..at.min(buf.len()));
    out
}

// ---- Screen -----------------------------------------------------------------------------------

/// What happens with the text or entry picked in a popup.
#[derive(Clone)]
enum Goal { Find, Set(Setting), KeyName, KeyAction(String), EnvName, EnvValue(String), AliasName, AliasValue(String) }

enum Popup {
    Text { title: String, text: Vec<char>, at: usize, goal: Goal, error: Option<String> },
    List { title: String, all: Vec<String>, filter: String, at: usize, top: usize, goal: Goal },
}

struct Editor {
    doc: Doc,
    cfg: Config,
    defaults: DocumentMut,
    /// The settings of whish, and whether it is installed.
    whish: Doc,
    whish_defaults: DocumentMut,
    has_whish: bool,
    /// Which file each change was made in, true for that of whish.
    changes: Vec<bool>,
    page: usize,
    at: usize,
    top: usize,
    popup: Option<Popup>,
    note: Option<(String, bool)>,
    /// A theme is being shown before it is chosen.
    previewing: bool,
    reset_colors_at: Option<Instant>,
    size: (usize, usize),
    /// What a click on each screen row means.
    zones: Vec<(usize, Zone)>,
}
#[derive(Clone, Copy)]
enum Zone { Page(usize), Item(usize) }

const SIDE: usize = 16;
const HEAD: usize = 2;
const FOOT: usize = 4;

fn fit(s: &str, width: usize) -> String {
    let (mut out, mut w) = (String::new(), 0);
    let long = s.width() > width;
    for c in s.chars().filter(|c| !c.is_control()) {
        let n = c.width().unwrap_or(0);
        if w + n + long as usize > width { break; }
        out.push(c);
        w += n;
    }
    if long && width > 0 { out.push('…'); w += 1; }
    out + &" ".repeat(width.saturating_sub(w))
}

fn swatch(c: u32) -> String { format!("\x1b[48;2;{};{};{}m", c >> 16 & 255, c >> 8 & 255, c & 255) }

impl Editor {
    fn new(doc: Doc, whish: Doc, has_whish: bool, size: (usize, usize)) -> Editor {
        let cfg = Self::effective(&doc.path);
        let defaults = DEFAULT_CONFIG.parse().unwrap_or_default();
        let whish_defaults = WHISH_CONFIG.parse().unwrap_or_default();
        Editor { doc, cfg, defaults, whish, whish_defaults, has_whish, changes: vec![], page: 0, at: 0, top: 0, popup: None, note: None, previewing: false, reset_colors_at: None, size, zones: vec![] }
    }

    fn effective(path: &Path) -> Config { match Config::load(path, &[]) { Ok((c, _)) => c, Err((_, c)) => c } }

    /// The file that the current page is mostly about.
    fn file(&self) -> &Doc { if self.page == SHELL_PAGE && self.has_whish { &self.whish } else { &self.doc } }
    fn get(&self, section: &str, key: &str) -> Option<&Value> { match of_whish(section) { Some(s) => self.whish.get(s, key), None => self.doc.get(section, key) } }
    fn put(&mut self, section: &str, key: &str, v: Option<Value>) -> Result<(), String> {
        let own = of_whish(section);
        let doc = if own.is_some() { &mut self.whish } else { &mut self.doc };
        let before = doc.saves;
        let r = doc.put(own.unwrap_or(section), key, v);
        if doc.saves > before { self.changes.push(own.is_some()); }
        r
    }

    fn rows(&self) -> Vec<Row> {
        match self.page {
            0 => APPEARANCE.iter().copied().map(Row::Setting).collect(),
            1 => TEXT.iter().copied().map(Row::Setting).collect(),
            2 => WINDOW.iter().copied().map(Row::Setting).collect(),
            3 => TABS.iter().copied().map(Row::Setting).collect(),
            4 => BEHAVIOR.iter().copied().map(Row::Setting).collect(),
            5 => COLORS.iter().map(|(k, l)| Row::Color(k.to_string(), l.to_string()))
                .chain(NAMES.iter().map(|n| Row::Color(n.to_string(), n[..1].to_uppercase() + &n[1..])))
                .chain(NAMES.iter().map(|n| Row::Color(format!("bright_{n}"), format!("Bright {n}")))).collect(),
            KEYS_PAGE => {
                let mut own: Vec<(String, String)> = self.doc.table("keys").into_iter().flat_map(|t| t.iter())
                    .filter_map(|(k, v)| Some((k.to_string(), v.as_value().map(plain)?))).collect();
                let builtin: Vec<Row> = DEFAULT_KEYS.iter().map(|(k, a)| match own.iter().position(|o| parse_key(&o.0) == parse_key(k)) {
                    Some(i) => { let o = own.remove(i); Row::Key(o.0, o.1, true) }
                    None => Row::Key(k.to_string(), a.to_string(), false),
                }).collect();
                [Row::Add("Add a key...")].into_iter().chain(own.into_iter().map(|(k, a)| Row::Key(k, a, true))).chain(builtin).collect()
            }
            SHELL_PAGE if !self.has_whish => vec![Row::Setting(SHELL), Row::Add("whish is not installed")],
            SHELL_PAGE => [Row::Setting(SHELL)].into_iter().chain(WHISH.iter().copied().map(Row::Setting)).chain([Row::Add("Add an alias...")])
                .chain(self.whish.table("aliases").into_iter().flat_map(|t| t.iter()).filter_map(|(k, v)| Some(Row::Alias(k.to_string(), v.as_value().map(plain)?)))).collect(),
            _ => [Row::Add("Add a variable...")].into_iter().chain(self.doc.table("env").into_iter().flat_map(|t| t.iter())
                .filter_map(|(k, v)| Some(Row::Env(k.to_string(), v.as_value().map(plain)?)))).collect(),
        }
    }

    /// A color that follows from others unless it is set.
    fn extra(&self, key: &str) -> u32 {
        let t = &self.cfg.theme;
        let mix = crate::render::mix;
        t.more.by_name(key).unwrap_or_else(|| match key {
            "cursor_text" | "mark1_text" | "mark2_text" | "mark3_text" | "tab_active" => t.bg, "tab_active_text" | "border_active" => t.accent,
            "tab_bar" | "tab" => mix(t.bg, t.fg, 22), "tab_text" => mix(t.bg, t.fg, 150), "border" => mix(t.bg, t.fg, 60), "border_bell" | "mark2" => t.ansi[3], "mark1" => t.ansi[6], "mark3" => t.ansi[5],
            _ => t.fg,
        })
    }
    fn color(&self, key: &str) -> u32 {
        let t = &self.cfg.theme;
        let ansi = |k: &str| NAMES.iter().position(|n| *n == k).unwrap_or(0);
        match key {
            "foreground" => t.fg, "background" => t.bg, "cursor" => t.cursor, "selection" => t.selection, "accent" => t.accent,
            k if EXTRA.contains(&k) => self.extra(k),
            k => k.strip_prefix("bright_").map_or_else(|| t.ansi[ansi(k)], |k| t.ansi[ansi(k) + 8]),
        }
    }

    fn default_of(&self, s: &Setting) -> Option<Value> {
        let (defaults, section) = match of_whish(s.section) { Some(o) => (&self.whish_defaults, o), None => (&self.defaults, s.section) };
        let t = if section.is_empty() { Some(defaults.as_table() as &dyn TableLike) } else { defaults.get(section)?.as_table_like() };
        t?.get(s.key)?.as_value().map(|v| v.clone().decorated(" ", ""))
    }
    fn value_of(&self, s: &Setting) -> Option<Value> { self.get(s.section, s.key).cloned().or_else(|| self.default_of(s)) }

    /// Label, value, and whether the user changed it.
    fn describe(&self, r: &Row) -> (String, String, bool) {
        match r {
            Row::Setting(s) => {
                let (now, default) = (self.value_of(s).map(|v| plain(&v)), self.default_of(s).map(|v| plain(&v)));
                let same = now == default || (now.as_ref().and_then(|n| n.parse::<f64>().ok()).is_some_and(|n| default.as_ref().and_then(|d| d.parse().ok()) == Some(n)));
                let now = match (s.kind, now.unwrap_or_default()) {
                    (Kind::Shell, n) if n == "login" => "your login shell".into(),
                    (Kind::Shell, n) if n == "whish" && !self.has_whish => "your login shell (whish is not installed)".into(),
                    (Kind::Words, n) if n.is_empty() => "nothing".into(),
                    (Kind::Text, n) if n.starts_with(' ') || n.ends_with(' ') => format!("\"{n}\""),
                    (_, n) => n,
                };
                (s.label.into(), now, !same)
            }
            Row::Color(k, l) => (l.clone(), format!("#{:06x}", self.color(k)), self.doc.get("colors", k).is_some()),
            Row::Key(k, a, own) => (k.clone(), a.escape_debug().to_string(), *own),
            Row::Env(k, v) | Row::Alias(k, v) => (k.clone(), v.clone(), false),
            Row::Add(l) => (l.to_string(), String::new(), false),
        }
    }

    fn help(&self, r: &Row) -> (String, &'static str) {
        match r {
            Row::Setting(s) => (s.help.into(), match s.kind {
                Kind::Bool => "Enter: switch", Kind::Int { .. } | Kind::Float { .. } => "Left/Right: change   Enter: type a number",
                Kind::Choice(_) => "Left/Right: change   Enter: choose", Kind::Theme => "Left/Right: next theme   Enter: choose", Kind::Shell | Kind::Font => "Enter: choose", _ => "Enter: change",
            }),
            Row::Color(..) => ("Overrides this one color of the theme.".into(), "Enter: type a color"),
            Row::Key(_, a, own) => (match (a.as_str(), own) {
                ("none", _) => "Turned off, so programs receive this key.".into(),
                (_, true) => "Set by you.".into(), _ => "Built in.".into(),
            }, "Enter: change action   d: turn off   a: add"),
            Row::Env(..) => ("Given to programs in new tabs.".into(), "Enter: change   d: delete   a: add"),
            Row::Alias(..) => ("A short name for a command in whish.".into(), "Enter: change   d: delete   a: add"),
            Row::Add(_) if self.page == SHELL_PAGE && !self.has_whish => ("Get it with: curl -fsSL https://raw.githubusercontent.com/AaronYTDev/whish/main/install.sh | sh".into(), ""),
            Row::Add(_) if self.page == SHELL_PAGE => ("A short name for a command in whish.".into(), "Enter: add"),
            Row::Add(_) => (if self.page == KEYS_PAGE { "Runs an action, types text or starts a program." } else { "Given to programs in new tabs." }.into(), "Enter: add"),
        }
    }

    fn say(&mut self, r: Result<(), String>, ok: &str) {
        self.note = Some(match r { Ok(()) => (ok.into(), false), Err(e) => (e, true) });
        self.cfg = Self::effective(&self.doc.path);
    }

    fn clamp(&mut self) {
        self.at = self.at.min(self.rows().len().saturating_sub(1));
        let room = self.size.1.saturating_sub(HEAD + FOOT).max(1);
        self.top = self.top.min(self.at).max((self.at + 1).saturating_sub(room));
        // An open list has one line less, for its title.
        let room = self.size.1.saturating_sub(HEAD + FOOT + 1).max(1);
        if let Some(Popup::List { at, top, .. }) = &mut self.popup { *top = (*top).min(*at).max((*at + 1).saturating_sub(room)); }
    }

    fn go(&mut self, page: usize) { self.page = page % PAGES.len(); (self.at, self.top, self.note) = (0, 0, None); }

    // ---- Changing things ------------------------------------------------------------------------

    fn apply(&mut self, s: &Setting, v: Option<Value>) {
        // Resetting writes the default, so that the line and the comments around it stay.
        let v = v.or_else(|| self.get(s.section, s.key).and(self.default_of(s)));
        let r = self.put(s.section, s.key, v);
        let note = match s.key { _ if of_whish(s.section).is_some() => "Saved. Used from the next prompt on.", "shell" => "Saved. Used for new tabs.", "columns" | "rows" => "Saved. Used for new windows.", _ => "Saved." };
        self.say(r, note);
    }

    fn step(&mut self, s: &Setting, up: bool) {
        let now = self.value_of(s);
        let number = |v: &Value| v.as_float().or(v.as_integer().map(|i| i as f64));
        let next: Value = match s.kind {
            Kind::Bool => (!now.and_then(|v| v.as_bool()).unwrap_or(false)).into(),
            Kind::Int { lo, hi, step } => {
                let n = now.and_then(|v| v.as_integer()).unwrap_or(lo);
                (if up { n / step * step + step } else { (n - 1).div_euclid(step) * step }).clamp(lo, hi).into()
            }
            Kind::Float { lo, hi, step } => {
                let n = now.as_ref().and_then(number).unwrap_or(lo) / step;
                let n = if up { (n + 1e-6).floor() + 1.0 } else { (n - 1e-6).ceil() - 1.0 } * step;
                ((n * 1000.0).round() / 1000.0).clamp(lo, hi).into()
            }
            Kind::Choice(_) | Kind::Theme => {
                let all = self.choices(s.kind);
                let i = all.iter().position(|c| now.as_ref().is_some_and(|v| plain(v) == *c)).unwrap_or(0);
                all[(i + if up { 1 } else { all.len() - 1 }) % all.len()].as_str().into()
            }
            _ => return,
        };
        self.apply(s, Some(next));
    }

    fn choices(&self, kind: Kind) -> Vec<String> {
        match kind {
            Kind::Choice(c) => c.iter().map(|s| s.to_string()).collect(),
            Kind::Theme => config::theme_names(&self.doc.path),
            Kind::Font => {
                let scanned = || crate::fontscan::monospace().join("\n").into_bytes();
                let out = std::process::Command::new("fc-list").args([":spacing=mono", "family"]).output().map_or_else(|_| scanned(), |o| o.stdout);
                let mut v: Vec<String> = String::from_utf8_lossy(&out).lines().filter_map(|l| l.split(',').next()).map(|l| l.trim().replace('\\', ""))
                    .filter(|l| !l.is_empty()).collect();
                v.sort();
                v.dedup();
                v.insert(0, "monospace".into());
                v
            }
            Kind::Shell => self.has_whish.then_some("whish").into_iter().chain([LOGIN]).map(String::from).chain(shells()).chain([OTHER.to_string()]).collect(),
            _ => vec![],
        }
    }

    fn list(&mut self, title: &str, all: Vec<String>, now: &str, goal: Goal) {
        let at = all.iter().position(|a| a == now).unwrap_or(0);
        self.popup = Some(Popup::List { title: title.into(), all, filter: String::new(), at, top: 0, goal });
    }
    fn text(&mut self, title: &str, now: &str, goal: Goal) {
        let text: Vec<char> = now.chars().collect();
        self.popup = Some(Popup::Text { title: title.into(), at: text.len(), text, goal, error: None });
    }

    /// Every setting, as its page, name and key, with where it is.
    fn places(&mut self) -> Vec<(String, usize, usize)> {
        let was = self.page;
        let mut out = vec![];
        for page in 0..PAGES.len() {
            self.page = page;
            out.extend(self.rows().iter().enumerate().filter_map(|(i, r)| match r {
                Row::Setting(s) => Some((format!("{}  ({}: {})", s.label, PAGES[page], s.key), page, i)),
                Row::Color(k, l) => Some((format!("{l}  ({}: {k})", PAGES[page]), page, i)),
                _ => None,
            }));
        }
        self.page = was;
        out
    }

    fn activate(&mut self) {
        self.note = None;
        let rows = self.rows();
        let Some(row) = rows.get(self.at) else { return };
        match row {
            Row::Setting(s) => {
                let now = self.value_of(s).map(|v| plain(&v)).unwrap_or_default();
                match s.kind {
                    Kind::Bool => self.step(s, true),
                    Kind::Shell => {
                        let all = self.choices(s.kind);
                        let at = if now == "login" || (now == "whish" && !self.has_whish) { LOGIN.to_string() }
                            else { all.iter().find(|a| **a == now || a.ends_with(&format!("/{now}"))).cloned().unwrap_or(OTHER.into()) };
                        self.list(s.label, all, &at, Goal::Set(*s));
                    }
                    Kind::Choice(_) | Kind::Theme | Kind::Font => { let all = self.choices(s.kind); self.list(s.label, all, &now, Goal::Set(*s)); }
                    _ => self.text(s.label, &now, Goal::Set(*s)),
                }
            }
            Row::Color(k, l) => {
                // Settings need names that live as long as the program; look ours up.
                let name = COLORS.iter().map(|c| c.0).chain(COLOR_KEYS.iter().copied()).find(|n| n == k).unwrap_or("accent");
                self.text(l, &format!("#{:06x}", self.color(k)), Goal::Set(set("colors", name, "", Kind::Color, "")));
            }
            Row::Key(k, a, _) => self.pick_action(k.clone(), a),
            Row::Env(k, v) => self.text(k, v, Goal::EnvValue(k.clone())),
            Row::Alias(k, v) => self.text(k, v, Goal::AliasValue(k.clone())),
            Row::Add(_) => self.add(),
        }
    }

    fn add(&mut self) {
        match self.page {
            KEYS_PAGE => self.text("Key, like ctrl+shift+g or alt+f5", "", Goal::KeyName),
            7 => self.text("Name of the variable", "", Goal::EnvName),
            SHELL_PAGE if self.has_whish => self.text("Short name", "", Goal::AliasName),
            _ => {}
        }
    }

    fn pick_action(&mut self, key: String, now: &str) {
        let mut all: Vec<String> = ["send:TEXT", "run:COMMAND", "tab:NUMBER", "new_tab:COMMAND", "split_right:COMMAND", "split_down:COMMAND", "theme:NAME", "layout:NAME", "set:KEY=VALUE"].iter().map(|s| s.to_string()).collect();
        all.extend(ACTIONS.iter().map(|s| s.to_string()));
        let own = !now.is_empty() && !all.iter().any(|a| a == now);
        if own { all.insert(0, now.into()); }
        self.list(&format!("Action for {key}"), all, now, Goal::KeyAction(key));
    }

    fn delete(&mut self) {
        let rows = self.rows();
        let (r, note) = match rows.get(self.at) {
            // Deleting a built-in key means turning it off.
            Some(Row::Key(k, _, own)) => {
                let builtin = DEFAULT_KEYS.iter().any(|d| parse_key(d.0) == parse_key(k));
                (self.put("keys", k, if builtin || !own { Some("none".into()) } else { None }), if builtin { "Turned off. r brings it back." } else { "Deleted. u undoes it." })
            }
            Some(Row::Env(k, _)) => (self.put("env", k, None), "Deleted. u undoes it."),
            Some(Row::Alias(k, _)) => (self.put("whish.aliases", k, None), "Deleted. u undoes it."),
            _ => return,
        };
        self.say(r, note);
    }

    fn reset(&mut self) {
        let rows = self.rows();
        let r = match rows.get(self.at) {
            Some(Row::Setting(s)) => match self.default_of(s) { Some(_) => return self.apply(s, None), None => self.put(s.section, s.key, None) },
            Some(Row::Color(k, _)) => self.put("colors", k, None),
            Some(Row::Key(k, _, true)) => self.put("keys", k, None),
            _ => return,
        };
        self.say(r, "Back to the default.");
    }

    fn undo(&mut self) {
        while let Some(own) = self.changes.pop() {
            let doc = if own { &mut self.whish } else { &mut self.doc };
            // Changes from outside make the older texts worthless.
            let Some(t) = doc.undo.pop() else { continue };
            let r = doc.write(t);
            return self.say(r, "Undone.");
        }
        self.note = Some(("Nothing to undo.".into(), false));
    }

    /// Finishes a popup. Text that makes no sense keeps it open, with an explanation.
    fn accept(&mut self, goal: Goal, value: String) -> Result<(), String> {
        match goal {
            Goal::Find => if let Some((_, page, at)) = self.places().into_iter().find(|p| p.0 == value) { self.go(page); self.at = at; },
            Goal::Set(s) if s.kind == Kind::Color => {
                let v = parse_value(s.kind, &value)?;
                let r = self.put(s.section, s.key, v);
                self.say(r, "Saved.");
            }
            Goal::Set(s) if s.kind == Kind::Shell && value == OTHER => {
                let now = self.value_of(&s).map(|v| plain(&v)).filter(|n| n != "whish" && n != "login").unwrap_or_default();
                self.text("Command, like fish -l", &now, Goal::Set(s));
            }
            Goal::Set(s) if s.kind == Kind::Shell && value == LOGIN => self.apply(&s, Some("login".into())),
            Goal::Set(s) => {
                let v = parse_value(s.kind, &value)?;
                if v.is_none() && self.default_of(&s).is_none() { let r = self.put(s.section, s.key, None); self.say(r, "Saved."); }
                else { self.apply(&s, v); }
            }
            Goal::KeyName => {
                let k = value.trim().to_lowercase();
                parse_keys(&k, "ctrl+shift").ok_or("Write it like ctrl+shift+g, alt+f5, super+enter or ctrl+a>c")?;
                // Changing a key that exists must not add a second line for it.
                let known = self.rows().into_iter().find_map(|r| match r { Row::Key(n, a, _) if parse_keys(&n, "ctrl+shift") == parse_keys(&k, "ctrl+shift") => Some((n, a)), _ => None });
                let (k, now) = known.unwrap_or((k, String::new()));
                self.pick_action(k, &now);
            }
            Goal::KeyAction(k) => {
                let hint = match value.as_str() { "send:TEXT" => Some("send:"), "run:COMMAND" => Some("run:"), "tab:NUMBER" => Some("tab:"), _ => None };
                if let Some(h) = hint {
                    self.text(&format!("Action for {k}{}", if h == "send:" { "   (\\n is Enter, \\e is Escape)" } else { "" }), h, Goal::KeyAction(k));
                    return Ok(());
                }
                if ["send:", "run:"].contains(&value.trim()) { return Err("Write something after the colon".into()); }
                let action = if value.starts_with("send:") { unescape(&value) } else { value.trim().into() };
                parse_action(&action).ok_or("There is no such action")?;
                let r = self.put("keys", &k, Some(action.into()));
                self.say(r, "Saved.");
            }
            Goal::EnvName => {
                let k = value.trim().to_string();
                if k.is_empty() || k.contains(|c: char| c == '=' || c.is_whitespace() || c.is_control()) { return Err("A name cannot be empty or contain spaces or =".into()); }
                let now = self.doc.get("env", &k).map(plain).unwrap_or_default();
                self.text(&k.clone(), &now, Goal::EnvValue(k));
            }
            Goal::AliasName => {
                let k = value.trim().to_string();
                if k.is_empty() || k.contains(|c: char| c.is_whitespace() || c.is_control() || "=|&;<>()'\"\\$`".contains(c)) { return Err("Use a single word without special characters".into()); }
                let now = self.get("whish.aliases", &k).map(plain).unwrap_or_default();
                self.text(&format!("Command for {k}"), &now, Goal::AliasValue(k));
            }
            Goal::AliasValue(k) => {
                if value.trim().is_empty() { return Err("Write a command, or press Esc".into()); }
                let r = self.put("whish.aliases", &k, Some(value.into()));
                self.say(r, "Saved. Used from the next prompt on.");
            }
            Goal::EnvValue(k) => { let r = self.put("env", &k, Some(value.into())); self.say(r, "Saved. Used for new tabs."); }
        }
        Ok(())
    }

    fn popup_key(&mut self, k: In) {
        let room = self.list_room();
        let rows = self.filtered();
        let Some(p) = &mut self.popup else { return };
        let mut chosen = None;
        match p {
            Popup::Text { text, at, error, .. } => {
                if k != In::Enter { *error = None; }
                match k {
                    In::Esc | In::Ctrl('c') => { self.popup = None; return; }
                    In::Char(c) => { text.insert(*at, c); *at += 1; }
                    In::Backspace if *at > 0 => { *at -= 1; text.remove(*at); }
                    In::Delete if *at < text.len() => { text.remove(*at); }
                    In::Left => *at = at.saturating_sub(1),
                    In::Right => *at = (*at + 1).min(text.len()),
                    In::Home | In::Ctrl('a') => *at = 0,
                    In::End | In::Ctrl('e') => *at = text.len(),
                    In::Ctrl('u') => { text.drain(..*at); *at = 0; }
                    In::Enter => chosen = Some(text.iter().collect::<String>()),
                    _ => {}
                }
            }
            Popup::List { filter, at, top, .. } => {
                let last = rows.len().saturating_sub(1);
                match k {
                    In::Esc | In::Ctrl('c') => { self.popup = None; return; }
                    In::Up | In::Wheel(true) => *at = at.saturating_sub(1),
                    In::Down | In::Wheel(false) => *at = (*at + 1).min(last),
                    In::PageUp => *at = at.saturating_sub(room),
                    In::PageDown => *at = (*at + room).min(last),
                    In::Home => *at = 0,
                    In::End => *at = last,
                    In::Char(c) => { filter.push(c); (*at, *top) = (0, 0); }
                    In::Backspace => { filter.pop(); (*at, *top) = (0, 0); }
                    In::Enter => chosen = rows.get(*at).cloned(),
                    In::Click(_, y) => if let Some((_, Zone::Item(i))) = self.zones.iter().find(|z| z.0 == y) { *at = *i; chosen = rows.get(*i).cloned(); },
                    _ => {}
                }
            }
        }
        if let Some(v) = chosen {
            let Some(p) = self.popup.take() else { return };
            let goal = match &p { Popup::Text { goal, .. } | Popup::List { goal, .. } => goal.clone() };
            if let Err(e) = self.accept(goal, v) {
                self.popup = Some(p);
                if let Some(Popup::Text { error, .. }) = &mut self.popup { *error = Some(e); }
            }
        }
    }

    /// Handles a key. Returns false to quit.
    fn key(&mut self, k: In) -> bool {
        if self.popup.is_some() { self.popup_key(k); return true; }
        if self.file().error.is_some() && !matches!(k, In::Tab | In::BackTab | In::Char('1'..='9')) { return !matches!(k, In::Char('q') | In::Esc | In::Ctrl('c')); }
        let n = self.rows().len();
        match k {
            In::Char('q') | In::Esc | In::Ctrl('c') => return false,
            In::Tab => self.go(self.page + 1),
            In::BackTab => self.go(self.page + PAGES.len() - 1),
            In::Char(c @ '1'..='9') => self.go(c as usize - '1' as usize),
            In::Up | In::Char('k') | In::Wheel(true) => { self.at = self.at.saturating_sub(1); self.note = None; }
            In::Down | In::Char('j') | In::Wheel(false) => { self.at = (self.at + 1).min(n.saturating_sub(1)); self.note = None; }
            In::PageUp => self.at = self.at.saturating_sub(10),
            In::PageDown => self.at = (self.at + 10).min(n.saturating_sub(1)),
            In::Home => self.at = 0,
            In::End => self.at = n.saturating_sub(1),
            In::Left | In::Right | In::Char('h' | 'l') => if let Some(Row::Setting(s)) = self.rows().get(self.at) { self.step(s, matches!(k, In::Right | In::Char('l'))); },
            In::Enter | In::Char(' ') => self.activate(),
            In::Char('/') | In::Ctrl('f') => { let all = self.places().into_iter().map(|p| p.0).collect(); self.list("Find a setting", all, "", Goal::Find); }
            In::Char('a') => self.add(),
            In::Char('d') | In::Delete => self.delete(),
            In::Char('r') => self.reset(),
            In::Char('u') | In::Ctrl('z') => self.undo(),
            In::Click(x, y) => {
                let side = self.side();
                let hit = self.zones.iter().filter(|z| z.0 == y).map(|z| z.1).find(|z| matches!(z, Zone::Page(_)) == (x < side));
                match hit {
                    Some(Zone::Page(p)) => self.go(p),
                    // The first click selects, the next one changes.
                    Some(Zone::Item(i)) if i == self.at => self.activate(),
                    Some(Zone::Item(i)) => { self.at = i; self.note = None; }
                    None => {}
                }
            }
            _ => {}
        }
        true
    }

    // ---- Drawing --------------------------------------------------------------------------------

    fn side(&self) -> usize { if self.size.0 >= 56 { SIDE } else { 0 } }
    fn list_room(&self) -> usize { self.size.1.saturating_sub(HEAD + FOOT + 1).max(1) }

    fn filtered(&self) -> Vec<String> {
        let Some(Popup::List { all, filter, .. }) = &self.popup else { return vec![] };
        let f = filter.to_lowercase();
        all.iter().filter(|a| a.to_lowercase().contains(&f)).cloned().collect()
    }

    fn draw(&mut self) -> String {
        self.clamp();
        self.zones.clear();
        let ((cols, height), side) = (self.size, self.side());
        let width = cols.saturating_sub(side + 2);
        let room = height.saturating_sub(HEAD + FOOT);
        let mut lines: Vec<String> = vec![];
        let mut cursor = None;
        let (mut help, mut hint, mut footer) = (String::new(), String::new(), "Tab: next page   /: find   r: reset   u: undo   e: open file   q: quit");
        if let Some(e) = &self.file().error {
            for l in ["The config file has a mistake, so it cannot be edited here.", e, "", "Press e to open the file and fix it, or q to quit."] { lines.push(fit(l, width)); }
            footer = "e: open file   q: quit";
        } else if let Some(p) = &self.popup {
            match p {
                Popup::Text { title, text, at, error, .. } => {
                    lines.push(format!("\x1b[1m{}\x1b[m", fit(title, width)));
                    lines.push(String::new());
                    // Scroll sideways so that the cursor stays in view.
                    let start = (*at + 1).saturating_sub(width.saturating_sub(4).max(1));
                    let shown: String = text[start..].iter().collect();
                    let before: String = text[start..*at].iter().collect();
                    lines.push(format!("\x1b[34m>\x1b[m {}", fit(&shown, width.saturating_sub(2))));
                    cursor = Some((side + 2 + 2 + before.width(), HEAD + 2));
                    if let Goal::Set(Setting { kind: Kind::Color, .. }) = &p.goal() && let Ok(Some(v)) = parse_value(Kind::Color, &text.iter().collect::<String>()) {
                        lines.push(String::new());
                        lines.push(format!("  {}          \x1b[m", swatch(parse_color(&plain(&v)).unwrap_or(0))));
                    }
                    if let Some(e) = error { lines.push(String::new()); lines.push(format!("\x1b[31m{}\x1b[m", fit(e, width))); }
                    footer = "Enter: save   Esc: cancel";
                    hint = if matches!(p.goal(), Goal::Set(_)) { "Leave it empty to go back to the default.".into() } else { String::new() };
                }
                Popup::List { title, filter, at, top, goal, .. } => {
                    let rows = self.filtered();
                    lines.push(format!("\x1b[1m{}\x1b[m  \x1b[2m{}\x1b[m", title, fit(&if filter.is_empty() { "type to search".into() } else { format!("search: {filter}") }, width.saturating_sub(title.width() + 2))));
                    let theme = matches!(goal, Goal::Set(Setting { kind: Kind::Theme, .. }));
                    for (i, r) in rows.iter().enumerate().skip(*top).take(room.saturating_sub(1)) {
                        self.zones.push((HEAD + lines.len(), Zone::Item(i)));
                        let (on, off) = if i == *at { ("\x1b[7m", "\x1b[m") } else { ("", "") };
                        if theme && width >= 50 {
                            let t = config::load_theme(r, &self.doc.path, &mut vec![]);
                            let bar: String = t.ansi[1..7].iter().chain(&t.ansi[9..15]).map(|c| swatch(*c) + "  ").collect();
                            let ink = |c: u32| format!("\x1b[38;2;{};{};{}m", c >> 16, c >> 8 & 255, c & 255);
                            lines.push(format!("{on} {}{off} {}{} $ {}wisp {bar}\x1b[m", fit(r, 20), swatch(t.bg), ink(t.accent), ink(t.fg)));
                        } else { lines.push(format!("{on} {}{off}", fit(r, width.saturating_sub(1)))); }
                    }
                    if rows.is_empty() { lines.push("\x1b[2m No match\x1b[m".into()); }
                    footer = "Enter: choose   Esc: cancel";
                }
            }
        } else {
            let rows = self.rows();
            let label = (width / 2).min(26);
            for (i, r) in rows.iter().enumerate().skip(self.top).take(room) {
                self.zones.push((HEAD + lines.len(), Zone::Item(i)));
                let (l, mut v, own) = self.describe(r);
                if let Row::Setting(Setting { kind: Kind::Bool, .. }) = r { v = if v == "true" { "[x] on".into() } else { "[ ] off".into() }; }
                let mark = if own { "*" } else { " " };
                let chip = if let Row::Color(k, _) = r { swatch(self.color(k)) + "    \x1b[m " } else { String::new() };
                let rest = width.saturating_sub(label + 3 + if chip.is_empty() { 0 } else { 5 });
                let v = fit(&v, rest);
                lines.push(if i == self.at { format!("\x1b[7m {} \x1b[27m{mark}{chip}\x1b[1m{v}\x1b[m", fit(&l, label)) } else { format!(" {} \x1b[33m{mark}\x1b[m{chip}{v}", fit(&l, label)) });
            }
            if let Some(r) = rows.get(self.at) { let (a, b) = self.help(r); (help, hint) = (a, b.into()); }
        }
        let title = " wisp settings";
        let mut path = self.file().path.to_string_lossy().into_owned();
        if let Some(p) = std::env::var("HOME").ok().filter(|h| h.len() > 1).and_then(|h| path.strip_prefix(&h).map(|p| format!("~{p}"))) { path = p; }
        // The end of a long path matters most.
        let over = path.chars().count().saturating_sub(cols.saturating_sub(title.len() + 3));
        if over > 0 { path = "…".chars().chain(path.chars().skip(over + 1)).collect(); }
        let mut out = String::from("\x1b[?2026h\x1b[?25l\x1b[H");
        out += &format!("\x1b[1m{title}\x1b[m  \x1b[2m{}\x1b[m\x1b[K\r\n\x1b[K", fit(&path, cols.saturating_sub(title.len() + 3)));
        for y in 0..room {
            out += "\r\n";
            if side > 0 {
                let name = PAGES.get(y).copied().unwrap_or("");
                if !name.is_empty() { self.zones.push((HEAD + y, Zone::Page(y))); }
                out += &if y == self.page { format!("\x1b[1;34m {} \x1b[m", fit(&format!("> {name}"), side - 2)) } else { format!(" {} ", fit(&format!("  {name}"), side - 2)) };
                out += "\x1b[2m│\x1b[m ";
            }
            if let Some(l) = lines.get(y) { out += l; }
            out += "\x1b[K";
        }
        let paged = if side == 0 { format!("[{}/{}] {}: ", self.page + 1, PAGES.len(), PAGES[self.page]) } else { String::new() };
        let status = match &self.note { Some((n, bad)) => format!("\x1b[{}m{}\x1b[m", if *bad { 31 } else { 32 }, fit(n, cols.saturating_sub(2))), None => fit(&hint, cols.saturating_sub(2)) };
        let foot = [String::new(), fit(&(paged + &help), cols.saturating_sub(2)), status, format!("\x1b[2m{}\x1b[m", fit(footer, cols.saturating_sub(2)))];
        for f in foot.iter().take(height.saturating_sub(HEAD)) { out += &format!("\r\n {f}\x1b[K"); }
        out += "\x1b[J";
        if let Some((x, y)) = cursor { out += &format!("\x1b[{};{}H\x1b[?25h", y + 1, x + 1); }
        out += &self.preview();
        out + "\x1b[?2026l"
    }

    /// While choosing a theme, shows this whole tab in the highlighted one.
    fn preview(&mut self) -> String {
        let theme = match &self.popup {
            Some(Popup::List { at, goal: Goal::Set(Setting { kind: Kind::Theme, .. }), .. }) => self.filtered().get(*at).cloned(),
            _ => None,
        };
        let Some(name) = theme else {
            // A chosen theme takes a moment to load; going back at once would flicker.
            if std::mem::take(&mut self.previewing) { self.reset_colors_at = Some(Instant::now() + Duration::from_millis(400)); }
            return String::new();
        };
        self.previewing = true;
        self.reset_colors_at = None;
        let t = config::load_theme(&name, &self.doc.path, &mut vec![]);
        let rgb = |c: u32| format!("rgb:{:02x}/{:02x}/{:02x}", c >> 16 & 255, c >> 8 & 255, c & 255);
        let mut s: String = t.ansi.iter().enumerate().map(|(i, c)| format!("\x1b]4;{i};{}\x1b\\", rgb(*c))).collect();
        for (n, c) in [(10, t.fg), (11, t.bg), (12, t.cursor)] { s += &format!("\x1b]{n};{}\x1b\\", rgb(c)); }
        s
    }
}

impl Popup { fn goal(&self) -> &Goal { match self { Popup::Text { goal, .. } | Popup::List { goal, .. } => goal } } }

const COLOR_KEYS: [&str; 16] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white", "bright_black", "bright_red", "bright_green",
    "bright_yellow", "bright_blue", "bright_magenta", "bright_cyan", "bright_white"];

fn unescape(s: &str) -> String {
    let (mut out, mut it) = (String::new(), s.chars());
    while let Some(c) = it.next() {
        if c != '\\' { out.push(c); continue; }
        match it.next() {
            Some('n') => out.push('\n'), Some('r') => out.push('\r'), Some('t') => out.push('\t'), Some('e') => out.push('\x1b'),
            // As shown by escape_debug, e.g. \u{1b}
            Some('u') => {
                let hex: String = it.by_ref().skip_while(|c| *c == '{').take_while(|c| *c != '}').collect();
                out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
            }
            Some(c) => out.push(c),
            None => out.push('\\'),
        }
    }
    out
}

const ENTER: &[u8] = b"\x1b[22;0t\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b]0;Settings\x07";
const RESET_COLORS: &str = "\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";
const LEAVE: &[u8] = b"\x1b[?1006l\x1b[?1000l\x1b[?25h\x1b[?1049l\x1b[23;0t";

/// Opens the file in the user's own text editor.
fn open_file(tty: &Tty, path: &Path) -> Result<(), String> {
    let exists = |n: &str| std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| d.join(n).is_file());
    let own = ["VISUAL", "EDITOR"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.trim().is_empty());
    let editor = own.or_else(|| ["nano", "vim", "vi", "micro", "emacs"].iter().find(|e| exists(e)).map(|e| e.to_string())).ok_or("No text editor found; set $EDITOR")?;
    let _ = tty.write(LEAVE);
    tty.restore();
    // Through the shell, because $EDITOR may contain arguments.
    let status = std::process::Command::new("sh").arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(path).status();
    tty.raw();
    let _ = tty.write(ENTER);
    match status { Ok(s) if s.success() => Ok(()), Ok(s) => Err(format!("{editor} ended with {s}")), Err(e) => Err(format!("{editor}: {e}")) }
}

extern "C" fn on_resize(_: libc::c_int) {}

/// `wisp shell COMMAND`
pub fn set_shell(path: &Path, command: &[String]) -> i32 {
    let fail = |e: String| { eprintln!("wisp shell: {e}"); 1 };
    let name = command[0].as_str();
    let special = command.len() == 1 && name == "login";
    let found = match name {
        "whish" => config::find_whish().is_some(),
        n if n.contains('/') => config::is_program(Path::new(n)),
        n => std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| config::is_program(&d.join(n))),
    };
    if !special && !found { return fail(format!("{name} is not installed")); }
    let value = match command { [one] => one.as_str().into(), all => Value::Array(all.iter().map(String::as_str).collect::<Array>()) };
    match Doc::open(path).map_err(|e| e.to_string()).and_then(|mut d| d.put("", "shell", Some(value))) {
        Ok(()) => { println!("New tabs use {}.", if special { "your login shell".into() } else { command.join(" ") }); 0 }
        Err(e) => fail(e),
    }
}

pub fn run(path: &Path, choose_shell: bool) -> i32 {
    let fail = |e: String| { eprintln!("wisp config: {e}"); 1 };
    let tty = match Tty::open() { Ok(t) => t, Err(e) => return fail(format!("needs a terminal: {e}")) };
    let doc = match Doc::open(path) { Ok(d) => d, Err(e) => { drop(tty); return fail(format!("{}: {e}", path.display())); } };
    // The handler does nothing; the signal just ends the wait below, so that the new size is seen.
    // SAFETY: an empty handler is safe to run at any time.
    unsafe { libc::signal(libc::SIGWINCH, on_resize as extern "C" fn(libc::c_int) as libc::sighandler_t); }
    let size = |t: &Tty| { let d = t.size(); (d.cols, d.rows) };
    let mut ed = Editor::new(doc, Doc::open_later(&whish_path(), WHISH_CONFIG), config::find_whish().is_some(), size(&tty));
    if choose_shell { ed.go(SHELL_PAGE); ed.activate(); }
    let _ = tty.write(ENTER);
    let mut buf = vec![];
    'main: loop {
        ed.size = size(&tty);
        if tty.write(ed.draw().as_bytes()).is_err() { break; }
        let wait = if !buf.is_empty() { Duration::from_millis(40) } else {
            ed.reset_colors_at.map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()))
        };
        let Ok(more) = tty.read(&mut buf, wait) else { break };
        if ed.reset_colors_at.is_some_and(|t| t <= Instant::now()) { ed.reset_colors_at = None; let _ = tty.write(RESET_COLORS.as_bytes()); }
        ed.whish.refresh();
        if ed.doc.refresh() { ed.cfg = Editor::effective(&ed.doc.path); }
        for k in keys(&mut buf, !more) {
            if k == In::Char('e') && ed.popup.is_none() {
                let file = ed.file();
                let (path, text) = (file.path.clone(), file.text.clone());
                if !path.exists() { if let Some(d) = path.parent() { let _ = std::fs::create_dir_all(d); } let _ = std::fs::write(&path, text); }
                let r = open_file(&tty, &path);
                ed.doc.refresh();
                ed.whish.refresh();
                ed.say(r, "");
                ed.note = ed.note.take().filter(|n| n.1);
                continue;
            }
            if !ed.key(k) { break 'main; }
        }
    }
    let _ = tty.write(RESET_COLORS.as_bytes());
    let _ = tty.write(LEAVE);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = &'static Setting> { APPEARANCE.iter().chain(TEXT).chain(WINDOW).chain(TABS).chain(BEHAVIOR).chain([&SHELL]) }

    fn editor(name: &str, text: &str) -> Editor {
        let dir = std::env::temp_dir().join(format!("wisp-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), text).unwrap();
        Editor::new(Doc::open(&dir.join("config.toml")).unwrap(), Doc::open_later(&dir.join("whish/config.toml"), WHISH_CONFIG), true, (100, 30))
    }
    fn send(e: &mut Editor, keys_: &str) { let mut b = keys_.as_bytes().to_vec(); for k in keys(&mut b, true) { assert!(e.key(k)); e.draw(); } }
    fn text(e: &Editor) -> String { std::fs::read_to_string(&e.doc.path).unwrap() }
    fn done(e: Editor) {
        let (_, w) = Config::load(&e.doc.path, &[]).unwrap();
        assert!(w.is_empty(), "{w:?}");
        std::fs::remove_dir_all(e.doc.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn menu_and_shipped_config_agree() {
        let d: DocumentMut = DEFAULT_CONFIG.parse().unwrap();
        for (name, item) in d.iter() {
            let keys: Vec<(&str, &str)> = match item.as_table() { Some(t) => t.iter().map(|(k, _)| (name, k)).collect(), None => vec![("", name)] };
            // These hold lists or tables, which are easier to write in the file.
            let by_hand = [("font", "symbols"), ("window", "transparent"), ("window", "position"), ("keyboard", "remap"), ("behavior", "confirm_words")];
            for (s, k) in keys.into_iter().filter(|k| !by_hand.contains(k)) { assert!(all().any(|x| (x.section, x.key) == (s, k)), "{s}.{k} is missing from the menu"); }
        }
        let e = editor("agree", "");
        for s in all().chain(WHISH) { assert!(e.default_of(s).is_some(), "{} is missing from the shipped config", s.key); }
        for (name, item) in WHISH_CONFIG.parse::<DocumentMut>().unwrap().iter().filter(|(n, _)| !["aliases", "env"].contains(n)) {
            let keys: Vec<(String, &str)> = match item.as_table() { Some(t) => t.iter().map(|(k, _)| (format!("whish.{name}"), k)).collect(), None => vec![("whish".into(), name)] };
            for (s, k) in keys { assert!(WHISH.iter().any(|x| (x.section, x.key) == (s.as_str(), k)), "{s}.{k} is missing from the menu"); }
        }
        // Both ends of every range must be accepted by the real parser.
        for s in all() {
            let ends: Vec<Value> = match s.kind {
                Kind::Int { lo, hi, .. } => vec![lo.into(), hi.into()], Kind::Float { lo, hi, .. } => vec![lo.into(), hi.into()],
                Kind::Choice(c) => c.iter().map(|c| (*c).into()).collect(), Kind::Bool => vec![true.into()], _ => vec![],
            };
            for v in ends {
                let line = if s.section.is_empty() { format!("{}={v}", s.key) } else { format!("{}.{}={v}", s.section, s.key) };
                assert_eq!(Config::load(Path::new("/nonexistent"), &[line]).unwrap().1, Vec::<String>::new());
            }
        }
        assert!(ACTIONS.iter().all(|a| parse_action(a).is_some()));
        done(e);
    }

    #[test]
    fn settings_are_found_by_name() {
        let mut e = editor("find", "");
        send(&mut e, "/ligat\r");
        assert!(matches!(e.rows()[e.at], Row::Setting(s) if s.key == "ligatures"), "page {} row {}", e.page, e.at);
        send(&mut e, "/colors: bright_red\r");
        assert!(matches!(&e.rows()[e.at], Row::Color(k, _) if k == "bright_red"));
        done(e);
    }

    #[test]
    fn edits_keep_everything_else() {
        let mut e = editor("edits", DEFAULT_CONFIG);
        send(&mut e, "jj\x1b[C\x1b[C"); // font size 11 -> 12
        assert_eq!(text(&e), DEFAULT_CONFIG.replace("size = 11.0 ", "size = 12.0 "));
        send(&mut e, "\r\x1524.5\r");
        assert!(text(&e).contains("size = 24.5 "));
        send(&mut e, "\r\x15999\r");
        assert!(matches!(&e.popup, Some(Popup::Text { error: Some(_), .. })));
        send(&mut e, "\x1b");
        send(&mut e, "r");
        assert_eq!(text(&e), DEFAULT_CONFIG);
        send(&mut e, "uuuu");
        assert_eq!(text(&e), DEFAULT_CONFIG);
        send(&mut e, "\x1b[H\rnord\r"); // the theme list
        assert_eq!(text(&e), DEFAULT_CONFIG.replace("theme = \"wisp\"", "theme = \"nord\""));
        done(e);
    }

    #[test]
    fn colors_keys_and_variables() {
        let mut e = editor("tables", DEFAULT_CONFIG);
        send(&mut e, "6j\r\x15123456\r");
        assert_eq!(e.color("background"), 0x123456);
        send(&mut e, "r");
        assert_eq!(text(&e), DEFAULT_CONFIG);
        send(&mut e, "7\rctrl+shift+g\rsend\r");
        send(&mut e, "git status\\n\r");
        assert!(text(&e).contains("\"ctrl+shift+g\" = \"send:git status\\n\""), "{}", text(&e));
        send(&mut e, "aCtrl+Shift+C\rsearch\r");
        assert!(text(&e).contains("\"ctrl+shift+c\" = \"search\""));
        send(&mut e, "\x1b[Hjd"); // first own key
        assert!(!text(&e).contains("ctrl+shift+g\" = \"send:git status\\n\"\n\"") );
        send(&mut e, "8\rMY_VAR\r");
        send(&mut e, "a \"b\"\r");
        assert_eq!(e.cfg.env["MY_VAR"], "a \"b\"");
        send(&mut e, "jd");
        assert!(e.cfg.env.is_empty());
        send(&mut e, "u");
        assert_eq!(e.cfg.env.len(), 1);
        done(e);
    }

    #[test]
    fn shell_line_and_sparse_files() {
        let mut e = editor("shell", "# mine\n[font]\nsize = 9\n");
        send(&mut e, "9\ranother\rfish -l 'a b'\r");
        assert_eq!(e.cfg.shell.as_ref().unwrap(), &["fish", "-l", "a b"]);
        assert_eq!(e.describe(&e.rows()[0]).1, "fish -l 'a b'");
        send(&mut e, "\rlogin\r");
        assert_eq!(e.cfg.shell.as_ref().unwrap(), &["login"]);
        assert_eq!(e.describe(&e.rows()[0]).1, "your login shell");
        send(&mut e, "\rwhish\r");
        assert_eq!(e.cfg.shell.as_ref().unwrap(), &["whish"]);
        assert!(!e.whish.path.exists());
        send(&mut e, "1jj\x1b[D");
        assert!(text(&e).contains("# mine\n[font]\nsize = 8.5\n"), "{}", text(&e));
        send(&mut e, "3jr");
        assert!(!text(&e).contains("tab_buttons"));
        done(e);
        assert!(words("a 'b").is_err());
        assert_eq!(words("a \"b c\" d\\ e ''").unwrap(), ["a", "b c", "d e", ""]);
    }

    #[test]
    fn settings_of_whish() {
        let mut e = editor("whish", DEFAULT_CONFIG);
        let whish = |e: &Editor| std::fs::read_to_string(&e.whish.path).unwrap_or_default();
        send(&mut e, "9j\x1b[C"); // normal -> strict
        assert_eq!(whish(&e), WHISH_CONFIG.replace("level = \"normal\" ", "level = \"strict\" "));
        send(&mut e, "j\r'docker rm' rm\r");
        assert!(whish(&e).contains("ask = [\"docker rm\", \"rm\"] "), "{}", whish(&e));
        send(&mut e, "1j\x1b[B\x1b[C"); // a change in wisp's own file in between
        assert_ne!(text(&e), DEFAULT_CONFIG);
        send(&mut e, "u");
        assert_eq!(text(&e), DEFAULT_CONFIG);
        send(&mut e, "u");
        assert!(whish(&e).contains("ask = [] "));
        send(&mut e, "u");
        assert_eq!(whish(&e), WHISH_CONFIG);
        send(&mut e, "9agst\rgit status\r");
        assert!(whish(&e).contains("gst = \"git status\""));
        send(&mut e, "\x1b[Fd");
        assert_eq!(whish(&e), WHISH_CONFIG);
        let i = e.rows().iter().position(|r| matches!(r, Row::Setting(s) if s.key == "symbol")).unwrap();
        e.at = i;
        send(&mut e, "\r\x15> \r");
        assert!(whish(&e).contains("symbol = \"> \""));
        e.at = e.rows().iter().position(|r| matches!(r, Row::Setting(s) if s.kind == Kind::Ink)).unwrap();
        send(&mut e, "\r\x15purplish\r");
        assert!(matches!(&e.popup, Some(Popup::Text { error: Some(_), .. })));
        send(&mut e, "\x15#00ff00\r");
        assert!(whish(&e).contains("command = \"#00ff00\""));
        std::fs::write(&e.whish.path, "a = = 1").unwrap();
        assert!(e.whish.refresh() && e.draw().contains("mistake"));
        send(&mut e, "1");
        assert!(!e.draw().contains("mistake"));
        e.has_whish = false;
        send(&mut e, "9");
        assert!(e.draw().contains("not installed"));
        done(e);
    }

    #[test]
    fn removing_a_line_keeps_comments_above_it() {
        for (t, want) in [
            ("[env]\n# one\nA = \"1\"\n# two\nB = \"2\"\n", "[env]\n# one\n# two\nB = \"2\"\n"),
            ("[env]\n# one\nA = \"1\"\n\n[keys]\n", "[env]\n# one\n\n[keys]\n"),
            ("[env]\n# one\nA = \"1\"\n# end\n", "[env]\n# one\n# end\n"),
        ] {
            let mut e = editor("comments", t);
            e.doc.put("env", "A", None).unwrap();
            assert_eq!(text(&e), want);
            done(e);
        }
    }

    #[test]
    fn broken_files_are_left_alone() {
        let mut e = editor("broken", "a = = 1\n");
        assert!(e.doc.error.as_ref().unwrap().starts_with("Line 1"));
        send(&mut e, "\rjr\x1b[C");
        assert!(e.doc.put("font", "size", Some(3.into())).is_err());
        assert_eq!(text(&e), "a = = 1\n");
        std::fs::write(&e.doc.path, "theme = \"nord\"\n").unwrap();
        assert!(e.doc.refresh() && e.doc.error.is_none());
        done(e);
    }

    #[test]
    fn lists_open_at_the_current_value() {
        let mut e = editor("scroll", "theme = \"rose-pine\"\n");
        for h in 10..30 {
            e.size = (80, h);
            e.activate();
            assert!(e.draw().contains("\x1b[7m rose-pine"), "{h} rows");
            e.popup = None;
        }
        done(e);
    }

    #[test]
    fn draws_at_any_size() {
        let mut e = editor("sizes", DEFAULT_CONFIG);
        for w in (1..130).step_by(7) { for h in 1..40 { e.size = (w, h); for p in 0..7 {
            e.go(p);
            e.at = 99;
            let s = e.draw();
            assert!(s.matches("\r\n").count() < h.max(7));
            e.activate();
            e.draw();
            e.popup = None;
        } } }
        done(e);
    }
}
