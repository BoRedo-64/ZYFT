//! Runs file operations. Everything here is blocking GIO and must run in a
//! worker thread (`gio::spawn_blocking`); the UI polls `Progress`.
//!
//! Safety rules (see CLAUDE.md):
//! - Symlinks are never followed: a link is copied as a link.
//! - New content is written under a hidden temporary name in the
//!   destination folder and renamed to its final name only when complete,
//!   so a cancel or failure never leaves a partial file under that name.
//! - Replace never overwrites: the existing item goes to the trash first.
//! - A move across filesystems copies, verifies, and only then removes the
//!   source. If anything fails, the source is kept.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gtk::gio;
use gtk::gio::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Copy,
    Move,
}

/// One top-level item to copy or move.
#[derive(Debug, Clone)]
pub struct Item {
    pub src_uri: String,
    pub dest_dir_uri: String,
    pub dest_name: OsString,
    /// Trash the existing `dest_name` before putting the new item there.
    pub replace: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Progress {
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_items: usize,
    pub done_items: usize,
    /// Every file, folder and link inside the items (copy only).
    pub total_entries: u64,
    pub done_entries: u64,
    pub current: String,
}

impl Progress {
    /// 0.0..=1.0. Each entry also counts as a few KiB of work, so many
    /// small or empty files still move the bar.
    pub fn fraction(&self) -> f64 {
        const ENTRY_COST: u64 = 16 * 1024;
        let total = self.total_bytes + self.total_entries * ENTRY_COST;
        if total > 0 {
            let done = self.done_bytes + self.done_entries * ENTRY_COST;
            (done as f64 / total as f64).clamp(0.0, 1.0)
        } else if self.total_items > 0 {
            self.done_items as f64 / self.total_items as f64
        } else {
            0.0
        }
    }
}

pub struct Control {
    pub cancel: gio::Cancellable,
    pub progress: Arc<Mutex<Progress>>,
    /// Tests: treat every move as cross-filesystem.
    pub force_copy_for_move: bool,
}

impl Control {
    pub fn new() -> Self {
        Self {
            cancel: gio::Cancellable::new(),
            progress: Arc::default(),
            force_copy_for_move: false,
        }
    }

    pub(crate) fn update(&self, f: impl FnOnce(&mut Progress)) {
        if let Ok(mut p) = self.progress.lock() {
            f(&mut p);
        }
    }
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Default)]
pub struct Report {
    /// Final names created in the destination, in order.
    pub created: Vec<OsString>,
    /// (source URI, final URI) of every item placed, for undo.
    pub done: Vec<(String, String)>,
    /// Original paths of existing items that Replace moved to the trash
    /// (undo restores them).
    pub replaced: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

const ATTRS: &str = "standard::name,standard::type,standard::size,standard::symlink-target";

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Hidden temporary name in the destination folder, at most 255 bytes.
fn temp_name(final_name: &OsString) -> OsString {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let prefix = format!(".zyft-partial-{}-{n}-", std::process::id());
    let name = final_name.to_string_lossy();
    let mut end = name.len().min(255 - prefix.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    OsString::from(format!("{prefix}{}", &name[..end]))
}

fn display(file: &gio::File) -> String {
    file.basename()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.parse_name().to_string())
}

pub(crate) fn err_text(action: &str, file: &gio::File, err: &gtk::glib::Error) -> String {
    format!("{action} “{}”: {}", display(file), err.message())
}

fn is_cancel(err: &gtk::glib::Error) -> bool {
    err.matches(gio::IOErrorEnum::Cancelled)
}

fn query(file: &gio::File, cancel: &gio::Cancellable) -> Result<gio::FileInfo, gtk::glib::Error> {
    file.query_info(
        ATTRS,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel),
    )
}

fn children(
    dir: &gio::File,
    cancel: &gio::Cancellable,
) -> Result<Vec<gio::FileInfo>, gtk::glib::Error> {
    let enumerator = dir.enumerate_children(
        ATTRS,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel),
    )?;
    let mut out = Vec::new();
    while let Some(info) = enumerator.next_file(Some(cancel))? {
        out.push(info);
    }
    Ok(out)
}

/// (bytes of regular files, number of entries) under `file`, links not
/// followed.
fn tree_size(file: &gio::File, cancel: &gio::Cancellable) -> (u64, u64) {
    if cancel.is_cancelled() {
        return (0, 0);
    }
    let Ok(info) = query(file, cancel) else {
        return (0, 1);
    };
    match info.file_type() {
        gio::FileType::Directory => {
            let mut total = (0, 1);
            for child in children(file, cancel).unwrap_or_default() {
                let (b, n) = tree_size(&file.child(child.name()), cancel);
                total.0 += b;
                total.1 += n;
            }
            total
        }
        gio::FileType::Regular => (u64::try_from(info.size()).unwrap_or(0), 1),
        _ => (0, 1),
    }
}

