//! Window, tabs, and event handling.
use crate::Args;
use crate::config::{self, Action, BindKey, Config, CursorStyle, TabBar};
use crate::font::Fonts;
use crate::gfx::{Draw, Graphics};
use crate::input;
use crate::pty::{self, Msg, PtySender, Screen};
use crate::render::{self, Canvas, Cell, Frame, Palette, View};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{self, ClipboardType, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{self, ClearMode, CursorShape, Handler, NamedColor, Rgb};
use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind, SetExtLinux};
use softbuffer::{Rect, Surface};
use std::hash::{DefaultHasher, Hasher};
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::platform::x11::WindowAttributesExtX11;
use winit::window::{CursorIcon, Fullscreen, UserAttentionType, Window, WindowId};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BLINK: Duration = Duration::from_millis(530);

enum UserEvent { Term(u64, Event), ConfigChanged, SerpantinumChanged }

/// Forwards terminal events to the UI thread. Redraw requests are merged until the next frame,
/// so heavy output cannot flood the event queue.
#[derive(Clone)]
struct Listener { id: u64, proxy: EventLoopProxy<UserEvent>, pending: Arc<AtomicBool> }

impl EventListener for Listener {
    fn send_event(&self, e: Event) {
        if matches!(e, Event::Wakeup) && self.pending.swap(true, Ordering::AcqRel) { return; }
        let _ = self.proxy.send_event(UserEvent::Term(self.id, e));
    }
}

struct Tab {
    id: u64,
    term: Arc<FairMutex<Term<Listener>>>,
    gfx: Arc<Mutex<Graphics>>,
    listener: Listener,
    pty: PtySender,
    pending: Arc<AtomicBool>,
    pid: u32,
    /// The terminal device, to ask which program is in the foreground.
    tty: Option<OwnedFd>,
    title: String,
    /// The bell rang while another tab was open.
    bell: bool,
    /// This tab shows the settings editor.
    settings: bool,
    /// Rows, columns and cell size last reported to the program.
    told: (u16, u16, u16, u16),
}

impl Tab {
    fn write(&self, bytes: impl Into<std::borrow::Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() { self.pty.send(Msg::Input(bytes)); }
    }

    /// Name of the program in the foreground, unless that is just the shell.
    fn busy(&self) -> Option<String> {
        // SAFETY: the descriptor is owned by this tab, so it is open.
        let group = unsafe { libc::tcgetpgrp(self.tty.as_ref()?.as_raw_fd()) };
        if group <= 0 || group as u32 == self.pid || self.settings { return None; }
        std::fs::read_to_string(format!("/proc/{group}/comm")).ok().map(|n| n.trim().to_string())
    }
}

struct Size { cols: usize, rows: usize }
impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.rows }
    fn screen_lines(&self) -> usize { self.rows }
    fn columns(&self) -> usize { self.cols }
}

/// What the pointer is on in the tab bar. `Before` and `After` lead to tabs that don't fit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit { Tab(usize), Close(usize), New, Before, After }

/// Places the tabs in a bar of `cols` cells. Drawing and clicking both use this.
#[derive(Debug, PartialEq)]
struct TabLayout { first: usize, shown: usize, start: usize, width: usize, close: bool, new: Option<usize>, after: Option<usize> }

impl TabLayout {
    fn new(cols: usize, tabs: usize, active: usize, buttons: bool) -> Self {
        let room = cols.saturating_sub(if buttons { 3 } else { 0 }).max(1);
        let tabs = tabs.max(1);
        let (mut start, mut width, mut shown) = (0, (room / tabs).min(28), tabs);
        if width < 12 {
            // Too many to be readable: show some of them, between two arrows.
            let fits = |room: usize| (room / 12).clamp(1, tabs);
            shown = fits(room);
            let inner = if shown < tabs { start = 2; room.saturating_sub(4).max(1) } else { room };
            shown = shown.min(fits(inner));
            width = (inner / shown).min(28);
        }
        let first = active.saturating_sub(shown / 2).min(tabs - shown);
        let end = start + shown * width;
        TabLayout { first, shown, start, width, close: buttons && width >= 7,
            new: (buttons && end + (start > 0) as usize * 2 + 3 <= cols).then_some(end + start), after: (first + shown < tabs).then_some(end) }
    }

    fn hit(&self, col: usize) -> Option<Hit> {
        if self.new.is_some_and(|n| (n..n + 3).contains(&col)) { return Some(Hit::New); }
        if col < self.start { return (self.first > 0).then_some(Hit::Before); }
        let i = (col - self.start) / self.width.max(1);
        if i >= self.shown { return self.after.filter(|a| (*a..a + 2).contains(&col)).map(|_| Hit::After); }
        let right = self.start + (i + 1) * self.width;
        Some(if self.close && col + 3 >= right { Hit::Close(self.first + i) } else { Hit::Tab(self.first + i) })
    }
}

struct Search { query: String, found: bool }

struct App {
    args: Args,
    cfg: Config,
    proxy: EventLoopProxy<UserEvent>,
    pal: Palette,
    fonts: Fonts,
    zoom: f32,
    scale: f32,
    window: Option<Rc<Window>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    clipboard: Option<Clipboard>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    size: (usize, usize),
    // Drawing state
    cells: Vec<Cell>,
    old_cells: Vec<Cell>,
    old_bar: Vec<Cell>,
    /// Which part of which image is on each row, as hashes.
    signs: Vec<u64>,
    old_signs: Vec<u64>,
    /// Background of the margins; programs can change it.
    old_clear: u32,
    /// When an animated image needs its next frame.
    animate_at: Option<Instant>,
    dirty: bool,
    full: bool,
    last_frame: Option<Instant>,
    visible: bool,
    focused: bool,
    blink_on: bool,
    blink_at: Option<Instant>,
    ime_at: (usize, usize),
    message: Option<(String, Instant)>,
    reload_at: Option<Instant>,
    search: Option<Search>,
    // Input state
    mods: ModifiersState,
    mouse: (f64, f64),
    cell: (usize, usize),
    button: Option<u8>,
    selecting: bool,
    clicks: (u8, Instant, (usize, usize)),
    wheel: f32,
    link: Option<(Point, Point, String)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    /// Keys whose press ran an action, so that programs don't see their release either.
    swallowed: Vec<PhysicalKey>,
    /// A close request waiting to be repeated, as tab id (0 for the window).
    confirm: Option<(u64, Instant)>,
}

