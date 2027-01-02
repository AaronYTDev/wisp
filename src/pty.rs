//! Reads program output on its own thread, one per tab. Image commands are cut out of the stream
//! and loaded without holding the terminal lock, so the window stays responsive meanwhile.
use crate::gfx::{Graphics, Loader, Request};
use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::{Dimensions, GridCell};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::tty::{EventedPty, EventedReadWrite, Pty};
use alacritty_terminal::vte::ansi::{cursor_icon, *};
use memchr::memmem;
use polling::{Event as Interest, Events, PollMode, Poller};
use std::borrow::Cow;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// Poll keys used by alacritty_terminal's Pty.
const PTY: usize = 0;
const CHILD: usize = 1;
/// Most bytes handled per lock, so drawing never waits long. A batch is whatever one read returns:
/// collecting more would only make the writing program and the parser wait for each other.
const BATCH: usize = 64 * 1024;
const BEGIN_SYNC: &[u8] = b"\x1b[?2026h";
const END_SYNC: &[u8] = b"\x1b[?2026l";
const SYNC_TIMEOUT: Duration = Duration::from_millis(150);
const SYNC_LIMIT: usize = 64 << 20;
const APC_LIMIT: usize = 360 << 20;
/// Longest notification or mark. Longer ones go to the terminal, which ignores them.
const OSC_LIMIT: usize = 4096;
/// Marks text that belongs to a shell's prompt or to the command typed at it.
pub const PROMPT: &str = "wisp-prompt";
pub const COMMAND: &str = "wisp-command";

/// What a program tells wisp itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// The shell waits for a command, or starts one, or one ended with this status.
    Prompt, Started, Done(Option<i32>),
    Message(String, String),
    /// Percent of some work, or `None` once it is over.
    Progress(Option<u8>),
}
pub trait Host: EventListener { fn notice(&self, _: Notice) {} }

enum Item { Image(Request), Osc(Vec<u8>) }

/// What an `ESC ]` at the start of `data` is: not for wisp, not complete, or for wisp with its length.
enum Osc { Other, Partial, Ours(usize) }
fn osc(data: &[u8]) -> Osc {
    let digits = data[2..].iter().take_while(|b| b.is_ascii_digit()).count();
    if digits > 3 { return Osc::Other; }
    if data.len() == 2 + digits { return Osc::Partial; }
    if data[2 + digits] != b';' || ![&b"9"[..], b"133", b"777"].contains(&&data[2..2 + digits]) { return Osc::Other; }
    match data[2..].iter().position(|b| *b < 0x20) {
        Some(i) if data[2 + i] == 7 => Osc::Ours(3 + i),
        Some(i) if data[2 + i] == 0x1b => match data.get(3 + i) { Some(b'\\') => Osc::Ours(4 + i), Some(_) => Osc::Other, None => Osc::Partial },
        Some(_) => Osc::Other,
        None if data.len() > OSC_LIMIT => Osc::Other,
        None => Osc::Partial,
    }
}

