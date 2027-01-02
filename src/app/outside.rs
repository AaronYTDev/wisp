//! What reaches beyond the window: commands on events, notifications, `wisp do`, sessions and remembered sizes.
use super::*;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};

/// Longest request to `wisp do`.
const LIMIT: u64 = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct State { pub at: Option<(i32, i32)>, pub w: u32, pub h: u32, pub maximized: bool }

fn state_file() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(dir.join("wisp/window"))
}

fn parse_state(s: &str) -> Option<State> {
    let v: Vec<i64> = s.split_whitespace().map(|n| n.parse().ok()).collect::<Option<_>>()?;
    let (w, h, max, at) = match v[..] { [w, h, m] => (w, h, m, None), [w, h, m, x, y] => (w, h, m, Some((x as i32, y as i32))), _ => return None };
    ((50..20_000).contains(&w) && (50..20_000).contains(&h)).then_some(State { at, w: w as u32, h: h as u32, maximized: max == 1 })
}

pub(super) fn remembered() -> Option<State> { parse_state(&std::fs::read_to_string(state_file()?).ok()?) }

/// A folder only this user can read.
fn private_dir() -> Option<PathBuf> { std::env::var_os(if cfg!(target_os = "macos") { "TMPDIR" } else { "XDG_RUNTIME_DIR" }).map(PathBuf::from).filter(|p| p.is_dir()) }

#[cfg(not(target_os = "macos"))]
pub(super) fn process_name(pid: i32) -> Option<String> { std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|n| n.trim().to_string()) }
#[cfg(not(target_os = "macos"))]
pub(super) fn process_dir(pid: i32) -> Option<PathBuf> { std::fs::read_link(format!("/proc/{pid}/cwd")).ok() }

#[cfg(target_os = "macos")]
pub(super) fn process_name(pid: i32) -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: the system writes at most as many bytes as it is told there are.
    let n = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&name[..n as usize]).into_owned())
}
#[cfg(target_os = "macos")]
pub(super) fn process_dir(pid: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the structure is plain data, and its size is passed along.
    let (n, info) = unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = size_of_val(&info) as i32;
        (libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) == size, info)
    };
    let path: Vec<u8> = info.pvi_cdir.vip_path.as_flattened().iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    (n && !path.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&path)))
}

// ---- Light and dark desktops ------------------------------------------------------------------

fn desktop_file() -> Option<PathBuf> { Some(state_file()?.with_file_name("desktop")) }

/// Starts with what the desktop was last time, so that the first frame has the right colors.
pub(super) fn recall_desktop() {
    let was = desktop_file().and_then(|f| std::fs::read_to_string(f).ok());
    config::DESKTOP.store(match was.as_deref() { Some("light") => config::LIGHT, Some("dark") => config::DARK, _ => 0 }, Ordering::Relaxed);
}

const PORTAL: [&str; 5] = ["--session", "--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop"];

/// Finds the color scheme in an answer of the desktop portal: 1 is dark, anything else light.
fn read_scheme(line: &str) -> Option<u8> {
    let n = line.rsplit("uint32 ").next().filter(|_| line.contains("uint32 "))?;
    Some(if n.trim_start().starts_with('1') { config::DARK } else { config::LIGHT })
}

/// Reports changes until wisp ends.
fn watch_desktop(proxy: &EventLoopProxy<UserEvent>) -> Option<()> {
    let mut cmd = Command::new("gdbus");
    cmd.arg("monitor").args(PORTAL).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    // SAFETY: prctl may be called between fork and exec. This thread, which the signal is tied to, lives as long as wisp.
    unsafe { std::os::unix::process::CommandExt::pre_exec(&mut cmd, || { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM); Ok(()) }); }
    let mut child = cmd.spawn().ok()?;
    let now = Command::new("gdbus").arg("call").args(PORTAL).args(["--method", "org.freedesktop.portal.Settings.Read", "org.freedesktop.appearance", "color-scheme"]).stderr(Stdio::null()).output().ok();
    if let Some(d) = now.and_then(|o| read_scheme(&String::from_utf8_lossy(&o.stdout))) { let _ = proxy.send_event(UserEvent::Desktop(d)); }
    for line in std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take()?)).map_while(Result::ok) {
        if line.contains("SettingChanged") && line.contains("'color-scheme'") && let Some(d) = read_scheme(&line) { let _ = proxy.send_event(UserEvent::Desktop(d)); }
    }
    let _ = child.wait();
    Some(())
}

