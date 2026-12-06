//! Pure file operation logic: names, validation, conflict planning.
//! No GTK, no I/O; `exec` runs the plans.

pub mod archive;
pub mod batch;
pub mod exec;
pub mod files;
pub mod props;
pub mod trash;
pub mod undo;

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};

use thiserror::Error;

/// Two-part extensions treated as one when splitting a name.
const DOUBLE_EXTENSIONS: &[&str] = &[".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz"];

/// Splits a file name into (stem, extension). Folders, dot files without
/// another dot (".bashrc") and names without a dot have no extension.
/// Known double extensions (".tar.gz") stay together.
pub fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    let lower = name.to_ascii_lowercase();
    for ext in DOUBLE_EXTENSIONS {
        if lower.len() > ext.len() && lower.ends_with(ext) {
            let at = name.len() - ext.len();
            return (&name[..at], &name[at..]);
        }
    }
    match name.rfind('.') {
        Some(0) | None => (name, ""),
        Some(at) => (&name[..at], &name[at..]),
    }
}

/// Number of characters to preselect when renaming: the name without its
/// extension.
pub fn rename_selection_len(name: &str, is_dir: bool) -> usize {
    split_ext(name, is_dir).0.chars().count()
}

/// "name (N)" -> ("name", N)
fn strip_counter(stem: &str) -> (&str, u32) {
    if let Some(open) = stem.rfind(" (") {
        if let Some(num) = stem[open + 2..].strip_suffix(')') {
            if let Ok(n) = num.parse::<u32>() {
                if n >= 2 {
                    return (&stem[..open], n);
                }
            }
        }
    }
    (stem, 1)
}

/// A name based on `name` that `exists` does not know: "a.txt" ->
/// "a (2).txt", "a (2).txt" -> "a (3).txt", folders "New Folder (2)".
pub fn unique_name(name: &OsStr, is_dir: bool, exists: impl Fn(&OsStr) -> bool) -> OsString {
    if !exists(name) {
        return name.to_owned();
    }
    let Some(text) = name.to_str() else {
        // Not UTF-8: append the counter at the end.
        let mut n: u64 = 2;
        loop {
            let mut candidate = name.to_owned();
            candidate.push(format!(" ({n})"));
            if !exists(&candidate) {
                return candidate;
            }
            n += 1;
        }
    };
    let (stem, ext) = split_ext(text, is_dir);
    let (base, current) = strip_counter(stem);
    let mut n = u64::from(current.max(1)) + 1;
    loop {
        let candidate = OsString::from(format!("{base} ({n}){ext}"));
        if !exists(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum NameError {
    #[error("The name cannot be empty")]
    Empty,
    #[error("The name cannot contain “/”")]
    Slash,
    #[error("“.” and “..” are reserved names")]
    Reserved,
    #[error("The name is too long")]
    TooLong,
    #[error("“{0}” already exists")]
    Exists(String),
}

/// Checks a new name for an item currently called `current` (`None` for a
/// new item). `Ok(false)` means the name is unchanged (nothing to do).
pub fn validate_name(
    new: &str,
    current: Option<&str>,
    exists: impl Fn(&str) -> bool,
) -> Result<bool, NameError> {
    if new.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if new.contains('/') || new.contains('\0') {
        return Err(NameError::Slash);
    }
    if new == "." || new == ".." {
        return Err(NameError::Reserved);
    }
    if new.len() > 255 {
        return Err(NameError::TooLong);
    }
    if current == Some(new) {
        return Ok(false);
    }
    if exists(new) {
        return Err(NameError::Exists(new.to_owned()));
    }
    Ok(true)
}

/// What to do when a pasted item's name is taken in the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Move the existing item to the trash, then put the new one in place.
    Replace,
    Skip,
    /// Give the new item a free name: "a (2).txt".
    KeepBoth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub name: OsString,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    /// Index into the sources.
    pub index: usize,
    pub dest_name: OsString,
    /// The destination name exists and must be moved to the trash first.
    pub replace: bool,
}

/// Indexes of sources whose names already exist in the destination.
pub fn conflicts(sources: &[Source], existing: &HashSet<OsString>) -> Vec<usize> {
    sources
        .iter()
        .enumerate()
        .filter(|(_, s)| existing.contains(&s.name))
        .map(|(i, _)| i)
        .collect()
}

/// Destination names for every source. Conflicting sources follow
/// `resolutions` (missing means Skip: never overwrite by default).
/// Two sources with the same name (from different folders) never replace
/// each other: the later one gets a free name.
pub fn plan(
    sources: &[Source],
    existing: &HashSet<OsString>,
    resolutions: &HashMap<usize, Resolution>,
) -> Vec<Planned> {
    let mut taken: HashSet<OsString> = existing.clone();
    let mut planned_names: HashSet<OsString> = HashSet::new();
    let mut out = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let name = &source.name;
        let clashes_with_planned = planned_names.contains(name);
        let resolution = if clashes_with_planned {
            Resolution::KeepBoth
        } else if existing.contains(name) {
            resolutions.get(&index).copied().unwrap_or(Resolution::Skip)
        } else {
            Resolution::Replace // unused: no clash
        };
        let (dest_name, replace) = if !taken.contains(name) {
            (name.clone(), false)
        } else {
            match resolution {
                Resolution::Skip => continue,
                Resolution::Replace => (name.clone(), true),
                Resolution::KeepBoth => (
                    unique_name(name, source.is_dir, |n| taken.contains(n)),
                    false,
                ),
            }
        };
        taken.insert(dest_name.clone());
        planned_names.insert(dest_name.clone());
        out.push(Planned {
            index,
            dest_name,
            replace,
        });
    }
    out
}

/// Status bar text for a selection: count, kinds and total file size.
pub fn selection_summary(
    files: usize,
    folders: usize,
    file_bytes: u64,
    format_size: impl Fn(u64) -> String,
) -> String {
    match (files, folders) {
        (0, 0) => String::new(),
        (0, 1) => "1 folder selected".to_owned(),
        (0, d) => format!("{d} folders selected"),
        (1, 0) => format!("1 file selected ({})", format_size(file_bytes)),
        (f, 0) => format!("{f} files selected ({})", format_size(file_bytes)),
        (f, d) => format!(
            "{} folder{}, {} file{} selected ({})",
            d,
            if d == 1 { "" } else { "s" },
            f,
            if f == 1 { "" } else { "s" },
            format_size(file_bytes)
        ),
    }
}

/// Decodes `%XX` escapes (as used in `.trashinfo` paths). Malformed
/// escapes are kept as they are.
pub fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()));
            if let Some(b) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Decodes the octal escapes (`\040` for a space) of a `/proc/self/mounts`
