//! The Wisp graphics protocol: everything in Kitty's protocol, plus a few extensions
//! (see PROTOCOL.md). `Loader` turns escape codes into pixels without holding any lock;
//! `Graphics` tracks where images are and what to draw.
use crate::decode::{self, Area, Decoded, MAX_PIXELS, MAX_SIDE, Pixels, Scaled, Slot, Source};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Hyperlink;
use alacritty_terminal::term::{Term, TermMode};
use base64::Engine;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use std::hash::{DefaultHasher, Hash};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BASE64: GeneralPurpose = GeneralPurpose::new(&base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));
/// Largest upload accepted, compressed or not.
const MAX_BYTES: usize = 256 << 20;
/// Largest scaled copy, about eight 4K screens.
const MAX_SCALED: u64 = 64 << 20;
const MAX_CHAIN: usize = 16;

// ---- Commands ---------------------------------------------------------------------------------

/// The `key=value` part of a graphics command, named after its protocol keys.
#[derive(Clone, Debug, Default)]
#[allow(non_snake_case)]
pub struct Cmd {
    a: u8, d: u8, t: u8, o: u8,
    f: u32, m: u32, q: u32, i: u32, I: u32, p: u32,
    s: u32, v: u32, S: u32, O: u32,
    x: u32, y: u32, w: u32, h: u32, X: u32, Y: u32,
    c: u32, r: u32, C: u32, U: u32, P: u32, Q: u32, F: u32,
    z: i32, H: i32, V: i32,
}

impl Cmd {
    fn parse(text: &[u8]) -> Option<Cmd> {
        let mut k = Cmd { a: b't', d: b'a', t: b'd', f: 32, ..Default::default() };
        for pair in text.split(|b| *b == b',').filter(|p| !p.is_empty()) {
            let (&[key], [b'=', value @ ..]) = pair.split_at(1) else { return None };
            if matches!(key, b'a' | b'd' | b't' | b'o') {
                let &[v] = value else { return None };
                match key { b'a' => k.a = v, b'd' => k.d = v, b't' => k.t = v, _ => k.o = v }
                continue;
            }
            let value = std::str::from_utf8(value).ok()?;
            if matches!(key, b'z' | b'H' | b'V') {
                let v = value.parse().ok()?;
                match key { b'z' => k.z = v, b'H' => k.H = v, _ => k.V = v }
                continue;
            }
            let v: u32 = value.parse().ok()?;
            *match key {
                b'f' => &mut k.f, b'm' => &mut k.m, b'q' => &mut k.q, b'i' => &mut k.i, b'I' => &mut k.I, b'p' => &mut k.p,
                b's' => &mut k.s, b'v' => &mut k.v, b'S' => &mut k.S, b'O' => &mut k.O,
                b'x' => &mut k.x, b'y' => &mut k.y, b'w' => &mut k.w, b'h' => &mut k.h, b'X' => &mut k.X, b'Y' => &mut k.Y,
                b'c' => &mut k.c, b'r' => &mut k.r, b'C' => &mut k.C, b'U' => &mut k.U,
                b'P' => &mut k.P, b'Q' => &mut k.Q, b'F' => &mut k.F,
                // Unknown keys come from newer programs; the rest of the command still makes sense.
                _ => continue,
            } = v;
        }
        Some(k)
    }

    fn reply(&self, id: u32, frame: u32, result: &Result<(), String>) -> Option<String> {
        if (self.i == 0 && self.I == 0) || self.q >= 2 || (self.q == 1 && result.is_ok()) { return None; }
        let mut keys = vec![];
        for (k, v) in [("i", id), ("I", self.I), ("p", self.p), ("r", frame)] { if v != 0 { keys.push(format!("{k}={v}")); } }
        let text = match result { Ok(()) => "OK", Err(e) => e };
        let text: String = text.chars().map(|c| if (' '..='~').contains(&c) { c } else { '?' }).take(300).collect();
        Some(format!("\x1b_G{};{text}\x1b\\", keys.join(",")))
    }
}

enum Loaded { None, Still(Arc<Source>), Animation(Decoded) }

pub struct Request { cmd: Cmd, data: Result<Loaded, String> }

/// Collects chunked uploads and loads their pixels. Runs on the PTY thread without any lock.
#[derive(Default)]
pub struct Loader { pending: Option<(Cmd, Result<Vec<u8>, String>)> }

impl Loader {
    /// `body` is everything between `ESC _ G` and `ESC \`.
    pub fn feed(&mut self, body: &[u8]) -> Option<Request> {
        let (control, payload) = match memchr::memchr(b';', body) { Some(i) => (&body[..i], &body[i + 1..]), None => (body, &[][..]) };
        let cmd = Cmd::parse(control)?;
        if cmd.a == b'd' {
            self.pending = None;
            return Some(Request { cmd, data: Ok(Loaded::None) });
        }
        let more = cmd.m;
        let (cmd, mut data) = match self.pending.take() {
            Some((mut first, data)) => { first.q = first.q.max(cmd.q); (first, data) }
            None if matches!(cmd.a, b't' | b'T' | b'q' | b'f') => (cmd, Ok(vec![])),
            None => return Some(Request { cmd, data: Ok(Loaded::None) }),
        };
        if let Ok(v) = &mut data {
            if v.len() + payload.len() > MAX_BYTES { data = Err("EFBIG:Too much data".into()); }
            else if let Err(e) = BASE64.decode_vec(payload, v) { data = Err(format!("EINVAL:Bad base64: {e}")); }
        }
        if more == 1 { self.pending = Some((cmd, data)); return None; }
        let data = if cmd.i != 0 && cmd.I != 0 { Err("EINVAL:Must not specify both image id and image number".into()) }
            else { data.and_then(|d| load(&cmd, d)) };
        Some(Request { cmd, data })
    }
}