/// A pane of a session file, and how it is split off the one before.
struct Part { run: Option<Vec<String>>, dir: Option<PathBuf>, split: Option<config::Dir> }
struct Plan { title: Option<String>, layout: Option<Layout>, parts: Vec<Part> }

fn read_session(text: &str) -> Result<Vec<Plan>, String> {
    let t: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
    let word = |t: &toml::Table, k: &str| t.get(k).and_then(|v| v.as_str()).map(String::from);
    let part = |t: &toml::Table| -> Result<Part, String> {
        let run = match t.get("run") {
            None => None, Some(toml::Value::String(s)) => shell_line(s),
            Some(v) => Some(v.as_array().and_then(|a| a.iter().map(|w| w.as_str().map(String::from)).collect::<Option<Vec<_>>>()).filter(|w| !w.is_empty()).ok_or("run must be a command")?),
        };
        let split = match word(t, "split").as_deref() {
            None => None, Some("left") => Some(config::Dir::Left), Some("right") => Some(config::Dir::Right), Some("up") => Some(config::Dir::Up), Some("down") => Some(config::Dir::Down),
            Some(s) => return Err(format!("split can't be {s:?}")),
        };
        Ok(Part { run, dir: word(t, "dir").map(|d| config::home(&d)), split })
    };
    let list = |t: &toml::Table, k: &str| -> Vec<toml::Table> { t.get(k).and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_table().cloned()).collect() };
    list(&t, "tab").iter().map(|t| {
        let layout = match word(t, "layout") { None => None, Some(l) => Some(config::LAYOUTS.iter().find(|x| x.0 == l).ok_or(format!("there is no layout {l:?}"))?.1) };
        let more = list(t, "pane").iter().map(part).collect::<Result<Vec<_>, _>>()?;
        // A tab's own command is its first pane, unless it only lists panes.
        let own = t.contains_key("run") || t.contains_key("dir") || more.is_empty();
        Ok(Plan { title: word(t, "title"), layout, parts: own.then(|| part(t)).transpose()?.into_iter().chain(more).collect() })
    }).collect()
}