pub enum Msg { Input(Cow<'static, [u8]>), Resize(WindowSize), Shutdown }

#[derive(Clone)]
pub struct PtySender { tx: Sender<Msg>, poller: Arc<Poller> }

impl PtySender {
    pub fn send(&self, m: Msg) {
        if self.tx.send(m).is_ok() { let _ = self.poller.notify(); }
    }
}

pub fn lock(g: &Mutex<Graphics>) -> MutexGuard<'_, Graphics> { g.lock().unwrap_or_else(|e| e.into_inner()) }

// ---- Splitting the stream ---------------------------------------------------------------------

#[derive(Default)]
struct Batch {
    text: Vec<u8>,
    /// What is not text, each with the length of the text that comes before it.
    items: Vec<(usize, Item)>,
}

/// Separates image commands and synchronized updates from ordinary output.
#[derive(Default)]
struct Splitter {
    loader: Loader,
    /// Contents of an unfinished `ESC _` string.
    apc: Option<Vec<u8>>,
    /// The string's last byte was an ESC, which may begin its end.
    escape: bool,
    /// Output of an unfinished synchronized update, held back so that frames appear whole.
    held: Option<(Vec<u8>, Instant)>,
}

impl Splitter {
    /// Consumes `data` except for an incomplete marker at its end. Returns the bytes used.
    fn feed(&mut self, data: &[u8], out: &mut Batch) -> usize {
        let mut at = 0;
        while at < data.len() {
            if self.held.is_some() {
                at += self.hold(&data[at..], out);
                continue;
            }
            let (used, sync) = self.split(&data[at..], out, true);
            at += used;
            if sync { self.held = Some((vec![], Instant::now() + SYNC_TIMEOUT)); } else { break; }
        }
        at
    }

    /// Stores output of a synchronized update; at its end, passes all of it on.
    fn hold(&mut self, data: &[u8], out: &mut Batch) -> usize {
        let Some((held, _)) = &mut self.held else { return 0 };
        let old = held.len();
        held.extend_from_slice(data);
        let from = old.saturating_sub(END_SYNC.len() - 1);
        if let Some(i) = memmem::find(&held[from..], END_SYNC) {
            let end = from + i;
            held.truncate(end);
            self.release(out);
            // The end marker is an escape sequence, so it cancels an open string.
            (self.apc, self.escape) = (None, false);
            return end + END_SYNC.len() - old;
        }
        if held.len() > SYNC_LIMIT { self.release(out); }
        data.len()
    }

    fn release(&mut self, out: &mut Batch) {
        let Some((held, _)) = self.held.take() else { return };
        let mut at = 0;
        // Nested starts mean nothing here, so skip over them.
        while at < held.len() {
            let (used, sync) = self.split(&held[at..], out, false);
            at += used;
            if !sync { self.escape = at < held.len(); break; }
        }
    }

    /// Returns the bytes used, and whether it stopped after the start of a synchronized update.
    fn split(&mut self, data: &[u8], out: &mut Batch, keep_tail: bool) -> (usize, bool) {
        let mut at = 0;
        let (mut apc, mut sync, mut note) = (None, None, None);
        loop {
            if self.apc.is_some() {
                match self.string(&data[at..], out) {
                    Some(n) => at += n,
                    None => return (data.len() - data.ends_with(b"\x1b") as usize, false),
                }
            }
            let find = |cached: Option<usize>, needle: &[u8]| cached.filter(|p| *p >= at)
                .unwrap_or_else(|| memmem::find(&data[at..], needle).map_or(usize::MAX, |i| at + i));
            let (a, s) = (find(apc, b"\x1b_"), find(sync, BEGIN_SYNC));
            let o = find(note, b"\x1b]");
            (apc, sync, note) = (Some(a), Some(s), Some(o));
            if o < a && o < s {
                let n = match osc(&data[o..]) {
                    Osc::Ours(n) => n,
                    Osc::Partial if keep_tail => { out.text.extend_from_slice(&data[at..o]); return (o, false); }
                    _ => { out.text.extend_from_slice(&data[at..o + 2]); at = o + 2; continue; }
                };
                out.text.extend_from_slice(&data[at..o]);
                // Cancels a sequence that was not complete, as the string itself would.
                out.text.extend_from_slice(b"\x1b\\");
                out.items.push((out.text.len(), Item::Osc(data[o + 2..o + n].iter().copied().take_while(|b| *b >= 0x20).collect())));
                at = o + n;
            } else if a < s {
                out.text.extend_from_slice(&data[at..a]);
                self.apc = Some(vec![]);
                at = a + 2;
            } else if s < usize::MAX {
                out.text.extend_from_slice(&data[at..s]);
                return (s + BEGIN_SYNC.len(), true);
            } else {
                let end = if keep_tail { data.len() - partial(&data[at..]) } else { data.len() };
                out.text.extend_from_slice(&data[at..end]);
                return (end, false);
            }
        }
    }

    /// Reads on in an `ESC _` string. Returns the bytes used once it ends.
    fn string(&mut self, data: &[u8], out: &mut Batch) -> Option<usize> {
        let body = self.apc.as_mut()?;
        if self.escape && let Some(b) = data.first() {
            self.escape = false;
            if *b == b'\\' { return self.finish(out).map(|_| 1); }
            self.apc = None;
            out.text.push(0x1b);
            return Some(0);
        }
        let end = memchr::memchr3(0x1b, 0x18, 0x1a, data);
        let part = &data[..end.unwrap_or(data.len())];
        // Only strings starting with G are image commands. Remember the first byte of others.
        let wanted = body.first().or(part.first()).is_none_or(|b| *b == b'G');
        if wanted && body.len() + part.len() <= APC_LIMIT { body.extend_from_slice(part); }
        else if body.is_empty() { body.push(0); }
        else if wanted { *body = vec![0]; }
        let end = end?;
        if data[end] == 0x1b && end + 1 == data.len() { return None; }
        // Any other control ends the string without effect; a new escape sequence starts here.
        if data[end] != 0x1b { self.apc = None; return Some(end + 1); }
        if data[end + 1] != b'\\' { self.apc = None; return Some(end); }
        self.finish(out).map(|_| end + 2)
    }

    fn finish(&mut self, out: &mut Batch) -> Option<()> {
        let body = self.apc.take()?;
        if let Some(b'G') = body.first() && let Some(r) = self.loader.feed(&body[1..]) { out.items.push((out.text.len(), Item::Image(r))); }
        // Leaves the parser as a real string would: any sequence before it is cancelled.
        out.text.extend_from_slice(b"\x1b\\");
        Some(())
    }
}

/// Length of the longest end of `data` that may be the start of a marker.
fn partial(data: &[u8]) -> usize {
    (1..BEGIN_SYNC.len().min(data.len() + 1)).rev().find(|&n| BEGIN_SYNC.starts_with(&data[data.len() - n..])).unwrap_or(0)
}

/// Synchronized updates are handled above, so the parser must not buffer them again.
#[derive(Default)]
struct NoSync;
impl Timeout for NoSync {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool { false }
}

// ---- Keeping images in step with the text -----------------------------------------------------

/// Passes everything on to the terminal, and moves images whenever text moves.
pub struct Screen<'a, T: Host> {
    term: &'a mut Term<T>,
    gfx: &'a mut Graphics,
    listener: &'a T,
    /// Whether any image might be on this screen. Without one, text takes the short way.
    live: bool,
}

macro_rules! delegate { ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
    $(#[inline(always)] fn $name(&mut self, $($arg: $ty),*) { Handler::$name(self.term, $($arg),*) })*
} }

impl<'a, T: Host> Screen<'a, T> {
    pub fn new(term: &'a mut Term<T>, gfx: &'a mut Graphics, listener: &'a T) -> Self {
        let live = !gfx.is_empty();
        Screen { term, gfx, listener, live }
    }
    fn cursor(&self) -> i32 { self.term.grid().cursor.point.line.0 }
    fn rows(&self) -> i32 { self.term.screen_lines() as i32 }
    fn history(&self) -> i32 { self.term.history_size() as i32 }