pub fn run(args: Args) -> Result<(), String> {
    let (cfg, message) = match Config::load(&args.config, &args.overrides) {
        Ok((c, w)) => (c, w.first().cloned()),
        Err((e, c)) => (c, Some(e)),
    };
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy = event_loop.create_proxy();
    let watch_proxy = proxy.clone();
    let watcher = args.config.parent().and_then(|dir| {
        use notify::{RecursiveMode, Watcher};
        let palette = config::serpantinum_palette();
        let colors = palette.parent().map(PathBuf::from);
        let mut w = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            let toml = |p: &PathBuf| p.extension().is_some_and(|x| x == "toml");
            let Some(e) = e.ok().filter(|e| !e.kind.is_access()) else { return };
            if e.paths.iter().any(toml) { let _ = watch_proxy.send_event(UserEvent::ConfigChanged); }
            if e.paths.contains(&palette) { let _ = watch_proxy.send_event(UserEvent::SerpantinumChanged); }
        }).ok()?;
        w.watch(dir, RecursiveMode::NonRecursive).ok()?;
        let _ = w.watch(&dir.join("themes"), RecursiveMode::NonRecursive);
        if let Some(d) = colors { let _ = w.watch(&d, RecursiveMode::NonRecursive); }
        // The file may be a link into a dotfiles folder.
        if let Ok(real) = args.config.canonicalize() && let Some(d) = real.parent().filter(|d| *d != dir) { let _ = w.watch(d, RecursiveMode::NonRecursive); }
        Some(w)
    });
    let fonts = Fonts::new(&cfg.font_family, px(cfg.font_size, 1.0), cfg.line_height)?;
    let mut app = App {
        pal: Palette::new(&cfg.theme, cfg.opacity, cfg.bold_is_bright), fonts, zoom: 0.0, scale: 1.0,
        args, cfg, proxy, window: None, surface: None, clipboard: None, tabs: vec![], active: 0, next_id: 1,
        size: (1, 1), cells: vec![], old_cells: vec![], old_bar: vec![], signs: vec![], old_signs: vec![], old_clear: 0, animate_at: None, dirty: true, full: true, last_frame: None,
        visible: true, focused: true, blink_on: true, blink_at: None, ime_at: (usize::MAX, 0),
        message: message.map(|m| (m, Instant::now() + Duration::from_secs(10))), reload_at: None, search: None,
        mods: ModifiersState::empty(), mouse: (0.0, 0.0), cell: (0, 0), button: None, selecting: false,
        clicks: (0, Instant::now(), (0, 0)), wheel: 0.0, link: None, hover: None, pressed: None, swallowed: vec![], confirm: None,
    };
    let result = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    drop(watcher);
    result
}

fn px(points: f32, scale: f32) -> f32 { points * 96.0 / 72.0 * scale }

/// Starts a detached program without leaving a zombie behind.
fn spawn(cmd: &mut Command) -> std::io::Result<()> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

impl App {
    // ---- Layout -------------------------------------------------------------------------------

    fn bar_h(&self) -> usize {
        let show = match self.cfg.tab_bar { TabBar::Always => true, TabBar::Never => false, TabBar::Auto => self.tabs.len() > 1 };
        if show { self.fonts.cell_h + 8 } else { 0 }
    }

    fn padding(&self) -> usize { (self.cfg.padding as f32 * self.scale) as usize }
    fn origin(&self) -> (usize, usize) { (self.padding(), self.padding() + self.bar_h()) }

    fn grid(&self) -> Size {
        let pad = self.padding() * 2;
        Size {
            cols: (self.size.0.saturating_sub(pad) / self.fonts.cell_w).max(2),
            rows: (self.size.1.saturating_sub(pad + self.bar_h()) / self.fonts.cell_h).max(1),
        }
    }

    fn window_size(&self) -> WindowSize {
        let g = self.grid();
        WindowSize { num_lines: g.rows as u16, num_cols: g.cols as u16, cell_width: self.fonts.cell_w as u16, cell_height: self.fonts.cell_h as u16 }
    }

    /// Fits every tab to the window. Cheap when nothing changed.
    fn relayout(&mut self) {
        let (g, ws) = (self.grid(), self.window_size());
        let cell = (self.fonts.cell_w as u32, self.fonts.cell_h as u32);
        let (limit, images) = (self.cfg.image_memory << 20, self.cfg.images);
        for t in &mut self.tabs {
            let mut term = t.term.lock();
            let mut gfx = pty::lock(&t.gfx);
            gfx.configure(cell, limit, images);
            if (term.columns(), term.screen_lines()) != (g.cols, g.rows) { gfx.resize(&mut term, Size { cols: g.cols, rows: g.rows }); }
            drop((gfx, term));
            let size = (ws.num_lines, ws.num_cols, ws.cell_width, ws.cell_height);
            // Programs that draw images care about the cell size too.
            if size != t.told { t.told = size; t.pty.send(Msg::Resize(ws)); }
        }
        self.full = true;
        self.dirty = true;
    }

    fn reload_fonts(&mut self) {
        let size = (self.cfg.font_size + self.zoom).clamp(4.0, 128.0);
        match Fonts::new(&self.cfg.font_family, px(size, self.scale), self.cfg.line_height) {
            Ok(f) => self.fonts = f,
            Err(e) => self.say(e),
        }
        self.relayout();
    }