/// Copies `src` to `dst` (which must not exist). Never follows symlinks.
fn copy_tree(src: &gio::File, dst: &gio::File, ctl: &Control) -> Result<(), String> {
    let cancel = &ctl.cancel;
    let info = query(src, cancel).map_err(|e| err_text("Reading", src, &e))?;
    ctl.update(|p| p.done_entries += 1);
    match info.file_type() {
        gio::FileType::SymbolicLink => {
            let target = info
                .symlink_target()
                .ok_or_else(|| format!("Reading link “{}”", display(src)))?;
            dst.make_symbolic_link(&target, Some(cancel))
                .map_err(|e| err_text("Creating link", dst, &e))
        }
        gio::FileType::Directory => {
            dst.make_directory(Some(cancel))
                .map_err(|e| err_text("Creating folder", dst, &e))?;
            for child in children(src, cancel).map_err(|e| err_text("Reading", src, &e))? {
                if cancel.is_cancelled() {
                    return Err("Cancelled".to_owned());
                }
                let name = child.name();
                copy_tree(&src.child(&name), &dst.child(&name), ctl)?;
            }
            // Permissions and times, best effort.
            let _ = src.copy_attributes(
                dst,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA,
                Some(cancel),
            );
            Ok(())
        }
        _ => {
            ctl.update(|p| p.current = display(src));
            let base = ctl.progress.lock().map(|p| p.done_bytes).unwrap_or(0);
            let progress = ctl.progress.clone();
            let mut on_progress = move |current: i64, _total: i64| {
                if let Ok(mut p) = progress.lock() {
                    p.done_bytes = base + u64::try_from(current).unwrap_or(0);
                }
            };
            src.copy(
                dst,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA,
                Some(cancel),
                Some(&mut on_progress),
            )
            .map_err(|e| {
                if is_cancel(&e) {
                    "Cancelled".to_owned()
                } else {
                    err_text("Copying", src, &e)
                }
            })?;
            ctl.update(|p| p.done_bytes = base + u64::try_from(info.size()).unwrap_or(0));
            Ok(())
        }
    }
}

/// Removes a tree, never following symlinks. Used only for our own partial
/// copies and archive output, a move's source after its copy was verified,
/// and emptying the trash after the user confirmed.
pub(crate) fn delete_tree(file: &gio::File) -> Result<(), String> {
    let none = gio::Cancellable::NONE;
    let info = file
        .query_info(ATTRS, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, none)
        .map_err(|e| err_text("Reading", file, &e))?;
    if info.file_type() == gio::FileType::Directory {
        let enumerator = file
            .enumerate_children(ATTRS, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, none)
            .map_err(|e| err_text("Reading", file, &e))?;
        while let Some(child) = enumerator
            .next_file(none)
            .map_err(|e| err_text("Reading", file, &e))?
        {
            delete_tree(&file.child(child.name()))?;
        }
    }
    file.delete(none)
        .map_err(|e| err_text("Removing", file, &e))
}

/// True if `copy` matches `src`: same types, file sizes, link targets and
/// folder contents.
fn verify(src: &gio::File, copy: &gio::File, cancel: &gio::Cancellable) -> bool {
    let (Ok(a), Ok(b)) = (query(src, cancel), query(copy, cancel)) else {
        return false;
    };
    if a.file_type() != b.file_type() {
        return false;
    }
    match a.file_type() {
        gio::FileType::SymbolicLink => a.symlink_target() == b.symlink_target(),
        gio::FileType::Directory => {
            let (Ok(ca), Ok(cb)) = (children(src, cancel), children(copy, cancel)) else {
                return false;
            };
            if ca.len() != cb.len() {
                return false;
            }
            ca.iter().all(|c| {
                let name = c.name();
                verify(&src.child(&name), &copy.child(&name), cancel)
            })
        }
        gio::FileType::Regular => a.size() == b.size(),
        _ => true,
    }
}