    fn moved_up(&mut self, n: usize) {
        let (top, bottom) = self.gfx.region();
        let (rows, history) = (self.rows(), self.history());
        self.gfx.scrolled_up(top, bottom, (n as i32).min(bottom - top), rows, history);
    }

    fn item(&mut self, i: Item) {
        match i {
            Item::Image(r) => if let Some(reply) = self.image(r) { self.listener.send_event(Event::PtyWrite(reply)); },
            Item::Osc(b) => self.osc(&String::from_utf8_lossy(&b)),
        }
    }

    fn osc(&mut self, s: &str) {
        let (kind, rest) = s.split_once(';').unwrap_or((s, ""));
        let mut part = rest.splitn(3, ';');
        let (a, b, c) = (part.next().unwrap_or(""), part.next(), part.next());
        match (kind, a) {
            // The marks travel with the cells, so they stay right when text scrolls or wraps anew.
            ("133", "A" | "N" | "P") => { self.term.set_hyperlink(Some(Hyperlink { id: Some(PROMPT.into()), uri: String::new() })); self.listener.notice(Notice::Prompt); }
            ("133", "B" | "I") => self.term.set_hyperlink(Some(Hyperlink { id: Some(COMMAND.into()), uri: String::new() })),
            ("133", "C") => { self.term.set_hyperlink(None); self.listener.notice(Notice::Started); }
            ("133", "D") => { self.term.set_hyperlink(None); self.listener.notice(Notice::Done(b.and_then(|s| s.parse().ok()))); }
            ("9", "4") if b.is_some() => self.listener.notice(Notice::Progress(match b { Some("1" | "2" | "4") => c.and_then(|c| c.parse().ok()).map(|n: u8| n.min(100)), Some("3") => Some(0), _ => None })),
            // Folders and other things some programs report this way.
            ("9", n) if b.is_some() && n.parse::<u8>().is_ok() => {}
            ("9", _) => self.listener.notice(Notice::Message(String::new(), rest.into())),
            ("777", "notify") => self.listener.notice(Notice::Message(b.unwrap_or("").into(), c.unwrap_or("").into())),
            _ => {}
        }
    }

