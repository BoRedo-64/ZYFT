//! Disk stats, off the main thread: what a folder holds (total size, file
//! and folder counts, bytes by kind, its biggest items) and which drives
//! are mounted. The UI is in `window/stats.rs`.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gtk::gio;

use crate::theme::Kind;

/// How often a running scan reports what it has so far.
const REPORT_EVERY: Duration = Duration::from_millis(200);

/// One direct child of the scanned folder and everything under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub name: OsString,
    pub bytes: u64,
    pub is_dir: bool,
}

/// What a scan has found (so far, while `done` is false).
#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    /// Bytes per kind, indexed like `Kind::ALL`.
    pub by_kind: [u64; Kind::ALL.len()],
    /// The biggest direct children, biggest first.
    pub top: Vec<Child>,
    /// Folders that could not be read (permissions).
    pub unreadable: u64,
    pub done: bool,
    pub elapsed: Duration,
}

/// How many of the biggest children a scan reports.
pub const TOP: usize = 8;

/// Adds up everything under `root`, staying on its filesystem and not
/// following links (hard links are counted once). Calls `report` every
/// so often and once at the end (`done`), unless `cancel` was set.
pub fn scan(root: &Path, cancel: &AtomicBool, mut report: impl FnMut(&Scan)) {
    let started = Instant::now();
    let mut out = Scan::default();
    let Ok(root_meta) = fs::metadata(root) else {
        out.unreadable = 1;
        out.done = true;
        report(&out);
        return;
    };
    let dev = root_meta.dev();
    let mut kinds = KindCache::default();
    let mut seen_links: HashSet<(u64, u64)> = HashSet::new();
    let mut children: Vec<Child> = Vec::new();
    // (folder, index of the direct child it is under; None for root)
    let mut stack: Vec<(PathBuf, Option<usize>)> = vec![(root.to_path_buf(), None)];
    let mut last_report = Instant::now();
    let mut counter = 0u32;

    while let Some((dir, under)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            out.unreadable += 1;
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let name = entry.file_name();
            let idx = under.unwrap_or_else(|| {
                children.push(Child {
                    name: name.clone(),
                    bytes: 0,
                    is_dir: meta.is_dir(),
                });
                children.len() - 1
            });
            if meta.is_dir() {
                out.dirs += 1;
                if meta.dev() == dev {
                    stack.push((entry.path(), Some(idx)));
                }
            } else {
                out.files += 1;
                if meta.nlink() > 1 && !seen_links.insert((meta.dev(), meta.ino())) {
                    continue;
                }
                let size = meta.len();
                out.bytes += size;
                children[idx].bytes += size;
                let kind = if meta.file_type().is_symlink() {
                    Kind::Other
                } else {
                    kinds.of(&name)
                };
                if let Some(i) = Kind::ALL.iter().position(|k| *k == kind) {
                    out.by_kind[i] += size;
                }
            }
            counter = counter.wrapping_add(1);
            if counter.is_multiple_of(512) {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if last_report.elapsed() >= REPORT_EVERY {
                    last_report = Instant::now();
                    out.top = biggest(&children);
                    out.elapsed = started.elapsed();
                    report(&out);
                }
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    out.top = biggest(&children);
    out.elapsed = started.elapsed();
    out.done = true;
    report(&out);
}

fn biggest(children: &[Child]) -> Vec<Child> {
    let mut idx: Vec<usize> = (0..children.len()).collect();
    let n = TOP.min(idx.len());
    if n == 0 {
        return Vec::new();
    }
    idx.select_nth_unstable_by(n - 1, |a, b| children[*b].bytes.cmp(&children[*a].bytes));
    idx.truncate(n);
    idx.sort_by(|a, b| {
        children[*b]
            .bytes
            .cmp(&children[*a].bytes)
            .then_with(|| children[*a].name.cmp(&children[*b].name))
    });
    idx.into_iter().map(|i| children[i].clone()).collect()
}

/// The kind of a file from its name, guessed once per extension.
#[derive(Default)]
struct KindCache {
    by_ext: HashMap<String, Kind>,
}

impl KindCache {
    fn of(&mut self, name: &std::ffi::OsStr) -> Kind {
        let name = name.to_string_lossy();
        let guess = |name: &str| {
            let (ct, _) = gio::content_type_guess(Some(name), None);
            Kind::of(&ct, false)
        };
        match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
                let ext = ext.to_ascii_lowercase();
                if let Some(k) = self.by_ext.get(&ext) {
                    return *k;
                }
                let k = guess(&name);
                self.by_ext.insert(ext, k);
                k
            }
            _ => guess(&name),
        }
    }
}

/// A mounted filesystem, from `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub source: String,
}

/// Every mount in mountinfo `text`, in order.
pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let mount_point = left.split(' ').nth(4)?;
            let mut right = right.split(' ');
            let fs_type = right.next()?;
            let source = right.next()?;
            Some(Mount {
                mount_point: PathBuf::from(unescape(mount_point)),
                fs_type: fs_type.to_owned(),
                source: unescape(source),
            })
        })
        .collect()
}

/// The current mounts (empty if they cannot be read).
pub fn mounts() -> Vec<Mount> {
    fs::read_to_string("/proc/self/mountinfo")
        .map(|t| parse_mountinfo(&t))
        .unwrap_or_default()
}

