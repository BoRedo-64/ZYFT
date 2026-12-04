//! Pure logic for the Properties dialog: recursive size counting and the
//! Nautilus-style permission levels (no GTK).

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Totals of a recursive size count.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TreeSize {
    /// Items counted: everything inside folder roots, plus non-folder roots.
    pub items: u64,
    /// Sum of file sizes (symlinks count as themselves, never followed).
    pub bytes: u64,
    /// Folders that could not be read.
    pub unreadable: u64,
    pub cancelled: bool,
}

/// Counts `roots` recursively without following symlinks or entering other
/// filesystems (like `du -x`). Calls `progress` about every 150 ms.
pub fn tree_size(
    roots: &[PathBuf],
    cancel: &AtomicBool,
    mut progress: impl FnMut(&TreeSize),
) -> TreeSize {
    let mut total = TreeSize::default();
    let mut last = Instant::now();
    let mut stack: Vec<(PathBuf, u64)> = Vec::new();
    for root in roots {
        let Ok(meta) = std::fs::symlink_metadata(root) else {
            total.unreadable += 1;
            continue;
        };
        if meta.is_dir() {
            stack.push((root.clone(), meta.dev()));
        } else {
            total.items += 1;
            total.bytes += meta.len();
        }
    }
    while let Some((dir, dev)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            total.unreadable += 1;
            continue;
        };
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                total.cancelled = true;
                return total;
            }
            let Ok(entry) = entry else {
                continue;
            };
            // `symlink_metadata`: a link is counted as the link.
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            total.items += 1;
            if meta.is_dir() {
                if meta.dev() == dev {
                    stack.push((entry.path(), dev));
                }
            } else {
                total.bytes += meta.len();
            }
            if last.elapsed() > Duration::from_millis(150) {
                progress(&total);
                last = Instant::now();
            }
        }
    }
    total
}

/// Who a permission level applies to: the bit shift in a Unix mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Owner = 6,
    Group = 3,
    Others = 0,
}

/// Access levels offered for folders (index = level).
pub const DIR_LEVELS: [&str; 4] = [
    "None",
    "List files only",
    "Access files",
    "Create and delete files",
];
/// Access levels offered for files (index = level).
pub const FILE_LEVELS: [&str; 3] = ["None", "Read-only", "Read and write"];

const DIR_BITS: [u32; 4] = [0, 4, 5, 7];
const FILE_BITS: [u32; 3] = [0, 4, 6];

/// The level for `who` in `mode`, or None if the bits match no level
/// (shown as "Custom"). For files the execute bit is ignored here.
pub fn access_level(mode: u32, who: Who, is_dir: bool) -> Option<usize> {
    let bits = (mode >> who as u32) & 7;
    if is_dir {
        DIR_BITS.iter().position(|&b| b == bits)
    } else {
        FILE_BITS.iter().position(|&b| b == bits & 6)
    }
}

/// `mode` with `who`'s bits set to `level`. For files the execute bit is
/// kept as it was.
pub fn with_access_level(mode: u32, who: Who, is_dir: bool, level: usize) -> u32 {
    let shift = who as u32;
    let bits = if is_dir {
        DIR_BITS.get(level).copied().unwrap_or(0)
    } else {
        FILE_BITS.get(level).copied().unwrap_or(0) | ((mode >> shift) & 1)
    };
    (mode & !(7 << shift)) | (bits << shift)
}

/// A file is "executable" when its owner may run it.
pub fn is_executable(mode: u32) -> bool {
    mode & 0o100 != 0
}

/// Sets or clears execute for everyone who may read the file (like
/// Nautilus' "Allow executing file as program").
pub fn with_executable(mode: u32, on: bool) -> u32 {
    if on {
        let mut m = mode | 0o100;
        if mode & 0o040 != 0 {
            m |= 0o010;
        }
        if mode & 0o004 != 0 {
            m |= 0o001;
        }
        m
    } else {
        mode & !0o111
    }
}

/// `rwxr-xr-x` style text for the permission bits of `mode`.
pub fn mode_string(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_round_trip() {
        let m = 0o40755;
        assert_eq!(access_level(m, Who::Owner, true), Some(3));
        assert_eq!(access_level(m, Who::Group, true), Some(2));
        assert_eq!(access_level(0o40700, Who::Others, true), Some(0));
        assert_eq!(access_level(0o40720, Who::Group, true), None); // -w-: custom
        assert_eq!(with_access_level(m, Who::Others, true, 1), 0o40754);
        assert_eq!(with_access_level(m, Who::Group, true, 0), 0o40705);
        // files: execute bit kept
        let f = 0o100755;
        assert_eq!(access_level(f, Who::Owner, false), Some(2));
        assert_eq!(access_level(f, Who::Group, false), Some(1));
        assert_eq!(with_access_level(f, Who::Group, false, 2), 0o100775);
        assert_eq!(with_access_level(0o100644, Who::Others, false, 0), 0o100640);
        // setuid etc. untouched
        assert_eq!(with_access_level(0o104755, Who::Owner, false, 1), 0o104555);
    }

    #[test]
    fn executable_bits() {
        assert_eq!(with_executable(0o100644, true), 0o100755);
        assert_eq!(with_executable(0o100640, true), 0o100750);
        assert_eq!(with_executable(0o100755, false), 0o100644);
        assert!(is_executable(0o100700));
        assert_eq!(mode_string(0o100754), "rwxr-xr--");
    }
}
