//! Finds fonts by reading the font files themselves, where fontconfig's `fc-match` is not installed, as on macOS.
use crate::font::{BOLD, Found, ITALIC};
use memmap2::Mmap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use swash::{FontDataRef, FontRef, StringId, Style};

/// What "monospace" and "emoji" stand for, the best first.
const MONO: &[&str] = &["Menlo", "DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono", "Monaco", "Courier New"];
const EMOJI: &[&str] = &["Apple Color Emoji", "Noto Color Emoji"];

/// A font in a file. Names are lowercase.
struct Entry { found: Found, family: String, shown: String, mono: bool }

fn files() -> &'static [PathBuf] {
    static FILES: OnceLock<Vec<PathBuf>> = OnceLock::new();
    FILES.get_or_init(|| {
        let home = |d: &str| std::env::var_os("HOME").map(|h| Path::new(&h).join(d));
        let dirs: Vec<PathBuf> = if cfg!(target_os = "macos") {
            home("Library/Fonts").into_iter().chain(["/Library/Fonts", "/System/Library/Fonts"].map(PathBuf::from)).collect()
        } else {
            [home(".local/share/fonts"), home(".fonts")].into_iter().flatten().chain(["/usr/local/share/fonts", "/usr/share/fonts"].map(PathBuf::from)).collect()
        };
        let mut out = vec![];
        for d in dirs { walk(&d, 0, &mut out); }
        out
    })
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let mut list: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    list.sort();
    for p in list {
        if p.is_dir() { if depth < 8 { walk(&p, depth + 1, out); } }
        else if p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["ttf", "otf", "ttc", "otc"].contains(&e.to_ascii_lowercase().as_str())) { out.push(p); }
    }
}

/// The fonts in a file for which `keep` is true.
fn read(path: &Path, keep: impl Fn(&FontRef) -> bool) -> Vec<Entry> {
    let Ok(file) = std::fs::File::open(path) else { return vec![] };
    // SAFETY: font files are replaced, not modified in place.
    let Ok(data) = (unsafe { Mmap::map(&file) }) else { return vec![] };
    let Some(all) = FontDataRef::new(&data) else { return vec![] };
    (0..all.len()).filter_map(|i| all.get(i).map(|f| (i, f))).filter(|(_, f)| keep(f)).filter_map(|(i, f)| {
        let name = |id| f.localized_strings().find_by_id(id, Some("en")).or_else(|| f.localized_strings().find_by_id(id, None)).map(|s| s.to_string());
        let shown = name(StringId::TypographicFamily).or_else(|| name(StringId::Family))?;
        // Names with a dot are for the system's own use.
        if shown.starts_with('.') || shown.starts_with("LastResort") { return None; }
        let a = f.attributes();
        let bold = a.weight().0 >= 600;
        Some(Entry {
            family: shown.to_lowercase(), shown, mono: f.metrics(&[]).is_monospace,
            found: Found { file: path.into(), index: i as u32, weight: if bold { 200.0 } else { a.weight().0 as f32 / 5.0 }, slant: if a.style() == Style::Normal { 0.0 } else { 100.0 }, vars: vec![] },
        })
    }).collect()
}

/// Smaller is closer to the style.
fn distance(e: &Entry, style: u8) -> u32 {
    let weight = if style & BOLD != 0 { 200.0 } else { 80.0 };
    (e.found.weight - weight).abs() as u32 + if (style & ITALIC != 0) != (e.found.slant > 0.0) { 1000 } else { 0 }
}

fn family(name: &str, style: u8) -> Option<Found> {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let (want, short) = (name.trim().to_lowercase(), plain(name));
    // Files are usually named like the font, so most of them need not be opened.
    let (near, far): (Vec<&PathBuf>, Vec<&PathBuf>) = files().iter().partition(|p| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| plain(s).starts_with(&short)));
    let pick = |files: Vec<&PathBuf>| files.into_iter().flat_map(|p| read(p, |_| true)).filter(|e| e.family == want).min_by_key(|e| distance(e, style));
    let e = pick(near).or_else(|| pick(far))?;
    let mut found = e.found;
    if style & BOLD != 0 && found.weight < 150.0 && let Some(data) = std::fs::File::open(&found.file).ok().and_then(|f| unsafe { Mmap::map(&f) }.ok())
        && FontRef::from_index(&data, found.index as usize).is_some_and(|f| f.attributes().has_weight_variation()) {
        found.vars = vec![("wght".into(), 700.0)];
        found.weight = 200.0;
    }
    Some(found)
}

/// Understands the patterns wisp makes: `Family:bold:italic`, `emoji` and `Family:charset=1f600`.
pub fn find(pattern: &str) -> Option<Found> {
    let mut parts = pattern.split(':');
    let (names, mut style, mut wanted) = (parts.next()?, 0, None);
    for p in parts {
        match p { "bold" => style |= BOLD, "italic" => style |= ITALIC, _ => if let Some(c) = p.strip_prefix("charset=") { wanted = Some(u32::from_str_radix(c, 16).ok()?); } }
    }
    if let Some(c) = wanted {
        return files().iter().flat_map(|p| read(p, |f| f.charmap().map(c) != 0)).min_by_key(|e| distance(e, style) + !e.mono as u32).map(|e| e.found);
    }
    let generic = |names: &[&str]| names.iter().find_map(|n| family(n, style));
    names.split(',').find_map(|n| match n.trim() { "monospace" => generic(MONO), "emoji" => generic(EMOJI), n => family(n, style) })
        // Like fc-match, settle for another font rather than none.
        .or_else(|| if names == "emoji" { None } else { generic(MONO) })
        .or_else(|| files().iter().flat_map(|p| read(p, |_| true)).filter(|e| e.mono && names != "emoji").min_by_key(|e| distance(e, style)).map(|e| e.found))
}

/// Names of all fonts whose letters have the same width.
pub fn monospace() -> Vec<String> { files().iter().flat_map(|p| read(p, |_| true)).filter(|e| e.mono).map(|e| e.shown).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_what_is_installed() {
        // A machine without fonts has nothing to find.
        let Some(name) = monospace().into_iter().next() else { return };
        let plain = find(&name).unwrap();
        assert!(plain.file.exists());
        assert!(find("monospace").is_some() && find("There Is No Such Font").is_some());
        let bold = find(&format!("{name}:bold")).unwrap();
        assert!(bold.weight >= plain.weight);
        let a = find(&format!("{name}:charset=41")).unwrap();
        let data = std::fs::read(a.file).unwrap();
        assert_ne!(FontRef::from_index(&data, a.index as usize).unwrap().charmap().map('A'), 0);
        assert!(find("monospace:charset=zz").is_none());
    }
}