    fn say(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), Instant::now() + Duration::from_secs(5)));
        self.dirty = true;
    }

    // ---- Tabs ---------------------------------------------------------------------------------

    fn term_config(&self) -> term::Config {
        let shape = match self.cfg.cursor {
            CursorStyle::Block => CursorShape::Block, CursorStyle::Beam => CursorShape::Beam, CursorStyle::Underline => CursorShape::Underline,
        };
        term::Config {
            scrolling_history: self.cfg.history,
            default_cursor_style: ansi::CursorStyle { shape, blinking: self.cfg.blink },
            kitty_keyboard: true,
            ..Default::default()
        }
    }

    fn cwd(&self) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{}/cwd", self.tabs.get(self.active)?.pid)).ok()
    }

    fn new_tab(&mut self, run: Option<Vec<String>>) -> Result<(), String> {
        let first = self.tabs.is_empty();
        let command = if run.is_some() { run } else if first { self.args.command.clone() } else { None }.or_else(|| self.cfg.shell_command());
        let mut env = self.cfg.env.clone();
        for (k, v) in [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "wisp"),
            ("TERM_PROGRAM_VERSION", VERSION), ("WISP", VERSION)] {
            env.entry(k.into()).or_insert(v.into());
        }
        let options = tty::Options {
            shell: command.map(|c| tty::Shell::new(c[0].clone(), c[1..].to_vec())),
            working_directory: if first { self.args.directory.clone() } else { self.cwd() },
            drain_on_exit: true,
            env,
        };
        let window_id = self.window.as_ref().map_or(0, |w| u64::from(w.id()));
        let mut note = None;
        let pty = tty::new(&options, self.window_size(), window_id).or_else(|e| {
            note = Some(format!("{e}; using your login shell"));
            tty::new(&tty::Options { shell: None, ..options }, self.window_size(), window_id)
        }).map_err(|e| format!("cannot start a shell: {e}"))?;
        if let Some(n) = note { self.say(n); }

        let id = self.next_id;
        self.next_id += 1;
        let pending = Arc::new(AtomicBool::new(false));
        let listener = Listener { id, proxy: self.proxy.clone(), pending: pending.clone() };
        let term = Arc::new(FairMutex::new(Term::new(self.term_config(), &self.grid(), listener.clone())));
        let pid = pty.child().id();
        let tty = pty.file().try_clone().ok().map(OwnedFd::from);
        let ws = self.window_size();
        let wake = listener.clone();
        let gfx = Arc::new(Mutex::new(Graphics::new(ws.num_lines as usize, (ws.cell_width as u32, ws.cell_height as u32),
            self.cfg.image_memory << 20, self.cfg.images, Arc::new(move || wake.send_event(Event::Wakeup)))));
        let sender = pty::spawn(pty, term.clone(), gfx.clone(), listener.clone()).map_err(|e| e.to_string())?;
        let told = (ws.num_lines, ws.num_cols, ws.cell_width, ws.cell_height);
        let tab = Tab { id, term, gfx, listener, pty: sender, pending, pid, tty, title: String::new(), bell: false, settings: false, told };
        let at = if first { 0 } else { self.active + 1 };
        self.tabs.insert(at, tab);
        self.select_tab(at);
        self.relayout();
        Ok(())
    }

    fn select_tab(&mut self, i: usize) {
        if i >= self.tabs.len() { return; }
        self.search = None;
        self.link = None;
        self.selecting = false;
        self.active = i;
        self.tabs[i].bell = false;
        self.animate_at = None;
        self.full = true;
        self.dirty = true;
        self.update_title();
    }

    fn close_tab(&mut self, i: usize, el: &ActiveEventLoop) {
        if i >= self.tabs.len() { return; }
        self.tabs.remove(i).pty.send(Msg::Shutdown);
        self.pressed = None;
        if self.tabs.is_empty() { return el.exit(); }
        let next = if i < self.active { self.active - 1 } else { self.active.min(self.tabs.len() - 1) };
        self.select_tab(next);
        self.relayout();
    }

    /// Closes a tab, but asks first if a program would be killed.
    fn ask_close_tab(&mut self, i: usize, el: &ActiveEventLoop) {
        let Some(t) = self.tabs.get(i) else { return };
        let (id, busy) = (t.id, t.busy());
        match busy {
            Some(name) if !self.confirmed(id) => self.say(format!("{name} is still running in tab {}. Close again to end it.", i + 1)),
            _ => self.close_tab(i, el),
        }
    }

    fn ask_exit(&mut self, el: &ActiveEventLoop) {
        let busy = self.tabs.iter().find_map(Tab::busy);
        match busy {
            Some(name) if !self.confirmed(0) => self.say(format!("{name} is still running. Close again to end it.")),
            _ => el.exit(),
        }
    }

    /// Whether closing `id` may go ahead: turned off in the config, or requested twice in a row.
    fn confirmed(&mut self, id: u64) -> bool {
        if !self.cfg.confirm_close || self.confirm.is_some_and(|(c, until)| c == id && Instant::now() < until) { return true; }
        self.confirm = Some((id, Instant::now() + Duration::from_secs(5)));
        false
    }

    fn open_settings(&mut self) {
        if let Some(i) = self.tabs.iter().position(|t| t.settings) { return self.select_tab(i); }
        let run = [exe().to_string_lossy().into(), "-c".into(), self.args.config.to_string_lossy().into(), "config".into()];
        match self.new_tab(Some(run.to_vec())) { Ok(()) => self.tabs[self.active].settings = true, Err(e) => self.say(e) }
    }

    fn move_tab(&mut self, to: usize) {
        if to < self.tabs.len() { self.tabs.swap(self.active, to); self.select_tab(to); }
    }

    fn tab_title(&self, i: usize) -> String {
        let t = self.tabs[i].title.trim();
        if t.is_empty() { "wisp".into() } else { t.into() }
    }

    fn update_title(&self) {
        if let Some(w) = &self.window && self.active < self.tabs.len() { w.set_title(&self.tab_title(self.active)); }
    }

    // ---- Config -------------------------------------------------------------------------------

    fn reload(&mut self, announce: bool) {
        let cfg = match Config::load(&self.args.config, &self.args.overrides) {
            Ok((c, w)) => {
                match w.first() {
                    Some(m) => self.say(m.clone()),
                    None if announce => self.say("config reloaded"),
                    None => self.message = None,
                }
                c
            }
            // Half-typed files are normal while editing, so keep the working settings.
            Err((e, _)) => return self.say(e),
        };
        let old = std::mem::replace(&mut self.cfg, cfg);
        self.pal = Palette::new(&self.cfg.theme, self.cfg.opacity, self.cfg.bold_is_bright);
        let options = self.term_config();
        for t in &self.tabs { t.term.lock().set_options(options.clone()); }
        if let Some(w) = &self.window && old.decorations != self.cfg.decorations { w.set_decorations(self.cfg.decorations); }
        if (&old.font_family, old.font_size, old.line_height) != (&self.cfg.font_family, self.cfg.font_size, self.cfg.line_height) {
            self.reload_fonts();
        }
        self.relayout();
    }

    fn next_theme(&mut self) {
        let names = config::theme_names(&self.args.config);
        let i = names.iter().position(|n| *n == self.cfg.theme_name).map_or(0, |i| (i + 1) % names.len());
        let mut warn = vec![];
        self.cfg.theme = config::load_theme(&names[i], &self.args.config, &mut warn);
        self.cfg.theme_name = names[i].clone();
        self.pal = Palette::new(&self.cfg.theme, self.cfg.opacity, self.cfg.bold_is_bright);
        self.full = true;
        self.say(warn.pop().unwrap_or(format!("theme = \"{}\"   (put this in your config to keep it)", names[i])));
    }

    // ---- Clipboard ----------------------------------------------------------------------------

    fn clipboard(&mut self) -> Option<&mut Clipboard> {
        if self.clipboard.is_none() { self.clipboard = Clipboard::new().ok(); }
        self.clipboard.as_mut()
    }

    fn set_clipboard(&mut self, text: String, primary: bool) {
        let kind = if primary { LinuxClipboardKind::Primary } else { LinuxClipboardKind::Clipboard };
        if text.is_empty() { return; }
        if let Some(c) = self.clipboard() { let _ = c.set().clipboard(kind).text(text); }
    }

    fn paste(&mut self, primary: bool) {
        let kind = if primary { LinuxClipboardKind::Primary } else { LinuxClipboardKind::Clipboard };
        let Some(text) = self.clipboard().and_then(|c| c.get().clipboard(kind).text().ok()) else { return };
        let t = &self.tabs[self.active];
        let mut term = t.term.lock();
        term.scroll_display(Scroll::Bottom);
        let mode = *term.mode();
        drop(term);
        t.write(input::paste(&text, mode));
    }

    // ---- Actions ------------------------------------------------------------------------------

    fn act(&mut self, a: Action, el: &ActiveEventLoop) {
        let n = self.tabs.len();
        let scroll = |app: &mut App, s: Scroll| { app.tabs[app.active].term.lock().scroll_display(s); app.dirty = true; };
        match a {
            Action::None => {}
            Action::Copy => {
                let text = self.tabs[self.active].term.lock().selection_to_string();
                if let Some(t) = text { self.set_clipboard(t, false); }
            }
            Action::Paste => self.paste(false),
            Action::PasteSelection => self.paste(true),
            Action::NewTab => if let Err(e) = self.new_tab(None) { self.say(e) },
            Action::CloseTab => self.ask_close_tab(self.active, el),
            Action::NextTab => self.select_tab((self.active + 1) % n),
            Action::PrevTab => self.select_tab((self.active + n - 1) % n),
            Action::Tab(i) => self.select_tab(i - 1),
            Action::MoveTabLeft => self.move_tab(self.active.wrapping_sub(1)),
            Action::MoveTabRight => self.move_tab(self.active + 1),
            Action::NewWindow => {
                let mut cmd = Command::new(exe());
                cmd.arg("-c").arg(&self.args.config);
                for o in &self.args.overrides { cmd.args(["-o", o]); }
                if let Some(d) = self.cwd() { cmd.arg("-d").arg(d); }
                if let Err(e) = spawn(&mut cmd) { self.say(format!("new window: {e}")); }
            }
            Action::ZoomIn => { self.zoom += 1.0; self.reload_fonts(); }
            Action::ZoomOut => { self.zoom = (self.zoom - 1.0).max(4.0 - self.cfg.font_size); self.reload_fonts(); }
            Action::ZoomReset => { self.zoom = 0.0; self.reload_fonts(); }
            Action::ScrollUp => scroll(self, Scroll::Delta(1)),
            Action::ScrollDown => scroll(self, Scroll::Delta(-1)),
            Action::PageUp => scroll(self, Scroll::PageUp),
            Action::PageDown => scroll(self, Scroll::PageDown),
            Action::ScrollTop => scroll(self, Scroll::Top),
            Action::ScrollBottom => scroll(self, Scroll::Bottom),
            Action::Clear => {
                let t = &self.tabs[self.active];
                let mut term = t.term.lock();
                let mut gfx = pty::lock(&t.gfx);
                let mut screen = Screen::new(&mut term, &mut gfx, &t.listener);
                screen.clear_screen(ClearMode::All);
                screen.clear_screen(ClearMode::Saved);
                drop((gfx, term));
                t.write(&b"\x0c"[..]);
                self.dirty = true;
            }
            Action::Search => { self.search = Some(Search { query: String::new(), found: true }); self.dirty = true; }
            Action::Fullscreen => if let Some(w) = &self.window {
                w.set_fullscreen(if w.fullscreen().is_some() { None } else { Some(Fullscreen::Borderless(None)) });
            },
            Action::NextTheme => self.next_theme(),
            Action::EditConfig => self.open_settings(),
            Action::ReloadConfig => self.reload(true),
            Action::Send(s) => self.tabs[self.active].write(s.into_bytes()),
            Action::Run(s) => {
                let mut cmd = Command::new("sh");
                cmd.arg("-c").arg(&s);
                if let Some(d) = self.cwd() { cmd.current_dir(d); }
                if let Err(e) = spawn(&mut cmd) { self.say(format!("{s}: {e}")); }
            }
        }
    }

    // ---- Search -------------------------------------------------------------------------------

    /// Finds the next match and selects it, which also highlights it and lets it be copied.
    fn find(&mut self, dir: Direction, again: bool) {
        let Some(s) = &mut self.search else { return };
        let mut term = self.tabs[self.active].term.lock();
        let current = term.selection.as_ref().and_then(|x| x.to_range(&term));
        let escaped: String = s.query.chars().flat_map(|c| {
            let special = c.is_ascii_punctuation();
            special.then_some('\\').into_iter().chain([c])
        }).collect();
        let bottom = Point::new(term.bottommost_line(), term.last_column());
        let origin = match (current, dir) {
            (Some(r), Direction::Left) if again => r.start.sub(&*term, alacritty_terminal::index::Boundary::None, 1),
            (Some(r), Direction::Right) if again => r.end.add(&*term, alacritty_terminal::index::Boundary::None, 1),
            _ => bottom,
        };
        let hit = if s.query.is_empty() { None } else {
            RegexSearch::new(&escaped).ok().and_then(|mut re| {
                let side = if dir == Direction::Left { Side::Right } else { Side::Left };
                term.search_next(&mut re, origin, dir, side, None)
            })
        };
        s.found = hit.is_some() || s.query.is_empty();
        term.selection = hit.map(|m| {
            let mut sel = Selection::new(SelectionType::Simple, *m.start(), Side::Left);
            sel.update(*m.end(), Side::Right);
            term.scroll_to_point(*m.start());
            sel
        });
        self.dirty = true;
    }

    fn search_key(&mut self, ev: &KeyEvent) {
        let Some(s) = &mut self.search else { return };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => { self.search = None; self.dirty = true; }
            Key::Named(NamedKey::Enter) => {
                let dir = if self.mods.shift_key() { Direction::Right } else { Direction::Left };
                self.find(dir, true);
            }
            Key::Named(NamedKey::ArrowUp) => self.find(Direction::Left, true),
            Key::Named(NamedKey::ArrowDown) => self.find(Direction::Right, true),
            Key::Named(NamedKey::Backspace) => { s.query.pop(); self.find(Direction::Left, false); }
            _ if self.mods.control_key() || self.mods.alt_key() => {}
            _ => if let Some(t) = &ev.text {
                s.query.extend(t.chars().filter(|c| !c.is_control()));
                self.find(Direction::Left, false);
            },
        }
    }

    // ---- Keyboard -----------------------------------------------------------------------------

    fn binding(&self, ev: &KeyEvent) -> Option<Action> {
        let get = |m: ModifiersState, k: BindKey| self.cfg.keys.get(&(m, k)).cloned();
        let one = |k: &Key| match k {
            Key::Character(s) => { let mut c = s.chars().flat_map(char::to_lowercase); c.next().filter(|_| c.next().is_none()) }
            _ => None,
        };
        if let Key::Named(n) = ev.logical_key { return get(self.mods, BindKey::Named(n)); }
        // "ctrl+shift+=" matches the physical key; "ctrl++" matches the symbol it produces.
        one(&ev.key_without_modifiers()).and_then(|c| get(self.mods, BindKey::Char(c)))
            .or_else(|| {
                let c = one(&ev.logical_key).filter(|c| !c.is_alphanumeric())?;
                get(self.mods - ModifiersState::SHIFT, BindKey::Char(c))
            })
    }

    fn key(&mut self, ev: KeyEvent, el: &ActiveEventLoop) {
        let pressed = ev.state == ElementState::Pressed;
        let swallowed = self.swallowed.iter().position(|k| *k == ev.physical_key);
        if !pressed && let Some(i) = swallowed { self.swallowed.swap_remove(i); return; }
        let action = if pressed { self.binding(&ev) } else { None };
        if pressed && swallowed.is_none() && (action.is_some() || self.search.is_some()) { self.swallowed.push(ev.physical_key); }
        if let Some(a) = action { return self.act(a, el); }
        if self.search.is_some() { if pressed { self.search_key(&ev); } return; }
        let t = &self.tabs[self.active];
        let mode = *t.term.lock().mode();
        if mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) {
            let base = ev.key_without_modifiers();
            let k = input::KeyPress { key: &ev.logical_key, base: &base, text: ev.text.as_deref(), location: ev.location, physical: ev.physical_key,
                event: if !pressed { 3 } else if ev.repeat { 2 } else { 1 } };
            let Some(b) = input::kitty_key(&k, self.mods, mode) else { return };
            // Releases and lone modifiers must not disturb the selection or scroll position.
            if pressed && !input::is_modifier(&ev.logical_key) { self.type_bytes(b) } else { self.tabs[self.active].write(b) }
        } else if pressed && let Some(b) = input::key(&ev.logical_key, ev.text_with_all_modifiers(), self.mods, mode) { self.type_bytes(b); }
    }

    fn type_bytes(&mut self, bytes: Vec<u8>) {
        let t = &self.tabs[self.active];
        let mut term = t.term.lock();
        if term.grid().display_offset() != 0 { term.scroll_display(Scroll::Bottom); self.dirty = true; }
        if term.selection.take().is_some() { self.dirty = true; }
        drop(term);
        t.write(bytes);
        if !self.blink_on { self.dirty = true; }
        self.blink_on = true;
        self.blink_at = None;
    }

    // ---- Mouse --------------------------------------------------------------------------------

    /// Viewport row and column under the pointer, and which half of the cell it is on.
    fn locate(&self) -> (usize, usize, Side) {
        let (g, (ox, oy)) = (self.grid(), self.origin());
        let (x, y) = ((self.mouse.0 - ox as f64).max(0.0), (self.mouse.1 - oy as f64).max(0.0));
        let col = x as usize / self.fonts.cell_w;
        let side = if col >= g.cols || x as usize % self.fonts.cell_w >= self.fonts.cell_w / 2 { Side::Right } else { Side::Left };
        ((y as usize / self.fonts.cell_h).min(g.rows - 1), col.min(g.cols - 1), side)
    }

    fn report(&self, button: u8, motion: bool, pressed: bool) -> bool {
        let t = &self.tabs[self.active];
        let mode = *t.term.lock().mode();
        if !mode.intersects(TermMode::MOUSE_MODE) || self.mods.shift_key() { return false; }
        let wanted = !motion || mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && button != 3);
        if wanted {
            let (row, col, _) = self.locate();
            t.write(input::mouse(button, motion, pressed, col, row, self.mods, mode));
        }
        true
    }

    fn tab_layout(&self) -> TabLayout {
        TabLayout::new((self.size.0 / self.fonts.cell_w).max(1), self.tabs.len(), self.active, self.cfg.tab_buttons)
    }

    fn on_bar(&self) -> bool { self.mouse.1 < self.bar_h() as f64 }

    fn hit(&self) -> Option<Hit> {
        if !self.on_bar() || self.mouse.0 < 0.0 { return None; }
        self.tab_layout().hit(self.mouse.0 as usize / self.fonts.cell_w)
    }

    fn update_hover(&mut self) {
        let hit = self.hit();
        if hit == self.hover { return; }
        self.hover = hit;
        self.dirty = true;
        self.update_pointer();
    }

    fn update_pointer(&self) {
        let icon = match self.hover {
            Some(Hit::Close(_) | Hit::New | Hit::Before | Hit::After) => CursorIcon::Pointer,
            _ if self.on_bar() => CursorIcon::Default,
            _ if self.link.is_some() => CursorIcon::Pointer,
            _ => CursorIcon::Text,
        };
        if let Some(w) = &self.window { w.set_cursor(icon); }
    }

    fn bar_button(&mut self, pressed: bool, code: u8, el: &ActiveEventLoop) {
        let hit = self.hit();
        let down = if pressed { self.pressed = hit; hit } else { self.pressed.take() };
        match (hit, code, pressed) {
            (Some(Hit::Tab(i)), 0, true) => self.select_tab(i),
            // Closing waits for the release, so a slip can still be undone by moving away.
            (Some(Hit::Close(i)), 0, false) if down == hit => self.ask_close_tab(i, el),
            (Some(Hit::Tab(i) | Hit::Close(i)), 1, true) => self.ask_close_tab(i, el),
            (Some(Hit::New), 0, false) if down == hit => if let Err(e) = self.new_tab(None) { self.say(e) },
            (Some(Hit::Before), 0, true) => self.select_tab(self.active.saturating_sub(1)),
            (Some(Hit::After), 0, true) => self.select_tab(self.active + 1),
            _ => {}
        }
        self.update_hover();
    }

    fn mouse_button(&mut self, pressed: bool, button: MouseButton, el: &ActiveEventLoop) {
        let code = match button { MouseButton::Left => 0, MouseButton::Middle => 1, MouseButton::Right => 2, _ => return };
        if if pressed { self.on_bar() } else { self.pressed.is_some() } { return self.bar_button(pressed, code, el); }
        // Always finish a drag selection here, even if the program enabled the mouse meanwhile.
        if !pressed && self.selecting && code == 0 {
            self.selecting = false;
            self.button = None;
            let text = self.tabs[self.active].term.lock().selection_to_string().filter(|t| !t.is_empty());
            if let Some(t) = text {
                if self.cfg.copy_on_select { self.set_clipboard(t.clone(), false); }
                self.set_clipboard(t, true);
            }
            return;
        }
        if !pressed && self.button != Some(code) { return; }
        self.button = pressed.then_some(code);
        if pressed && code == 0 && self.mods.control_key() && let Some((_, _, url)) = &self.link {
            self.button = None;
            if let Err(e) = spawn(Command::new("xdg-open").arg(url)) { self.say(format!("xdg-open: {e}")); }
            return;
        }
        if self.report(code, false, pressed) || !pressed { return; }
        match code {
            0 => {
                let (row, col, side) = self.locate();
                let now = Instant::now();
                let repeat = now - self.clicks.1 < Duration::from_millis(400) && self.clicks.2 == (row, col);
                self.clicks = (if repeat { self.clicks.0 % 3 + 1 } else { 1 }, now, (row, col));
                let mut term = self.tabs[self.active].term.lock();
                let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
                let kind = match self.clicks.0 {
                    2 => SelectionType::Semantic,
                    3 => SelectionType::Lines,
                    _ if self.mods.alt_key() => SelectionType::Block,
                    _ => SelectionType::Simple,
                };
                if self.mods.shift_key() && let Some(s) = &mut term.selection { s.update(p, side); }
                else { term.selection = Some(Selection::new(kind, p, side)); }
                self.selecting = true;
                self.dirty = true;
            }
            1 => self.paste(true),
            _ => {}
        }
    }

    fn mouse_moved(&mut self) {
        self.update_hover();
        if let Some(Hit::Tab(_)) = self.pressed {
            // Dragging a tab moves it.
            if let Some(Hit::Tab(to) | Hit::Close(to)) = self.hover && to != self.active {
                let t = self.tabs.remove(self.active);
                self.tabs.insert(to, t);
                self.select_tab(to);
                self.pressed = Some(Hit::Tab(to));
            }
            return;
        }
        if self.on_bar() && !self.selecting && self.button.is_none() { return self.update_link(); }
        let (row, col, side) = self.locate();
        if self.selecting {
            let (oy, g) = (self.origin().1 as f64, self.grid());
            let mut term = self.tabs[self.active].term.lock();
            // Dragging past the edge scrolls.
            if self.mouse.1 < oy { term.scroll_display(Scroll::Delta(1)); }
            else if self.mouse.1 > oy + (g.rows * self.fonts.cell_h) as f64 { term.scroll_display(Scroll::Delta(-1)); }
            let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
            if let Some(s) = &mut term.selection { s.update(p, side); }
            self.dirty = true;
            return;
        }
        if self.cell == (row, col) { return; }
        self.cell = (row, col);
        self.report(self.button.unwrap_or(3), true, true);
        self.update_link();
    }

    fn scroll(&mut self, delta: MouseScrollDelta) {
        self.wheel += match delta {
            MouseScrollDelta::LineDelta(_, y) => y * self.cfg.wheel_lines,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / self.fonts.cell_h as f32,
        };
        let lines = self.wheel.trunc() as i32;
        if lines == 0 { return; }
        self.wheel -= lines as f32;
        if self.on_bar() {
            let to = if lines > 0 { self.active.saturating_sub(1) } else { (self.active + 1).min(self.tabs.len() - 1) };
            if to != self.active { self.select_tab(to); }
            return self.update_hover();
        }
        let t = &self.tabs[self.active];
        let mode = *t.term.lock().mode();
        let up = lines > 0;
        if mode.intersects(TermMode::MOUSE_MODE) && !self.mods.shift_key() {
            // Programs expect one report per notch and apply their own step.
            let notches = (lines.unsigned_abs() as f32 / self.cfg.wheel_lines.max(1.0)).ceil() as u32;
            for _ in 0..notches { self.report(if up { 64 } else { 65 }, false, true); }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !self.mods.shift_key() {
            let key: &[u8] = match (up, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA", (true, false) => b"\x1b[A", (false, true) => b"\x1bOB", (false, false) => b"\x1b[B",
            };
            t.write(key.repeat(lines.unsigned_abs() as usize));
        } else {
            t.term.lock().scroll_display(Scroll::Delta(lines));
            self.dirty = true;
        }
    }

    /// While Ctrl is held, finds the link under the pointer, including ones wrapped over lines.
    fn update_link(&mut self) {
        let new = if self.mods.control_key() && self.mouse.1 >= self.bar_h() as f64 { self.link_at() } else { None };
        if new != self.link {
            self.link = new;
            self.update_pointer();
            self.dirty = true;
        }
    }

    fn link_at(&self) -> Option<(Point, Point, String)> {
        let (row, col, _) = self.locate();
        let term = self.tabs[self.active].term.lock();
        let p = term::viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)));
        if let Some(h) = term.grid()[p].hyperlink() {
            let safe = ["https://", "http://", "mailto:"].iter().any(|s| h.uri().starts_with(s));
            return safe.then(|| (p, p, h.uri().to_string()));
        }
        let (from, to) = (term.line_search_left(p), term.line_search_right(p));
        let cols = term.columns();
        let count = ((to.line - from.line).0 as usize + 1) * cols;
        if count > 20_000 { return None; }
        let at = |i: usize| Point::new(Line(from.line.0 + (i / cols) as i32), Column(i % cols));
        let text: Vec<char> = (0..count).map(|i| term.grid()[at(i)].c).collect();
        let (a, b) = input::find_url(&text, (p.line - from.line).0 as usize * cols + col)?;
        Some((at(a), at(b), text[a..=b].iter().collect()))
    }

    // ---- Drawing ------------------------------------------------------------------------------

    fn bar_cells(&self) -> Vec<Cell> {
        let th = &self.pal.theme;
        let (bar, active) = (render::mix(th.bg, th.fg, 22), th.bg);
        let cols = (self.size.0 / self.fonts.cell_w).max(1);
        let mut out = vec![self.pal.cell(' ', th.fg, 0xff00_0000 | bar); cols];
        let lay = self.tab_layout();
        let mut put = |at: usize, c: char, fg: u32, bg: u32| if let Some(cell) = out.get_mut(at) { *cell = self.pal.cell(c, fg, 0xff00_0000 | bg); };
        let muted = render::mix(th.bg, th.fg, 150);
        let lit = |h: Hit, normal: u32, hover: u32| if self.hover == Some(h) { hover } else { normal };
        if lay.first > 0 { put(0, '<', lit(Hit::Before, muted, th.fg), bar); }
        if let Some(at) = lay.after { put(at + 1, '>', lit(Hit::After, muted, th.fg), bar); }
        if let Some(at) = lay.new {
            let bg = lit(Hit::New, bar, render::mix(th.bg, th.fg, 60));
            for k in 0..3 { put(at + k, if k == 1 { '+' } else { ' ' }, lit(Hit::New, muted, th.fg), bg); }
        }
        let width = lay.width;
        for i in lay.first..lay.first + lay.shown {
            let on = i == self.active;
            let (fg, bg) = if on { (th.accent, active) } else if self.hover == Some(Hit::Tab(i)) { (th.fg, bar) } else { (muted, bar) };
            let start = lay.start + (i - lay.first) * width;
            for at in start..start + width { put(at, ' ', fg, bg); }
            if lay.close {
                let at = start + width - 2;
                let hot = self.hover == Some(Hit::Close(i));
                if hot { for k in at - 1..=at + 1 { put(k, ' ', th.bg, th.ansi[1]); } }
                put(at, 'x', if hot { th.bg } else { render::mix(bg, fg, 170) }, if hot { th.ansi[1] } else { bg });
            }
            // Shells often title themselves "user@host: dir"; only the end tells tabs apart.
            let title = self.tab_title(i);
            let short = title.split_once(':').filter(|(a, b)| a.contains('@') && !a.contains(' ') && !b.trim().is_empty())
                .map_or(title.as_str(), |(_, b)| b.trim());
            let bell = self.tabs[i].bell;
            let label = format!("{}{} {short}", if bell { "!" } else { "" }, i + 1);
            let room = width.saturating_sub(if lay.close { 4 } else { 2 });
            let (length, keep) = (label.chars().count(), label.chars().count() - short.chars().count());
            // The end of a long path says more than its start.
            let path = short.starts_with(['/', '~']) && keep + 2 < room;
            for k in 0..length.min(room) {
                let skip = if path { length.saturating_sub(room) } else { 0 };
                let dots = length > room && k == if path { keep } else { room - 1 };
                let ch = if dots { '…' } else { label.chars().nth(if k < keep { k } else { k + skip }).unwrap_or(' ') };
                put(start + 1 + k, ch, if bell && k == 0 { th.ansi[3] } else { fg }, bg);
            }
        }
        out
    }

    /// Text shown over the bottom row: the search prompt or a message.
    fn overlay(&mut self, cols: usize) {
        let th = &self.pal.theme;
        let (text, color) = match (&self.search, &self.message) {
            (Some(s), _) => (format!(" find: {}▏ {}", s.query, if s.found { "  Enter: older  Shift+Enter: newer  Esc: close" } else { "  no match" }),
                if s.found { th.accent } else { th.ansi[1] }),
            (None, Some((m, _))) => (format!(" {m}"), th.accent),
            _ => return,
        };
        let start = self.cells.len() - cols;
        let mut chars = text.chars();
        for c in &mut self.cells[start..] { *c = self.pal.cell(chars.next().unwrap_or(' '), th.bg, 0xff00_0000 | color); }
    }

    fn draw(&mut self) {
        self.dirty = false;
        let Some(tab) = self.tabs.get(self.active) else { return };
        let link = self.link.as_ref().map(|l| (l.0, l.1));
        let view = View { focused: self.focused, cursor_visible: self.blink_on || !self.focused, link };
        // Clear the flag before reading, so output arriving during the copy asks for another frame.
        tab.pending.store(false, Ordering::Release);
        let term = tab.term.lock();
        let (cols, rows) = (term.columns(), term.screen_lines());
        let Frame { cursor, clear, runs } = render::snapshot(&term, &self.pal, &view, &mut self.cells);
        let blinking = term.cursor_style().blinking && term.mode().contains(TermMode::SHOW_CURSOR);
        let offset = term.grid().display_offset() as i32;
        let (images, next) = pty::lock(&tab.gfx).collect(offset, rows as i32, cols as i32, &runs);
        drop(term);
        self.animate_at = next;
        self.signs.clear();
        self.signs.extend((0..rows as i32).map(|row| {
            let mut h = DefaultHasher::new();
            let mut any = 0;
            for d in images.iter().filter(|d| d.covers(row, self.fonts.cell_h as i32)) { d.sign(row, self.fonts.cell_h as i32, &mut h); any = 1; }
            if any == 0 { 0 } else { h.finish() | 1 }
        }));
        self.overlay(cols);

        if !(blinking && self.focused) { self.blink_at = None; self.blink_on = true; }
        else if self.blink_at.is_none() { self.blink_at = Some(Instant::now() + BLINK); }

        let ((ox, oy), bar_h) = (self.origin(), self.bar_h());
        let bar = if bar_h > 0 { self.bar_cells() } else { vec![] };
        let (Some(surface), Some(window)) = (&mut self.surface, &self.window) else { return };
        if cursor != self.ime_at {
            self.ime_at = cursor;
            let (cw, ch) = (self.fonts.cell_w, self.fonts.cell_h);
            window.set_ime_cursor_area(winit::dpi::PhysicalPosition::new((ox + cursor.1 * cw) as i32, (oy + cursor.0 * ch) as i32),
                PhysicalSize::new(cw as u32, ch as u32));
        }

        let (w, h) = self.size;
        let Ok(mut buf) = surface.buffer_mut() else { return };
        // Age 1 means the buffer still holds the previous frame, so partial updates are safe.
        let full = self.full || buf.age() != 1 || self.cells.len() != self.old_cells.len() || self.signs.len() != self.old_signs.len()
            || clear != self.old_clear;
        if buf.len() != w * h { return; }
        let mut canvas = Canvas { px: &mut buf, w, h };
        let mut damage: Vec<Rect> = vec![];
        if full { canvas.px.fill(clear); }
        if bar_h > 0 && (full || bar != self.old_bar) {
            canvas.fill(0, 0, w, bar_h, 0xff00_0000 | render::mix(self.pal.theme.bg, self.pal.theme.fg, 22));
            // Extend each cell's background over the bar's extra height.
            for (i, c) in bar.iter().enumerate() {
                let x = i * self.fonts.cell_w;
                canvas.fill(x, 0, x + self.fonts.cell_w, bar_h, c.bg);
            }
            canvas.row(&mut self.fonts, &bar, 0, 4);
            damage.push(rect(0, 0, w, bar_h));
        }
        for row in 0..rows {
            let r = row * cols..(row + 1) * cols;
            if !full && self.cells[r.clone()] == self.old_cells[r.clone()] && self.signs[row] == self.old_signs[row] { continue; }
            let y = oy + row * self.fonts.cell_h;
            if y >= h { break; }
            // Slanted glyphs may have leaned into the margins.
            if !full {
                let (bg, end) = (clear, ox + cols * self.fonts.cell_w);
                canvas.fill(0, y, ox, y + self.fonts.cell_h, bg);
                canvas.fill(end, y, w, y + self.fonts.cell_h, bg);
            }
            // The search prompt and messages cover images too.
            let covered = row + 1 == rows && (self.search.is_some() || self.message.is_some());
            if self.signs[row] == 0 || covered { canvas.row(&mut self.fonts, &self.cells[r], ox, y); }
            else {
                let here: Vec<&Draw> = images.iter().filter(|d| d.covers(row as i32, self.fonts.cell_h as i32)).collect();
                canvas.row_with_images(&mut self.fonts, &self.cells[r], ox, y, &here, oy, clear);
            }
            let row_h = self.fonts.cell_h.min(h - y);
            match damage.last_mut() {
                Some(d) if d.y as usize + d.height.get() as usize == y => d.height = d.height.saturating_add(row_h as u32),
                _ => damage.push(rect(0, y, w, row_h)),
            }
        }
        if full { damage = vec![rect(0, 0, w, h)]; }
        if !damage.is_empty() && buf.present_with_damage(&damage).is_err() { return; }
        std::mem::swap(&mut self.cells, &mut self.old_cells);
        std::mem::swap(&mut self.signs, &mut self.old_signs);
        self.old_bar = bar;
        self.old_clear = clear;
        self.full = false;
        self.last_frame = Some(Instant::now());
    }

    fn resize(&mut self, s: PhysicalSize<u32>) {
        let (Some(w), Some(h)) = (NonZeroU32::new(s.width), NonZeroU32::new(s.height)) else { return };
        if let Some(surface) = &mut self.surface && surface.resize(w, h).is_ok() {
            self.size = (s.width as usize, s.height as usize);
            self.relayout();
        }
    }

    fn open_window(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let attrs = |app: &App| {
            let pad = app.padding() * 2;
            Window::default_attributes().with_title("wisp").with_name("wisp", "wisp").with_decorations(app.cfg.decorations)
                .with_inner_size(PhysicalSize::new((app.cfg.columns * app.fonts.cell_w + pad) as u32, (app.cfg.rows * app.fonts.cell_h + pad + app.bar_h()) as u32))
        };
        // A see-through capable window lets opacity change live; not every display offers one.
        let window = el.create_window(attrs(self).with_transparent(true)).or_else(|_| el.create_window(attrs(self)))
            .map_err(|e| format!("cannot open a window: {e}"))?;
        let window = Rc::new(window);
        window.set_cursor(CursorIcon::Text);
        window.set_ime_allowed(true);
        let scale = window.scale_factor() as f32;
        let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        self.surface = Some(Surface::new(&context, window.clone()).map_err(|e| e.to_string())?);
        self.window = Some(window.clone());
        if scale != self.scale {
            self.scale = scale;
            self.reload_fonts();
            if let Some(s) = attrs(self).inner_size { let _ = window.request_inner_size(s); }
        }
        self.resize(window.inner_size());
        self.new_tab(None)
    }

    fn term_event(&mut self, id: u64, e: Event, el: &ActiveEventLoop) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        match e {
            Event::Wakeup => if i == self.active { self.dirty = true },
            Event::Title(_) | Event::ResetTitle => {
                let t = if let Event::Title(t) = e { t } else { String::new() };
                self.tabs[i].title = t.chars().filter(|c| !c.is_control()).take(200).collect();
                if i == self.active { self.update_title(); }
                self.dirty = true;
            }
            Event::PtyWrite(s) => self.tabs[i].write(s.into_bytes()),
            Event::ClipboardStore(k, s) => self.set_clipboard(s, k == ClipboardType::Selection),
            Event::ColorRequest(n, f) => {
                let over = self.tabs[i].term.lock().colors()[n];
                let c = self.pal.colors[n.min(NamedColor::DimForeground as usize)];
                let c = over.unwrap_or(Rgb { r: (c >> 16) as u8, g: (c >> 8) as u8, b: c as u8 });
                self.tabs[i].write(f(c).into_bytes());
            }
            Event::TextAreaSizeRequest(f) => self.tabs[i].write(f(self.window_size()).into_bytes()),
            Event::Bell => {
                if i != self.active && self.cfg.bell { self.tabs[i].bell = true; self.dirty = true; }
                if self.cfg.bell && !self.focused && let Some(w) = &self.window { w.request_user_attention(Some(UserAttentionType::Informational)); }
            }
            Event::CursorBlinkingChange => self.dirty = true,
            Event::Exit => self.close_tab(i, el),
            Event::ClipboardLoad(..) | Event::MouseCursorDirty | Event::ChildExit(_) => {}
        }
    }
}

