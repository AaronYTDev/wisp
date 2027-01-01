//! Image decoding and scaling, plus the worker threads that do it off the UI thread.
use fast_image_resize as fir;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

pub const MAX_SIDE: u32 = 10_000;
/// Upper bound for one image's pixels; protects against tiny files that unpack to gigabytes.
pub const MAX_PIXELS: usize = 100_000_000;

pub fn serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Premultiplied 0xAARRGGBB, the same layout as the window buffer.
#[derive(Debug)]
pub struct Pixels { pub w: usize, pub h: usize, pub data: Vec<u32>, pub opaque: bool, pub serial: u64 }

impl Pixels {
    pub fn new(w: usize, h: usize, data: Vec<u32>) -> Arc<Pixels> {
        debug_assert_eq!(w * h, data.len());
        let opaque = data.iter().fold(!0u32, |a, p| a & p) >> 24 == 255;
        Arc::new(Pixels { w, h, data, opaque, serial: serial() })
    }
}

#[inline]
pub fn premultiply(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let m = |c: u8| (c as u32 * a as u32 + 127) / 255;
    (a as u32) << 24 | m(r) << 16 | m(g) << 8 | m(b)
}

pub fn from_rgba(bytes: &[u8]) -> Vec<u32> {
    // Photos and video are nearly always opaque, and then this is a plain byte swap.
    if bytes.chunks_exact(4).fold(255, |a, p| a & p[3]) == 255 {
        return bytes.chunks_exact(4).map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]])).collect();
    }
    bytes.chunks_exact(4).map(|p| premultiply(p[0], p[1], p[2], p[3])).collect()
}

/// Converts pixels holding RGBA bytes, as read from a file.
pub fn rgba_in_place(px: &mut [u32]) {
    let alpha = u32::from_ne_bytes([0, 0, 0, 255]);
    if px.iter().fold(!0, |a, p| a & p) & alpha == alpha {
        for p in px { let [r, g, b, _] = p.to_ne_bytes(); *p = u32::from_be_bytes([255, r, g, b]); }
    } else {
        for p in px { let [r, g, b, a] = p.to_ne_bytes(); *p = premultiply(r, g, b, a); }
    }
}

pub fn from_rgb(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(3).map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]])).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Png, Jpeg, Gif, Webp }

pub struct Info { pub kind: Kind, pub w: u32, pub h: u32, pub animated: bool }

pub struct Decoded {
    pub w: u32,
    pub h: u32,
    /// Each frame with its display time in milliseconds.
    pub frames: Vec<(Arc<Pixels>, i32)>,
    /// 0 means forever.
    pub loops: u32,
}

type Jpeg<'a> = zune_jpeg::JpegDecoder<ZCursor<&'a [u8]>>;

fn jpeg_headers(bytes: &[u8]) -> Result<(Jpeg<'_>, usize, usize, u8), String> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA)
        .set_max_width(MAX_SIDE as usize).set_max_height(MAX_SIDE as usize);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    d.decode_headers().map_err(|e| format!("{e:?}"))?;
    let info = d.info().ok_or("no JPEG header")?;
    let turn = d.exif().map_or(1, |e| orientation(e));
    Ok((d, info.width as usize, info.height as usize, turn))
}

/// A bug in a decoder must not take the terminal down with it.
fn contain<R>(f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err("damaged image".into()))
}

/// Reads the type and size without decoding any pixels.
pub fn probe(b: &[u8]) -> Result<Info, String> { contain(|| probe_inner(b)) }

fn probe_inner(b: &[u8]) -> Result<Info, String> {
    let info = if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() >= 24 && &b[12..16] == b"IHDR" {
        let n = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Info { kind: Kind::Png, w: n(16), h: n(20), animated: false }
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        let (_, w, h, turn) = jpeg_headers(b)?;
        let (w, h) = if turn >= 5 { (h, w) } else { (w, h) };
        Info { kind: Kind::Jpeg, w: w as u32, h: h as u32, animated: false }
    } else if (b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) && b.len() >= 10 {
        let n = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as u32;
        Info { kind: Kind::Gif, w: n(6), h: n(8), animated: true }
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        let d = image_webp::WebPDecoder::new(Cursor::new(b)).map_err(|e| e.to_string())?;
        let (w, h) = d.dimensions();
        Info { kind: Kind::Webp, w, h, animated: d.is_animated() }
    } else {
        return Err("not a PNG, JPEG, GIF or WebP image".into());
    };
    if info.w == 0 || info.h == 0 || info.w > MAX_SIDE || info.h > MAX_SIDE || info.w as usize * info.h as usize > MAX_PIXELS {
        return Err(format!("unsupported image size {}x{}", info.w, info.h));
    }
    Ok(info)
}