impl App {
    /// Starts watching the desktop if a theme depends on it. Macs report changes by themselves.
    pub(super) fn follow_desktop(&mut self) {
        if self.following || cfg!(target_os = "macos") || (self.cfg.theme_light.is_empty() && self.cfg.theme_dark.is_empty()) { return; }
        self.following = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || watch_desktop(&proxy));
    }

    /// The desktop turned light or dark.
    pub(super) fn desktop(&mut self, now: u8) {
        if config::DESKTOP.swap(now, Ordering::Relaxed) == now || (self.cfg.theme_light.is_empty() && self.cfg.theme_dark.is_empty()) { return; }
        if let Some(f) = desktop_file() {
            if let Some(d) = f.parent() { let _ = std::fs::create_dir_all(d); }
            let _ = std::fs::write(f, if now == config::LIGHT { "light" } else { "dark" });
        }
        self.reload(false);
    }

    /// Runs the user's command for an event.
    pub(super) fn hook(&self, name: &str, more: &[(&str, String)]) {
        let Some(c) = self.cfg.hooks.get(name) else { return };
        let _ = spawn(Command::new("sh").arg("-c").arg(c).env("WISP_EVENT", name).env("WISP_TAB", (self.active + 1).to_string()).envs(more.iter().map(|(k, v)| (*k, v.as_str()))));
    }

    pub(super) fn notify(&mut self, title: &str, body: &str) {
        if !self.cfg.notifications { return; }
        let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(500).collect::<String>();
        if cfg!(target_os = "macos") {
            let _ = spawn(&mut osascript("display notification (item 2 of argv) with title (item 1 of argv)", [clean(title), clean(body)]));
            return;
        }
        // Desktops read the body as markup.
        let body = clean(body).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        if spawn(Command::new("notify-send").args(["-a", "wisp", "--", &clean(title), &body])).is_err() { self.say(format!("{} {}", clean(title), body)); }
    }

    /// Opens a pager on some text.
    pub(super) fn show(&mut self, text: &str) -> Result<(), String> {
        let id = self.take_id();
        let path = private_dir().unwrap_or(std::env::temp_dir()).join(format!("wisp-{}-{id}.txt", std::process::id()));
        // The text may hold secrets, and the folder may be shared.
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut run: Vec<String> = ["sh", "-c", "exec 3<\"$0\" && rm -f -- \"$0\" && exec \"$@\" <&3 3<&-"].map(String::from).to_vec();
        run.push(path.to_string_lossy().into());
        run.extend(self.cfg.pager.iter().cloned());
        self.new_tab(Some(run), None)
    }

    /// Writes the open tabs and panes down as a session file. Programs started by hand are left out.
    pub(super) fn save_session(&mut self, file: &str) {
        let file = [file, &self.cfg.session, "session.toml"].into_iter().find(|f| !f.is_empty()).unwrap_or_default();
        let path = config::beside(file, &self.args.config);
        let mut out = String::from("# Tabs and panes saved by wisp. To open them at the start, set `session` under [window] to this file.\n");
        let text = |s: &str| toml::Value::String(s.into()).to_string();
        for t in &self.tabs {
            if t.pane().settings { continue; }
            out += "\n[[tab]]\n";
            if let Some(n) = &t.name { out += &format!("title = {}\n", text(n)); }
            if let Some(l) = config::LAYOUTS.iter().find(|l| l.1 == t.plan.layout) { out += &format!("layout = \"{}\"\n", l.0); }
            for (i, p) in t.panes.iter().enumerate() {
                out += "[[tab.pane]]\n";
                if let Some(d) = p.cwd().as_deref().and_then(|d| d.to_str()) { out += &format!("dir = {}\n", text(d)); }
                if let Some(r) = &p.run { out += &format!("run = [{}]\n", r.iter().map(|w| text(w)).collect::<Vec<_>>().join(", ")); }
                if i > 0 { out += if t.plan.tree.as_ref().is_some_and(|n| n.is_beside(p.id)) { "split = \"right\"\n" } else { "split = \"down\"\n" }; }
            }
        }
        if path.exists() { self.popup = Some(Popup::Ask { text: format!("Replace {}?", path.display()), then: crate::popup::Then::Save(path, out) }); self.dirty = true; }
        else { self.write_session(&path, &out); }
    }
    pub(super) fn write_session(&mut self, path: &std::path::Path, text: &str) {
        self.say(match std::fs::write(path, text) { Ok(()) => format!("saved to {}", path.display()), Err(e) => format!("{}: {e}", path.display()) });
    }

    pub(super) fn open_session(&mut self, file: &str) -> Result<(), String> {
        let text = std::fs::read_to_string(config::beside(file, &self.args.config)).map_err(|e| format!("{file}: {e}"))?;
        for tab in read_session(&text).map_err(|e| format!("{file}: {e}"))? {
            let end = std::mem::replace(&mut self.cfg.tabs.new_at_end, true);
            let mut ok = Ok(());
            for (i, p) in tab.parts.into_iter().enumerate() {
                ok = if i == 0 { self.new_tab(p.run, p.dir) } else { self.split(p.split, p.run, p.dir) };
                if ok.is_err() { break; }
                if i == 0 && let Some(t) = self.tabs.get_mut(self.active) { t.name = tab.title.clone(); if let Some(l) = tab.layout { t.plan.layout = l; } }
            }
            self.cfg.tabs.new_at_end = end;
            ok?;
        }
        self.relayout();
        Ok(())
    }

    /// Writes down the window's size for the next start.
    pub(super) fn remember(&self) {
        if self.cfg.start != Start::Remember { return; }
        let (Some(w), Some(f)) = (&self.window, state_file()) else { return };
        let (size, at) = (w.inner_size(), w.outer_position().ok());
        if let Some(d) = f.parent() { let _ = std::fs::create_dir_all(d); }
        // A maximized window keeps the size it had before.
        let old = if w.is_maximized() { remembered() } else { None };
        let (sw, sh) = old.map_or((size.width, size.height), |o| (o.w, o.h));
        let _ = std::fs::write(f, format!("{sw} {sh} {}{}\n", w.is_maximized() as u8, at.map_or(String::new(), |p| format!(" {} {}", p.x, p.y))));
    }

    // ---- wisp do ------------------------------------------------------------------------------

    /// Starts listening for `wisp do`. Only programs of the same user can connect.
    pub(super) fn listen(&mut self) {
        if self.socket.is_some() { return; }
        let Some(dir) = private_dir() else { return self.say("remote_control needs $XDG_RUNTIME_DIR") };
        let path = dir.join(format!("wisp-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let socket = match UnixListener::bind(&path) { Ok(s) => s, Err(e) => return self.say(format!("{}: {e}", path.display())) };
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        self.socket = Some(path);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || for c in socket.incoming().flatten() { let _ = serve(c, &proxy); });
    }

    pub(super) fn remote(&mut self, actions: &[String], el: &ActiveEventLoop) -> String {
        if !self.cfg.remote { return "error: remote_control is off".into(); }
        for a in actions {
            if self.tabs.is_empty() { break; }
            if a == "list" {
                return self.tabs.iter().enumerate().flat_map(|(i, t)| t.panes.iter().enumerate().map(move |(k, p)| (i, t, k, p))).map(|(i, t, k, p)| {
                    format!("@{}\ttab {}{}\tpane {}{}\t{}\t{}", p.id, i + 1, if i == self.active { "*" } else { "" }, k + 1, if k == t.active { "*" } else { "" }, p.program().unwrap_or_default(), Self::pane_title(p))
                }).collect::<Vec<_>>().join("\n");
            }
            if let Some(id) = a.strip_prefix('@') {
                let Some((t, k)) = id.parse().ok().and_then(|i| self.find_pane(i)) else { return format!("error: there is no pane {a}") };
                if t != self.active { self.select_tab(t); }
                self.focus_pane(k);
                continue;
            }
            match self.cfg.actions.get(a).cloned().or_else(|| config::parse_action(a)) { Some(a) => self.act(a, el), None => return format!("error: unknown action {a:?}") }
        }
        String::new()
    }
}