/// field.
pub fn decode_mount_field(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let oct = std::str::from_utf8(&bytes[i + 1..i + 4])
                .ok()
                .filter(|o| o.bytes().all(|c| (b'0'..=b'7').contains(&c)));
            if let Some(b) = oct.and_then(|o| u8::from_str_radix(o, 8).ok()) {
                out.push(b);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// A `.trashinfo` file's `Path` (decoded bytes; absolute, or relative to
/// the trash's top directory) and `DeletionDate` (may be empty).
pub fn parse_trashinfo(text: &str) -> Option<(Vec<u8>, String)> {
    let mut in_section = false;
    let (mut path, mut date) = (None, String::new());
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[Trash Info]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(v) = line.strip_prefix("Path=") {
            path = Some(percent_decode(v));
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            date = v.to_owned();
        }
    }
    path.filter(|p| !p.is_empty()).map(|p| (p, date))
}

/// Select Items Matching: `*` (any run), `?` (one character), anything
/// else literal, case-insensitive; several patterns separated by `;`
/// match if any does. A pattern without `*` or `?` matches as "contains"
/// (typing `jpg` finds `photo.JPG`).
pub fn pattern_matches(patterns: &str, name: &str) -> bool {
    let name: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    patterns
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| {
            let mut pat: Vec<char> = p.chars().flat_map(char::to_lowercase).collect();
            if !pat.iter().any(|c| *c == '*' || *c == '?') {
                pat.insert(0, '*');
                pat.push('*');
            }
            glob(&pat, &name)
        })
}