/// `budget` limits the memory all frames together may use, in bytes.
pub fn decode(b: &[u8], budget: usize) -> Result<Decoded, String> { contain(|| decode_inner(b, budget)) }

fn decode_inner(b: &[u8], budget: usize) -> Result<Decoded, String> {
    let info = probe(b)?;
    let (w, h) = (info.w as usize, info.h as usize);
    let one = |data: Vec<u32>| Ok(Decoded { w: info.w, h: info.h, frames: vec![(Pixels::new(w, h, data), 0)], loops: 0 });
    match info.kind {
        Kind::Png => {
            let mut d = png::Decoder::new_with_limits(Cursor::new(b), png::Limits { bytes: MAX_PIXELS * 8 });
            d.set_transformations(png::Transformations::normalize_to_color8());
            let mut r = d.read_info().map_err(|e| e.to_string())?;
            let mut buf = vec![0; r.output_buffer_size().ok_or("image too large")?];
            let out = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
            buf.truncate(out.buffer_size());
            one(match out.color_type {
                png::ColorType::Rgba => from_rgba(&buf),
                png::ColorType::Rgb => from_rgb(&buf),
                png::ColorType::Grayscale => buf.iter().map(|&v| 0xff00_0000 | v as u32 * 0x010101).collect(),
                png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).map(|p| premultiply(p[0], p[0], p[0], p[1])).collect(),
                png::ColorType::Indexed => return Err("unexpected palette".into()),
            })
        }
        Kind::Jpeg => {
            let (mut d, sw, sh, turn) = jpeg_headers(b)?;
            let bytes = d.decode().map_err(|e| format!("{e:?}"))?;
            if bytes.len() != sw * sh * 4 { return Err("unexpected JPEG layout".into()); }
            let data: Vec<u32> = bytes.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255])).collect();
            one(reorient(data, sw, sh, turn))
        }
        Kind::Gif => decode_gif(b, w, h, budget),
        Kind::Webp => {
            let mut d = image_webp::WebPDecoder::new(Cursor::new(b)).map_err(|e| e.to_string())?;
            d.set_memory_limit(MAX_PIXELS * 8);
            let mut buf = vec![0; d.output_buffer_size().ok_or("image too large")?];
            let alpha = d.has_alpha();
            let convert = |buf: &[u8]| if alpha { from_rgba(buf) } else { from_rgb(buf) };
            if !d.is_animated() {
                d.read_image(&mut buf).map_err(|e| e.to_string())?;
                return one(convert(&buf));
            }
            let loops = match d.loop_count() { image_webp::LoopCount::Forever => 0, image_webp::LoopCount::Times(n) => n.get() as u32 };
            let mut frames = vec![];
            for _ in 0..d.num_frames() {
                match d.read_frame(&mut buf) {
                    Ok(ms) => frames.push((Pixels::new(w, h, convert(&buf)), (ms as i32).max(10))),
                    // Show what arrived of a truncated file.
                    Err(e) if frames.is_empty() => return Err(e.to_string()),
                    Err(_) => break,
                }
                if frames.len() * w * h * 4 > budget { return Err("animation too large".into()); }
            }
            if frames.is_empty() { return Err("no frames".into()); }
            Ok(Decoded { w: info.w, h: info.h, frames, loops })
        }
    }
}

