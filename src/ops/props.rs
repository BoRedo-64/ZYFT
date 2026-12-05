//! Pure logic for the Properties dialog: recursive size counting and the
//! Nautilus-style permission levels (no GTK).

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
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
    long_mode_string(mode).split_off(1)
}

/// `ls -l` style permissions: type letter then rwx triples, with
/// setuid/setgid/sticky shown as s/S and t/T.
pub fn long_mode_string(mode: u32) -> String {
    let kind = match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        0o020000 => 'c',
        0o060000 => 'b',
        0o010000 => 'p',
        0o140000 => 's',
        _ => '-',
    };
    let mut out = String::with_capacity(10);
    out.push(kind);
    let special = [(0o4000, 's', 'S'), (0o2000, 's', 'S'), (0o1000, 't', 'T')];
    for (i, shift) in [6u32, 3, 0].into_iter().enumerate() {
        let bits = (mode >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        let (flag, on, off) = special[i];
        out.push(match (mode & flag != 0, bits & 1 != 0) {
            (true, true) => on,
            (true, false) => off,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    out
}

/// Access levels for "Change Permissions for Enclosed Files": per kind,
/// [owner, group, others] as indexes into FILE_LEVELS / DIR_LEVELS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeLevels {
    pub files: [usize; 3],
    pub dirs: [usize; 3],
}

const WHO: [Who; 3] = [Who::Owner, Who::Group, Who::Others];

impl TreeLevels {
    /// Levels matching a folder's own mode: folders get the folder's
    /// levels, files the nearest file level (list/access -> read-only).
    pub fn from_dir_mode(mode: u32) -> Self {
        let dirs = WHO.map(|w| access_level(mode, w, true).unwrap_or(2));
        let files = dirs.map(|d| match d {
            0 => 0,
            3 => 2,
            _ => 1,
        });
        Self { files, dirs }
    }

    /// `mode` with these levels for its kind (file execute bits kept).
    pub fn apply(&self, mode: u32, is_dir: bool) -> u32 {
        let levels = if is_dir { self.dirs } else { self.files };
        WHO.iter().zip(levels).fold(mode, |m, (&who, level)| {
            with_access_level(m, who, is_dir, level)
        })
    }
}

/// Result of changing permissions in a tree.
#[derive(Debug, Default)]
pub struct TreeChmod {
    pub changed: u64,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

/// Sets `levels` on everything inside `root` (not `root` itself). Never
/// follows symlinks (they are skipped) and stays on `root`'s filesystem.
/// Blocking; run in a worker thread.
pub fn apply_tree_levels(root: &Path, levels: &TreeLevels, cancel: &AtomicBool) -> TreeChmod {
    use std::os::unix::fs::PermissionsExt;
    let mut out = TreeChmod::default();
    let Ok(root_meta) = std::fs::symlink_metadata(root) else {
        out.errors.push(format!("Cannot read “{}”", root.display()));
        return out;
    };
    let dev = root_meta.dev();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) => {
                out.errors.push(format!("“{}”: {e}", dir.display()));
                continue;
            }
        };
        for entry in read.flatten() {
            if cancel.load(Ordering::Relaxed) {
                out.cancelled = true;
                return out;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || meta.dev() != dev {
                continue;
            }
            let is_dir = meta.is_dir();
            let old = meta.mode();
            let new = levels.apply(old, is_dir);
            if new != old {
                match std::fs::set_permissions(&path, std::fs::Permissions::from_mode(new & 0o7777))
                {
                    Ok(()) => out.changed += 1,
                    Err(e) if out.errors.len() < 50 => {
                        out.errors.push(format!("“{}”: {e}", path.display()));
                    }
                    Err(_) => {}
                }
            }
            if is_dir {
                stack.push(path);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_strings() {
        use super::long_mode_string as mode_string;
        assert_eq!(mode_string(0o100644), "-rw-r--r--");
        assert_eq!(mode_string(0o040755), "drwxr-xr-x");
        assert_eq!(mode_string(0o120777), "lrwxrwxrwx");
        assert_eq!(mode_string(0o104755), "-rwsr-xr-x");
        assert_eq!(mode_string(0o041777), "drwxrwxrwt");
        assert_eq!(mode_string(0o102640), "-rw-r-S---");
    }

    #[test]
    fn tree_levels() {
        let l = TreeLevels::from_dir_mode(0o40750);
        assert_eq!(l.dirs, [3, 2, 0]);
        assert_eq!(l.files, [2, 1, 0]);
        assert_eq!(l.apply(0o100666, false), 0o100640);
        assert_eq!(l.apply(0o100777, false), 0o100751); // execute kept
        assert_eq!(l.apply(0o40777, true), 0o40750);
    }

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