    pub fn image(&mut self, r: Request) -> Option<String> {
        let p = self.term.grid().cursor.point;
        let (reply, advance) = self.gfx.run(r, (p.line.0, p.column.0 as i32), self.rows());
        self.live = !self.gfx.is_empty();
        if let Some((cols, rows)) = advance {
            let (columns, screen) = (self.term.columns() as i32, self.rows());
            let (mut col, mut line) = (p.column.0 as i32 + cols, p.line.0 + rows - 1);
            if col >= columns { col = 0; line += 1; }
            let (top, bottom) = self.gfx.region();
            let mut excess = line - (bottom - 1);
            if excess > 0 && p.line.0 < bottom {
                line = bottom - 1;
                while excess > 0 {
                    let n = excess.min(bottom - top).max(1);
                    self.scroll_up(n as usize);
                    excess -= n;
                }
            }
            let cursor = &mut self.term.grid_mut().cursor;
            cursor.point.line = Line(line.clamp(0, screen - 1));
            cursor.point.column = Column(col as usize);
            cursor.input_needs_wrap = false;
        }
        reply
    }
}

impl<T: Host> Handler for Screen<'_, T> {
    #[inline(always)]
    fn input(&mut self, c: char) {
        if self.live && self.term.mode().contains(TermMode::LINE_WRAP) {
            let cursor = &self.term.grid().cursor;
            let width = c.width().unwrap_or(0);
            let wraps = width > 0 && (cursor.input_needs_wrap || (width == 2 && cursor.point.column.0 + 1 >= self.term.columns()));
            let scrolls = wraps && self.cursor() + 1 == self.gfx.region().1;
            self.term.input(c);
            if scrolls { self.moved_up(1); }
        } else { self.term.input(c); }
    }
    #[inline]
    fn linefeed(&mut self) {
        let scrolls = self.live && self.cursor() + 1 == self.gfx.region().1;
        self.term.linefeed();
        if scrolls { self.moved_up(1); }
    }
    fn newline(&mut self) {
        let scrolls = self.live && self.cursor() + 1 == self.gfx.region().1;
        self.term.newline();
        if scrolls { self.moved_up(1); }
    }
    fn scroll_up(&mut self, n: usize) { self.term.scroll_up(n); if self.live { self.moved_up(n); } }
    fn scroll_down(&mut self, n: usize) {
        self.term.scroll_down(n);
        let (top, bottom) = self.gfx.region();
        self.gfx.scrolled_down(top, bottom, (n as i32).min(bottom - top));
    }
    fn reverse_index(&mut self) {
        let (top, bottom) = self.gfx.region();
        let scrolls = self.cursor() == top;
        self.term.reverse_index();
        if scrolls { self.gfx.scrolled_down(top, bottom, 1); }
    }
    fn delete_lines(&mut self, n: usize) {
        let into_history = !self.gfx.is_empty() && self.cursor() == 0 && self.gfx.region().0 == 0;
        self.term.delete_lines(n);
        if into_history {
            let (rows, history) = (self.gfx.region().1, self.history());
            self.gfx.history_grew((n as i32).min(rows), history);
        }
    }
    fn clear_screen(&mut self, mode: ClearMode) {
        let all = matches!(mode, ClearMode::All);
        let saved = matches!(mode, ClearMode::Saved);
        let mut used = 0;
        let main = !self.term.mode().contains(TermMode::ALT_SCREEN);
        if all && main {
            // The terminal pushes everything up to the last non-empty line into the scrollback.
            let (grid, cols) = (self.term.grid(), self.term.columns());
            used = (0..self.rows()).rev().find(|l| (0..cols).any(|c| !grid[Line(*l)][Column(c)].is_empty())).map_or(0, |l| l + 1);
        }
        // Clearing an empty screen would still push one blank line.
        if all && main && used == 0 { self.term.grid_mut().reset_region(..); self.term.selection = None; }
        else { self.term.clear_screen(mode); }
        if self.gfx.is_empty() { return; }
        let history = self.history();
        if all { self.gfx.screen_cleared(used, history); }
        if saved { self.gfx.prune(history); }
    }
    fn reset_state(&mut self) {
        self.term.reset_state();
        self.gfx.reset(self.term.screen_lines());
    }
    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        self.term.set_scrolling_region(top, bottom);
        let rows = self.rows();
        let bottom = bottom.unwrap_or(rows as usize);
        if top < bottom { self.gfx.set_region((top as i32 - 1).min(rows), (bottom as i32).min(rows)); }
    }
    fn identify_terminal(&mut self, intermediate: Option<char>) {
        // A VT220 with color. Kitty's own tools ignore the shorter answer the terminal would give.
        if intermediate.is_none() { self.listener.send_event(Event::PtyWrite("\x1b[?62;22c".into())); }
        else { self.term.identify_terminal(intermediate); }
    }
    fn set_private_mode(&mut self, mode: PrivateMode) { self.private_mode(mode, true); }
    fn unset_private_mode(&mut self, mode: PrivateMode) { self.private_mode(mode, false); }

    delegate! {
        set_title(a: Option<String>);
        set_cursor_style(a: Option<CursorStyle>);
        set_cursor_shape(a: CursorShape);
        goto(a: i32, b: usize);
        goto_line(a: i32);
        goto_col(a: usize);
        insert_blank(a: usize);
        move_up(a: usize);
        move_down(a: usize);
        device_status(a: usize);
        move_forward(a: usize);
        move_backward(a: usize);
        move_down_and_cr(a: usize);
        move_up_and_cr(a: usize);
        put_tab(a: u16);
        backspace();
        carriage_return();
        bell();
        substitute();
        set_horizontal_tabstop();
        insert_blank_lines(a: usize);
        erase_chars(a: usize);
        delete_chars(a: usize);
        move_backward_tabs(a: u16);
        move_forward_tabs(a: u16);
        save_cursor_position();
        restore_cursor_position();
        clear_line(a: LineClearMode);
        clear_tabs(a: TabulationClearMode);
        set_tabs(a: u16);
        terminal_attribute(a: Attr);
        set_mode(a: Mode);
        unset_mode(a: Mode);
        report_mode(a: Mode);
        report_private_mode(a: PrivateMode);
        set_keypad_application_mode();
        unset_keypad_application_mode();
        set_active_charset(a: CharsetIndex);
        configure_charset(a: CharsetIndex, b: StandardCharset);
        set_color(a: usize, b: Rgb);
        dynamic_color_sequence(a: String, b: usize, c: &str);
        reset_color(a: usize);
        clipboard_store(a: u8, b: &[u8]);
        clipboard_load(a: u8, b: &str);
        decaln();
        push_title();
        pop_title();
        text_area_size_pixels();
        text_area_size_chars();
        set_hyperlink(a: Option<Hyperlink>);
        set_mouse_cursor_icon(a: cursor_icon::CursorIcon);
        report_keyboard_mode();
        push_keyboard_mode(a: KeyboardModes);
        pop_keyboard_modes(a: u16);
        set_keyboard_mode(a: KeyboardModes, b: KeyboardModesApplyBehavior);
        set_modify_other_keys(a: ModifyOtherKeys);
        report_modify_other_keys();
        set_scp(a: ScpCharPath, b: ScpUpdateMode);
    }
}

