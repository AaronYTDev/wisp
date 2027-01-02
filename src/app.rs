//! Window, tabs, panes, and event handling.
mod actions;
mod draw;
mod mouse;
mod outside;
pub use outside::ask;

use crate::Args;
use crate::config::{self, AfterClose, Access, Borders, Config, CursorStyle, Edge, Layout, NewPlace, Press, Start, TabBar};
use crate::font::Fonts;
use crate::gfx::Graphics;
use crate::layout::{Area, Hit, Plan, TabLayout};
use crate::popup::Popup;
use crate::pty::{self, Host, Msg, Notice, PtySender};
use crate::render::{Cell, Palette};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Point;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{self, ClipboardType, Osc52, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{self, CursorShape, NamedColor, Rgb};
use arboard::Clipboard;
use softbuffer::Surface;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{ModifiersState, PhysicalKey};
#[cfg(target_os = "macos")]
use winit::platform::macos::{OptionAsAlt, WindowAttributesExtMacOS, WindowExtMacOS};
#[cfg(not(target_os = "macos"))]
use winit::platform::x11::WindowAttributesExtX11;
use winit::window::{CursorIcon, Fullscreen, UserAttentionType, Window, WindowId};

const VERSION: &str = env!("CARGO_PKG_VERSION");

enum UserEvent {
    Term(u64, Event), Notice(u64, Notice), ConfigChanged, SerpantinumChanged,
    /// The desktop is now light or dark: `config::LIGHT` or `config::DARK`.
    Desktop(u8),
    FontsChanged,
    /// Actions from `wisp do`, and where the answer goes.
    Remote(Vec<String>, mpsc::Sender<String>),
}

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
impl Host for Listener { fn notice(&self, n: Notice) { let _ = self.proxy.send_event(UserEvent::Notice(self.id, n)); } }

/// Where the text of a pane starts, in pixels, and its size in cells.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Geo { x: usize, y: usize, cols: usize, rows: usize }
impl Dimensions for Geo {
    fn total_lines(&self) -> usize { self.rows }
    fn screen_lines(&self) -> usize { self.rows }
    fn columns(&self) -> usize { self.cols }
}

/// One terminal.
struct Pane {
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
    /// This pane shows the settings editor.
    settings: bool,
    /// Rows, columns and cell size last reported to the program.
    told: (u16, u16, u16, u16),
    /// Place in the window; `None` while it is not shown.
    area: Option<Area>,
    geo: Geo,
    bell: bool,
    flash: Option<Instant>,
    /// When the running command was started.
    started: Option<Instant>,
    progress: Option<u8>,
    /// The command it was started with, if that is not the shell.
    run: Option<Vec<String>>,
    /// How the last command ended, if that was while the tab was not open.
    ended: Option<u8>,
    marks: Vec<(usize, RegexSearch)>,
    /// The program ended, and the pane stays until a key is pressed.
    dead: bool,
    // Drawing state
    cells: Vec<Cell>,
    old_cells: Vec<Cell>,
    /// What else is on each row, such as images and the scrollbar, as hashes.
    signs: Vec<u64>,
    old_signs: Vec<u64>,
    old_title: Vec<Cell>,
    /// Background of the margins; programs can change it.
    old_clear: u32,
}

impl Pane {
    fn write(&self, bytes: impl Into<std::borrow::Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() { self.pty.send(Msg::Input(bytes)); }
    }

    /// The process group in the foreground.
    fn group(&self) -> Option<i32> {
        // SAFETY: the descriptor is owned by this pane, so it is open.
        let group = unsafe { libc::tcgetpgrp(self.tty.as_ref()?.as_raw_fd()) };
        (group > 1).then_some(group)
    }

    /// Name of the program in the foreground.
    fn program(&self) -> Option<String> { outside::process_name(self.group()?) }

    /// The same, unless that is just the shell.
    fn busy(&self) -> Option<String> { if self.settings || self.dead || self.group()? as u32 == self.pid { None } else { self.program() } }

    fn cwd(&self) -> Option<PathBuf> { outside::process_dir(self.pid as i32) }
}

struct Tab {
    id: u64,
    panes: Vec<Pane>,
    active: usize,
    /// Panes by when they were used, the latest first.
    recent: Vec<u64>,
    plan: Plan,
    name: Option<String>,
    /// The bell rang, or something was printed, while another tab was open.
    bell: bool,
    activity: bool,
    /// Keys go to every pane.
    broadcast: bool,
}

impl Tab {
    fn pane(&self) -> &Pane { &self.panes[self.active] }
    fn ids(&self) -> Vec<u64> { self.panes.iter().map(|p| p.id).collect() }
    fn busy(&self) -> Option<String> { self.panes.iter().find_map(Pane::busy) }
}

/// A selection or the scrollbar following the mouse.
#[derive(Clone, Copy, PartialEq)]
enum Drag { None, Select { from: (f64, f64), moved: bool }, Bar(f64) }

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
    buffers: HashMap<String, String>,
    socket: Option<PathBuf>,
    /// Changes between a light and a dark desktop are being watched.
    following: bool,
    tabs: Vec<Tab>,
    active: usize,
    /// Tabs by when they were used, the latest first.
    /// Names and folders of closed tabs, to open them again.
    closed: Vec<(Option<String>, Option<PathBuf>)>,
    recent: Vec<u64>,
    next_id: u64,
    size: (usize, usize),
    // Drawing state
    old_bar: Vec<Cell>,
    /// The background picture at the size of the window.
    back: Option<Vec<u32>>,
    /// When something that moves needs its next frame.
    animate_at: Option<Instant>,
    /// Where the cursor was, and the trail it leaves: its start and when that was.
    cursor_was: Option<(u64, (usize, usize))>,
    trail: Option<((f32, f32), Instant)>,
    dirty: bool,
    full: bool,
    last_frame: Option<Instant>,
    visible: bool,
    focused: bool,
    blink_on: bool,
    blink_at: Option<Instant>,
    last_key: Instant,
    ime_at: (usize, usize),
    message: Option<(String, Instant)>,
    reload_at: Option<Instant>,
    popup: Option<Popup>,
    last_bell: Option<Instant>,
    // Input state
    mods: ModifiersState,
    mouse: (f64, f64),
    cell: (usize, usize),
    button: Option<u8>,
    drag: Drag,
    clicks: (u8, Instant, (usize, usize), u8),
    wheel: f32,
    link: Option<(Point, Point, String)>,
    hover: Option<Hit>,
    bar_hover: bool,
    pressed: Option<Hit>,
    pointer_hidden: bool,
    hide_at: Option<Instant>,
    /// Keys whose press ran an action, so that programs don't see their release either.
    swallowed: Vec<PhysicalKey>,
    /// The first keys of a sequence, and until when the next one may come.
    typed: Vec<Press>,
    typed_until: Option<Instant>,
    mode: Option<String>,
    /// A close request waiting to be repeated, as tab or pane id (0 for the window).
    confirm: Option<(u64, Instant)>,
}