fn decode_gif(b: &[u8], w: usize, h: usize, budget: usize) -> Result<Decoded, String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut d = options.read_info(b).map_err(|e| e.to_string())?;
    let (mut canvas, mut frames) = (vec![0u32; w * h], vec![]);
    loop {
        let f = match d.read_next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) if frames.is_empty() => return Err(e.to_string()),
            Err(_) => break,
        };
        let before = (f.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        let (fx, fy, fw) = (f.left as usize, f.top as usize, f.width as usize);
        let rows = |canvas: &mut Vec<u32>, put: &mut dyn FnMut(usize, &mut [u32])| {
            if fx >= w { return; }
            for y in 0..(f.height as usize).min(h.saturating_sub(fy)) {
                let at = (fy + y) * w + fx;
                put(y, &mut canvas[at..at + fw.min(w - fx)]);
            }
        };
        rows(&mut canvas, &mut |y, row| {
            for (d, p) in row.iter_mut().zip(f.buffer[y * fw * 4..].chunks_exact(4)) {
                if p[3] != 0 { *d = u32::from_be_bytes([255, p[0], p[1], p[2]]); }
            }
        });
        // Browsers treat near-zero delays as 100 ms, and many GIFs rely on it.
        let ms = if f.delay <= 1 { 100 } else { f.delay as i32 * 10 };
        frames.push((Pixels::new(w, h, canvas.clone()), ms));
        if frames.len() * w * h * 4 > budget { return Err("animation too large".into()); }
        match f.dispose {
            gif::DisposalMethod::Background => rows(&mut canvas, &mut |_, row| row.fill(0)),
            gif::DisposalMethod::Previous => canvas = before.unwrap_or_default(),
            _ => {}
        }
    }
    if frames.is_empty() { return Err("no frames".into()); }
    let loops = match d.repeat() { gif::Repeat::Infinite => 0, gif::Repeat::Finite(n) => n as u32 + 1 };
    Ok(Decoded { w: w as u32, h: h as u32, frames, loops })
}

/// EXIF orientation (1 to 8); phones store photos sideways and rely on it.
fn orientation(exif: &[u8]) -> u8 {
    let t = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let big = t.starts_with(b"MM");
    let n16 = |i: usize| t.get(i..i + 2).map(|b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) } as usize);
    let find = || {
        let ifd = if big { n16(4)? << 16 | n16(6)? } else { n16(6)? << 16 | n16(4)? };
        (0..n16(ifd)?).map(|i| ifd + 2 + i * 12).find(|&e| n16(e) == Some(0x112)).and_then(|e| n16(e + 8))
    };
    find().filter(|v| (1..=8).contains(v)).unwrap_or(1) as u8
}

fn reorient(src: Vec<u32>, w: usize, h: usize, turn: u8) -> Vec<u32> {
    if turn <= 1 { return src; }
    let (dw, dh) = if turn >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(src.len());
    for y in 0..dh { for x in 0..dw {
        let (sx, sy) = match turn {
            2 => (w - 1 - x, y), 3 => (w - 1 - x, h - 1 - y), 4 => (x, h - 1 - y),
            5 => (y, x), 6 => (y, h - 1 - x), 7 => (w - 1 - y, h - 1 - x), _ => (w - 1 - y, x),
        };
        out.push(src[sy * w + sx]);
    } }
    out
}

/// One frame's pixels. Files keep their compressed bytes, so the much larger decoded pixels
/// can be dropped once a scaled copy exists, and recreated if the size changes.
#[derive(Debug)]
pub struct Source {
    pub w: u32,
    pub h: u32,
    pub serial: u64,
    encoded: Option<Vec<u8>>,
    pixels: Mutex<Option<Arc<Pixels>>>,
}

impl Source {
    pub fn raw(p: Arc<Pixels>) -> Arc<Source> {
        Arc::new(Source { w: p.w as u32, h: p.h as u32, serial: serial(), encoded: None, pixels: Mutex::new(Some(p)) })
    }
    pub fn encoded(w: u32, h: u32, bytes: Vec<u8>, pixels: Option<Arc<Pixels>>) -> Arc<Source> {
        Arc::new(Source { w, h, serial: serial(), encoded: Some(bytes), pixels: Mutex::new(pixels) })
    }
    /// Bytes this counts toward the storage limit.
    pub fn cost(&self) -> usize { self.encoded.as_ref().map_or(self.w as usize * self.h as usize * 4, Vec::len) }

    fn ready(&self) -> Option<Arc<Pixels>> { self.pixels.try_lock().ok()?.clone() }