/// Path of this program, also right after an update replaced the file.
fn exe() -> PathBuf {
    let p = std::env::current_exe().unwrap_or("wisp".into());
    p.to_str().and_then(|s| s.strip_suffix(" (deleted)")).map(PathBuf::from).unwrap_or(p)
}

fn rect(x: usize, y: usize, w: usize, h: usize) -> Rect {
    let n = |v: usize| NonZeroU32::new(v as u32).unwrap_or(NonZeroU32::MIN);
    Rect { x: x as u32, y: y as u32, width: n(w), height: n(h) }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() && let Err(e) = self.open_window(el) {
            eprintln!("wisp: {e}");
            std::process::exit(1);
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, e: UserEvent) {
        match e {
            UserEvent::Term(id, e) => self.term_event(id, e, el),
            // Editors save in several steps; wait for them to finish.
            UserEvent::ConfigChanged => self.reload_at = Some(Instant::now() + Duration::from_millis(60)),
            UserEvent::SerpantinumChanged => if self.cfg.theme_name == config::SERPANTINUM { self.reload_at = Some(Instant::now() + Duration::from_millis(60)); },
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        if self.tabs.is_empty() { return; }
        match e {
            WindowEvent::CloseRequested => self.ask_exit(el),
            WindowEvent::Resized(s) => self.resize(s),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => { self.scale = scale_factor as f32; self.reload_fonts(); }
            WindowEvent::RedrawRequested => { self.full = true; self.dirty = true; }
            WindowEvent::Occluded(o) => { self.visible = !o; self.full = true; self.dirty = true; }
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.swallowed.clear();
                self.blink_on = true;
                self.dirty = true;
                let t = &self.tabs[self.active];
                let wants = t.term.lock().mode().contains(TermMode::FOCUS_IN_OUT);
                if wants { t.write(if f { &b"\x1b[I"[..] } else { &b"\x1b[O"[..] }); }
            }
            WindowEvent::ModifiersChanged(m) => { self.mods = m.state(); self.update_link(); }
            // Synthetic presses are keys already held when focus arrived, e.g. from Alt+Tab.
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => self.key(event, el),
            WindowEvent::Ime(Ime::Commit(s)) => match &mut self.search {
                Some(q) => { q.query.push_str(&s); self.find(Direction::Left, false); }
                None => self.type_bytes(s.into_bytes()),
            },
            WindowEvent::CursorMoved { position, .. } => { self.mouse = (position.x, position.y); self.mouse_moved(); }
            WindowEvent::CursorLeft { .. } => { self.mouse.1 = f64::MAX; self.update_hover(); self.mouse.1 = self.origin().1 as f64; }
            WindowEvent::MouseInput { state, button, .. } => self.mouse_button(state == ElementState::Pressed, button, el),
            WindowEvent::MouseWheel { delta, .. } => self.scroll(delta),
            WindowEvent::DroppedFile(p) => {
                let quoted = format!("'{}' ", p.to_string_lossy().replace('\'', "'\\''"));
                let mode = *self.tabs[self.active].term.lock().mode();
                self.type_bytes(input::paste(&quoted, mode));
            }
            _ => {}
        }
    }

    /// Runs once all queued events are handled: do timed work, draw if needed, then sleep.
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.tabs.is_empty() { return; }
        let now = Instant::now();
        let due = |t: Option<Instant>| t.is_some_and(|t| t <= now);
        if due(self.reload_at) { self.reload_at = None; self.reload(false); }
        if due(self.message.as_ref().map(|m| m.1)) { self.message = None; self.dirty = true; }
        if due(self.blink_at) { self.blink_at = None; self.blink_on = !self.blink_on; self.dirty = true; }
        if due(self.animate_at) { self.animate_at = None; self.dirty = true; }
        let next_frame = self.last_frame.map(|t| t + Duration::from_secs(1) / self.cfg.max_fps);
        if self.dirty && self.visible && next_frame.is_none_or(|t| t <= now) { self.draw(); }
        let frame = next_frame.filter(|_| self.dirty && self.visible);
        let wake = [self.reload_at, self.message.as_ref().map(|m| m.1), self.blink_at, self.animate_at.filter(|_| self.visible), frame].into_iter().flatten().min();
        el.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tab_is_reachable_at_any_width() {
        for cols in 2..200 { for n in 1..40 { for active in 0..n {
            let l = TabLayout::new(cols, n, active, true);
            assert!((l.first..l.first + l.shown).contains(&active), "{cols} {n} {active} {l:?}");
            assert!(l.first + l.shown <= n);
            let hits: Vec<Option<Hit>> = (0..cols).map(|c| l.hit(c)).collect();
            if cols >= 20 {
                assert!(hits.contains(&Some(Hit::Tab(active))) && hits.contains(&Some(Hit::Close(active))) && hits.contains(&Some(Hit::New)), "{cols} {n} {active} {l:?}");
                assert_eq!(hits.contains(&Some(Hit::Before)), l.first > 0);
                assert_eq!(hits.contains(&Some(Hit::After)), l.first + l.shown < n);
            }
        } } }
        assert_eq!(TabLayout::new(100, 2, 0, true).hit(26), Some(Hit::Close(0)));
        assert_eq!(TabLayout::new(100, 2, 0, false).hit(26), Some(Hit::Tab(0)));
    }
}