pub fn run(args: Args) -> Result<(), String> {
    outside::recall_desktop();
    let (cfg, message) = match Config::load(&args.config, &args.overrides) {
        Ok((c, w)) => (c, w.first().cloned()),
        Err((e, c)) => (c, Some(e)),
    };
    crate::font::prepare(&cfg.font);
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy = event_loop.create_proxy();
    let watch_proxy = proxy.clone();
    let config = args.config.clone();
    // Setting this up takes a moment that the window need not wait for.
    std::thread::spawn(move || config.parent().and_then(|dir| {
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
        if let Ok(real) = config.canonicalize() && let Some(d) = real.parent().filter(|d| *d != dir) { let _ = w.watch(d, RecursiveMode::NonRecursive); }
        // It watches until wisp ends.
        std::mem::forget(w);
        Some(())
    }));
    let fonts = Fonts::new(&cfg.font, px(cfg.font_size, 1.0))?;
    let now = Instant::now();
    let mut app = App {
        pal: Palette::new(&cfg, true), fonts, zoom: 0.0, scale: 1.0,
        args, cfg, proxy, window: None, surface: None, clipboard: None, buffers: HashMap::new(), socket: None, following: false, closed: vec![], tabs: vec![], active: 0, recent: vec![], next_id: 1,
        size: (1, 1), old_bar: vec![], back: None, animate_at: None, cursor_was: None, trail: None, dirty: true, full: true, last_frame: None,
        visible: true, focused: true, blink_on: true, blink_at: None, last_key: now, ime_at: (usize::MAX, 0),
        message: message.map(|m| (m, now + Duration::from_secs(10))), reload_at: None, popup: None, last_bell: None,
        mods: ModifiersState::empty(), mouse: (0.0, 0.0), cell: (0, 0), button: None, drag: Drag::None,
        clicks: (0, now, (0, 0), 0), wheel: 0.0, link: None, hover: None, bar_hover: false, pressed: None, pointer_hidden: false, hide_at: None,
        swallowed: vec![], typed: vec![], typed_until: None, mode: None, confirm: None,
    };
    let result = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    app.remember();
    if let Some(s) = &app.socket { let _ = std::fs::remove_file(s); }
    result
}

fn px(points: f32, scale: f32) -> f32 { points * 96.0 / 72.0 * scale }

/// Starts a detached program without leaving a zombie behind.
fn spawn(cmd: &mut Command) -> std::io::Result<()> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(target_os = "macos")]
fn option_as_alt(cfg: &Config) -> OptionAsAlt {
    match cfg.option_as_alt.as_str() { "left" => OptionAsAlt::OnlyLeft, "right" => OptionAsAlt::OnlyRight, "both" => OptionAsAlt::Both, _ => OptionAsAlt::None }
}

/// A command line for a shell, or nothing for the usual shell.
fn shell_line(s: &str) -> Option<Vec<String>> { (!s.trim().is_empty()).then(|| ["sh", "-c", s].map(String::from).to_vec()) }

impl App {
    // ---- Layout -------------------------------------------------------------------------------

    fn scaled(&self, n: usize) -> usize { (n as f32 * self.scale).round() as usize }
    fn line_h(&self) -> usize { self.fonts.cell_h + 2 * self.cfg.tabs.padding }

    /// The tab bar's place when there are `tabs` tabs. It has no size while it is hidden.
    fn bar_area(&self, tabs: usize) -> Area {
        let show = match self.cfg.tab_bar { TabBar::Always => true, TabBar::Never => false, TabBar::Auto => tabs >= self.cfg.tabs.min_tabs };
        if !show { return Area::default(); }
        let ((w, h), line) = (self.size, self.line_h());
        let side = (self.cfg.tabs.side_width * self.fonts.cell_w).min(w / 2);
        match self.cfg.tabs.edge {
            Edge::Top => Area { x: 0, y: 0, w, h: line }, Edge::Bottom => Area { x: 0, y: h.saturating_sub(line), w, h: line },
            Edge::Left => Area { x: 0, y: 0, w: side, h }, Edge::Right => Area { x: w - side, y: 0, w: side, h },
        }
    }

    /// The room for panes beside the tab bar.
    fn content(&self, tabs: usize) -> Area {
        let (bar, (w, h)) = (self.bar_area(tabs), self.size);
        let whole = Area { x: 0, y: 0, w, h };
        if bar.h == 0 { return whole; }
        match self.cfg.tabs.edge {
            Edge::Top => Area { y: bar.h.min(h), h: h.saturating_sub(bar.h), ..whole }, Edge::Bottom => Area { h: h.saturating_sub(bar.h), ..whole },
            Edge::Left => Area { x: bar.w, w: w - bar.w, ..whole }, Edge::Right => Area { w: w - bar.w, ..whole },
        }
    }