fn load(k: &Cmd, data: Vec<u8>) -> Result<Loaded, String> {
    let raw = match k.f { 24 => 3, 32 => 4, 100 | 101 => 0, f => return Err(format!("EINVAL:Unknown image format: {f}")) };
    if raw != 0 {
        if k.s == 0 || k.v == 0 { return Err("EINVAL:Zero width/height not allowed".into()); }
        if k.s > MAX_SIDE || k.v > MAX_SIDE || k.s as usize * k.v as usize > MAX_PIXELS { return Err("EINVAL:Image too large".into()); }
    }
    let need = if raw == 0 { 0 } else { k.s as usize * k.v as usize * raw };
    if raw == 4 && k.t != b'd' && k.o == 0 {
        // The usual case for video: read straight into place, without a copy.
        let mut px = vec![0u32; k.s as usize * k.v as usize];
        let n = with_file(k, &data, |f, _| read_full(f, decode::bytes_mut(&mut px)))?;
        if n < need { return Err(format!("ENODATA:Insufficient image data: {n} < {need}")); }
        decode::rgba_in_place(&mut px);
        return Ok(Loaded::Still(Source::raw(Pixels::new(k.s as usize, k.v as usize, px))));
    }
    let mut bytes = if k.t == b'd' { data } else {
        with_file(k, &data, |f, size| {
            use std::io::Read;
            let mut out = Vec::with_capacity(size);
            f.take(size as u64).read_to_end(&mut out).map(|_| out)
        })?
    };
    let limit = if raw != 0 { need } else { MAX_BYTES };
    match k.o {
        0 => {}
        b'z' => bytes = decode::inflate(&bytes, limit).map_err(|e| format!("EINVAL:{e}"))?,
        b'l' => bytes = decode::unlz4(&bytes, limit).map_err(|e| format!("EINVAL:{e}"))?,
        o => return Err(format!("EINVAL:Unknown compression: {}", o as char)),
    }
    if raw != 0 {
        if bytes.len() < need { return Err(format!("ENODATA:Insufficient image data: {} < {need}", bytes.len())); }
        let px = if raw == 3 { decode::from_rgb(&bytes[..need]) } else { decode::from_rgba(&bytes[..need]) };
        return Ok(Loaded::Still(Source::raw(Pixels::new(k.s as usize, k.v as usize, px))));
    }
    let bad = |e: String| format!("{}:{e}", if k.f == 100 { "EBADPNG" } else { "EBADIMAGE" });
    let info = decode::probe(&bytes).map_err(bad)?;
    if k.f == 100 && info.kind != decode::Kind::Png { return Err("EBADPNG:Not a PNG image".into()); }
    // When nobody waits for the outcome, leave decoding to the workers so output keeps flowing.
    let checked = k.a == b'q' || k.a == b'f' || ((k.i != 0 || k.I != 0) && k.q < 2);
    if !info.animated && !checked { return Ok(Loaded::Still(Source::encoded(info.w, info.h, bytes, None))); }
    let mut d = decode::decode(&bytes, MAX_BYTES).map_err(bad)?;
    if d.frames.len() > 1 { return Ok(Loaded::Animation(d)); }
    let px = d.frames.swap_remove(0).0;
    Ok(Loaded::Still(Source::encoded(d.w, d.h, bytes, Some(px))))
}