fn serve(mut c: UnixStream, proxy: &EventLoopProxy<UserEvent>) -> std::io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(2)))?;
    c.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut text = String::new();
    (&c).take(LIMIT).read_to_string(&mut text)?;
    let (tx, rx) = mpsc::channel();
    let _ = proxy.send_event(UserEvent::Remote(text.split('\0').filter(|s| !s.is_empty()).map(String::from).collect(), tx));
    c.write_all(rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default().as_bytes())
}

/// `wisp do`: asks the wisp this runs in to do something. Returns the exit status.
pub fn ask(actions: &[String]) -> i32 {
    let fail = |m: String| { eprintln!("wisp: {m}"); 1 };
    if actions.is_empty() { return fail("do needs an action, such as split_right or list".into()); }
    let Some(path) = std::env::var_os("WISP_SOCKET") else { return fail("not inside wisp, or remote_control is off in its config ([behavior])".into()) };
    let talk = || -> std::io::Result<String> {
        let mut c = UnixStream::connect(path)?;
        c.write_all(actions.join("\0").as_bytes())?;
        c.shutdown(std::net::Shutdown::Write)?;
        let mut out = String::new();
        c.read_to_string(&mut out)?;
        Ok(out)
    };
    match talk() {
        Ok(r) => match r.strip_prefix("error: ") { Some(e) => fail(e.into()), None => { if !r.is_empty() { println!("{r}"); } 0 } },
        Err(e) => fail(format!("cannot reach wisp: {e}")),
    }
}

