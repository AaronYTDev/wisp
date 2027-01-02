//! Notices commands that would ruin the system, so that they are asked about before they run.
//! It reads what is on the screen, so it works in every shell and over ssh, but it is a seat belt and no lock:
//! scripts, aliases and variables hide what they do.

/// What a command line would do, if that is terrible. `line` may start with a prompt.
pub fn danger(line: &str, words: &[String]) -> Option<String> {
    if let Some(w) = words.iter().find(|w| !w.trim().is_empty() && line.contains(w.as_str())) { return Some(format!("This has \"{w}\" in it")); }
    if bomb(line) { return Some("This fork bomb freezes the computer".into()); }
    split(line).iter().find_map(|c| command(c)).map(String::from)
}

/// Splits a line into commands of words, much like a shell. Redirections become words of their own.
fn split(line: &str) -> Vec<Vec<String>> {
    let (mut all, mut words, mut word, mut quote, mut some) = (vec![], vec![], String::new(), None, false);
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => { quote = Some(c); some = true; }
            (None, '\\') => word.extend(it.next()),
            (None, c) if c.is_whitespace() || ";|&()`>".contains(c) => {
                if some || !word.is_empty() { words.push(std::mem::take(&mut word)); some = false; }
                if c == '>' { if it.next_if(|n| *n == '>').is_some() { words.push(">>".into()); } else { it.next_if(|n| *n == '|'); words.push(">".into()); } }
                else if !c.is_whitespace() { all.push(std::mem::take(&mut words)); }
            }
            (None, c) => word.push(c),
        }
    }
    if some || !word.is_empty() { words.push(word); }
    all.push(words);
    all
}

/// Whether a path is a disk, and not a file, a terminal or /dev/null.
fn disk(p: &str) -> bool {
    p.strip_prefix("/dev/").is_some_and(|d| ["sd", "hd", "vd", "xvd", "nvme", "mmcblk", "disk", "rdisk", "mapper/", "dm-", "md"].iter().any(|k| d.starts_with(k)))
}

/// Whether a path is the whole system, a folder it needs, or everything a user has.
fn vital(p: &str) -> bool {
    let mut p = p.to_string();
    while p.contains("//") { p = p.replace("//", "/"); }
    let p = p.trim_end_matches('*').trim_end_matches("/.").trim_end_matches('/');
    // Only slashes, dots and stars were there.
    if p.is_empty() { return true; }
    ["~", "$HOME", "${HOME}", "/home", "/root", "/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/var", "/dev", "/proc", "/sys", "/opt", "/nix",
        "/System", "/Library", "/Users", "/Applications", "/private"].contains(&p)
}