impl<T: Host> Screen<'_, T> {
    fn private_mode(&mut self, mode: PrivateMode, on: bool) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let swaps = matches!(mode, PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor)) && alt != on;
        if swaps { self.gfx.before_swap(self.term); }
        if on { self.term.set_private_mode(mode) } else { self.term.unset_private_mode(mode) }
        if swaps { self.gfx.after_swap(self.term); self.live = !self.gfx.is_empty(); }
        // Switching between 80 and 132 columns resets the margins and clears the text.
        if matches!(mode, PrivateMode::Named(NamedPrivateMode::ColumnMode)) { let rows = self.rows(); self.gfx.set_region(0, rows); }
    }
}

// ---- The thread -------------------------------------------------------------------------------

struct Reader<T: Host> {
    term: Arc<FairMutex<Term<T>>>,
    gfx: Arc<Mutex<Graphics>>,
    listener: T,
    parser: Processor<NoSync>,
    split: Splitter,
}

impl<T: Host> Reader<T> {
    fn apply(&mut self, b: Batch) {
        if b.text.is_empty() && b.items.is_empty() { return; }
        let mut term = self.term.lock();
        let mut gfx = lock(&self.gfx);
        let mut screen = Screen::new(&mut term, &mut gfx, &self.listener);
        let mut at = 0;
        for (pos, i) in b.items {
            self.parser.advance(&mut screen, &b.text[at..pos]);
            at = pos;
            screen.item(i);
        }
        self.parser.advance(&mut screen, &b.text[at..]);
        drop(gfx);
        drop(term);
        self.listener.send_event(Event::Wakeup);
    }

    /// Reads and handles one batch. `buf` starts with `kept` unused bytes.
    /// Returns whether there may be more.
    fn read(&mut self, pty: &mut Pty, buf: &mut [u8], kept: &mut usize) -> io::Result<bool> {
        let n = match pty.reader().read(&mut buf[*kept..]) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => return Ok(true),
            Err(e) if e.kind() == ErrorKind::WouldBlock => 0,
            Err(e) => return Err(e),
        };
        if n == 0 { return Ok(false); }
        let len = *kept + n;
        let mut batch = Batch::default();
        let used = self.split.feed(&buf[..len], &mut batch);
        buf.copy_within(used..len, 0);
        *kept = len - used;
        self.apply(batch);
        Ok(true)
    }
}

