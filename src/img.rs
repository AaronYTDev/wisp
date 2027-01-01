//! `wisp img`: shows images in the terminal, also in others that know Kitty's protocol.
use crate::decode::{self, Kind};
use crate::tty::Tty;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const HELP: &str = "wisp img - show images in the terminal

Usage: wisp img [options] FILE...      (- reads from standard input)

  -c, --columns N    width in cells
  -r, --rows N       height in cells
  -f, --fit MODE     with both of the above: contain (default), cover or stretch
      --clear        remove all images from the screen
  -h, --help         print this help

Shows PNG, JPEG, GIF and WebP, animated ones too. Images wider than the
terminal are scaled down. Works over ssh.";

#[derive(Debug, Default)]
struct Options { cols: u32, rows: u32, fit: u32, clear: bool, files: Vec<String> }

fn parse(args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut o = Options { fit: 1, ..Default::default() };
    let mut args = args;
    let mut plain = false;
    while let Some(a) = args.next() {
        if plain || a == "-" || !a.starts_with('-') { o.files.push(a); continue; }
        let mut value = || args.next().ok_or_else(|| format!("{a} needs a value"));
        let number = |v: String| v.parse().ok().filter(|n| (1..=10_000).contains(n)).ok_or_else(|| format!("{a}: expected a number, got {v:?}"));
        match a.as_str() {
            "--" => plain = true,
            "-h" | "--help" => return Ok(None),
            "-c" | "--columns" => o.cols = number(value()?)?,
            "-r" | "--rows" => o.rows = number(value()?)?,
            "-f" | "--fit" => o.fit = match value()?.as_str() {
                "stretch" => 0, "contain" => 1, "cover" => 2, v => return Err(format!("unknown fit {v:?}, use contain, cover or stretch")),
            },
            "--clear" => o.clear = true,
            _ => return Err(format!("unknown option {a:?}, try wisp img --help")),
        }
    }
    if o.files.is_empty() && !o.clear { return Err("no files given, try wisp img --help".into()); }
    Ok(Some(o))
}

/// What the terminal answered to our queries.
struct Support { kitty: bool, wisp: bool, files: bool }