fn command(w: &[String]) -> Option<&'static str> {
    // The prompt is in front, and maybe sudo with options, so look for the name anywhere.
    let is = |n: &str| w.iter().position(|x| x.rsplit('/').next() == Some(n)).map(|i| &w[i + 1..]);
    let short = |x: &str, c: &[char]| x.starts_with('-') && !x.starts_with("--") && x.contains(c);
    for (i, x) in w.iter().enumerate() {
        let to = w.get(i + 1).map_or("", |t| t);
        if x == ">" || x == ">>" {
            if disk(to) { return Some("This overwrites a whole disk"); }
            if to == "/proc/sysrq-trigger" { return Some("This can crash the kernel at once"); }
            if x == ">" && ["/etc/passwd", "/etc/shadow", "/etc/fstab", "/etc/sudoers"].contains(&to) { return Some("This empties a file the system needs to start or log in"); }
        }
        // sh -c "..."
        if x == "-c" && to.contains(' ') && let Some(why) = split(to).iter().find_map(|c| command(c)) { return Some(why); }
    }
    if let Some(a) = is("rm") {
        if a.iter().any(|x| x == "--no-preserve-root") { return Some("This deletes the whole system"); }
        if a.iter().any(|x| x == "--recursive" || short(x, &['r', 'R'])) && let Some(p) = a.iter().find(|x| vital(x)) {
            return Some(if p.starts_with(['~', '$']) { "This deletes everything in your home folder" } else { "This deletes the system or a folder it needs" });
        }
    }
    if let Some(a) = is("find") && a.iter().any(|x| x == "-delete" || x == "rm") && a.iter().take_while(|x| !x.starts_with('-')).any(|x| vital(x)) { return Some("This deletes files all over the system"); }
    if let Some(a) = is("dd") && a.iter().any(|x| x.strip_prefix("of=").is_some_and(disk)) { return Some("This overwrites a whole disk"); }
    if let Some(a) = is("tee") {
        if a.iter().any(|x| disk(x)) { return Some("This overwrites a whole disk"); }
        if a.iter().any(|x| x == "/proc/sysrq-trigger") { return Some("This can crash the kernel at once"); }
    }
    for n in ["shred", "wipefs", "blkdiscard", "cp"] { if let Some(a) = is(n) && a.last().is_some_and(|x| disk(x)) { return Some("This erases a whole disk"); } }
    if w.iter().enumerate().any(|(i, x)| { let n = x.rsplit('/').next().unwrap_or(""); (n == "mkfs" || n.starts_with("mkfs.")) && w[i + 1..].iter().any(|x| disk(x)) }) { return Some("This formats a disk"); }
    for n in ["chmod", "chown"] {
        if let Some(a) = is(n) && a.iter().any(|x| x == "--recursive" || short(x, &['R'])) && a.iter().any(|x| vital(x) && !x.starts_with(['~', '$'])) { return Some("This breaks the permissions of the system"); }
    }
    if let Some(a) = is("mv") && a.len() > 1 && a[..a.len() - 1].iter().any(|x| vital(x)) { return Some("This moves away the system or your home folder"); }
    if let Some(a) = is("kill") && a.len() > 1 && a.last().is_some_and(|x| x == "-1") { return Some("This ends every program you have running"); }
    if let Some(a) = is("crontab") && a.iter().any(|x| x == "-r") { return Some("This deletes all your cron jobs"); }
    None
}

/// `:(){ :|:& };:` under any name.
fn bomb(line: &str) -> bool {
    let s: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    s.match_indices("(){").any(|(i, _)| {
        let rest = &s[i + 3..];
        rest.split_once('|').is_some_and(|(n, more)| !n.is_empty() && s[..i].ends_with(n) && more.strip_prefix(n).is_some_and(|m| m.starts_with('&')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrible_commands_are_noticed() {
        for c in ["sudo rm -rf /*", "me@pc:~$ rm -rf /", "# rm -fr --no-preserve-root /", "rm -r -f ~", "rm -rf ~/", "rm -rf $HOME/*", "rm -Rf //usr//", "cd x && sudo /bin/rm -rf / home/me/old",
            "rm -rf \"/\"", "sudo sh -c 'rm -rf /etc'", "echo c > /proc/sysrq-trigger", "echo c | sudo tee /proc/sysrq-trigger", "$ :(){ :|:& };:", "bomb() { bomb | bomb & }; bomb",
            "dd if=/dev/zero of=/dev/sda bs=1M", "cat x >/dev/nvme0n1", "mkfs.ext4 /dev/sdb1", "sudo chmod -R 777 /", "find / -name x -delete", "mv /* /tmp/x", "kill -9 -1", "crontab -r", "> /etc/passwd"] {
            assert!(danger(c, &[]).is_some(), "{c}");
        }
    }
    #[test]
    fn ordinary_commands_are_left_alone() {
        for c in ["", "$ ", "~ > ls", "rm -rf ./target", "rm -rf /tmp/x /usr/local/foo", "rm -rf ~/old", "~ $ rm -rf node_modules", "/ $ rm -rf build", "rm /etc", "git commit -m \"never rm -rf / again\"", "dd if=/dev/sda of=disk.img",
            "echo x > /dev/null", "chmod -R u+w ~/x", "chown -R me ~", "mv a /opt", "cp a /usr", "find . -delete", "find / -name x", "kill -9 123", "kill -1 55", "f() { ls | wc; }", "ls /dev/sda", "crontab -l"] {
            assert_eq!(danger(c, &[]), None, "{c}");
        }
    }
    #[test]
    fn own_words_count() { assert!(danger("git push --force", &["push --force".into()]).is_some()); assert_eq!(danger("git push", &["push --force".into(), "".into()]), None); }
}