pub fn spawn<T: Host + Send + 'static>(mut pty: Pty, term: Arc<FairMutex<Term<T>>>, gfx: Arc<Mutex<Graphics>>, listener: T) -> io::Result<PtySender> {
    let poller = Arc::new(Poller::new()?);
    let (tx, rx): (_, Receiver<Msg>) = mpsc::channel();
    let sender = PtySender { tx, poller: poller.clone() };
    let mut interest = Interest::readable(PTY);
    // SAFETY: the pty lives in the thread below, which deregisters it before dropping it.
    unsafe { pty.register(&poller, interest, PollMode::Level)?; }
    std::thread::Builder::new().name("pty".into()).spawn(move || {
        let mut reader = Reader { term, gfx, listener, parser: Processor::new(), split: Splitter::default() };
        let (mut buf, mut kept) = (vec![0; BATCH + OSC_LIMIT + 64], 0);
        let (mut out, mut sent) = (vec![], 0);
        let mut events = Events::new();
        'main: loop {
            events.clear();
            let deadline = reader.split.held.as_ref().map(|h| h.1);
            let wait = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            match poller.wait(&mut events, wait) {
                Err(e) if e.kind() != ErrorKind::Interrupted => break,
                _ => {}
            }
            if deadline.is_some_and(|d| d <= Instant::now()) {
                let mut batch = Batch::default();
                reader.split.release(&mut batch);
                reader.apply(batch);
            }
            loop {
                match rx.try_recv() {
                    Ok(Msg::Input(b)) => out.extend_from_slice(&b),
                    Ok(Msg::Resize(size)) => pty.on_resize(size),
                    Ok(Msg::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => break 'main,
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            for e in events.iter() {
                if e.key == CHILD && pty.next_child_event().is_some() {
                    // Take in what the program printed last, but not a leftover job's endless output.
                    for _ in 0..4096 { if !matches!(reader.read(&mut pty, &mut buf, &mut kept), Ok(true)) { break; } }
                    reader.term.lock().exit();
                    reader.listener.send_event(Event::Wakeup);
                    break 'main;
                }
                if e.key != PTY || !e.readable || e.is_interrupt() { continue; }
                // Reading fails with EIO once the program is gone; its exit event follows.
                if let Err(e) = reader.read(&mut pty, &mut buf, &mut kept) && e.raw_os_error() != Some(libc::EIO) { break 'main; }
            }
            while sent < out.len() {
                match pty.writer().write(&out[sent..]) {
                    Ok(0) => break,
                    Ok(n) => sent += n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if sent == out.len() { out.clear(); sent = 0; }
            if interest.writable != (sent < out.len()) {
                interest.writable = sent < out.len();
                if pty.reregister(&poller, interest, PollMode::Level).is_err() { break; }
            }
        }
        let _ = pty.deregister(&poller);
    })?;
    Ok(sender)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    impl Host for VoidListener {}

    /// Feeds chunks the way the thread does. Returns the text and where images were found.
    fn split(chunks: &[&[u8]]) -> (Vec<u8>, Vec<usize>) {
        let (mut s, mut b, mut buf) = (Splitter::default(), Batch::default(), vec![]);
        for c in chunks {
            buf.extend_from_slice(c);
            let n = s.feed(&buf, &mut b);
            buf.drain(..n);
        }
        (b.text, b.items.iter().map(|i| i.0).collect())
    }

    #[test]
    fn splitting_does_not_depend_on_chunks() {
        let input = b"ab\x1b[1mc\x1b_Ga=d\x1b\\d\x1b_other\x1b\\e\x1b[?2026hf\x1b_Ga=p,i=1\x1b\\g\x1b[?2026l\x1b_Gx\x1b[31mh\x1b_Gq\x18i\x1b[?2026h\x1b[?2026hj\x1b[?2026l\x1b]0;t\x07\x1b]133;A\x07$\x1b]9;hi\x1b\\\x1b]133\x1b[1m\xc3\xa9\x1b[?20";
        let whole = split(&[input]);
        assert_eq!(whole.0.escape_ascii().to_string(), "ab\\x1b[1mc\\x1b\\\\d\\x1b\\\\ef\\x1b\\\\g\\x1b[31mhij\\x1b]0;t\\x07\\x1b\\\\$\\x1b\\\\\\x1b]133\\x1b[1m\\xc3\\xa9");
        assert_eq!(whole.1.len(), 4);
        for i in 0..input.len() {
            for j in i..input.len() { assert_eq!(split(&[&input[..i], &input[i..j], &input[j..]]), whole, "{i} {j}"); }
        }
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(split(&bytes), whole);
    }

    struct Rig { term: Term<VoidListener>, gfx: Graphics, parser: Processor<NoSync>, split: Splitter }
    impl Rig {
        fn new(cols: usize, rows: usize, history: usize) -> Rig {
            Rig {
                term: Term::new(Config { scrolling_history: history, ..Default::default() }, &TermSize::new(cols, rows), VoidListener),
                gfx: Graphics::new(rows, (10, 20), 1 << 24, true, Arc::new(|| {})), parser: Processor::new(), split: Splitter::default(),
            }
        }
        fn feed(&mut self, s: &str) -> &mut Self {
            let mut b = Batch::default();
            self.split.feed(s.as_bytes(), &mut b);
            let mut screen = Screen::new(&mut self.term, &mut self.gfx, &VoidListener);
            let mut at = 0;
            for (pos, i) in b.items { self.parser.advance(&mut screen, &b.text[at..pos]); at = pos; screen.item(i); }
            self.parser.advance(&mut screen, &b.text[at..]);
            self
        }
        /// A 1x1 pixel image stretched over cells.
        fn image(&mut self, id: u32, cols: u32, rows: u32) -> &mut Self { self.feed(&format!("\x1b_Ga=T,q=2,i={id},s=1,v=1,c={cols},r={rows};AAAA/w==\x1b\\")) }
        /// Rows of the screen on which an image is visible.
        fn seen(&mut self) -> Vec<(i32, i32)> {
            let (offset, rows) = (self.term.grid().display_offset() as i32, self.term.screen_lines() as i32);
            self.gfx.collect(offset, rows, 80, &[]);
            let start = Instant::now();
            while self.gfx.pending() {
                assert!(start.elapsed() < Duration::from_secs(30), "images never became ready");
                std::thread::sleep(Duration::from_millis(1));
            }
            self.gfx.collect(offset, rows, 80, &[]).0.iter().map(|d| d.rows).collect()
        }
        fn cursor(&self) -> (i32, usize) { let p = self.term.grid().cursor.point; (p.line.0, p.column.0) }
        fn resize(&mut self, cols: usize, rows: usize) { self.gfx.resize(&mut self.term, TermSize::new(cols, rows)); }
        fn row_of(&self, c: char) -> i32 {
            let g = self.term.grid();
            (g.topmost_line().0..=g.bottommost_line().0).find(|l| g[Line(*l)][Column(0)].c == c).unwrap()
        }
    }

    #[test]
    fn cursor_moves_past_images() {
        let mut r = Rig::new(20, 10, 100);
        assert_eq!(r.feed("ab").image(1, 4, 3).cursor(), (2, 6));
        assert_eq!(r.feed("\x1b[1;17H").image(2, 4, 1).cursor(), (1, 0));
        assert_eq!(r.feed("\x1b[9;1H").image(3, 4, 4).cursor(), (9, 4));
        // The last one scrolled the others up by two rows, and the second out of view.
        assert_eq!(r.seen(), [(0, 1), (6, 10)]);
    }

    #[test]
    fn images_follow_text_into_history_and_through_resizes() {
        let mut r = Rig::new(20, 6, 100);
        r.feed("X").feed("\r").image(1, 3, 2).feed("\r\n");
        for i in 0..10 { r.feed(&format!("line {i} is quite long\r\n")); }
        let at = |r: &mut Rig| {
            let row = r.row_of('X');
            r.term.scroll_display(alacritty_terminal::grid::Scroll::Top);
            let offset = r.term.grid().display_offset() as i32;
            assert_eq!(r.seen(), [(row + offset, row + offset + 2)]);
            r.term.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
        };
        at(&mut r);
        for (c, h) in [(9, 6), (40, 9), (20, 3), (7, 12), (20, 6)] { r.resize(c, h); at(&mut r); }
        // The same while another program covers the main screen.
        r.feed("\x1b[?1049h");
        assert!(r.gfx.is_empty());
        r.image(5, 2, 2);
        for (c, h) in [(9, 6), (33, 8)] { r.resize(c, h); }
        r.feed("\x1b[?1049l");
        at(&mut r);
        let g = r.term.grid();
        for l in g.topmost_line().0..=g.bottommost_line().0 { for c in 0..g.columns() { assert!(g[Line(l)][Column(c)].hyperlink().is_none()); } }
        r.feed("\x1b[H\x1b[2J");
        at(&mut r);
        r.feed("\x1b[3J");
        assert!(r.gfx.is_empty());
    }

    #[test]
    fn margins_clears_and_reset() {
        let mut r = Rig::new(20, 10, 100);
        r.feed("\x1b[3;8r\x1b[4;1H").image(1, 2, 2).feed("\x1b[8;1H\n\n");
        assert_eq!(r.seen(), [(2, 3)]);
        r.feed("\x1b[3;1H\x1bM\x1bM");
        assert_eq!(r.seen(), [(4, 5)]);
        r.feed("\x1b[r\x1b[5S");
        assert!(r.seen().is_empty() || r.seen()[0].0 < 1);
        r.image(2, 2, 2).feed("\x1b[2J");
        assert!(r.gfx.is_empty() || r.seen().is_empty());
        r.image(3, 2, 2).feed("\x1bc");
        assert!(r.gfx.is_empty());
        assert_eq!(r.feed("\x1b[2J\x1b[2J").term.history_size(), 0);
        assert_eq!(r.feed("a\r\nb\x1b[2J\x1b[2J").term.history_size(), 2);
        // Long lines wrap and scroll images too.
        r.feed("\x1b[5;1H").image(4, 2, 2).feed("\x1b[10;1H").feed(&"w".repeat(41));
        assert_eq!(r.seen(), [(2, 4)]);
    }

    #[test]
    fn placeholders_show_pieces() {
        use crate::{config, render};
        let mut r = Rig::new(20, 10, 100);
        r.feed("\x1b_Ga=T,U=1,q=2,i=300,s=1,v=1,c=3,r=2;AAAA/w==\x1b\\");
        assert_eq!(r.cursor(), (0, 0));
        r.feed("x\x1b[38;2;0;1;44m\u{10eeee}\u{305}\u{10eeee}\u{10eeee}\r\n\u{10eeee}\u{30d}\u{30d}\u{10eeee}\x1b[m");
        let (cfg, _) = config::Config::load(std::path::Path::new("/nonexistent"), &[]).unwrap();
        let pal = render::Palette::new(&cfg, true);
        let mut cells = vec![];
        let f = render::snapshot(&r.term, &pal, &mut render::View { focused: true, cursor_visible: true, link: None, link_flags: alacritty_terminal::term::cell::Flags::empty(), show_links: false, unfocused: crate::config::Unfocused::Hollow, marks: &mut [], fade: 0, flash: None }, &mut cells);
        let run = |row, col, n, prow, pcol| crate::gfx::Run { row, col, n, id: 300, pid: 0, prow, pcol };
        assert_eq!(f.runs, [run(0, 1, 3, 0, 0), run(1, 0, 2, 1, 1)]);
        assert!(cells.iter().all(|c| c.c != '\u{10eeee}'));
        let draw = (0..200).find_map(|_| { std::thread::sleep(Duration::from_millis(5)); let v = r.gfx.collect(0, 10, 20, &f.runs).0; (!v.is_empty()).then_some(v) }).unwrap();
        assert_eq!(draw.iter().map(|d| (d.rows, d.cols)).collect::<Vec<_>>(), [((0, 1), (1, 4)), ((1, 2), (0, 2))]);
    }

    #[test]
    fn hostile_input_never_panics() {
        let rounds: u64 = std::env::var("FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(150);
        for seed in 0..rounds {
            let mut state = seed * 2 + 0x9e37_79b9_7f4a_7c15;
            let mut rnd = |n: u64| { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state % n };
            let mut r = Rig::new(2 + rnd(40) as usize, 1 + rnd(20) as usize, rnd(30) as usize);
            for _ in 0..120 {
                let s = match rnd(15) {
                    7 => ["\x1b]133;A\x07", "\x1b]133;B\x07", "\x1b]133;C\x07", "\x1b]133;D;1\x07", "\x1b]9;4;1;50\x07"][rnd(5) as usize].into(),
                    0 => { r.resize(2 + rnd(60) as usize, 1 + rnd(30) as usize); continue; }
                    1 => format!("\x1b[{};{}r", rnd(30), rnd(30)),
                    2 => format!("\x1b[{};{}H", rnd(30), rnd(60)),
                    3 => format!("\x1b[{}{}", rnd(40), ["S", "T", "L", "M", "J", "K", "A", "B", "@", "P", "X"][rnd(11) as usize]),
                    4 => ["\x1b[?1049h", "\x1b[?1049l", "\x1bc", "\x1b[?3h", "\x1b[?7l", "\x1b[?7h", "\x1bM", "\x1b[2J", "\x1b[3J", "\x1b[?2026h", "\x1b[?2026l"][rnd(11) as usize].into(),
                    5 => "\n".repeat(rnd(40) as usize),
                    6 => "wé漢\u{10eeee}\u{305}".repeat(rnd(20) as usize),
                    _ => {
                        let mut k = format!("a={}", ["t", "T", "T", "p", "p", "p", "d", "f", "a", "c", "q"][rnd(11) as usize]);
                        for _ in 0..rnd(9) {
                            let key = *b"iIpsvSOxywhXYcrCUPQFfmzHVdo".get(rnd(27) as usize).unwrap() as char;
                            let v = match (key, rnd(12)) {
                                ('d', _) => (*b"aAiInNcCfFpPqQrRxXyYzZ".get(rnd(22) as usize).unwrap() as char).to_string(),
                                ('o', _) => ["z", "l"][rnd(2) as usize].into(),
                                ('f', _) => ["24", "32", "100", "101"][rnd(4) as usize].into(),
                                (_, 0) => "4294967295".into(), (_, 1) => "2147483647".into(), ('z' | 'H' | 'V', 2) => "-2147483648".into(),
                                (_, n) => (rnd(5) * n / 3).to_string(),
                            };
                            k += &format!(",{key}={v}");
                        }
                        format!("\x1b_G{k};{}\x1b\\", "/wAA/8AA".repeat(rnd(20) as usize))
                    }
                };
                r.feed(&s);
                let offset = rnd(r.term.history_size() as u64 + 1) as i32;
                let (rows, cols) = (r.term.screen_lines() as i32, r.term.columns() as i32);
                let runs = [crate::gfx::Run { row: rnd(rows as u64) as i32, col: 0, n: 2, id: rnd(5) as u32, pid: 0, prow: rnd(4) as i32, pcol: rnd(296) as i32 }];
                let (draws, _) = r.gfx.collect(offset, rows, cols, &runs);
                let mut px = vec![0u32; (cols * rows * 200) as usize];
                let mut canvas = crate::render::Canvas { px: &mut px, w: cols as usize * 10, h: rows as usize * 20, clip: (0, cols as usize * 10), clear: 0, back: None, thick: 1.0 };
                for d in &draws { for row in 0..rows { if d.covers(row, 20) { canvas.image(d, (0, 0), (row as usize * 20, row as usize * 20 + 20), (d.cols.0 * 10, d.cols.1 * 10)); } } }
            }
        }
    }

    /// Run with: BENCH=file cargo test --release throughput -- --ignored --nocapture
    #[test]
    #[ignore = "a benchmark"]
    fn throughput() {
        let data = std::fs::read(std::env::var("BENCH").unwrap()).unwrap();
        let time = |name: &str, f: &mut dyn FnMut(&[u8])| { for _ in 0..2 { let t = Instant::now(); data.chunks(BATCH).for_each(&mut *f); println!("{name}: {:?}", t.elapsed()); } };
        let mut r = Rig::new(100, 30, 10_000);
        time("terminal alone", &mut |c| r.parser.advance(&mut r.term, c));
        time("with images", &mut |c| r.parser.advance(&mut Screen::new(&mut r.term, &mut r.gfx, &VoidListener), c));
        time("splitting", &mut |c| { let mut b = Batch::default(); std::hint::black_box(r.split.feed(c, &mut b)); });
    }
}