    /// Rows and columns of cells in the tab bar.
    fn bar_cells_size(&self) -> (usize, usize) {
        let a = self.bar_area(self.tabs.len());
        ((a.h / self.line_h()).max(1), (a.w / self.fonts.cell_w).max(1))
    }
    fn bar_is_column(&self) -> bool { matches!(self.cfg.tabs.edge, Edge::Left | Edge::Right) }

    fn border(&self, panes: usize) -> usize { if panes < 2 || self.cfg.panes.borders == Borders::None { 0 } else { self.scaled(self.cfg.panes.border_width).max(1) } }

    fn geometry(&self, a: Area, panes: usize) -> Geo {
        let [t, r, b, l] = self.cfg.padding.map(|p| (p as f32 * self.scale) as usize);
        let top = t + if self.cfg.panes.titles && panes > 1 { self.fonts.cell_h } else { 0 };
        let (w, h) = (a.w.saturating_sub(l + r), a.h.saturating_sub(top + b));
        let (cols, rows) = ((w / self.fonts.cell_w).max(2), (h / self.fonts.cell_h).max(1));
        let spare = |room: usize, used: usize| if self.cfg.balance_padding { room.saturating_sub(used) / 2 } else { 0 };
        Geo { x: a.x + l + spare(w, cols * self.fonts.cell_w), y: a.y + top + spare(h, rows * self.fonts.cell_h), cols, rows }
    }

    fn arrange(&self, plan: &Plan, ids: &[u64], active: usize, tabs: usize) -> Vec<Option<Area>> {
        let (n, c) = (ids.len(), &self.cfg.panes);
        let (line, free) = (self.border(n), if n > 1 { self.scaled(c.gap) } else { 0 });
        let mut a = self.content(tabs);
        if c.borders == Borders::All && n > 1 { let i = line + free; a = Area { x: a.x + i, y: a.y + i, w: a.w.saturating_sub(2 * i), h: a.h.saturating_sub(2 * i) }; }
        plan.place(ids, active, a, line + 2 * free, c)
    }

    fn window_size(&self, g: Geo) -> WindowSize {
        WindowSize { num_lines: g.rows as u16, num_cols: g.cols as u16, cell_width: self.fonts.cell_w as u16, cell_height: self.fonts.cell_h as u16 }
    }