/// Runs a line of AppleScript on two texts. They come from programs, so without "--" one that starts
/// with "-e" would be run as a script.
fn osascript(line: &str, texts: [String; 2]) -> Command {
    let mut c = Command::new("osascript");
    c.args(["-e", "on run argv", "-e", line, "-e", "end run", "--"]).args(texts);
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notifications_cannot_run_scripts() {
        let texts = ["-eproperty x : do shell script \"false\"".to_string(), "-e".to_string()];
        let mut c = osascript("return (item 1 of argv) & (item 2 of argv)", texts.clone());
        assert_eq!(c.get_args().nth(6), Some("--".as_ref()));
        if cfg!(target_os = "macos") { assert_eq!(String::from_utf8(c.output().unwrap().stdout).unwrap().trim_end(), texts.concat()); }
    }
    #[test]
    fn saved_sessions_can_be_read() {
        let t = read_session("[[tab]]\ntitle = \"a\"\nlayout = \"tall\"\n[[tab.pane]]\ndir = \"/x\"\n[[tab.pane]]\nrun = [\"a b\", \"c\"]\nsplit = \"right\"\n").unwrap();
        assert_eq!((t[0].parts.len(), t[0].parts[1].run.as_ref().unwrap().len()), (2, 2));
    }
    #[test]
    fn color_schemes_are_read() {
        assert_eq!(read_scheme("(<<uint32 1>>,)"), Some(config::DARK));
        assert_eq!(read_scheme("/x: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'color-scheme', <uint32 2>)"), Some(config::LIGHT));
        assert_eq!(read_scheme("(<<uint32 0>>,)"), Some(config::LIGHT));
        assert_eq!(read_scheme("Error: none"), None);
    }
    #[test]
    fn processes_are_looked_up() {
        let me = std::process::id() as i32;
        assert_eq!(process_dir(me).map(|d| d.canonicalize().unwrap()), Some(std::env::current_dir().unwrap().canonicalize().unwrap()));
        assert!(process_name(me).is_some_and(|n| n.starts_with("wisp")));
    }
    #[test]
    fn sessions_and_states_are_read() {
        let s = read_session("[[tab]]\ntitle = 'a'\nlayout = 'tall'\nrun = 'top'\n[[tab.pane]]\nsplit = 'down'\nrun = ['ls', '-l']\n[[tab]]\n[[tab]]\n[[tab.pane]]\ndir = '/tmp'\n[[tab.pane]]\n").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.iter().map(|t| t.parts.len()).collect::<Vec<_>>(), [2, 1, 2]);
        assert_eq!((s[0].layout, s[0].parts[1].split, s[0].parts[1].run.as_ref().unwrap().len()), (Some(Layout::Tall), Some(config::Dir::Down), 2));
        assert_eq!(s[2].parts[0].dir, Some("/tmp".into()));
        for bad in ["[[tab]]\nlayout = 'x'", "[[tab]]\n[[tab.pane]]\nsplit = 'x'", "[[tab]]\nrun = 3", "x"] { assert!(read_session(bad).is_err(), "{bad}"); }
        assert_eq!(parse_state("800 600 1 -5 20"), Some(State { at: Some((-5, 20)), w: 800, h: 600, maximized: true }));
        assert_eq!(parse_state("800 600 0").unwrap().at, None);
        for bad in ["", "1 2 3", "a b c", "800 600"] { assert_eq!(parse_state(bad), None); }
    }
}