    /// Decodes if needed. Concurrent callers wait for one decode instead of repeating it.
    pub fn pixels(&self) -> Option<Arc<Pixels>> {
        let mut slot = self.pixels.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            let d = decode(self.encoded.as_ref()?, usize::MAX).ok()?;
            *slot = d.frames.into_iter().next().map(|f| f.0);
        }
        slot.clone()
    }
    fn trim(&self) {
        if self.encoded.is_some() { *self.pixels.lock().unwrap_or_else(|e| e.into_inner()) = None; }
    }
}

/// Pixels ready to copy to the screen, starting at (sx, sy).
#[derive(Clone, Debug)]
pub struct Scaled { pub px: Arc<Pixels>, pub sx: usize, pub sy: usize }
/// Filled once by a worker. `None` inside means the image could not be decoded.
pub type Slot = Arc<OnceLock<Option<Scaled>>>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area { pub x: u32, pub y: u32, pub w: u32, pub h: u32 }

fn bytes(v: &[u32]) -> &[u8] {
    // SAFETY: every byte of a u32 is a valid u8, and u8 has no alignment needs.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), v.len() * 4) }
}
pub fn bytes_mut(v: &mut [u32]) -> &mut [u8] {
    // SAFETY: as above, and any byte pattern is a valid u32.
    unsafe { std::slice::from_raw_parts_mut(v.as_mut_ptr().cast(), v.len() * 4) }
}

pub fn scale(src: &Source, a: Area, dw: u32, dh: u32) -> Option<Scaled> {
    let px = src.pixels()?;
    if (a.w, a.h) == (dw, dh) { return Some(Scaled { px, sx: a.x as usize, sy: a.y as usize }); }
    let from = fir::images::ImageRef::new(px.w as u32, px.h as u32, bytes(&px.data), fir::PixelType::U8x4).ok()?;
    let mut out = vec![0u32; dw as usize * dh as usize];
    let mut to = fir::images::Image::from_slice_u8(dw, dh, bytes_mut(&mut out), fir::PixelType::U8x4).ok()?;
    // Sharper filters overshoot, which would break premultiplied colors; opaque pixels are safe.
    let filter = if px.opaque && dw < a.w { fir::FilterType::Lanczos3 } else { fir::FilterType::Bilinear };
    let options = fir::ResizeOptions::new().resize_alg(fir::ResizeAlg::Convolution(filter)).use_alpha(false)
        .crop(a.x as f64, a.y as f64, a.w as f64, a.h as f64);
    fir::Resizer::new().resize(&from, &mut to, &options).ok()?;
    drop(px);
    src.trim();
    Some(Scaled { px: Pixels::new(dw as usize, dh as usize, out), sx: 0, sy: 0 })
}

struct Job { src: Arc<Source>, area: Area, dw: u32, dh: u32, slot: Slot, done: Arc<dyn Fn() + Send + Sync> }

/// Fills `slot`, right away when that is free, otherwise on a worker that calls `done`.
pub fn request(src: &Arc<Source>, area: Area, dw: u32, dh: u32, slot: &Slot, done: &Arc<dyn Fn() + Send + Sync>) {
    if (area.w, area.h) == (dw, dh) && let Some(px) = src.ready() {
        let _ = slot.set(Some(Scaled { px, sx: area.x as usize, sy: area.y as usize }));
        return;
    }
    // Threads start with the first image, so plain text use never pays for them.
    static POOL: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4) {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name("image worker".into()).spawn(move || loop {
                let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                let Ok(j) = job else { return };
                // Nobody else holds the slot: the image was deleted while this waited.
                if Arc::strong_count(&j.slot) == 1 { continue; }
                let _ = j.slot.set(scale(&j.src, j.area, j.dw, j.dh));
                (j.done)();
            });
        }
        tx
    });
    let _ = pool.send(Job { src: src.clone(), area, dw, dh, slot: slot.clone(), done: done.clone() });
}

#[cfg(test)]
pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_compression(png::Compression::Fast);
    if let Ok(mut w) = e.write_header() { let _ = w.write_image_data(rgba); }
    out
}

pub fn to_rgba(p: &Pixels) -> Vec<u8> {
    p.data.iter().flat_map(|&c| {
        let a = c >> 24;
        let un = |v: u32| if a == 0 { 0 } else { (((v & 255) * 255 + a / 2) / a).min(255) as u8 };
        [un(c >> 16), un(c >> 8), un(c), a as u8]
    }).collect()
}

