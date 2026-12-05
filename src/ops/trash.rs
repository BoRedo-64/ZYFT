//! Restoring and emptying the trash, working directly on the trash folders
//! (freedesktop.org Trash spec): `$XDG_DATA_HOME/Trash` and, on other
//! mounted filesystems, `$topdir/.Trash/$uid` and `$topdir/.Trash-$uid`.
//!
//! Going through `trash:///` (gvfsd-trash) is avoided on purpose: after an
//! item is moved out of `trash:///`, gvfsd-trash stops listing any later
//! item trashed under the same name, so it would look lost.
//!
//! Blocking; run in a worker thread (`gio::spawn_blocking`).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::gio::prelude::*;

use super::exec::{delete_tree, err_text, Control};
use super::{decode_mount_field, parse_trashinfo};

/// One trash folder (with `files/` and `info/`) and the top directory its
/// relative paths start from.
#[derive(Debug, Clone)]
pub struct TrashDir {
    pub dir: PathBuf,
    pub topdir: PathBuf,
}

/// Filesystems never scanned for a trash folder: virtual ones, and network
/// ones that could hang.
const SKIP_FS: &[&str] = &[
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "devtmpfs",
    "devpts",
    "mqueue",
    "debugfs",
    "tracefs",
    "securityfs",
    "pstore",
    "bpf",
    "configfs",
    "fusectl",
    "hugetlbfs",
    "autofs",
    "binfmt_misc",
    "efivarfs",
    "ramfs",
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "fuse.sshfs",
    "fuse.gvfsd-fuse",
    "fuse.portal",
    "nsfs",
    "overlay",
    "squashfs",
];