/// Mounts of real drives (block devices), one per device (the shortest
/// mount point), system first.
pub fn drives(all: &[Mount]) -> Vec<Mount> {
    let mut out: Vec<Mount> = Vec::new();
    for m in all {
        let real = m.source.starts_with("/dev/")
            && !m.source.starts_with("/dev/loop")
            && !matches!(m.fs_type.as_str(), "squashfs" | "iso9660" | "overlay")
            && !m.mount_point.starts_with("/snap")
            && !m.mount_point.starts_with("/var/lib/docker");
        if !real {
            continue;
        }
        match out.iter_mut().find(|o| o.source == m.source) {
            Some(o) if m.mount_point.as_os_str().len() < o.mount_point.as_os_str().len() => {
                *o = m.clone();
            }
            Some(_) => {}
            None => out.push(m.clone()),
        }
    }
    out.sort_by_key(|m| (m.mount_point != Path::new("/"), m.mount_point.clone()));
    out
}

/// The mount `path` is on: the one with the longest matching mount point.
pub fn mount_of<'a>(path: &Path, all: &'a [Mount]) -> Option<&'a Mount> {
    all.iter()
        .filter(|m| path.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.as_os_str().len())
}

/// A short name for a drive: its label, or what its mount point is for.
pub fn drive_name(m: &Mount, labels: &HashMap<PathBuf, String>) -> String {
    let dev = fs::canonicalize(&m.source).unwrap_or_else(|_| PathBuf::from(&m.source));
    if let Some(label) = labels.get(&dev) {
        return label.clone();
    }
    match m.mount_point.to_str() {
        Some("/") => "System".to_owned(),
        Some("/home") => "Home".to_owned(),
        Some("/boot") | Some("/efi") | Some("/boot/efi") => "Boot".to_owned(),
        _ => m
            .mount_point
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| m.mount_point.display().to_string()),
    }
}

/// Filesystem labels by device (`/dev/disk/by-label`).
pub fn labels() -> HashMap<PathBuf, String> {
    let Ok(entries) = fs::read_dir("/dev/disk/by-label") else {
        return HashMap::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let dev = fs::canonicalize(e.path()).ok()?;
            Some((dev, unescape_hex(&e.file_name().to_string_lossy())))
        })
        .collect()
}

/// Undoes mountinfo's octal escapes (`\040` for a space).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Undoes udev's `\x20` escapes in label names.
fn unescape_hex(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'x') && i + 3 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 2..i + 4], 16) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `1234567` as `1,234,567`.
pub fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "\
22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw
23 22 259:2 /@home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p2 rw
24 22 259:1 / /boot rw,relatime shared:3 - vfat /dev/nvme0n1p1 rw
25 22 0:22 / /proc rw - proc proc rw
26 22 7:0 / /snap/core rw - squashfs /dev/loop0 ro
27 22 8:1 / /run/media/me/My\\040Disk rw - exfat /dev/sda1 rw
";

    #[test]
    fn parses_mounts_and_picks_drives() {
        let all = parse_mountinfo(INFO);
        assert_eq!(all.len(), 6);
        assert_eq!(all[5].mount_point, PathBuf::from("/run/media/me/My Disk"));
        let d = drives(&all);
        let points: Vec<_> = d.iter().map(|m| m.mount_point.clone()).collect();
        assert_eq!(
            points,
            vec![
                PathBuf::from("/"),
                PathBuf::from("/boot"),
                PathBuf::from("/run/media/me/My Disk")
            ]
        );
        let m = mount_of(Path::new("/home/me/x"), &all).unwrap();
        assert_eq!(m.mount_point, PathBuf::from("/home"));
        assert_eq!(drive_name(&d[0], &HashMap::new()), "System");
        assert_eq!(drive_name(&d[2], &HashMap::new()), "My Disk");
    }

    #[test]
    fn groups_digits() {
        assert_eq!(group(0), "0");
        assert_eq!(group(999), "999");
        assert_eq!(group(1000), "1,000");
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(unescape_hex("My\\x20Disk"), "My Disk");
    }

    #[test]
    fn scans_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("big/inner")).unwrap();
        fs::write(root.join("big/inner/a.png"), vec![0u8; 3000]).unwrap();
        fs::write(root.join("big/b.txt"), vec![0u8; 1000]).unwrap();
        fs::write(root.join("small.mp3"), vec![0u8; 500]).unwrap();
        fs::hard_link(root.join("small.mp3"), root.join("link.mp3")).unwrap();
        let mut last = None;
        scan(root, &AtomicBool::new(false), |s| last = Some(s.clone()));
        let s = last.unwrap();
        assert!(s.done);
        assert_eq!(s.bytes, 4500);
        assert_eq!(s.files, 4);
        assert_eq!(s.dirs, 2);
        assert_eq!(s.top[0].name, "big");
        assert_eq!(s.top[0].bytes, 4000);
        assert!(s.top[0].is_dir);
        let image = Kind::ALL.iter().position(|k| *k == Kind::Image).unwrap();
        assert_eq!(s.by_kind[image], 3000);
        assert_eq!(s.by_kind.iter().sum::<u64>(), 4500);
    }

    #[test]
    fn cancelled_scan_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut called = false;
        scan(dir.path(), &AtomicBool::new(true), |_| called = true);
        assert!(!called);
    }
}