/// Puts one item in place. Returns Ok(true) if it was created, Ok(false)
/// if there was nothing to do.
/// `replaced` gets the path of an existing item moved to the trash by Replace.
fn place(
    mode: Mode,
    item: &Item,
    ctl: &Control,
    replaced: &mut Vec<PathBuf>,
) -> Result<bool, String> {
    let cancel = &ctl.cancel;
    let src = gio::File::for_uri(&item.src_uri);
    let dest_dir = gio::File::for_uri(&item.dest_dir_uri);
    let dest = dest_dir.child(&item.dest_name);

    if src.equal(&dest) {
        return Ok(false); // moving onto itself
    }
    if dest_dir.equal(&src) || dest_dir.has_prefix(&src) {
        return Err(format!("Cannot put “{}” inside itself", display(&src)));
    }

    // 1. Stage the new content under a temporary name next to its final place.
    let tmp = dest_dir.child(temp_name(&item.dest_name));
    let mut delete_source_after = false;
    let mut staged_by_rename = false;
    if mode == Mode::Move && !ctl.force_copy_for_move {
        match src.move_(
            &tmp,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            Some(cancel),
            None,
        ) {
            Ok(()) => staged_by_rename = true,
            Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => {} // other filesystem
            Err(e) => return Err(err_text("Moving", &src, &e)),
        }
    }
    if !staged_by_rename {
        if let Err(e) = copy_tree(&src, &tmp, ctl) {
            let _ = delete_tree(&tmp);
            return Err(e);
        }
        if mode == Mode::Move {
            if !verify(&src, &tmp, cancel) {
                let _ = delete_tree(&tmp);
                return Err(format!(
                    "Copy of “{}” could not be verified; the original was kept",
                    display(&src)
                ));
            }
            delete_source_after = true;
        }
    }

    // Undo the staging step (the source is untouched or moved back).
    let rollback = |reason: String| -> Result<bool, String> {
        if staged_by_rename {
            if let Err(e) = tmp.move_(
                &src,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                gio::Cancellable::NONE,
                None,
            ) {
                return Err(format!(
                    "{reason}. Could not move “{}” back ({}); it is in {} as {}",
                    display(&src),
                    e.message(),
                    dest_dir.parse_name(),
                    display(&tmp)
                ));
            }
        } else {
            let _ = delete_tree(&tmp);
        }
        Err(reason)
    };

    // 2. Replace: the existing item goes to the trash, never overwritten.
    if item.replace && dest.query_exists(gio::Cancellable::NONE) {
        if let Err(e) = dest.trash(gio::Cancellable::NONE) {
            return rollback(err_text(
                "Moving the existing item to the trash:",
                &dest,
                &e,
            ));
        }
        // Recorded even if a later step fails, so undo can still bring it back.
        if let Some(path) = dest.path() {
            replaced.push(path);
        }
    }

    // 3. Final name. Without OVERWRITE this fails if the name got taken.
    if let Err(e) = tmp.move_(
        &dest,
        gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
        gio::Cancellable::NONE,
        None,
    ) {
        if e.matches(gio::IOErrorEnum::Exists) {
            return rollback(format!(
                "“{}” already exists in “{}”; nothing was overwritten",
                display(&dest),
                display(&dest_dir)
            ));
        }
        return rollback(err_text("Naming", &dest, &e));
    }

    // 4. Cross-filesystem move: the verified copy is in place, remove the source.
    if delete_source_after {
        if let Err(e) = delete_tree(&src) {
            return Err(format!(
                "“{}” was copied, but the original could not be removed: {e}",
                display(&src)
            ));
        }
    }
    Ok(true)
}

/// Copies or moves `items`, stopping at cancel. Errors for one item do not
/// stop the others.
pub fn run(mode: Mode, items: &[Item], ctl: &Control) -> Report {
    let mut report = Report::default();
    ctl.update(|p| p.total_items = items.len());
    if mode == Mode::Copy {
        let (bytes, entries) = items
            .iter()
            .map(|i| tree_size(&gio::File::for_uri(&i.src_uri), &ctl.cancel))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        ctl.update(|p| {
            p.total_bytes = bytes;
            p.total_entries = entries;
        });
    }
    for item in items {
        if ctl.cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        ctl.update(|p| p.current = item.dest_name.to_string_lossy().into_owned());
        match place(mode, item, ctl, &mut report.replaced) {
            Ok(true) => {
                report.created.push(item.dest_name.clone());
                let dest = gio::File::for_uri(&item.dest_dir_uri).child(&item.dest_name);
                report
                    .done
                    .push((item.src_uri.clone(), dest.uri().to_string()));
            }
            Ok(false) => {}
            Err(_) if ctl.cancel.is_cancelled() => {
                report.cancelled = true;
                break;
            }
            Err(e) => report.errors.push(e),
        }
        ctl.update(|p| p.done_items += 1);
    }
    report
}

#[derive(Debug, Default)]
pub struct TrashReport {
    /// Original paths of the trashed items (for undo).
    pub trashed: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

/// Moves items to the trash. Never deletes: if trashing is not possible
/// (e.g. no trash on that filesystem) the item stays and an error is
/// reported.
pub fn trash(uris: &[String], ctl: &Control) -> TrashReport {
    let mut report = TrashReport::default();
    ctl.update(|p| p.total_items = uris.len());
    for uri in uris {
        if ctl.cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let file = gio::File::for_uri(uri);
        ctl.update(|p| p.current = display(&file));
        match file.trash(Some(&ctl.cancel)) {
            Ok(()) => {
                if let Some(path) = file.path() {
                    report.trashed.push(path);
                }
            }
            Err(e) if is_cancel(&e) => {
                report.cancelled = true;
                break;
            }
            Err(e) => report.errors.push(err_text("Moving to trash", &file, &e)),
        }
        ctl.update(|p| p.done_items += 1);
    }
    report
}