pub fn uid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// All trash folders of the current user that exist.
fn trash_dirs() -> Vec<TrashDir> {
    let home_trash = gtk::glib::user_data_dir().join("Trash");
    let mut dirs = vec![TrashDir {
        dir: home_trash.clone(),
        topdir: PathBuf::from("/"),
    }];
    let Some(uid) = uid() else { return dirs };
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    for line in mounts.lines() {
        let mut fields = line.split(' ');
        let (Some(_), Some(mount), Some(fs)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if SKIP_FS.contains(&fs) {
            continue;
        }
        let topdir = PathBuf::from(OsString::from_vec(decode_mount_field(mount)));
        for dir in [
            topdir.join(".Trash").join(uid.to_string()),
            topdir.join(format!(".Trash-{uid}")),
        ] {
            if dir != home_trash && is_real_dir(&dir) && !dirs.iter().any(|d| d.dir == dir) {
                dirs.push(TrashDir {
                    dir,
                    topdir: topdir.clone(),
                });
            }
        }
    }
    dirs
}

/// One trashed item.
#[derive(Debug)]
struct Entry {
    trash: TrashDir,
    name: OsString,
    orig: PathBuf,
    date: String,
}

impl Entry {
    fn file(&self) -> PathBuf {
        self.trash.dir.join("files").join(&self.name)
    }
    fn info(&self) -> PathBuf {
        let mut info = self.name.clone();
        info.push(".trashinfo");
        self.trash.dir.join("info").join(info)
    }
}

/// Every item with a readable `.trashinfo` in `trash`.
fn entries(trash: &TrashDir, errors: &mut Vec<String>) -> Vec<Entry> {
    let info_dir = trash.dir.join("info");
    let read = match std::fs::read_dir(&info_dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            errors.push(format!("Reading “{}”: {e}", info_dir.display()));
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for dirent in read.flatten() {
        let file_name = dirent.file_name();
        let Some(name) = file_name.as_bytes().strip_suffix(b".trashinfo") else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(dirent.path()) else {
            continue;
        };
        let Some((path, date)) = parse_trashinfo(&text) else {
            continue;
        };
        let path = PathBuf::from(OsString::from_vec(path));
        let orig = if path.is_absolute() {
            path
        } else {
            trash.topdir.join(path)
        };
        out.push(Entry {
            trash: trash.clone(),
            name: OsStr::from_bytes(name).to_owned(),
            orig,
            date,
        });
    }
    out
}

#[derive(Debug, Default)]
pub struct RestoreReport {
    pub restored: Vec<PathBuf>,
    pub errors: Vec<String>,
}

/// Restores trashed items to their original paths: for each path, the most
/// recently trashed item with that original path. Never overwrites.
pub fn restore(paths: &[PathBuf]) -> RestoreReport {
    restore_from(&trash_dirs(), paths)
}

/// `restore` with the given trash folders (tests use temporary ones).
pub fn restore_from(dirs: &[TrashDir], paths: &[PathBuf]) -> RestoreReport {
    let wanted: Vec<Trashed> = paths
        .iter()
        .map(|p| Trashed {
            orig: p.clone(),
            date: None,
        })
        .collect();
    restore_items_from(dirs, &wanted)
}

/// A trashed item as the Trash view shows it (`trash::orig-path` and
/// `trash::deletion-date`). Without a date, the latest with that path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    pub orig: PathBuf,
    pub date: Option<String>,
}

/// Restores exactly these trashed items (Restore in the Trash view).
pub fn restore_items(items: &[Trashed]) -> RestoreReport {
    restore_items_from(&trash_dirs(), items)
}

/// The trash entry for each wanted item (latest match), by original path.
fn find_entries(
    dirs: &[TrashDir],
    items: &[Trashed],
    errors: &mut Vec<String>,
) -> HashMap<PathBuf, Entry> {
    let mut latest: HashMap<PathBuf, Entry> = HashMap::new();
    for trash in dirs {
        for entry in entries(trash, errors) {
            let Some(item) = items
                .iter()
                .find(|i| i.orig == entry.orig && i.date.as_ref().is_none_or(|d| *d == entry.date))
            else {
                continue;
            };
            if entry.file().symlink_metadata().is_err() {
                continue; // info without the item
            }
            match latest.get(&item.orig) {
                Some(old) if old.date > entry.date => {}
                _ => {
                    latest.insert(item.orig.clone(), entry);
                }
            }
        }
    }
    latest
}

pub fn restore_items_from(dirs: &[TrashDir], items: &[Trashed]) -> RestoreReport {
    let mut report = RestoreReport::default();
    let latest = find_entries(dirs, items, &mut report.errors);
    let paths: Vec<PathBuf> = items.iter().map(|i| i.orig.clone()).collect();
    for path in &paths {
        let Some(entry) = latest.get(path) else {
            report
                .errors
                .push(format!("“{}” is no longer in the trash", path.display()));
            continue;
        };
        let dest = gio::File::for_path(path);
        // Same filesystem as the trash folder: a plain rename, never a copy,
        // and never over an existing item.
        match gio::File::for_path(entry.file()).move_(
            &dest,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            gio::Cancellable::NONE,
            None,
        ) {
            Ok(()) => {
                report.restored.push(path.clone());
                let info = gio::File::for_path(entry.info());
                if let Err(e) = info.delete(gio::Cancellable::NONE) {
                    tracing::warn!(info = %entry.info().display(), "cannot remove trash info: {e}");
                }
            }
            Err(e) if e.matches(gio::IOErrorEnum::Exists) => report.errors.push(format!(
                "Restoring “{}”: an item with that name already exists",
                path.display()
            )),
            Err(e) if e.matches(gio::IOErrorEnum::NotFound) => report.errors.push(format!(
                "Restoring “{}”: its folder no longer exists",
                path.display()
            )),
            Err(e) => report.errors.push(err_text("Restoring", &dest, &e)),
        }
    }
    report
}

/// Items in `files/` of every trash folder.
fn trashed_items(dirs: &[TrashDir], errors: &mut Vec<String>) -> Vec<(TrashDir, OsString)> {
    let mut items = Vec::new();
    for trash in dirs {
        let files = trash.dir.join("files");
        match std::fs::read_dir(&files) {
            Ok(read) => items.extend(read.flatten().map(|d| (trash.clone(), d.file_name()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => errors.push(format!("Reading “{}”: {e}", files.display())),
        }
    }
    items
}

/// Number of items in the trash.
pub fn count() -> usize {
    trashed_items(&trash_dirs(), &mut Vec::new()).len()
}

#[derive(Debug, Default)]
pub struct EmptyReport {
    pub deleted: usize,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

/// Permanently deletes these trashed items (Delete Permanently in the
/// Trash view). Only call after the user confirmed.
pub fn delete_items(items: &[Trashed], ctl: &Control) -> EmptyReport {
    delete_items_from(&trash_dirs(), items, ctl)
}

pub fn delete_items_from(dirs: &[TrashDir], items: &[Trashed], ctl: &Control) -> EmptyReport {
    let mut report = EmptyReport::default();
    let found = find_entries(dirs, items, &mut report.errors);
    ctl.update(|p| p.total_items = items.len());
    for item in items {
        if ctl.cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let Some(entry) = found.get(&item.orig) else {
            report.errors.push(format!(
                "“{}” is no longer in the trash",
                item.orig.display()
            ));
            continue;
        };
        ctl.update(|p| p.current = entry.name.to_string_lossy().into_owned());
        match delete_tree(&gio::File::for_path(entry.file())) {
            Ok(()) => {
                report.deleted += 1;
                let info = gio::File::for_path(entry.info());
                if let Err(e) = info.delete(gio::Cancellable::NONE) {
                    if !e.matches(gio::IOErrorEnum::NotFound) {
                        report.errors.push(err_text("Removing", &info, &e));
                    }
                }
            }
            Err(e) => report.errors.push(e),
        }
        ctl.update(|p| p.done_items += 1);
    }
    report
}

/// Permanently deletes everything in the trash. Symlinks are removed, never
/// followed. Only call after the user confirmed.
pub fn empty(ctl: &Control) -> EmptyReport {
    empty_dirs(&trash_dirs(), ctl)
}

/// `empty` with the given trash folders (tests use temporary ones).
pub fn empty_dirs(dirs: &[TrashDir], ctl: &Control) -> EmptyReport {
    let mut report = EmptyReport::default();
    let items = trashed_items(dirs, &mut report.errors);
    ctl.update(|p| p.total_items = items.len());
    for (trash, name) in &items {
        if ctl.cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        ctl.update(|p| p.current = name.to_string_lossy().into_owned());
        let file = gio::File::for_path(trash.dir.join("files").join(name));
        match delete_tree(&file) {
            Ok(()) => {
                report.deleted += 1;
                let mut info = name.clone();
                info.push(".trashinfo");
                let info = gio::File::for_path(trash.dir.join("info").join(info));
                if let Err(e) = info.delete(gio::Cancellable::NONE) {
                    if !e.matches(gio::IOErrorEnum::NotFound) {
                        report.errors.push(err_text("Removing", &info, &e));
                    }
                }
            }
            Err(e) => report.errors.push(e),
        }
        ctl.update(|p| p.done_items += 1);
    }
    if !report.cancelled {
        // The folder size cache of each emptied trash is now stale.
        for trash in dirs {
            let sizes = gio::File::for_path(trash.dir.join("directorysizes"));
            let _ = sizes.delete(gio::Cancellable::NONE);
        }
    }
    report
}