pub fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut out = vec![];
    flate2::read::ZlibDecoder::new(data).take(limit as u64 + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() > limit { return Err("decompressed data too large".into()); }
    Ok(out)
}

pub fn unlz4(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let (size, rest) = lz4_flex::block::uncompressed_size(data).map_err(|e| e.to_string())?;
    // LZ4 cannot expand more than about 255 times, so a larger claim is a lie.
    if size > limit || size / 256 > rest.len() { return Err("decompressed data too large".into()); }
    lz4_flex::block::decompress(rest, size).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trip_with_alpha() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 9, 9, 9, 255];
        let d = decode(&encode_png(2, 2, &rgba), usize::MAX).unwrap();
        assert_eq!((d.w, d.h), (2, 2));
        assert_eq!(d.frames[0].0.data, [0xffff0000, 0x80008000, 0, 0xff090909]);
        assert!(!d.frames[0].0.opaque);
        let mut px = vec![0u32; 4];
        bytes_mut(&mut px).copy_from_slice(&rgba);
        rgba_in_place(&mut px);
        assert_eq!(px, d.frames[0].0.data);
    }

    #[test]
    fn every_orientation_is_a_permutation() {
        let src: Vec<u32> = (0..6).collect(); // 3 wide, 2 high
        assert_eq!(reorient(src.clone(), 3, 2, 6), [3, 0, 4, 1, 5, 2]); // quarter turn clockwise
        assert_eq!(reorient(src.clone(), 3, 2, 8), [2, 5, 1, 4, 0, 3]);
        assert_eq!(reorient(src.clone(), 3, 2, 3), [5, 4, 3, 2, 1, 0]);
        for t in 1..=8 { let mut v = reorient(src.clone(), 3, 2, t); v.sort(); assert_eq!(v, src); }
        assert_eq!(orientation(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0"), 6);
        assert_eq!(orientation(b"II*\0\xff\xff\xff\xff"), 1);
    }

    #[test]
    fn scaling_keeps_flat_colors_and_valid_alpha() {
        let src = Source::raw(Pixels::new(64, 64, vec![0xff336699; 4096]));
        let s = scale(&src, Area { x: 0, y: 0, w: 64, h: 64 }, 17, 9).unwrap();
        assert!(s.px.data.iter().all(|p| *p == 0xff336699));
        let data = (0..4096).map(|i| if i % 3 == 0 { 0xffffffff } else { 0x10101010 }).collect();
        let s = scale(&Source::raw(Pixels::new(64, 64, data)), Area { x: 3, y: 5, w: 50, h: 40 }, 80, 13).unwrap();
        assert!(s.px.data.iter().all(|p| (0..3).all(|k| (p >> (8 * k)) & 255 <= p >> 24)));
    }

    #[test]
    fn garbage_is_an_error() {
        for b in [&b""[..], b"\x89PNG\r\n\x1a\n", b"GIF89a", b"RIFF\0\0\0\0WEBP", &[0xff, 0xd8, 0xff, 0xe0], b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01"] {
            assert!(decode(b, usize::MAX).is_err());
        }
        // Set IMAGES to a folder of images to damage them in random ways.
        for f in std::env::var("IMAGES").ok().into_iter().flat_map(|d| std::fs::read_dir(d).unwrap().flatten()) {
            let (good, mut x) = (std::fs::read(f.path()).unwrap(), 88172645463325252u64);
            let Ok(info) = probe(&good) else { continue };
            if info.w > 1000 { continue; }
            assert!(decode(&good, usize::MAX).is_ok());
            for _ in 0..400 {
                let mut bad = good.clone();
                for _ in 0..4 { x ^= x << 13; x ^= x >> 7; x ^= x << 17; let i = x as usize % if x & 64 == 0 { 100 } else { bad.len() }; bad[i] = (x >> 32) as u8; }
                if x & 128 == 0 { bad.truncate(x as usize % good.len()); }
                if let Ok(d) = decode(&bad, 1 << 28) { assert!(d.frames.iter().all(|f| f.0.w * f.0.h == f.0.data.len())); }
            }
        }
        assert!(unlz4(&[255, 255, 255, 127, 0], 1 << 40).is_err());
    }
}