    /// Fits every pane to the window. Cheap when nothing changed.
    fn relayout(&mut self) {
        let cell = (self.fonts.cell_w as u32, self.fonts.cell_h as u32);
        let (limit, images) = (self.cfg.image_memory << 20, self.cfg.images);
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            let n = t.panes.len();
            let places: Vec<_> = self.arrange(&t.plan, &t.ids(), t.active, self.tabs.len()).into_iter().map(|a| a.map(|a| { let g = self.geometry(a, n); (a, g, self.window_size(g)) })).collect();
            for (p, place) in self.tabs[i].panes.iter_mut().zip(places) {
                p.area = place.map(|p| p.0);
                let Some((_, g, ws)) = place else { continue };
                p.geo = g;
                let mut term = p.term.lock();
                let mut gfx = pty::lock(&p.gfx);
                gfx.configure(cell, limit, images);
                if (term.columns(), term.screen_lines()) != (g.cols, g.rows) { gfx.resize(&mut term, g); }
                drop((gfx, term));
                let size = (ws.num_lines, ws.num_cols, ws.cell_width, ws.cell_height);
                // Programs that draw images care about the cell size too.
                if size != p.told { p.told = size; p.pty.send(Msg::Resize(ws)); }
            }
        }
        self.full = true;
        self.dirty = true;
    }

    fn reload_fonts(&mut self) {
        let size = (self.cfg.font_size + self.zoom).clamp(4.0, 128.0);
        match Fonts::new(&self.cfg.font, px(size, self.scale)) {
            Ok(f) => self.fonts = f,
            Err(e) => self.say(e),
        }
        self.set_steps();
        self.relayout();
    }

    fn set_steps(&self) {
        if let Some(w) = &self.window { w.set_resize_increments(self.cfg.resize_in_steps.then(|| PhysicalSize::new(self.fonts.cell_w as u32, self.fonts.cell_h as u32))); }
    }

    fn say(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), Instant::now() + Duration::from_secs(5)));
        self.dirty = true;
    }

    // ---- Panes and tabs -----------------------------------------------------------------------

    fn tab(&self) -> &Tab { &self.tabs[self.active] }
    fn pane(&self) -> &Pane { self.tabs[self.active].pane() }
    fn find_pane(&self, id: u64) -> Option<(usize, usize)> { self.tabs.iter().enumerate().find_map(|(i, t)| t.panes.iter().position(|p| p.id == id).map(|k| (i, k))) }
    /// Where a new terminal starts, unless it is told.
    fn cwd(&self) -> Option<PathBuf> {
        match self.cfg.directory.as_str() { "current" => self.tabs.get(self.active)?.pane().cwd(), "home" => Some(config::home("~")), d => Some(config::home(d)).filter(|d| d.is_dir()) }
    }

    fn term_config(&self) -> term::Config {
        let shape = match self.cfg.cursor {
            CursorStyle::Block => CursorShape::Block, CursorStyle::Beam => CursorShape::Beam, CursorStyle::Underline => CursorShape::Underline,
        };
        let mut c = term::Config {
            scrolling_history: self.cfg.history,
            default_cursor_style: ansi::CursorStyle { shape, blinking: self.cfg.blink },
            kitty_keyboard: true,
            osc52: match (self.cfg.clipboard_write, self.cfg.clipboard_read != Access::Deny) { (true, true) => Osc52::CopyPaste, (true, false) => Osc52::OnlyCopy, (false, true) => Osc52::OnlyPaste, _ => Osc52::Disabled },
            ..Default::default()
        };
        c.semantic_escape_chars.retain(|c| !self.cfg.mouse.word_characters.contains(c));
        c
    }

    /// Starts a program in a terminal of its own.
    fn start(&mut self, id: u64, run: Option<Vec<String>>, dir: Option<PathBuf>, geo: Geo) -> Result<Pane, String> {
        let own = run.clone();
        let command = run.or_else(|| self.cfg.shell_command());
        let mut env = self.cfg.env.clone();
        // Apps of a Mac start in / and without a language. Its usual way to start a shell hides the shell behind `login`.
        #[cfg(target_os = "macos")]
        let (command, dir) = {
            if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() { env.entry("LC_CTYPE".into()).or_insert("UTF-8".into()); }
            let lost = std::env::current_dir().is_ok_and(|d| d == std::path::Path::new("/"));
            (command.or_else(|| Some(vec![std::env::var("SHELL").unwrap_or("/bin/zsh".into()), "-l".into()])), dir.or_else(|| lost.then(|| config::home("~"))))
        };
        for (k, v) in [("TERM", self.cfg.term.as_str()), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "wisp"), ("TERM_PROGRAM_VERSION", VERSION), ("WISP", VERSION)] {
            env.entry(k.into()).or_insert(v.into());
        }
        env.insert("WISP_PANE".into(), id.to_string());
        if let Some(s) = &self.socket { env.insert("WISP_SOCKET".into(), s.to_string_lossy().into()); }
        let options = tty::Options { shell: command.map(|c| tty::Shell::new(c[0].clone(), c[1..].to_vec())), working_directory: dir, drain_on_exit: true, env };
        let window_id = self.window.as_ref().map_or(0, |w| u64::from(w.id()));
        let ws = self.window_size(geo);
        let mut note = None;
        let pty = tty::new(&options, ws, window_id).or_else(|e| {
            note = Some(format!("{e}; using your login shell"));
            tty::new(&tty::Options { shell: None, ..options }, ws, window_id)
        }).map_err(|e| format!("cannot start a shell: {e}"))?;
        if let Some(n) = note { self.say(n); }

        let pending = Arc::new(AtomicBool::new(false));
        let listener = Listener { id, proxy: self.proxy.clone(), pending: pending.clone() };
        let term = Arc::new(FairMutex::new(Term::new(self.term_config(), &geo, listener.clone())));
        let pid = pty.child().id();
        let tty = pty.file().try_clone().ok().map(OwnedFd::from);
        let wake = listener.clone();
        let gfx = Arc::new(Mutex::new(Graphics::new(ws.num_lines as usize, (ws.cell_width as u32, ws.cell_height as u32),
            self.cfg.image_memory << 20, self.cfg.images, Arc::new(move || wake.send_event(Event::Wakeup)))));
        let sender = pty::spawn(pty, term.clone(), gfx.clone(), listener.clone()).map_err(|e| e.to_string())?;
        let told = (ws.num_lines, ws.num_cols, ws.cell_width, ws.cell_height);
        Ok(Pane { id, term, gfx, listener, pty: sender, pending, pid, tty, title: String::new(), settings: false, told, area: None, geo, bell: false, flash: None, started: None, progress: None, ended: None, run: own,
            marks: vec![], dead: false, cells: vec![], old_cells: vec![], signs: vec![], old_signs: vec![], old_title: vec![], old_clear: 0 })
    }

    fn take_id(&mut self) -> u64 { self.next_id += 1; self.next_id - 1 }

    fn new_tab(&mut self, run: Option<Vec<String>>, dir: Option<PathBuf>) -> Result<(), String> {
        let (id, pane, n) = (self.take_id(), self.take_id(), self.tabs.len() + 1);
        let geo = self.geometry(self.content(n), 1);
        let dir = dir.or_else(|| self.cwd());
        let pane = self.start(pane, run, dir, geo)?;
        self.add_tab(id, pane);
        self.hook("tab_opened", &[]);
        Ok(())
    }

    /// Opens a tab around a pane.
    fn add_tab(&mut self, id: u64, pane: Pane) {
        let mut plan = Plan::new(&self.cfg.panes);
        plan.sync(&[pane.id]);
        let at = if self.tabs.is_empty() { 0 } else if self.cfg.tabs.new_at_end { self.tabs.len() } else { self.active + 1 };
        self.tabs.insert(at, Tab { id, recent: vec![pane.id], panes: vec![pane], active: 0, plan, name: None, bell: false, activity: false, broadcast: false });
        self.select_tab(at);
        self.relayout();
    }

    /// Opens a pane beside the active one, in a direction or where the layout puts it.
    fn split(&mut self, dir: Option<config::Dir>, run: Option<Vec<String>>, cwd: Option<PathBuf>) -> Result<(), String> {
        use config::Dir;
        let id = self.take_id();
        let t = self.tab();
        let old = t.pane().id;
        // Without a direction, the longer side is cut.
        let wide = t.pane().area.is_none_or(|a| a.w >= a.h);
        let side = dir.map_or(wide, |d| matches!(d, Dir::Left | Dir::Right));
        let place = self.cfg.panes.place;
        let before = dir.map_or(place == NewPlace::Before, |d| matches!(d, Dir::Left | Dir::Up));
        let at = match place { NewPlace::First if dir.is_none() => 0, NewPlace::Last if dir.is_none() => t.panes.len(), _ => t.active + !before as usize };
        let mut plan = t.plan.clone();
        plan.zoomed = false;
        if let Some(tree) = &mut plan.tree { tree.insert(old, id, side, before); }
        let mut ids = t.ids();
        ids.insert(at, id);
        plan.shares.insert(at.min(plan.shares.len()), 1.0);
        plan.sync(&ids);
        let area = self.arrange(&plan, &ids, at, self.tabs.len())[at].unwrap_or(self.content(self.tabs.len()));
        let geo = self.geometry(area, ids.len());
        let cwd = cwd.or_else(|| self.cwd());
        let pane = self.start(id, run, cwd, geo)?;
        let t = &mut self.tabs[self.active];
        t.plan = plan;
        t.panes.insert(at, pane);
        self.focus_pane(at);
        self.relayout();
        Ok(())
    }

    fn report_focus(&self, on: bool) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let p = t.pane();
        let wants = p.term.lock().mode().contains(TermMode::FOCUS_IN_OUT);
        if wants { p.write(if on { &b"\x1b[I"[..] } else { &b"\x1b[O"[..] }); }
    }

    fn focus_pane(&mut self, i: usize) {
        if i >= self.tab().panes.len() { return; }
        let hidden = self.tab().panes[i].area.is_none();
        let id = self.tab().panes[i].id;
        // Closing panes can leave the same number on another pane.
        let changed = self.tab().recent.first() != Some(&id);
        if changed && self.focused && self.tab().active < self.tab().panes.len() { self.report_focus(false); }
        let t = &mut self.tabs[self.active];
        t.active = i;
        t.recent.retain(|r| *r != id);
        t.recent.insert(0, id);
        t.panes[i].bell = false;
        if changed && self.focused { self.report_focus(true); }
        if changed && matches!(self.popup, Some(Popup::Search { .. } | Popup::Hints { .. })) { self.popup = None; }
        (self.link, self.drag, self.full, self.dirty) = (None, Drag::None, true, true);
        self.update_title();
        if hidden { self.relayout(); }
    }

    fn close_pane(&mut self, tab: usize, i: usize, el: &ActiveEventLoop) {
        if self.tabs.get(tab).is_none_or(|t| i >= t.panes.len()) { return; }
        if self.tabs[tab].panes.len() == 1 { return self.close_tab(tab, el); }
        self.take_pane(tab, i).pty.send(Msg::Shutdown);
        self.after_pane_left(tab);
    }

    fn take_pane(&mut self, tab: usize, i: usize) -> Pane {
        let t = &mut self.tabs[tab];
        let p = t.panes.remove(i);
        if i < t.plan.shares.len() { t.plan.shares.remove(i); }
        t.recent.retain(|r| *r != p.id);
        t.plan.sync(&t.panes.iter().map(|p| p.id).collect::<Vec<_>>());
        t.active = t.recent.first().and_then(|r| t.panes.iter().position(|p| p.id == *r)).unwrap_or(0);
        if t.panes.len() < 2 { t.plan.zoomed = false; }
        p
    }
    fn after_pane_left(&mut self, tab: usize) {
        if tab == self.active {
            (self.link, self.drag, self.button, self.popup) = (None, Drag::None, None, None);
            if self.focused { self.report_focus(true); }
        }
        self.update_title();
        self.relayout();
    }

    fn select_tab(&mut self, i: usize) {
        if i >= self.tabs.len() { return; }
        let id = self.tabs[i].id;
        let changed = self.recent.first() != Some(&id);
        if changed && self.focused { self.report_focus(false); }
        self.recent.retain(|r| *r != id);
        self.recent.insert(0, id);
        self.popup = None;
        self.link = None;
        self.drag = Drag::None;
        self.active = i;
        let t = &mut self.tabs[i];
        (t.bell, t.activity) = (false, false);
        let k = t.active;
        t.panes[k].bell = false;
        for p in &mut t.panes { p.ended = None; }
        if changed && self.focused { self.report_focus(true); }
        self.animate_at = None;
        self.full = true;
        self.dirty = true;
        self.update_title();
    }

    fn close_tab(&mut self, i: usize, el: &ActiveEventLoop) {
        if i >= self.tabs.len() { return; }
        let t = &self.tabs[i];
        if !t.pane().settings {
            self.closed.push((t.name.clone(), t.pane().cwd()));
            if self.closed.len() > 20 { self.closed.remove(0); }
        }
        let id = self.tabs[i].id;
        for p in &self.tabs[i].panes { p.pty.send(Msg::Shutdown); }
        self.hook("tab_closed", &[]);
        self.recent.retain(|r| *r != id);
        self.pressed = None;
        if self.tabs.len() == 1 { self.remember(); self.tabs.clear(); return el.exit(); }
        self.tabs.remove(i);
        let last = self.tabs.len() - 1;
        let next = if i != self.active { self.active - (i < self.active) as usize } else { match self.cfg.tabs.after_close {
            AfterClose::Near | AfterClose::Right => i.min(last), AfterClose::Left => i.saturating_sub(1),
            AfterClose::Last => self.recent.first().and_then(|r| self.tabs.iter().position(|t| t.id == *r)).unwrap_or(last),
        } };
        self.active = next;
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

    fn ask_close_pane(&mut self, el: &ActiveEventLoop) {
        let (id, busy) = (self.pane().id, self.pane().busy());
        match busy {
            Some(name) if !self.confirmed(id) => self.say(format!("{name} is still running. Close again to end it.")),
            _ => self.close_pane(self.active, self.tab().active, el),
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
        if let Some((t, k)) = self.tabs.iter().enumerate().find_map(|(i, t)| t.panes.iter().position(|p| p.settings).map(|k| (i, k))) { self.select_tab(t); return self.focus_pane(k); }
        let path = self.args.config.to_string_lossy().into_owned();
        let run = if self.cfg.editor.trim().is_empty() { vec![exe().to_string_lossy().into(), "-c".into(), path, "config".into()] }
            else { ["sh", "-c", &format!("{} \"$1\"", self.cfg.editor), "sh", &path].map(String::from).to_vec() };
        match self.new_tab(Some(run), None) { Ok(()) => { let t = &mut self.tabs[self.active]; t.panes[0].settings = true; } Err(e) => self.say(e) }
    }

    fn move_tab(&mut self, to: usize) {
        if to < self.tabs.len() { self.tabs.swap(self.active, to); self.active = to; self.select_tab(to); }
    }

    fn pane_title(p: &Pane) -> &str { let t = p.title.trim(); if t.is_empty() { "wisp" } else { t } }
    fn tab_title(&self, i: usize) -> String { let t = &self.tabs[i]; t.name.clone().unwrap_or_else(|| Self::pane_title(t.pane()).into()) }

    /// Fills the parts of a template such as `{index} {title}`.
    fn expand(&self, template: &str, tab: usize, pane: usize, title: &str) -> String {
        let (t, mut out, mut rest) = (&self.tabs[tab], String::new(), template);
        let p = &t.panes[pane];
        while let Some(i) = rest.find('{') {
            out += &rest[..i];
            rest = &rest[i..];
            let Some(end) = rest.find('}') else { break };
            match &rest[1..end] {
                "title" => out += title,
                "index" => out += &(tab + 1).to_string(),
                "pane" => out += &(pane + 1).to_string(),
                "bell" => if t.bell { out += &self.cfg.tabs.bell },
                "activity" => if t.activity { out += &self.cfg.tabs.activity },
                "progress" => if let Some(n) = t.panes.iter().filter_map(|p| p.progress).min() { out += &format!("{n}% ") },
                "status" => if let Some(s) = t.panes.iter().filter_map(|p| p.ended).max() { out += if s == 0 { "✓ " } else { "✗ " } },
                "panes" => if t.panes.len() > 1 { out += &t.panes.len().to_string() },
                "layout" => out += config::LAYOUTS.iter().find(|l| l.1 == if t.plan.zoomed { Layout::Stack } else { t.plan.layout }).map_or("", |l| l.0),
                "program" => out += &p.program().unwrap_or_default(),
                "dir" => if let Some(d) = p.cwd() { out += &d.file_name().map_or("/".into(), |n| n.to_string_lossy()) },
                other => { out.push('{'); out += other; out.push('}'); }
            }
            rest = &rest[end + 1..];
        }
        out + rest
    }

    fn update_title(&self) {
        if let Some(w) = &self.window && self.active < self.tabs.len() { w.set_title(&self.expand(&self.cfg.title, self.active, self.tab().active, &self.tab_title(self.active))); }
    }

    // ---- Config -------------------------------------------------------------------------------

    fn reload(&mut self, announce: bool) {
        let cfg = match Config::load(&self.args.config, &self.args.overrides) {
            Ok((c, w)) => {
                match w.first() {
                    Some(m) => self.say(m.clone()),
                    None if announce => self.say("config reloaded"),
                    // A session is saved beside the config, which leads here too.
                    None if self.message.as_ref().is_some_and(|m| m.0.starts_with("saved to ")) => {}
                    None => self.message = None,
                }
                c
            }
            // Half-typed files are normal while editing, so keep the working settings.
            Err((e, _)) => return self.say(e),
        };
        let old = std::mem::replace(&mut self.cfg, cfg);
        let options = self.term_config();
        for p in self.tabs.iter().flat_map(|t| &t.panes) { p.term.lock().set_options(options.clone()); }
        if let Some(w) = &self.window {
            if old.decorations != self.cfg.decorations { w.set_decorations(self.cfg.decorations); }
            if old.blur != self.cfg.blur { w.set_blur(self.cfg.blur); }
            #[cfg(target_os = "macos")]
            w.set_option_as_alt(option_as_alt(&self.cfg));
        }
        if self.cfg.panes.layouts != old.panes.layouts { for t in &mut self.tabs { if !self.cfg.panes.layouts.contains(&t.plan.layout) { t.plan.layout = self.cfg.panes.layouts[0]; } } }
        if self.cfg.remote { self.listen(); }
        self.follow_desktop();
        if announce { crate::font::forget(); }
        if announce || (&old.font, old.font_size) != (&self.cfg.font, self.cfg.font_size) { self.reload_fonts(); } else { self.set_steps(); }
        self.new_colors();
        self.update_title();
        self.update_pointer();
        self.relayout();
    }

    /// Call after the theme, the opacity or the background picture changed.
    fn new_colors(&mut self) {
        self.pal = Palette::new(&self.cfg, self.focused);
        self.load_back();
        self.full = true;
        self.dirty = true;
    }

    fn set_theme(&mut self, name: &str) {
        let mut warn = vec![];
        self.cfg.theme = config::load_theme(name, &self.args.config, &mut warn);
        self.cfg.theme_name = name.into();
        self.new_colors();
        self.say(warn.pop().unwrap_or(format!("theme = \"{name}\"   (put this in your config to keep it)")));
    }

    fn next_theme(&mut self) {
        let names = config::theme_names(&self.args.config);
        let i = names.iter().position(|n| *n == self.cfg.theme_name).map_or(0, |i| (i + 1) % names.len());
        self.set_theme(&names[i]);
    }

    fn resize(&mut self, s: PhysicalSize<u32>) {
        let (Some(w), Some(h)) = (NonZeroU32::new(s.width), NonZeroU32::new(s.height)) else { return };
        if let Some(surface) = &mut self.surface && surface.resize(w, h).is_ok() {
            self.size = (s.width as usize, s.height as usize);
            self.load_back();
            let old = self.tabs.get(self.active).map(|t| t.pane().geo);
            self.relayout();
            if self.cfg.show_size && let Some(old) = old {
                let g = self.pane().geo;
                if (g.cols, g.rows) != (old.cols, old.rows) { self.message = Some((format!("{} × {}", g.cols, g.rows), Instant::now() + Duration::from_millis(800))); }
            }
        }
    }

    fn open_window(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let state = (self.cfg.start == Start::Remember).then(outside::remembered).flatten();
        let attrs = |app: &App| {
            let [t, r, b, l] = app.cfg.padding.map(|p| (p as f32 * app.scale) as usize);
            let bar = app.bar_area(1);
            let (w, h) = (app.cfg.columns * app.fonts.cell_w + l + r, app.cfg.rows * app.fonts.cell_h + t + b);
            let side = app.cfg.tabs.side_width * app.fonts.cell_w;
            let size = if bar.h == 0 { (w, h) } else if app.bar_is_column() { (w + side, h) } else { (w, h + app.line_h()) };
            let size = state.map_or(size, |s| (s.w as usize, s.h as usize));
            let mut a = Window::default_attributes().with_title("wisp").with_decorations(app.cfg.decorations).with_blur(app.cfg.blur)
                .with_inner_size(PhysicalSize::new(size.0 as u32, size.1 as u32))
                .with_maximized(app.cfg.start == Start::Maximized || state.is_some_and(|s| s.maximized))
                .with_fullscreen((app.cfg.start == Start::Fullscreen).then_some(Fullscreen::Borderless(None)));
            #[cfg(not(target_os = "macos"))]
            { a = a.with_name(&app.cfg.class, "wisp"); }
            #[cfg(target_os = "macos")]
            { a = a.with_option_as_alt(option_as_alt(&app.cfg)); }
            if app.cfg.resize_in_steps { a = a.with_resize_increments(PhysicalSize::new(app.fonts.cell_w as u32, app.fonts.cell_h as u32)); }
            if let Some((x, y)) = app.cfg.position.or(state.and_then(|s| s.at)) { a = a.with_position(PhysicalPosition::new(x, y)); }
            a
        };
        // A see-through capable window lets opacity change live; not every display offers one.
        let window = el.create_window(attrs(self).with_transparent(true)).or_else(|_| el.create_window(attrs(self)))
            .map_err(|e| format!("cannot open a window: {e}"))?;
        let window = Rc::new(window);
        window.set_ime_allowed(true);
        let scale = window.scale_factor() as f32;
        let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        self.surface = Some(Surface::new(&context, window.clone()).map_err(|e| e.to_string())?);
        self.window = Some(window.clone());
        self.update_pointer();
        if scale != self.scale {
            self.scale = scale;
            self.reload_fonts();
            if let Some(s) = attrs(self).inner_size.filter(|_| state.is_none()) { let _ = window.request_inner_size(s); }
        }
        if let Some(t) = window.theme() { self.desktop(if t == winit::window::Theme::Light { config::LIGHT } else { config::DARK }); }
        self.follow_desktop();
        self.resize(window.inner_size());
        if self.cfg.remote { self.listen(); }
        let (command, dir) = (self.args.command.clone(), self.args.directory.clone());
        if command.is_none() && dir.is_none() && !self.cfg.session.is_empty() {
            if let Err(e) = self.open_session(&self.cfg.session.clone()) { self.say(e); }
            if !self.tabs.is_empty() { self.select_tab(0); }
        }
        if self.tabs.is_empty() { self.new_tab(command, dir)?; }
        self.hook("start", &[]);
        let proxy = self.proxy.clone();
        // Late enough to leave the processor to the shell and its first prompt.
        std::thread::spawn(move || { std::thread::sleep(Duration::from_secs(2)); if crate::font::verify() { let _ = proxy.send_event(UserEvent::FontsChanged); } });
        Ok(())
    }

    fn term_event(&mut self, id: u64, e: Event, el: &ActiveEventLoop) {
        let Some((i, k)) = self.find_pane(id) else { return };
        let shown = i == self.active;
        match e {
            Event::Wakeup => {
                if shown { self.dirty = true; } else if !self.cfg.tabs.activity.is_empty() && !self.tabs[i].activity { self.tabs[i].activity = true; self.dirty = true; }
                if self.cfg.scroll_on_output { let mut t = self.tabs[i].panes[k].term.lock(); if t.grid().display_offset() > 0 { t.scroll_display(Scroll::Bottom); } }
            }
            Event::Title(_) | Event::ResetTitle => {
                let t = if let Event::Title(t) = e { t } else { String::new() };
                self.tabs[i].panes[k].title = t.chars().filter(|c| !c.is_control()).take(200).collect();
                if shown { self.update_title(); }
                let title = self.tabs[i].panes[k].title.clone();
                self.hook("title", &[("WISP_TITLE", title)]);
                self.dirty = true;
            }
            Event::PtyWrite(s) => self.tabs[i].panes[k].write(s.into_bytes()),
            Event::ClipboardStore(kind, s) => self.set_clipboard(s, kind == ClipboardType::Selection),
            Event::ClipboardLoad(kind, f) => if let Some(text) = self.get_clipboard(kind == ClipboardType::Selection) {
                let reply = f(&text);
                match self.cfg.clipboard_read {
                    Access::Allow => self.tabs[i].panes[k].write(reply.into_bytes()),
                    Access::Ask if self.popup.is_none() => {
                        let name = self.tabs[i].panes[k].program().unwrap_or("A program".into());
                        self.popup = Some(Popup::Ask { text: format!("{name} in tab {} wants to read your clipboard. Let it?", i + 1), then: crate::popup::Then::Reply(id, reply) });
                        self.dirty = true;
                    }
                    _ => {}
                }
            },
            Event::ColorRequest(n, f) => {
                let over = self.tabs[i].panes[k].term.lock().colors()[n];
                let c = self.pal.colors[n.min(NamedColor::DimForeground as usize)];
                let c = over.unwrap_or(Rgb { r: (c >> 16) as u8, g: (c >> 8) as u8, b: c as u8 });
                self.tabs[i].panes[k].write(f(c).into_bytes());
            }
            Event::TextAreaSizeRequest(f) => { let p = &self.tabs[i].panes[k]; p.write(f(self.window_size(p.geo)).into_bytes()) }
            Event::Bell => self.ring(i, k),
            Event::CursorBlinkingChange => self.dirty = true,
            Event::Exit if self.cfg.hold && !self.tabs[i].panes[k].settings => { self.tabs[i].panes[k].dead = true; self.say("The program ended. Press a key in its pane to close it."); }
            Event::Exit => self.close_pane(i, k, el),
            Event::MouseCursorDirty | Event::ChildExit(_) => {}
        }
    }

    fn ring(&mut self, i: usize, k: usize) {
        let now = Instant::now();
        let hidden = i != self.active;
        if self.cfg.ring.flash > 0.0 { self.tabs[i].panes[k].flash = Some(now); }
        if self.cfg.ring.urgent {
            if hidden { self.tabs[i].bell = true; } else if k != self.tabs[i].active { self.tabs[i].panes[k].bell = true; self.full = true; }
            if !self.focused && let Some(w) = &self.window { w.request_user_attention(Some(UserAttentionType::Informational)); }
        }
        self.dirty = true;
        // A program can ring thousands of times a second.
        if self.last_bell.is_some_and(|t| now - t < Duration::from_millis(200)) { return; }
        self.last_bell = Some(now);
        if !self.cfg.ring.sound.is_empty() {
            let file = config::home(&self.cfg.ring.sound);
            let _ = spawn(Command::new("sh").args(["-c", "pw-play \"$1\" || paplay \"$1\" || aplay -q \"$1\" || afplay \"$1\"", "sh"]).arg(file));
        }
        if !self.cfg.ring.command.is_empty() { let _ = spawn(Command::new("sh").arg("-c").arg(&self.cfg.ring.command)); }
        self.hook("bell", &[]);
    }

    fn notice(&mut self, id: u64, n: Notice) {
        let Some((i, k)) = self.find_pane(id) else { return };
        let away = !self.focused || i != self.active;
        let p = &mut self.tabs[i].panes[k];
        match n {
            Notice::Prompt => {}
            Notice::Started => p.started = Some(Instant::now()),
            Notice::Done(status) => {
                p.progress = None;
                let Some(time) = p.started.take().map(|t| t.elapsed()) else { return };
                if i != self.active { p.ended = status.map(|s| (s != 0) as u8); self.dirty = true; }
                let title = Self::pane_title(p).to_string();
                let code = status.map_or(String::new(), |s| s.to_string());
                if self.cfg.notify_after > 0 && away && time.as_secs() >= self.cfg.notify_after as u64 {
                    let how = match status { Some(0) | None => "Finished".to_string(), Some(s) => format!("Failed with status {s}") };
                    self.notify(&format!("{how} after {} s", time.as_secs()), &format!("Tab {}: {title}", i + 1));
                }
                self.hook("command_done", &[("WISP_STATUS", code), ("WISP_SECONDS", time.as_secs().to_string()), ("WISP_TITLE", title)]);
            }
            Notice::Message(title, body) => {
                if body.is_empty() && title.is_empty() { return; }
                self.notify(if title.is_empty() { "wisp" } else { &title }, &body);
            }
            Notice::Progress(n) => if p.progress != n { p.progress = n; self.dirty = true; },
        }
    }
}

/// Path of this program, also right after an update replaced the file.
fn exe() -> PathBuf {
    let p = std::env::current_exe().unwrap_or("wisp".into());
    p.to_str().and_then(|s| s.strip_suffix(" (deleted)")).map(PathBuf::from).unwrap_or(p)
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
            UserEvent::Notice(id, n) => self.notice(id, n),
            // Editors save in several steps; wait for them to finish.
            UserEvent::ConfigChanged => self.reload_at = Some(Instant::now() + Duration::from_millis(60)),
            UserEvent::SerpantinumChanged => if self.cfg.theme_name == config::SERPANTINUM { self.reload_at = Some(Instant::now() + Duration::from_millis(60)); },
            UserEvent::FontsChanged => self.reload_fonts(),
            UserEvent::Desktop(d) => self.desktop(d),
            UserEvent::Remote(actions, reply) => { let r = self.remote(&actions, el); let _ = reply.send(r); }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        if self.tabs.is_empty() { return; }
        match e {
            WindowEvent::CloseRequested => self.ask_exit(el),
            WindowEvent::Resized(s) => self.resize(s),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => { self.scale = scale_factor as f32; self.reload_fonts(); }
            WindowEvent::ThemeChanged(t) => self.desktop(if t == winit::window::Theme::Light { config::LIGHT } else { config::DARK }),
            WindowEvent::RedrawRequested => { self.full = true; self.dirty = true; }
            WindowEvent::Occluded(o) => { self.visible = !o; self.full = true; self.dirty = true; }
            WindowEvent::Focused(f) => {
                self.focused = f;
                if self.cfg.unfocused_opacity != 1.0 { self.new_colors(); }
                self.swallowed.clear();
                self.typed.clear();
                self.blink_on = true;
                self.dirty = true;
                self.show_pointer(true);
                self.report_focus(f);
                self.hook(if f { "focus" } else { "unfocus" }, &[]);
            }
            WindowEvent::ModifiersChanged(m) => { self.mods = self.remapped(m.state()); self.update_link(); }
            // Synthetic presses are keys already held when focus arrived, e.g. from Alt+Tab.
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => self.key(event, el),
            WindowEvent::Ime(Ime::Commit(s)) => if self.popup.is_some() { self.popup_text(&s, el) } else { self.type_bytes(s.into_bytes()) },
            WindowEvent::CursorMoved { position, .. } => { self.mouse = (position.x, position.y); self.show_pointer(true); self.mouse_moved(); }
            WindowEvent::CursorLeft { .. } => self.mouse_left(),
            WindowEvent::MouseInput { state, button, .. } => self.mouse_button(state == ElementState::Pressed, button, el),
            WindowEvent::MouseWheel { delta, .. } => self.scroll(delta, el),
            WindowEvent::DroppedFile(p) => {
                let quoted = format!("'{}' ", p.to_string_lossy().replace('\'', "'\\''"));
                let mode = *self.pane().term.lock().mode();
                self.type_bytes(crate::input::paste(&quoted, mode));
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
        if due(self.hide_at) { self.hide_at = None; self.show_pointer(false); }
        if due(self.typed_until) { self.typed.clear(); self.typed_until = None; }
        let next_frame = self.last_frame.map(|t| t + Duration::from_secs(1) / self.cfg.max_fps);
        if self.dirty && self.visible && next_frame.is_none_or(|t| t <= now) { self.draw(); }
        let frame = next_frame.filter(|_| self.dirty && self.visible);
        let wake = [self.reload_at, self.message.as_ref().map(|m| m.1), self.blink_at, self.animate_at.filter(|_| self.visible), self.hide_at, self.typed_until, frame].into_iter().flatten().min();
        el.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}