/// Iterative wildcard match with one backtrack point (linear-ish, no
/// recursion blow-up on many `*`).
fn glob(pat: &[char], s: &[char]) -> bool {
    let (mut p, mut i) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while i < s.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == s[i]) {
            p += 1;
            i += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star = Some((p, i));
            p += 1;
        } else if let Some((sp, si)) = star {
            p = sp + 1;
            i = si + 1;
            star = Some((sp, si + 1));
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    #[test]
    fn select_patterns() {
        use super::pattern_matches as m;
        assert!(m("*.jpg", "Photo.JPG"));
        assert!(!m("*.jpg", "photo.jpeg"));
        assert!(m("img_??.png", "IMG_01.png"));
        assert!(!m("img_??.png", "IMG_001.png"));
        assert!(m("*.png; *.jpg", "a.jpg"));
        assert!(m("report", "Final Report 2.pdf"));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(!m("", "anything"));
        assert!(m("*", ""));
        assert!(m("é*", "École"));
    }

    use super::*;

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    fn set(names: &[&str]) -> HashSet<OsString> {
        names.iter().map(|s| os(s)).collect()
    }

    #[test]
    fn split_extensions() {
        assert_eq!(split_ext("a.txt", false), ("a", ".txt"));
        assert_eq!(split_ext("archive.tar.gz", false), ("archive", ".tar.gz"));
        assert_eq!(split_ext("A.TAR.XZ", false), ("A", ".TAR.XZ"));
        assert_eq!(split_ext(".bashrc", false), (".bashrc", ""));
        assert_eq!(split_ext(".config.bak", false), (".config", ".bak"));
        assert_eq!(split_ext("Makefile", false), ("Makefile", ""));
        assert_eq!(split_ext("my.folder", true), ("my.folder", ""));
        assert_eq!(split_ext(".tar.gz", false), (".tar", ".gz"));
    }

    #[test]
    fn rename_preselect() {
        assert_eq!(rename_selection_len("photo.jpeg", false), 5);
        assert_eq!(rename_selection_len("été.txt", false), 3);
        assert_eq!(rename_selection_len("src.d", true), 5);
        assert_eq!(rename_selection_len(".hidden", false), 7);
    }

    #[test]
    fn unique_names() {
        let existing = set(&["a.txt", "a (2).txt", "New Folder", "x.tar.gz"]);
        let exists = |n: &OsStr| existing.contains(n);
        assert_eq!(unique_name(&os("b.txt"), false, exists), os("b.txt"));
        assert_eq!(unique_name(&os("a.txt"), false, exists), os("a (3).txt"));
        assert_eq!(
            unique_name(&os("a (2).txt"), false, exists),
            os("a (3).txt")
        );
        assert_eq!(
            unique_name(&os("New Folder"), true, exists),
            os("New Folder (2)")
        );
        assert_eq!(
            unique_name(&os("x.tar.gz"), false, exists),
            os("x (2).tar.gz")
        );
    }

    #[test]
    fn unique_name_keeps_odd_parentheses() {
        let existing = set(&["f (1)", "g (abc)"]);
        let exists = |n: &OsStr| existing.contains(n);
        // "(1)" is not a counter we produce; keep it in the base.
        assert_eq!(unique_name(&os("f (1)"), true, exists), os("f (1) (2)"));
        assert_eq!(unique_name(&os("g (abc)"), true, exists), os("g (abc) (2)"));
    }

    #[test]
    fn validation() {
        let exists = |n: &str| n == "taken";
        assert_eq!(validate_name("", Some("a"), exists), Err(NameError::Empty));
        assert_eq!(validate_name("   ", None, exists), Err(NameError::Empty));
        assert_eq!(
            validate_name("a/b", Some("a"), exists),
            Err(NameError::Slash)
        );
        assert_eq!(validate_name("..", None, exists), Err(NameError::Reserved));
        assert_eq!(
            validate_name(&"x".repeat(256), None, exists),
            Err(NameError::TooLong)
        );
        assert_eq!(
            validate_name("taken", Some("a"), exists),
            Err(NameError::Exists("taken".into()))
        );
        assert_eq!(validate_name("a", Some("a"), exists), Ok(false));
        assert_eq!(validate_name("new", Some("a"), exists), Ok(true));
        // Changing only the case is a real rename.
        assert_eq!(validate_name("A", Some("a"), |_| false), Ok(true));
    }

    fn src(name: &str) -> Source {
        Source {
            name: os(name),
            is_dir: false,
        }
    }

    #[test]
    fn conflicts_are_found() {
        let sources = [src("a"), src("b"), src("c")];
        assert_eq!(conflicts(&sources, &set(&["b", "c", "z"])), vec![1, 2]);
    }

    #[test]
    fn plan_without_conflicts() {
        let sources = [src("a"), src("b")];
        let p = plan(&sources, &set(&["z"]), &HashMap::new());
        assert_eq!(p.len(), 2);
        assert!(p.iter().all(|x| !x.replace));
        assert_eq!(p[1].dest_name, os("b"));
    }

    #[test]
    fn plan_never_overwrites_by_default() {
        // No decision recorded for a conflict -> skipped, not replaced.
        let sources = [src("a"), src("b")];
        let p = plan(&sources, &set(&["a"]), &HashMap::new());
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].dest_name, os("b"));
    }

    #[test]
    fn plan_with_resolutions() {
        let sources = [src("a.txt"), src("b.txt"), src("c.txt")];
        let existing = set(&["a.txt", "b.txt", "c.txt", "c (2).txt"]);
        let resolutions = HashMap::from([
            (0, Resolution::Replace),
            (1, Resolution::Skip),
            (2, Resolution::KeepBoth),
        ]);
        let p = plan(&sources, &existing, &resolutions);
        assert_eq!(
            p,
            vec![
                Planned {
                    index: 0,
                    dest_name: os("a.txt"),
                    replace: true
                },
                Planned {
                    index: 2,
                    dest_name: os("c (3).txt"),
                    replace: false
                },
            ]
        );
    }

    #[test]
    fn plan_same_name_from_two_folders() {
        // e.g. pasting /x/a.txt and /y/a.txt together.
        let sources = [src("a.txt"), src("a.txt")];
        let p = plan(&sources, &HashSet::new(), &HashMap::new());
        assert_eq!(p[0].dest_name, os("a.txt"));
        assert_eq!(p[1].dest_name, os("a (2).txt"));
        assert!(!p[1].replace);
    }

    #[test]
    fn progress_fraction() {
        use exec::Progress;
        let mut p = Progress {
            total_entries: 100,
            ..Progress::default()
        };
        assert_eq!(p.fraction(), 0.0);
        p.done_entries = 50;
        assert!((p.fraction() - 0.5).abs() < 1e-9);
        // Bytes dominate when files are large.
        let p = Progress {
            total_bytes: 1 << 30,
            done_bytes: 1 << 29,
            total_entries: 2,
            done_entries: 1,
            ..Progress::default()
        };
        assert!((p.fraction() - 0.5).abs() < 0.01);
        let p = Progress {
            total_items: 4,
            done_items: 1,
            ..Progress::default()
        };
        assert_eq!(p.fraction(), 0.25);
    }

    #[test]
    fn selection_texts() {
        let fmt = |b: u64| format!("{b} B");
        assert_eq!(selection_summary(0, 0, 0, fmt), "");
        assert_eq!(selection_summary(1, 0, 5, fmt), "1 file selected (5 B)");
        assert_eq!(selection_summary(3, 0, 5, fmt), "3 files selected (5 B)");
        assert_eq!(selection_summary(0, 2, 0, fmt), "2 folders selected");
        assert_eq!(
            selection_summary(2, 1, 9, fmt),
            "1 folder, 2 files selected (9 B)"
        );
    }

    #[test]
    fn trashinfo() {
        let text = "[Trash Info]\nPath=/home/u/a%20b%25.txt\nDeletionDate=2026-12-04T02:27:32\n";
        assert_eq!(
            parse_trashinfo(text),
            Some((b"/home/u/a b%.txt".to_vec(), "2026-12-04T02:27:32".into()))
        );
        assert_eq!(
            parse_trashinfo("[Trash Info]\nPath=rel/x\n"),
            Some((b"rel/x".to_vec(), String::new()))
        );
        assert_eq!(parse_trashinfo("[Other]\nPath=/x\n"), None);
        assert_eq!(parse_trashinfo("[Trash Info]\nPath=\n"), None);
        assert_eq!(percent_decode("%C3%A9%zz%4"), "é%zz%4".as_bytes());
        assert_eq!(decode_mount_field("/mnt/my\\040disk"), b"/mnt/my disk");
        assert_eq!(decode_mount_field("/a\\9"), b"/a\\9");
    }
}