/// A path both we and the terminal recognize as temporary, so that it may delete the file.
fn temp_file(data: &[u8]) -> Option<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = if Path::new("/dev/shm").is_dir() { "/dev/shm" } else { "/tmp" };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let p = PathBuf::from(format!("{dir}/tty-graphics-protocol-wisp-{}-{nanos}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&p).ok()?;
    if f.write_all(data).is_err() { let _ = std::fs::remove_file(&p); return None; }
    Some(p)
}

fn probe(tty: &Tty) -> std::io::Result<Support> {
    let temp = temp_file(&[0; 3]);
    let mut q = String::from("\x1b_Ga=q,i=31,s=1,v=1,f=24;AAAA\x1b\\");
    // The smallest GIF there is; only terminals with the Wisp extensions accept format 101.
    q += "\x1b_Ga=q,i=32,f=101;R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7\x1b\\";
    if let Some(p) = &temp { q += &format!("\x1b_Ga=q,i=33,s=1,v=1,f=24,t=t;{}\x1b\\", BASE64.encode(p.as_os_str().as_encoded_bytes())); }
    // Every terminal answers this one, so there is no need to wait for a timeout.
    q += "\x1b[c";
    let da1 = |b: &[u8]| memchr::memmem::rfind(b, b"\x1b[?").is_some_and(|i| b[i..].contains(&b'c'));
    let r = tty.ask(q.as_bytes(), da1)?;
    if let Some(p) = temp { let _ = std::fs::remove_file(p); }
    let ok = |id: u32| memchr::memmem::find(&r, format!("\x1b_Gi={id};OK").as_bytes()).is_some();
    Ok(Support { kitty: ok(31), wisp: ok(32), files: ok(33) })
}

/// The command showing one image, up to the point where the shell may go on.
fn command(o: &Options, s: &Support, cell: (u32, u32), width: u32, name: &str, data: Vec<u8>) -> Result<Vec<u8>, String> {
    let info = decode::probe(&data)?;
    let mut keys = String::from("a=T,q=2");
    let (mut c, r) = (o.cols, o.rows);
    if c == 0 && r == 0 && info.w.div_ceil(cell.0) > width { c = width; }
    // Only the height was given, but the image would become too wide.
    if c == 0 && r != 0 && (r as u64 * cell.1 as u64 * info.w as u64).div_ceil(info.h as u64 * cell.0 as u64) > width as u64 { c = width; }
    let (mut c, mut r) = (c.min(width), r);
    if c != 0 && r != 0 && !s.wisp && o.fit != 0 {
        // Other terminals only know how to stretch, so pick the side that limits the size.
        if c as u64 * cell.0 as u64 * info.h as u64 > r as u64 * cell.1 as u64 * info.w as u64 { c = 0; } else { r = 0; }
    }
    if c != 0 { keys += &format!(",c={c}"); }
    if r != 0 { keys += &format!(",r={r}"); }
    if c != 0 && r != 0 && s.wisp { keys += &format!(",F={}", o.fit); }
    let path = std::fs::canonicalize(name).ok().filter(|_| name != "-");
    let mut data = data;
    if s.wisp { keys += ",f=101"; }
    else if info.kind == Kind::Png { keys += ",f=100"; }
    else {
        let d = decode::decode(&data, usize::MAX)?;
        data = decode::to_rgba(&d.frames[0].0);
        keys += &format!(",f=32,s={},v={}", d.w, d.h);
    }
    let send = |t: char, p: &Path| format!("\x1b_G{keys},t={t};{}\x1b\\", BASE64.encode(p.as_os_str().as_encoded_bytes())).into_bytes();
    if s.files {
        if let Some(p) = path.filter(|p| (s.wisp || info.kind == Kind::Png) && p.is_file() && p.to_str().is_some()) { return Ok(send('f', &p)); }
        if let Some(p) = temp_file(&data) { return Ok(send('t', &p)); }
    }
    let text = BASE64.encode(&data).into_bytes();
    let mut out = Vec::with_capacity(text.len() + text.len() / 400);
    let mut chunks = text.chunks(4096).peekable();
    let mut head = keys;
    while let Some(chunk) = chunks.next() {
        out.extend_from_slice(format!("\x1b_G{head}{}m={};", if head.is_empty() { "" } else { "," }, chunks.peek().is_some() as u8).as_bytes());
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
        head = "q=2".into();
    }
    Ok(out)
}

pub fn run(args: impl Iterator<Item = String>) -> i32 {
    let fail = |m: &str| { eprintln!("wisp img: {m}"); 1 };
    let o = match parse(args) { Ok(Some(o)) => o, Ok(None) => { println!("{HELP}"); return 0; } Err(e) => return fail(&e) };
    let show = || -> Result<Vec<String>, String> {
        let tty = Tty::open().map_err(|e| format!("needs a terminal: {e}"))?;
        let s = probe(&tty).map_err(|e| e.to_string())?;
        if !s.kitty { return Err("this terminal cannot show images (it does not know the Kitty graphics protocol)".into()); }
        let put = |b: &[u8]| tty.write(b).map_err(|e| e.to_string());
        if o.clear { put(b"\x1b_Ga=d,q=2\x1b\\")?; }
        let d = tty.size();
        let cell = if d.width > 0 && d.height > 0 { ((d.width / d.cols).max(1) as u32, (d.height / d.rows).max(1) as u32) } else { (9, 18) };
        let mut errors = vec![];
        for f in &o.files {
            let data = if f == "-" { let mut v = vec![]; std::io::stdin().read_to_end(&mut v).map(|_| v) } else { std::fs::read(f) };
            match data.map_err(|e| e.to_string()).and_then(|b| command(&o, &s, cell, d.cols as u32, f, b)) {
                Ok(b) => { put(&b)?; put(b"\r\n")?; }
                Err(e) => errors.push(format!("{f}: {e}")),
            }
        }
        Ok(errors)
    };
    match show() {
        Err(e) => fail(&e),
        Ok(errors) => errors.iter().fold(0, |_, e| fail(e)),
    }
}
