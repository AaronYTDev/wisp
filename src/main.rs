//! wisp: a lightweight, fast, easily customizable terminal.
mod app;
mod boxdraw;
mod config;
mod decode;
mod diacritics;
mod font;
mod fontscan;
mod guard;
mod gfx;
mod img;
mod input;
mod layout;
mod popup;
mod pty;
mod render;
mod text;
mod tty;
mod tui;

use std::path::PathBuf;

const HELP: &str = "wisp - a lightweight, fast, easily customizable terminal

Usage: wisp [options] [-e command [args...]]
       wisp config             change settings in the terminal
       wisp shell [COMMAND...] choose the shell for new tabs, from a list or by name
       wisp img FILE...        show images in the terminal
       wisp do ACTION...       control the wisp this runs in, if its config allows that

  -e, --command CMD...     run a command instead of the shell (must be last)
  -d, --directory DIR      start in DIR
      --title TEXT         title of the window
      --class NAME         class of the window, for the rules of the desktop
      --hold               keep the window open when the command ends
  -o, --option KEY=VALUE   override a setting, e.g. -o font.size=14 -o theme=nord
  -c, --config FILE        use another config file
      --list-themes        print the available themes
      --check              check the config file and exit
  -V, --version            print the version
  -h, --help               print this help

Config: ~/.config/wisp/config.toml (created on first run, reloads when saved)";

pub struct Args {
    pub config: PathBuf,
    pub overrides: Vec<String>,
    pub command: Option<Vec<String>>,
    pub directory: Option<PathBuf>,
}

fn fail(msg: &str) -> ! {
    eprintln!("wisp: {msg}");
    std::process::exit(2)
}

/// Settings another terminal left behind would make programs think they still run in it.
fn forget_parent_terminal() {
    // Kitty points this at its own files; elsewhere it is the user's choice.
    // SAFETY: as below.
    if std::env::var_os("KITTY_WINDOW_ID").is_some() { unsafe { std::env::remove_var("TERMINFO"); } }
    for k in ["KITTY_WINDOW_ID", "KITTY_PID", "KITTY_PUBLIC_KEY", "KITTY_LISTEN_ON", "KITTY_INSTALLATION_DIR", "WEZTERM_PANE", "WEZTERM_EXECUTABLE",
        "WEZTERM_UNIX_SOCKET", "VTE_VERSION", "TMUX", "TMUX_PANE", "STY", "ALACRITTY_SOCKET", "ALACRITTY_LOG", "GNOME_TERMINAL_SCREEN",
        "GNOME_TERMINAL_SERVICE", "KONSOLE_VERSION", "KONSOLE_DBUS_SESSION", "GHOSTTY_RESOURCES_DIR", "GHOSTTY_BIN_DIR", "LINES", "COLUMNS"] {
        // SAFETY: called at the very start, while there is only one thread.
        unsafe { std::env::remove_var(k); }
    }
}

fn main() {
    let mut args = Args { config: config::default_path(), overrides: vec![], command: None, directory: None };
    let (mut list, mut check, mut custom) = (false, false, false);
    let (mut settings, mut shell) = (false, None);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| fail(&format!("{a} needs a value")));
        match a.as_str() {
            "-h" | "--help" => return println!("{HELP}"),
            "-V" | "--version" => return println!("wisp {}", env!("CARGO_PKG_VERSION")),
            "--list-themes" => list = true,
            "--check" => check = true,
            "-c" | "--config" => { args.config = value().into(); custom = true; }
            "-o" | "--option" => { let v = value(); args.overrides.push(v); }
            "-d" | "--directory" => args.directory = Some(value().into()),
            "--title" | "--class" => { let v = toml::Value::String(value()); args.overrides.push(format!("window.{}={v}", &a[2..])); }
            "--hold" => args.overrides.push("behavior.hold=true".into()),
            "-e" | "--command" => {
                let cmd: Vec<String> = it.by_ref().collect();
                if cmd.is_empty() { fail("-e needs a command"); }
                args.command = Some(cmd);
            }
            "img" => std::process::exit(img::run(it)),
            "do" => std::process::exit(app::ask(&it.collect::<Vec<_>>())),
            "config" => settings = true,
            "shell" => shell = Some(it.by_ref().collect::<Vec<_>>()),
            _ => fail(&format!("unknown option {a:?}, try --help")),
        }
    }
    if let Ok(p) = std::path::absolute(&args.config) { args.config = p; }
    if list { return config::theme_names(&args.config).iter().for_each(|n| println!("{n}")); }
    if check {
        let problems = match config::Config::load(&args.config, &args.overrides) {
            Ok((_, warnings)) => warnings,
            Err((e, _)) => vec![e],
        };
        problems.iter().for_each(|p| println!("{p}"));
        if problems.is_empty() { println!("{}: OK", args.config.display()); }
        std::process::exit(!problems.is_empty() as i32);
    }
    if custom && !args.config.exists() { fail(&format!("{} does not exist", args.config.display())); }
    if !args.config.exists() {
        // First run: leave a commented config to edit. Failing to write it is harmless.
        if let Some(dir) = args.config.parent() { let _ = std::fs::create_dir_all(dir.join("themes")); }
        let _ = std::fs::write(&args.config, config::DEFAULT_CONFIG);
    }
    match shell {
        Some(s) if !s.is_empty() => std::process::exit(tui::set_shell(&args.config, &s)),
        Some(_) => std::process::exit(tui::run(&args.config, true)),
        None => {}
    }
    if settings { std::process::exit(tui::run(&args.config, false)); }
    forget_parent_terminal();
    if let Err(e) = app::run(args) { fail(&e); }
}
