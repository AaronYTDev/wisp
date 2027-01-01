//! Raw access to the terminal this program itself runs in, for `wisp img` and `wisp config`.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

pub struct Tty { pub file: File, saved: libc::termios }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dimensions { pub cols: usize, pub rows: usize, pub width: usize, pub height: usize }

impl Tty {
    /// Opens the terminal and turns off echo and line editing until dropped.
    pub fn open() -> io::Result<Tty> {
        let file = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
        // SAFETY: termios is plain data, filled in by tcgetattr before use.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(file.as_raw_fd(), &mut saved) } != 0 { return Err(io::Error::last_os_error()); }
        let tty = Tty { file, saved };
        tty.raw();
        Ok(tty)
    }

    pub fn raw(&self) {
        let mut t = self.saved;
        // SAFETY: both calls only read and write the struct passed to them.
        unsafe { libc::cfmakeraw(&mut t); libc::tcsetattr(self.file.as_raw_fd(), libc::TCSAFLUSH, &t); }
    }

    pub fn restore(&self) {
        // SAFETY: `saved` came from tcgetattr on this terminal.
        unsafe { libc::tcsetattr(self.file.as_raw_fd(), libc::TCSADRAIN, &self.saved); }
    }

    pub fn size(&self) -> Dimensions {
        // SAFETY: winsize is plain data, filled in by the ioctl.
        let mut w: libc::winsize = unsafe { std::mem::zeroed() };
        unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCGWINSZ, &mut w); }
        let or = |v: u16, d: usize| if v == 0 { d } else { v as usize };
        Dimensions { cols: or(w.ws_col, 80), rows: or(w.ws_row, 24), width: w.ws_xpixel as usize, height: w.ws_ypixel as usize }
    }

    pub fn write(&self, data: &[u8]) -> io::Result<()> { (&self.file).write_all(data) }

    /// Appends available input to `buf`, waiting up to `limit`. Returns false on timeout.
    pub fn read(&self, buf: &mut Vec<u8>, limit: Duration) -> io::Result<bool> {
        let mut p = libc::pollfd { fd: self.file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd is passed.
        let n = unsafe { libc::poll(&mut p, 1, limit.as_millis().min(i32::MAX as u128) as i32) };
        if n <= 0 { return Ok(false); }
        let mut chunk = [0; 4096];
        match (&self.file).read(&mut chunk) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => { buf.extend_from_slice(&chunk[..n]); Ok(true) }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Sends queries and collects replies until `done`, which should look for the last one.
    pub fn ask(&self, query: &[u8], done: impl Fn(&[u8]) -> bool) -> io::Result<Vec<u8>> {
        self.write(query)?;
        let (mut buf, end) = (vec![], Instant::now() + Duration::from_secs(3));
        while !done(&buf) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() { break; }
            self.read(&mut buf, left)?;
        }
        Ok(buf)
    }
}

impl Drop for Tty { fn drop(&mut self) { self.restore(); } }