fn read_full(f: &mut std::fs::File, mut to: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read;
    let all = to.len();
    while !to.is_empty() {
        match f.read(to) {
            Ok(0) => break,
            Ok(n) => to = &mut to[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(all - to.len())
}

/// Opens the file a command names and passes it on with the number of bytes to read.
fn with_file<R>(k: &Cmd, name: &[u8], read: impl FnOnce(&mut std::fs::File, usize) -> std::io::Result<R>) -> Result<R, String> {
    use std::io::{Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    let name = std::str::from_utf8(name).ok().filter(|n| !n.is_empty() && !n.contains('\0')).ok_or("EINVAL:Bad file name")?;
    let path = match k.t {
        b'f' | b't' => std::path::PathBuf::from(name),
        b's' => {
            let base = name.strip_prefix('/').unwrap_or(name);
            if base.is_empty() || base.contains('/') || base == ".." { return Err("EINVAL:Bad shared memory name".into()); }
            std::path::Path::new("/dev/shm").join(base)
        }
        t => return Err(format!("EINVAL:Unknown transmission type: {}", t as char)),
    };
    let real = path.canonicalize().map_err(|e| format!("EBADF:Failed to open image data: {e}"))?;
    let within = |p: &str| real.starts_with(p);
    if within("/proc") || within("/sys") || (within("/dev") && !within("/dev/shm")) { return Err("EPERM:Refusing to read this file".into()); }
    let load = || -> Result<R, String> {
        // Non-blocking, so that naming a pipe cannot hang the terminal.
        let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&real)
            .map_err(|e| format!("EBADF:Failed to open image data: {e}"))?;
        let meta = f.metadata().map_err(|e| format!("EBADF:{e}"))?;
        if !meta.is_file() { return Err("EBADF:Not a regular file".into()); }
        if k.O != 0 { f.seek(SeekFrom::Start(k.O as u64)).map_err(|e| format!("EINVAL:{e}"))?; }
        let want = if k.S != 0 { k.S as u64 } else { meta.len().saturating_sub(k.O as u64) };
        if want > MAX_BYTES as u64 { return Err("EFBIG:File too large".into()); }
        read(&mut f, want.min(meta.len()) as usize).map_err(|e| format!("EBADF:{e}"))
    };
    let out = load();
    let tmp = std::env::var("TMPDIR").ok().filter(|t| t.starts_with('/'));
    let temporary = ["/tmp", "/dev/shm", "/var/tmp"].into_iter().chain(tmp.as_deref()).any(within);
    if k.t == b's' || (k.t == b't' && temporary && real.to_string_lossy().contains("tty-graphics-protocol")) {
        let _ = std::fs::remove_file(&real);
    }
    out
}

// ---- State ------------------------------------------------------------------------------------

/// `gap` is the display time in ms; 0 marks a frame that is skipped during playback.
struct Frame { src: Arc<Source>, gap: i32 }

#[derive(Clone, Copy, PartialEq)]
enum Play { Stopped, Loading, Running }

struct Image {
    uid: u64,
    id: u32,
    number: u32,
    w: u32,
    h: u32,
    frames: Vec<Frame>,
    current: usize,
    play: Play,
    /// Times to play in total; 0 is forever.
    loops: u32,
    looped: u32,
    shown: Instant,
}

impl Image {
    fn cost(&self) -> usize { self.frames.iter().map(|f| f.src.cost()).sum() }

    /// Advances to the frame due at `now` and returns when the next one is due.
    fn tick(&mut self, now: Instant) -> Option<Instant> {
        if self.play == Play::Stopped || self.frames.iter().all(|f| f.gap <= 0) || self.frames.len() < 2 { return None; }
        loop {
            let due = self.shown + Duration::from_millis(self.frames[self.current].gap.max(0) as u64);
            if due > now { return Some(due); }
            let mut next = self.current + 1;
            if next == self.frames.len() {
                if self.play == Play::Loading { return None; }
                self.looped += 1;
                if self.loops != 0 && self.looped >= self.loops { self.play = Play::Stopped; return None; }
                next = 0;
            }
            self.current = next;
            // After a pause (hidden tab, suspend) carry on from here instead of racing to catch up.
            self.shown = if now - due > Duration::from_secs(1) { now } else { due };
        }
    }
}

struct Cached { frame: usize, src: u64, area: Area, dw: u32, dh: u32, slot: Slot }

struct Placement {
    seq: u64,
    image: u64,
    id: u32,
    /// Grid position of the top left cell. Negative lines are in the scrollback.
    line: i32,
    col: i32,
    crop: [u32; 4],
    offset: (u32, u32),
    spec: (u32, u32),
    fit: u32,
    z: i32,
    /// Rows hidden at the top and bottom by scrolling inside margins.
    cut: (i32, i32),
    virt: bool,
    parent: Option<(u64, i32, i32)>,
    geo: Geometry,
    cache: Vec<Cached>,
    last: Option<Scaled>,
}

/// Size of a placement in cells, and of the picture inside it in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Geometry { cols: i32, rows: i32, dx: i32, dy: i32, dw: u32, dh: u32, area: Area }

impl Placement {
    fn top(&self) -> i32 { self.line + self.cut.0 }
    fn bottom(&self) -> i32 { self.line + self.geo.rows - self.cut.1 }
}

fn geometry(img: (u32, u32), crop: [u32; 4], offset: (u32, u32), spec: (u32, u32), fit: u32, cell: (u32, u32)) -> Option<Geometry> {
    let [x, y, w, h] = crop;
    if x >= img.0 || y >= img.1 { return None; }
    let side = |want: u32, room: u32| if want == 0 { room } else { want.min(room) };
    let mut area = Area { x, y, w: side(w, img.0 - x), h: side(h, img.1 - y) };
    let (cw, ch) = cell;
    let (mut dx, mut dy) = (offset.0.min(cw - 1), offset.1.min(ch - 1));
    let ratio = |a: u32, b: u32, c: u32| ((a as u64 * b as u64 + c as u64 / 2) / c as u64).clamp(1, u32::MAX as u64) as u32;
    let across = |n: u32| n.min(100_000) * cw - dx;
    let down = |n: u32| n.min(100_000) * ch - dy;
    let (dw, dh) = match spec {
        (0, 0) => (area.w, area.h),
        (c, 0) => (across(c), ratio(across(c), area.h, area.w)),
        (0, r) => (ratio(down(r), area.w, area.h), down(r)),
        (c, r) => {
            let (bw, bh) = (across(c), down(r));
            let wide = area.w as u64 * bh as u64 > area.h as u64 * bw as u64;
            match fit {
                1 => {
                    let (w, h) = if wide { (bw, ratio(bw, area.h, area.w).min(bh)) } else { (ratio(bh, area.w, area.h).min(bw), bh) };
                    dx += (bw - w) / 2;
                    dy += (bh - h) / 2;
                    (w, h)
                }
                2 => {
                    if wide { let w = ratio(area.h, bw, bh).min(area.w); area.x += (area.w - w) / 2; area.w = w; }
                    else { let h = ratio(area.w, bh, bw).min(area.h); area.y += (area.h - h) / 2; area.h = h; }
                    (bw, bh)
                }
                _ => (bw, bh),
            }
        }
    };
    if dw as u64 * dh as u64 > MAX_SCALED && (dw, dh) != (area.w, area.h) { return None; }
    let cells = |n: u32, size: u32| n.div_ceil(size) as i32;
    let cols = if spec.0 != 0 { spec.0.min(100_000) as i32 } else { cells(dw + dx, cw) };
    let rows = if spec.1 != 0 { spec.1.min(100_000) as i32 } else { cells(dh + dy, ch) };
    Some(Geometry { cols, rows, dx: dx as i32, dy: dy as i32, dw, dh, area })
}

/// Images and placements of one screen buffer.
#[derive(Default)]
struct Layer { images: Vec<Image>, places: Vec<Placement> }

impl Layer {
    fn find(&self, id: u32, number: u32) -> Option<usize> {
        if id != 0 { self.images.iter().position(|i| i.id == id) }
        else if number != 0 { self.images.iter().rposition(|i| i.number == number) }
        else { None }
    }

    /// Removes matching placements, those attached to them, and images nobody can refer to again.
    fn remove(&mut self, mut gone: impl FnMut(&Placement) -> bool, free: bool) {
        let mut hit = vec![];
        self.places.retain(|p| { let g = gone(p); if g { hit.push(p.image); } !g });
        self.sweep(&mut hit);
        self.images.retain(|i| (i.id != 0 && !(free && hit.contains(&i.uid))) || self.places.iter().any(|p| p.image == i.uid));
    }

    fn sweep(&mut self, hit: &mut Vec<u64>) {
        loop {
            let alive: Vec<u64> = self.places.iter().map(|p| p.seq).collect();
            let before = self.places.len();
            self.places.retain(|p| {
                let ok = p.parent.is_none_or(|(s, ..)| alive.contains(&s));
                if !ok { hit.push(p.image); }
                ok
            });
            if self.places.len() == before { return; }
        }
    }

    fn drop_image(&mut self, uid: u64) {
        self.places.retain(|p| p.image != uid);
        self.images.retain(|i| i.uid != uid);
        self.sweep(&mut vec![]);
    }
}

/// A placeholder run found in the text: `n` cells showing row `prow` from column `pcol` of an image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run { pub row: i32, pub col: i32, pub n: i32, pub id: u32, pub pid: u32, pub prow: i32, pub pcol: i32 }

/// A picture to paint, in pixels relative to the text area.
pub struct Draw {
    pub img: Scaled, pub x: i32, pub y: i32, pub w: i32, pub h: i32,
    pub rows: (i32, i32), pub cols: (i32, i32), pub z: i32,
    order: (u32, u64),
}

impl Draw {
    pub fn covers(&self, row: i32, cell_h: i32) -> bool {
        row >= self.rows.0 && row < self.rows.1 && self.y < (row + 1) * cell_h && self.y + self.h > row * cell_h
    }
    /// Identifies what this picture shows in `row`, so unchanged rows are not repainted.
    pub fn sign(&self, row: i32, cell_h: i32, h: &mut DefaultHasher) {
        (self.img.px.serial, self.img.sx, self.img.sy, self.x, self.y - row * cell_h, self.w, self.h, self.cols, self.z).hash(h);
    }
}

/// Lines whose first cell carries a temporary mark, so placements can follow text through a reflow.
struct Anchors { cells: Vec<(i32, char, Option<Hyperlink>)>, top: i32, bottom: i32 }
const ANCHOR: &str = "wisp-anchor";

pub struct Graphics {
    layers: [Layer; 2],
    alt: bool,
    parked: Option<Anchors>,
    /// Scroll margins, end exclusive. The terminal keeps its own copy private.
    region: (i32, i32),
    cell: (u32, u32),
    limit: usize,
    enabled: bool,
    done: Arc<dyn Fn() + Send + Sync>,
}

impl Graphics {
    pub fn new(rows: usize, cell: (u32, u32), limit: usize, enabled: bool, done: Arc<dyn Fn() + Send + Sync>) -> Self {
        Graphics { layers: Default::default(), alt: false, parked: None, region: (0, rows as i32), cell, limit, enabled, done }
    }

    fn layer(&mut self) -> &mut Layer { &mut self.layers[self.alt as usize] }
    pub fn is_empty(&self) -> bool { self.layers[self.alt as usize].places.is_empty() }
    /// Whether images asked for by `collect` are still being prepared on other threads.
    #[cfg(test)]
    pub fn pending(&self) -> bool { self.layers[self.alt as usize].places.iter().any(|p| p.cache.iter().any(|c| c.slot.get().is_none())) }

    pub fn configure(&mut self, cell: (u32, u32), limit: usize, enabled: bool) {
        self.limit = limit;
        self.enabled = enabled;
        if !enabled { self.clear(true); }
        if self.cell == cell { return; }
        self.cell = cell;
        for layer in &mut self.layers {
            let sizes: Vec<_> = layer.images.iter().map(|i| (i.uid, (i.w, i.h))).collect();
            for p in &mut layer.places {
                let size = sizes.iter().find(|s| s.0 == p.image).map_or((1, 1), |s| s.1);
                if let Some(g) = geometry(size, p.crop, p.offset, p.spec, p.fit, cell) { p.geo = g; }
                p.cut = (p.cut.0.min(p.geo.rows - 1), 0);
            }
        }
    }

    /// Forgets the images on this screen, or on both.
    pub fn clear(&mut self, both: bool) {
        *self.layer() = Layer::default();
        if both { self.layers = Default::default(); }
    }

    // ---- Following the text -------------------------------------------------------------------

    pub fn region(&self) -> (i32, i32) { self.region }
    pub fn set_region(&mut self, top: i32, bottom: i32) { self.region = (top, bottom); }

    /// Lines `top..bottom` moved up by `n`. From line 0, they moved into the scrollback.
    pub fn scrolled_up(&mut self, top: i32, bottom: i32, n: i32, rows: i32, history: i32) {
        if self.is_empty() || n <= 0 { return; }
        let whole = top == 0 && bottom >= rows;
        let mut dead = false;
        for p in self.layer().places.iter_mut().filter(|p| !p.virt && p.parent.is_none()) {
            if !(whole || p.bottom() <= bottom && (top == 0 || p.top() >= top)) { continue; }
            p.line -= n;
            if top > 0 { p.cut.0 = p.cut.0.max(top - p.line); }
            dead |= p.bottom() <= -history || p.bottom() <= p.top();
        }
        if dead { self.prune(history); }
    }

    pub fn scrolled_down(&mut self, top: i32, bottom: i32, n: i32) {
        if self.is_empty() || n <= 0 { return; }
        let mut dead = false;
        for p in self.layer().places.iter_mut().filter(|p| !p.virt && p.parent.is_none()) {
            if p.top() < top || p.bottom() > bottom { continue; }
            p.line += n;
            p.cut.1 = p.cut.1.max(p.line + p.geo.rows - bottom);
            dead |= p.bottom() <= p.top();
        }
        if dead { self.prune(i32::MAX); }
    }

    /// Deleting lines at the top moves them into the scrollback but, as in Kitty, leaves images be.
    pub fn history_grew(&mut self, n: i32, history: i32) {
        for p in &mut self.layer().places { if p.bottom() <= 0 { p.line -= n; } }
        self.prune(history);
    }

    pub fn prune(&mut self, history: i32) {
        self.layer().remove(|p| !p.virt && p.parent.is_none() && (p.bottom() <= history.saturating_neg() || p.bottom() <= p.top()), false);
    }

    /// The screen was cleared and its `used` lines pushed into the scrollback.
    pub fn screen_cleared(&mut self, used: i32, history: i32) {
        self.layer().remove(|p| !p.virt && p.parent.is_none() && p.bottom() > 0, false);
        for p in &mut self.layer().places { p.line -= used; }
        self.prune(history);
    }

    pub fn reset(&mut self, rows: usize) {
        self.alt = false;
        self.parked = None;
        self.region = (0, rows as i32);
        self.clear(true);
    }

    fn mark<T>(&mut self, term: &mut Term<T>) -> Option<Anchors> {
        let (top, bottom) = (term.topmost_line().0, term.bottommost_line().0);
        let mut lines: Vec<i32> = self.layer().places.iter().filter(|p| !p.virt && p.parent.is_none()).map(|p| p.line.clamp(top, bottom)).collect();
        if lines.is_empty() { return None; }
        lines.sort_unstable();
        lines.dedup();
        let cells = lines.into_iter().enumerate().map(|(i, line)| {
            let cell = &mut term.grid_mut()[Line(line)][Column(0)];
            let old = (line, cell.c, cell.hyperlink());
            // A blank cell would be dropped by the reflow.
            if cell.c == ' ' || cell.c == '\t' { cell.c = '\u{a0}'; }
            cell.set_hyperlink(Some(Hyperlink::new(Some(ANCHOR), i.to_string())));
            old
        }).collect();
        Some(Anchors { cells, top, bottom })
    }

    fn unmark<T>(&mut self, term: &mut Term<T>, anchors: Anchors) {
        let mut moved: Vec<Option<i32>> = vec![None; anchors.cells.len()];
        let mut left = moved.len();
        let cols = term.columns();
        for line in (term.topmost_line().0..=term.bottommost_line().0).rev() {
            if left == 0 { break; }
            for col in 0..cols {
                let Some(link) = term.grid()[Line(line)][Column(col)].hyperlink().filter(|l| l.id() == ANCHOR) else { continue };
                let Some(i) = link.uri().parse::<usize>().ok().filter(|i| *i < moved.len()) else { continue };
                let (_, c, old) = &anchors.cells[i];
                let cell = &mut term.grid_mut()[Line(line)][Column(col)];
                cell.c = *c;
                cell.set_hyperlink(old.clone());
                moved[i] = Some(line);
                left -= 1;
            }
        }
        // An image whose first lines already left the scrollback hangs on by its remaining ones.
        let find = |line: i32| {
            let at = line.clamp(anchors.top, anchors.bottom);
            anchors.cells.iter().position(|a| a.0 == at).and_then(|i| moved[i]).map(|l| l + line - at)
        };
        self.layer().remove(|p| !p.virt && p.parent.is_none() && find(p.line).is_none(), false);
        for p in self.layer().places.iter_mut().filter(|p| !p.virt && p.parent.is_none()) {
            if let Some(l) = find(p.line) { p.line = l; }
        }
    }

    pub fn resize<T: EventListener, S: Dimensions>(&mut self, term: &mut Term<T>, size: S) {
        let marks = self.mark(term);
        term.resize(size);
        if let Some(m) = marks { self.unmark(term, m); }
        self.region = (0, term.screen_lines() as i32);
        self.prune(term.history_size() as i32);
    }

    /// Call before the terminal switches screens. The hidden main screen can only be reached
    /// again after switching back, so its marks stay in place until then.
    pub fn before_swap<T>(&mut self, term: &mut Term<T>) {
        if !self.alt { self.parked = self.mark(term); }
    }

    pub fn after_swap<T>(&mut self, term: &mut Term<T>) {
        self.alt = term.mode().contains(TermMode::ALT_SCREEN);
        if self.alt { self.clear(false); }
        else if let Some(m) = self.parked.take() { self.unmark(term, m); }
    }

    // ---- Running commands ---------------------------------------------------------------------

    /// Runs a command at the cursor. Returns the reply, and how far the image moves the cursor.
    pub fn run(&mut self, req: Request, cursor: (i32, i32), rows: i32) -> (Option<String>, Option<(i32, i32)>) {
        let Request { cmd: k, data } = req;
        let (mut id, mut frame, mut advance) = (k.i, 0, None);
        let result = if !self.enabled { Err("ENOTSUP:Images are turned off".into()) } else {
            (|| match k.a {
                b'q' => data.map(|_| ()),
                b't' | b'T' => {
                    let uid = self.add(&k, data?);
                    id = self.layer().images.iter().find(|i| i.uid == uid).map_or(0, |i| i.id);
                    if k.a == b'T' { advance = self.put(&k, uid, cursor)?; }
                    self.enforce_limit(uid);
                    Ok(())
                }
                b'p' => {
                    let uid = self.lookup(&k, "Put")?;
                    id = self.layer().images.iter().find(|i| i.uid == uid).map_or(0, |i| i.id);
                    advance = self.put(&k, uid, cursor)?;
                    Ok(())
                }
                b'd' => { self.delete(&k, cursor, rows); Ok(()) }
                b'f' => {
                    // Errors name the frame they would have made, too.
                    let l = self.layer();
                    if let Some(i) = l.find(k.i, k.I) { frame = if k.r != 0 { k.r } else { l.images[i].frames.len() as u32 + 1 }; }
                    frame = self.add_frame(&k, data?)?;
                    Ok(())
                }
                b'a' => self.animate(&k),
                b'c' => self.compose(&k),
                a => Err(format!("EINVAL:Unknown action: {}", a as char)),
            })()
        };
        // Kitty answers these only when something is wrong.
        let silent = matches!(k.a, b'd' | b'a') && result.is_ok();
        (if silent { None } else { k.reply(id, frame, &result) }, advance)
    }

    fn lookup(&mut self, k: &Cmd, what: &str) -> Result<u64, String> {
        if k.i != 0 && k.I != 0 { return Err("EINVAL:Must not specify both image id and image number".into()); }
        let l = self.layer();
        l.find(k.i, k.I).map(|i| l.images[i].uid)
            .ok_or_else(|| format!("ENOENT:{what} command refers to non-existent image with id: {} and number: {}", k.i, k.I))
    }

    fn add(&mut self, k: &Cmd, data: Loaded) -> u64 {
        let (w, h, frames, play, loops) = match data {
            Loaded::Animation(d) => (d.w, d.h, d.frames.into_iter().map(|(p, gap)| Frame { src: Source::raw(p), gap }).collect(), Play::Running, d.loops),
            Loaded::Still(src) => (src.w, src.h, vec![Frame { src, gap: 0 }], Play::Stopped, 0),
            Loaded::None => unreachable!("uploads always carry data"),
        };
        let l = self.layer();
        if k.i != 0 && let Some(old) = l.find(k.i, 0) { let uid = l.images[old].uid; l.drop_image(uid); }
        let mut id = k.i;
        while id == 0 && k.I != 0 {
            // Spread out, to stay clear of the small ids programs pick for themselves.
            let next = (decode::serial() as u32).wrapping_mul(2_654_435_769);
            if next > 0xffff && l.find(next, 0).is_none() { id = next; }
        }
        let uid = decode::serial();
        l.images.push(Image { uid, id, number: k.I, w, h, frames, current: 0, play, loops, looped: 0, shown: Instant::now() });
        uid
    }

    fn enforce_limit(&mut self, keep: u64) {
        let limit = self.limit;
        let l = self.layer();
        let mut used: usize = l.images.iter().map(Image::cost).sum();
        while used > limit {
            let hidden = l.images.iter().position(|i| i.uid != keep && !l.places.iter().any(|p| p.image == i.uid));
            let Some(i) = hidden.or_else(|| l.images.iter().position(|i| i.uid != keep)) else { return };
            used -= l.images[i].cost();
            let uid = l.images[i].uid;
            l.drop_image(uid);
        }
    }

    fn put(&mut self, k: &Cmd, uid: u64, cursor: (i32, i32)) -> Result<Option<(i32, i32)>, String> {
        let cell = self.cell;
        let l = self.layer();
        let img = l.images.iter().find(|i| i.uid == uid).ok_or("ENOENT:Image is gone")?;
        let (size, pid) = ((img.w, img.h), if img.id != 0 { k.p } else { 0 });
        let crop = [k.x, k.y, k.w, k.h];
        // Placeholder images always keep their proportions.
        let fit = if k.U == 1 { 1 } else { k.F };
        let old = if pid != 0 { l.places.iter().position(|p| p.image == uid && p.id == pid) } else { None };
        let seq = old.map_or_else(decode::serial, |i| l.places[i].seq);
        let mut parent = None;
        if k.P != 0 {
            if k.U == 1 { return Err("EINVAL:Put command creating a virtual placement cannot refer to a parent".into()); }
            let up = l.find(k.P, 0).map(|i| l.images[i].uid)
                .and_then(|u| l.places.iter().find(|p| p.image == u && (k.Q == 0 || p.id == k.Q)))
                .ok_or("ENOPARENT:Put command refers to a parent placement that does not exist")?;
            let mut at = Some(up);
            for depth in 0.. {
                let Some(p) = at else { break };
                if p.seq == seq { return Err("ECYCLE:This parent reference creates a cycle".into()); }
                if depth + 1 >= MAX_CHAIN { return Err("ETOODEEP:Too many levels of parent references".into()); }
                at = p.parent.and_then(|(s, ..)| l.places.iter().find(|p| p.seq == s));
            }
            parent = Some((up.seq, k.H, k.V));
        }
        let Some(geo) = geometry(size, crop, (k.X, k.Y), (k.c, k.r), fit, cell) else {
            // An empty crop shows nothing, which is not an error.
            return if k.x >= size.0 || k.y >= size.1 { Ok(None) } else { Err("EFBIG:Placement too large".into()) };
        };
        let cache = old.map(|i| l.places.swap_remove(i).cache).unwrap_or_default();
        l.places.push(Placement {
            seq, image: uid, id: pid, line: cursor.0, col: cursor.1, crop, offset: (k.X, k.Y), spec: (k.c, k.r), fit, z: k.z,
            cut: (0, 0), virt: k.U == 1, parent, geo, cache, last: None,
        });
        Ok((k.C != 1 && k.U != 1 && k.P == 0).then_some((geo.cols, geo.rows)))
    }

    fn delete(&mut self, k: &Cmd, cursor: (i32, i32), rows: i32) {
        let free = k.d.is_ascii_uppercase();
        let l = self.layer();
        let kind = k.d.to_ascii_lowercase();
        let (x, y) = (k.x as i32 - 1, k.y as i32 - 1);
        let spots: Vec<(u64, i32, i32)> = l.places.iter().filter(|p| !p.virt).filter_map(|p| l.position(p, &[]).map(|(line, col)| (p.seq, line, col))).collect();
        let spot = |p: &Placement| spots.iter().find(|s| s.0 == p.seq).map(|s| (s.1, s.2));
        let on_row = |p: &Placement, row: i32| spot(p).is_some_and(|(l, _)| row >= l + p.cut.0 && row < l + p.geo.rows - p.cut.1);
        let on_col = |p: &Placement, col: i32| spot(p).is_some_and(|(_, c)| col >= c && col < c + p.geo.cols);
        match kind {
            b'i' | b'n' | b'r' => {
                let newest = if kind == b'n' { l.find(0, k.I).map(|i| l.images[i].uid) } else { None };
                let hits: Vec<u64> = l.images.iter().filter(|i| match kind {
                    b'i' => k.i != 0 && i.id == k.i,
                    b'n' => Some(i.uid) == newest,
                    _ => i.id != 0 && (k.x..=k.y).contains(&i.id),
                }).map(|i| i.uid).collect();
                let pid = if kind == b'r' { 0 } else { k.p };
                l.remove(|p| hits.contains(&p.image) && (pid == 0 || p.id == pid), free);
                if free { l.images.retain(|i| !hits.contains(&i.uid) || l.places.iter().any(|p| p.image == i.uid)); }
            }
            b'f' => {
                let Some(i) = l.find(k.i, k.I) else { return };
                let img = &mut l.images[i];
                if img.frames.len() == 1 {
                    if free { let uid = img.uid; l.drop_image(uid); }
                    return;
                }
                let at = (k.r as usize).clamp(1, img.frames.len()) - 1;
                img.frames.remove(at);
                if img.current > at || img.current >= img.frames.len() { img.current -= 1; }
            }
            _ => l.remove(|p| !p.virt && match kind {
                b'a' => spot(p).is_some_and(|(line, _)| line + p.geo.rows - p.cut.1 > 0 && line + p.cut.0 < rows),
                b'c' => on_row(p, cursor.0) && on_col(p, cursor.1),
                b'p' => on_row(p, y) && on_col(p, x),
                b'q' => on_row(p, y) && on_col(p, x) && p.z == k.z,
                b'x' => on_col(p, x),
                b'y' => on_row(p, y),
                b'z' => p.z == k.z,
                _ => false,
            }, free),
        }
    }

    fn add_frame(&mut self, k: &Cmd, data: Loaded) -> Result<u32, String> {
        if k.i == 0 && k.I == 0 { return Err("EINVAL:Frame command without image id or number".into()); }
        let uid = self.lookup(k, "Animation")?;
        let part = match data { Loaded::Still(s) => s.pixels(), Loaded::Animation(mut d) => Some(d.frames.swap_remove(0).0), Loaded::None => None }
            .ok_or("ENODATA:No frame data")?;
        let limit = self.limit.saturating_mul(2);
        let l = self.layer();
        let total: usize = l.images.iter().map(Image::cost).sum();
        let img = l.images.iter_mut().find(|i| i.uid == uid).ok_or("ENOENT:Image is gone")?;
        let (w, h) = (img.w as usize, img.h as usize);
        if part.w > w || part.h > h { return Err(format!("EINVAL:Frame size {}x{} is larger than the image: {w}x{h}", part.w, part.h)); }
        let edit = (k.r as usize).checked_sub(1).filter(|i| *i < img.frames.len());
        let base = |n: usize| img.frames.get(n).and_then(|f| f.src.pixels()).map(|p| p.data.clone());
        let mut canvas = match edit {
            Some(i) => base(i).ok_or("EINVAL:Cannot load the frame being edited")?,
            None if k.c != 0 => base(k.c as usize - 1).ok_or_else(|| format!("EINVAL:No frame with number: {} found", k.c))?,
            None => { let [r, g, b, a] = k.Y.to_be_bytes(); vec![decode::premultiply(r, g, b, a); w * h] }
        };
        if edit.is_none() && total + w * h * 4 > limit { return Err("ENOSPC:Too much animation data".into()); }
        let (x, y) = ((k.x as usize).min(w), (k.y as usize).min(h));
        blend(&mut canvas, w, (x, y), &part.data, part.w, (0, 0), (part.w.min(w - x), part.h.min(h - y)), k.X == 1);
        let src = Source::raw(Pixels::new(w, h, canvas));
        let gap = |old: i32| match k.z { 0 => old, z => z.max(0) };
        Ok(match edit {
            Some(i) => { let g = gap(img.frames[i].gap); img.frames[i] = Frame { src, gap: g }; i as u32 + 1 }
            None => {
                if img.play == Play::Loading && img.current + 1 == img.frames.len() { img.shown = Instant::now(); }
                img.frames.push(Frame { src, gap: gap(40) });
                img.frames.len() as u32
            }
        })
    }

    fn animate(&mut self, k: &Cmd) -> Result<(), String> {
        let uid = self.lookup(k, "Animation")?;
        let Some(img) = self.layer().images.iter_mut().find(|i| i.uid == uid) else { return Ok(()) };
        if k.r != 0 && k.z != 0 && let Some(f) = img.frames.get_mut(k.r as usize - 1) { f.gap = k.z.max(0); }
        if k.c != 0 && (k.c as usize) <= img.frames.len() && img.current != k.c as usize - 1 {
            img.current = k.c as usize - 1;
            img.shown = Instant::now();
        }
        let play = match k.s { 1 => Play::Stopped, 2 => Play::Loading, 3 => Play::Running, _ => img.play };
        if play == Play::Stopped { img.looped = 0; }
        if img.play == Play::Stopped && play != Play::Stopped { img.shown = Instant::now(); }
        img.play = play;
        if k.v != 0 { img.loops = k.v - 1; }
        Ok(())
    }

    fn compose(&mut self, k: &Cmd) -> Result<(), String> {
        let uid = self.lookup(k, "Compose")?;
        let img = self.layer().images.iter_mut().find(|i| i.uid == uid).ok_or("ENOENT:Image is gone")?;
        let get = |n: u32, what: &str| (n as usize).checked_sub(1).filter(|i| *i < img.frames.len())
            .ok_or_else(|| format!("ENOENT:No {what} frame number {n} exists in image id: {}", img.id));
        let (src, dst) = (get(k.r, "source")?, get(k.c, "destination")?);
        let (iw, ih) = (img.w, img.h);
        let (w, h) = (if k.w == 0 { iw } else { k.w }, if k.h == 0 { ih } else { k.h });
        let inside = |x: u32, y: u32| x as u64 + w as u64 <= iw as u64 && y as u64 + h as u64 <= ih as u64;
        if !inside(k.x, k.y) || !inside(k.X, k.Y) { return Err("EINVAL:The rectangle is out of bounds".into()); }
        if src == dst && k.x.abs_diff(k.X) < w && k.y.abs_diff(k.Y) < h {
            return Err("EINVAL:The source and destination rectangles overlap and the src and destination frames are the same".into());
        }
        let from = img.frames[src].src.pixels().ok_or("EINVAL:Cannot load the source frame")?;
        let mut canvas = img.frames[dst].src.pixels().ok_or("EINVAL:Cannot load the destination frame")?.data.clone();
        blend(&mut canvas, iw as usize, (k.x as usize, k.y as usize), &from.data, iw as usize, (k.X as usize, k.Y as usize), (w as usize, h as usize), k.C == 1);
        img.frames[dst].src = Source::raw(Pixels::new(iw as usize, ih as usize, canvas));
        Ok(())
    }

    // ---- Drawing ------------------------------------------------------------------------------

    /// Lists what to paint for a viewport scrolled back by `offset` lines, bottom layer first,
    /// and when an animation next needs a new frame.
    pub fn collect(&mut self, offset: i32, rows: i32, cols: i32, runs: &[Run]) -> (Vec<Draw>, Option<Instant>) {
        if self.is_empty() { return (vec![], None); }
        let (now, done, (cw, ch)) = (Instant::now(), self.done.clone(), (self.cell.0 as i32, self.cell.1 as i32));
        let l = &mut self.layers[self.alt as usize];
        // Where to draw each placement: (index, x cell, y row, visible rows, visible columns)
        let mut spots: Vec<(usize, i32, i32, (i32, i32), (i32, i32))> = vec![];
        let mut anchors: Vec<(u64, i32, i32)> = vec![];
        for r in runs {
            let Some(img) = l.find(r.id, 0).map(|i| l.images[i].uid) else { continue };
            let Some(i) = l.places.iter().position(|p| p.virt && p.image == img && (r.pid == 0 || p.id == r.pid)) else { continue };
            let (seq, line) = (l.places[i].seq, r.row - offset);
            match anchors.iter_mut().find(|a| a.0 == seq) {
                Some(a) => { a.1 = a.1.min(line); a.2 = a.2.min(r.col); }
                None => anchors.push((seq, line, r.col)),
            }
            if r.prow < l.places[i].geo.rows { spots.push((i, r.col - r.pcol, r.row - r.prow, (r.row, r.row + 1), (r.col, r.col + r.n))); }
        }
        for (i, p) in l.places.iter().enumerate().filter(|(_, p)| !p.virt) {
            let Some((line, col)) = l.position(p, &anchors) else { continue };
            let row = line + offset;
            let vis = ((row + p.cut.0).max(0), (row + p.geo.rows - p.cut.1).min(rows));
            if vis.0 < vis.1 && col < cols && col + p.geo.cols > 0 { spots.push((i, col, row, vis, (0, cols))); }
        }
        let (mut out, mut next, mut ticked) = (vec![], None::<Instant>, vec![]);
        for (i, col, row, vis, span) in spots {
            let p = &mut l.places[i];
            let Some(img) = l.images.iter_mut().find(|m| m.uid == p.image) else { continue };
            if !ticked.contains(&img.uid) {
                ticked.push(img.uid);
                next = [next, img.tick(now)].into_iter().flatten().min();
            }
            let Some(scaled) = p.scaled(img, &done) else { continue };
            let g = p.geo;
            out.push(Draw { img: scaled, x: col * cw + g.dx, y: row * ch + g.dy, w: g.dw as i32, h: g.dh as i32, rows: vis, cols: span, z: p.z, order: (img.id, p.seq) });
        }
        out.sort_by_key(|d| (d.z, d.order));
        (out, next)
    }
}

impl Layer {
    /// Grid position, following parents. Placeholder positions come from the text via `anchors`.
    fn position(&self, p: &Placement, anchors: &[(u64, i32, i32)]) -> Option<(i32, i32)> {
        let (mut p, mut dx, mut dy) = (p, 0i32, 0i32);
        for _ in 0..=MAX_CHAIN {
            if p.virt { return anchors.iter().find(|a| a.0 == p.seq).map(|a| (a.1.saturating_add(dy), a.2.saturating_add(dx))); }
            let Some((up, h, v)) = p.parent else { return Some((p.line.saturating_add(dy), p.col.saturating_add(dx))) };
            dx = dx.saturating_add(h);
            dy = dy.saturating_add(v);
            p = self.places.iter().find(|q| q.seq == up)?;
        }
        None
    }
}

impl Placement {
    fn scaled(&mut self, img: &Image, done: &Arc<dyn Fn() + Send + Sync>) -> Option<Scaled> {
        let Geometry { dw, dh, area, .. } = self.geo;
        let n = img.frames.len();
        // Keep every frame of small animations, so each is scaled only once.
        let room = if n as u64 * dw as u64 * dh as u64 <= 16 << 20 { n } else { 3.min(n) };
        let mut slot = |frame: usize| {
            let src = &img.frames[frame].src;
            if let Some(i) = self.cache.iter().position(|c| (c.frame, c.src, c.area, c.dw, c.dh) == (frame, src.serial, area, dw, dh)) {
                let c = self.cache.remove(i);
                let s = c.slot.clone();
                self.cache.push(c);
                return s;
            }
            let s = Slot::default();
            decode::request(src, area, dw, dh, &s, done);
            if self.cache.len() >= room { self.cache.remove(0); }
            self.cache.push(Cached { frame, src: src.serial, area, dw, dh, slot: s.clone() });
            s
        };
        let current = slot(img.current);
        if n > 1 && img.play != Play::Stopped { slot((img.current + 1) % n); }
        // Until a new frame is ready, keep showing the previous one rather than a hole.
        match current.get() {
            Some(s) => self.last = s.clone(),
            None => self.last = self.last.take().filter(|s| (s.px.w, s.px.h) == (dw as usize, dh as usize) || (area.w, area.h) == (dw, dh)),
        }
        self.last.clone()
    }
}

/// Copies or alpha-blends a rectangle between premultiplied buffers.
#[allow(clippy::too_many_arguments)]
fn blend(dst: &mut [u32], dw: usize, (dx, dy): (usize, usize), src: &[u32], sw: usize, (sx, sy): (usize, usize), (w, h): (usize, usize), replace: bool) {
    for row in 0..h {
        let d = &mut dst[(dy + row) * dw + dx..][..w];
        let s = &src[(sy + row) * sw + sx..][..w];
        if replace { d.copy_from_slice(s); } else { crate::render::blend_row(d, s); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g() -> Graphics { Graphics::new(24, (10, 20), 1 << 20, true, Arc::new(|| {})) }
    fn send(g: &mut Graphics, l: &mut Loader, at: (i32, i32), s: &str) -> (Option<String>, Option<(i32, i32)>) {
        l.feed(s.as_bytes()).map_or((None, None), |r| g.run(r, at, 24))
    }
    fn px(n: usize) -> String { BASE64.encode(vec![255u8; n * 4]) }
    fn reply(s: Option<String>) -> String { s.unwrap_or_default().replace("\x1b_G", "").replace("\x1b\\", "") }

    #[test]
    fn transmit_put_and_errors() {
        let (mut g, mut l) = (g(), Loader::default());
        let mut go = |s: &str| { let (r, a) = send(&mut g, &mut l, (0, 0), s); (reply(r), a) };
        assert_eq!(go(&format!("i=1,s=30,v=50;{}", px(1500))), ("i=1;OK".into(), None));
        assert_eq!(go("a=p,i=1,p=7"), ("i=1,p=7;OK".into(), Some((3, 3))));
        assert_eq!(go("a=p,i=1,c=6"), ("i=1;OK".into(), Some((6, 5))));
        assert_eq!(go("a=p,i=1,C=1").1, None);
        assert!(go("a=p,i=9").0.starts_with("i=9;ENOENT:"));
        assert!(go("i=1,I=2,s=1,v=1;AAAA").0.contains("EINVAL"));
        assert!(go("i=3,s=2,v=2;AAAA").0.contains("ENODATA"));
        assert_eq!(go("i=3,s=2,v=2,q=2;AAAA").0, "");
        assert_eq!(go("i=31,s=1,v=1,a=q,f=24;AAAA").0, "i=31;OK");
        assert!(go("I=5,s=1,v=1,f=24;AAAA").0.ends_with(",I=5;OK"));
    }

    #[test]
    fn chunks_and_abort() {
        let (mut g, mut l) = (g(), Loader::default());
        let data = px(100);
        let (a, b) = data.split_at(200);
        assert_eq!(send(&mut g, &mut l, (0, 0), &format!("i=1,s=10,v=10,m=1;{a}")).0, None);
        assert_eq!(reply(send(&mut g, &mut l, (0, 0), &format!("m=0;{b}")).0), "i=1;OK");
        send(&mut g, &mut l, (0, 0), &format!("i=2,s=10,v=10,m=1;{a}"));
        send(&mut g, &mut l, (0, 0), "a=d");
        assert!(l.pending.is_none());
    }

    #[test]
    fn scrolling_moves_clips_and_prunes() {
        let (mut g, mut l) = (g(), Loader::default());
        send(&mut g, &mut l, (10, 0), &format!("a=T,i=1,s=10,v=60;{}", px(600)));
        g.scrolled_up(0, 24, 12, 24, 100);
        assert_eq!(g.layer().places[0].line, -2);
        g.scrolled_up(0, 24, 50, 24, 40);
        assert!(g.is_empty());
        assert_eq!(g.layer().images.len(), 1, "images with an id stay available");
        // Inside margins 5..15, a three-row image scrolled up by 6 loses its top row.
        send(&mut g, &mut l, (10, 0), "a=p,i=1");
        g.scrolled_up(5, 15, 6, 24, 0);
        assert_eq!((g.layer().places[0].line, g.layer().places[0].cut), (4, (1, 0)));
        g.scrolled_down(5, 15, 9);
        assert_eq!((g.layer().places[0].line, g.layer().places[0].cut), (13, (1, 1)));
        g.scrolled_down(5, 15, 5);
        assert!(g.is_empty());
    }

    #[test]
    fn delete_variants() {
        let (mut g, mut l) = (g(), Loader::default());
        let img = px(200);
        for (id, at) in [(1, (0, 0)), (2, (5, 5)), (3, (5, 5))] { send(&mut g, &mut l, at, &format!("a=T,i={id},z={id},s=10,v=20;{img}")); }
        let mut left = |s: &str| { send(&mut g, &mut l, (0, 0), s); (g.layer().places.len(), g.layer().images.len()) };
        assert_eq!(left("a=d,d=p,x=1,y=2"), (3, 3));
        assert_eq!(left("a=d,d=q,x=6,y=6,z=3"), (2, 3));
        assert_eq!(left("a=d,d=C"), (1, 2));
        assert_eq!(left("a=d,d=I,i=3"), (1, 1));
        assert_eq!(left("a=d"), (0, 1));
        assert_eq!(left("a=d,d=R,x=1,y=9"), (0, 0));
    }

    #[test]
    fn relative_placements() {
        let (mut g, mut l) = (g(), Loader::default());
        let mut go = |s: &str| reply(send(&mut g, &mut l, (3, 3), s).0);
        go(&format!("i=1,s=10,v=20;{}", px(200)));
        go("a=p,i=1,p=1");
        assert_eq!(go("a=p,i=1,p=2,P=1,Q=1,H=2,V=-1"), "i=1,p=2;OK");
        assert!(go("a=p,i=1,p=1,P=1,Q=2").contains("ECYCLE"));
        assert!(go("a=p,i=1,p=3,P=1,Q=9").contains("ENOPARENT"));
        assert!(go("a=p,i=1,p=3,P=1,Q=1,U=1").contains("EINVAL"));
        for n in 3..=9 { assert!(go(&format!("a=p,i=1,p={n},P=1,Q={}", n - 1)).contains("OK"), "chain of {n}"); }
        assert!((10..40).any(|n| go(&format!("a=p,i=1,p={n},P=1,Q={}", n - 1)).contains("ETOODEEP")));
        let p = g.layers[0].places.iter().find(|p| p.id == 2).unwrap();
        assert_eq!(g.layers[0].position(p, &[]), Some((2, 5)));
        send(&mut g, &mut l, (0, 0), "a=d,d=i,i=1,p=1");
        assert!(g.is_empty(), "children go with their parent");
    }

    #[test]
    fn animation_frames() {
        let (mut g, mut l) = (g(), Loader::default());
        let mut go = |s: &str| reply(send(&mut g, &mut l, (0, 0), s).0);
        go(&format!("a=T,i=1,s=2,v=1;{}", px(2)));
        let red = BASE64.encode([255, 0, 0, 255]);
        assert_eq!(go(&format!("a=f,i=1,s=1,v=1,x=1,c=1,z=30;{red}")), "i=1,r=2;OK");
        assert!(go(&format!("a=f,i=8,s=1,v=1;{red}")).contains("ENOENT"));
        go("a=a,i=1,r=1,z=20");
        go("a=a,i=1,s=3,v=2");
        assert_eq!(go("a=c,i=1,r=2,c=1,w=1,h=1,X=1,x=0,C=1"), "i=1;OK");
        assert!(go("a=c,i=1,r=2,c=2,w=2").contains("EINVAL"));
        assert!(go("a=c,i=1,r=5,c=2").contains("ENOENT"));
        let img = &mut g.layers[0].images[0];
        assert_eq!(img.frames[1].src.pixels().unwrap().data, [0xffffffff, 0xffff0000]);
        assert_eq!(img.frames[0].src.pixels().unwrap().data, [0xffff0000, 0xffffffff]);
        let t = img.shown;
        assert_eq!(img.tick(t + Duration::from_millis(25)), Some(t + Duration::from_millis(50)));
        assert_eq!(img.current, 1);
        assert_eq!(img.tick(t + Duration::from_millis(55)), None, "plays once");
    }

    #[test]
    fn fitting() {
        let g = |spec, fit| geometry((200, 100), [0; 4], (0, 0), spec, fit, (10, 20)).unwrap();
        assert_eq!((g((0, 0), 0).cols, g((0, 0), 0).rows), (20, 5));
        assert_eq!((g((10, 0), 0).dw, g((10, 0), 0).dh, g((10, 0), 0).rows), (100, 50, 3));
        let c = g((10, 10), 1);
        assert_eq!((c.dw, c.dh, c.dx, c.dy, c.rows), (100, 50, 0, 75, 10));
        let c = g((10, 10), 2);
        assert_eq!((c.dw, c.dh, c.area), (100, 200, Area { x: 75, y: 0, w: 50, h: 100 }));
        assert!(geometry((1, 1), [0; 4], (0, 0), (99999, 99999), 0, (10, 20)).is_none());
    }

    #[test]
    fn quota_drops_oldest_first() {
        let (mut g, mut l) = (g(), Loader::default());
        let data = px(100 * 100);
        for id in 1..=60 { send(&mut g, &mut l, (0, 0), &format!("i={id},s=100,v=100;{data}")); }
        assert!(g.layer().images.iter().map(Image::cost).sum::<usize>() <= 1 << 20);
        assert_eq!(g.layer().images.last().unwrap().id, 60);
    }

    #[test]
    fn hostile_files_are_refused() {
        let mut l = Loader::default();
        for path in ["/dev/zero", "/proc/self/environ", "/etc", "/nonexistent"] {
            let r = l.feed(format!("a=q,i=1,f=100,t=f;{}", BASE64.encode(path)).as_bytes()).unwrap();
            assert!(r.data.is_err(), "{path}");
        }
        let r = l.feed(format!("a=q,i=1,f=100,t=s;{}", BASE64.encode("/../etc/passwd")).as_bytes()).unwrap();
        assert!(r.data.is_err());
        assert!(l.feed(b"a").is_none() && l.feed(b"i=x").is_none() && l.feed(b"i=-1").is_none());
    }
}
