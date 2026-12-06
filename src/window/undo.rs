//! Undo (Ctrl+Z) and redo (Ctrl+Shift+Z, Ctrl+Y) of file operations. Every
//! step goes through the same machinery as the original operation, so it
//! never overwrites: if a name is taken meanwhile, that item is reported
//! and left alone. Removing things (undoing a copy, a new folder, an
//! archive) moves them to the trash.

use std::ffi::OsString;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use zyft::ops::exec::{self, Mode};
use zyft::ops::trash;

use super::batch_rename::apply_renames;
use super::ZyftWindow;
use crate::dialogs;
use crate::undo::{self, Op};

/// Result of applying an entry: the entry to keep (if it can be applied the
/// other way), items to show, errors.
struct Outcome {
    keep: Option<Op>,
    shown: Vec<gio::File>,
    errors: Vec<String>,
}

impl ZyftWindow {
    pub(super) fn install_undo(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let id = undo::connect_changed(move || {
            if let Some(this) = weak.upgrade() {
                this.update_item_actions();
            }
        });
        self.undo_handler.set(Some(id));
    }

    pub(super) fn undo_last(self: &Rc<Self>) {
        self.apply_history(true);
    }

    pub(super) fn redo_last(self: &Rc<Self>) {
        self.apply_history(false);
    }

    fn apply_history(self: &Rc<Self>, is_undo: bool) {
        let word = if is_undo { "undo" } else { "redo" };
        let Some(op) = undo::take(is_undo) else {
            self.show_info(&format!("Nothing to {word}"));
            return;
        };
        let what = op.describe();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(this) = weak.upgrade() else { return };
            let out = this.perform(op, is_undo).await;
            if let Some(keep) = out.keep {
                undo::applied(keep, is_undo);
            }
            let here = this.location.borrow().clone();
            let names: Vec<OsString> = out
                .shown
                .iter()
                .filter(|f| f.parent().is_some_and(|p| p.equal(&here)))
                .filter_map(|f| f.basename().map(|b| b.into_os_string()))
                .collect();
            if !names.is_empty() && !this.model.is_searching() {
                this.add_and_select(names, false);
            }
            if this.monitor.borrow().is_none() {
                this.refresh();
            }
            if out.errors.is_empty() {
                let done = if is_undo { "Undid" } else { "Redid" };
                this.show_info(&format!("{done} {what}"));
            } else {
                dialogs::show_errors(
                    this.window.upcast_ref(),
                    &format!("Could not fully {word} the {what}"),
                    &out.errors,
                );
            }
        });
    }

    async fn perform(self: &Rc<Self>, op: Op, is_undo: bool) -> Outcome {
        let mut out = Outcome {
            keep: None,
            shown: Vec::new(),
            errors: Vec::new(),
        };
        match &op {
            Op::Renamed { dir, pairs } => {
                let renames: Vec<(String, String)> = if is_undo {
                    pairs
                        .iter()
                        .rev()
                        .map(|(a, b)| (b.clone(), a.clone()))
                        .collect()
                } else {
                    pairs.clone()
                };
                let folder = gio::File::for_uri(dir);
                out.errors = apply_renames(&folder, &renames, |_| false).await;
                out.shown = renames.iter().map(|(_, to)| folder.child(to)).collect();
                if out.errors.is_empty() {
                    out.keep = Some(op);
                }
            }
            Op::Moved(pairs) => {
                // undo: to -> from; redo: from -> to
                let items = items_for(pairs, is_undo);
                if let Some(report) = self.run_items(Mode::Move, items, is_undo).await {
                    out.shown = report
                        .done
                        .iter()
                        .map(|(_, d)| gio::File::for_uri(d))
                        .collect();
                    out.errors = report.errors;
                    if out.errors.is_empty() && !report.cancelled {
                        out.keep = Some(op);
                    }
                }
            }
            Op::Copied(pairs) => {
                if is_undo {
                    let uris: Vec<String> = pairs.iter().map(|(_, c)| c.clone()).collect();
                    let report = self.trash_uris(uris).await;
                    if let Some(r) = report {
                        out.errors = r.errors;
                        if out.errors.is_empty() {
                            out.keep = Some(op);
                        }
                    }
                } else if let Some(report) = self
                    .run_items(Mode::Copy, items_for(pairs, false), false)
                    .await
                {
                    out.shown = report
                        .done
                        .iter()
                        .map(|(_, d)| gio::File::for_uri(d))
                        .collect();
                    out.errors = report.errors;
                    if out.errors.is_empty() && !report.cancelled {
                        out.keep = Some(op);
                    }
                }
            }
            Op::NewFolder(uri) => {
                if is_undo {
                    if let Some(r) = self.trash_uris(vec![uri.clone()]).await {
                        out.errors = r.errors;
                        if out.errors.is_empty() {
                            out.keep = Some(op);
                        }
                    }
                } else {
                    let file = gio::File::for_uri(uri);
                    match file.make_directory_future(glib::Priority::DEFAULT).await {
                        Ok(()) => {
                            out.shown.push(file);
                            out.keep = Some(op);
                        }
                        Err(e) => out.errors.push(format!(
                            "Cannot create “{}”: {}",
                            file.parse_name(),
                            e.message()
                        )),
                    }
                }
            }
            Op::NewFile { uri, kind } => {
                if is_undo {
                    if let Some(r) = self.trash_uris(vec![uri.clone()]).await {
                        out.errors = r.errors;
                        if out.errors.is_empty() {
                            out.keep = Some(op.clone());
                        }
                    }
                } else {
                    let file = gio::File::for_uri(uri);
                    match super::create::make_new(&file, kind).await {
                        Ok(()) => {
                            out.shown.push(file);
                            out.keep = Some(op.clone());
                        }
                        Err(e) => out.errors.push(format!(
                            "Cannot create “{}”: {}",
                            file.parse_name(),
                            e.message()
                        )),
                    }
                }
            }
            Op::Trashed(paths) | Op::Restored(paths) => {
                let was_restore = matches!(op, Op::Restored(_));
                // Undoing a trash restores; undoing a restore trashes.
                let kept = if is_undo != was_restore {
                    let p = paths.clone();
                    match self
                        .run_operation("Restoring from the trash", move |_| trash::restore(&p))
                        .await
                    {
                        Some(report) => {
                            out.shown = report.restored.iter().map(gio::File::for_path).collect();
                            out.errors = report.errors;
                            report.restored
                        }
                        None => Vec::new(),
                    }
                } else {
                    let uris = paths
                        .iter()
                        .map(|p| gio::File::for_path(p).uri().to_string())
                        .collect();
                    match self.trash_uris(uris).await {
                        Some(r) => {
                            out.errors = r.errors;
                            r.trashed
                        }
                        None => Vec::new(),
                    }
                };
                // What was done can be done the other way again.
                out.keep = (!kept.is_empty()).then_some({
                    if was_restore {
                        Op::Restored(kept)
                    } else {
                        Op::Trashed(kept)
                    }
                });
            }
            Op::Made(uris) => {
                if is_undo {
                    if let Some(r) = self.trash_uris(uris.clone()).await {
                        out.errors = r.errors;
                    }
                }
                // Not redoable: the archive would have to be made again.
            }
            Op::Group(steps) => {
                // Undo: last step first. Stop at the first step that fails,
                // so e.g. a Replace's original is not restored onto a copy
                // that is still there.
                let order: Vec<&Op> = if is_undo {
                    steps.iter().rev().collect()
                } else {
                    steps.iter().collect()
                };
                let mut kept = Vec::new();
                for step in order {
                    let part = Box::pin(self.perform(step.clone(), is_undo)).await;
                    out.shown.extend(part.shown);
                    out.errors.extend(part.errors);
                    match part.keep {
                        Some(k) if out.errors.is_empty() => kept.push(k),
                        _ => break,
                    }
                }
                if kept.len() == steps.len() {
                    if is_undo {
                        kept.reverse();
                    }
                    out.keep = Some(Op::Group(kept));
                }
            }
        }
        out
    }

    async fn run_items(
        self: &Rc<Self>,
        mode: Mode,
        items: Vec<exec::Item>,
        is_undo: bool,
    ) -> Option<exec::Report> {
        let n = items.len();
        let label = format!(
            "{} {n} item{}",
            match (is_undo, mode) {
                (true, _) => "Undoing: moving back",
                (false, Mode::Move) => "Moving",
                (false, Mode::Copy) => "Copying",
            },
            if n == 1 { "" } else { "s" }
        );
        self.run_operation(&label, move |ctl| exec::run(mode, &items, &ctl))
            .await
    }

    async fn trash_uris(self: &Rc<Self>, uris: Vec<String>) -> Option<exec::TrashReport> {
        let n = uris.len();
        let label = format!(
            "Moving {n} item{} to the trash",
            if n == 1 { "" } else { "s" }
        );
        self.run_operation(&label, move |ctl| exec::trash(&uris, &ctl))
            .await
    }
}

/// exec items for moving/copying pairs (from, to); `back` = to -> from.
fn items_for(pairs: &[(String, String)], back: bool) -> Vec<exec::Item> {
    pairs
        .iter()
        .filter_map(|(from, to)| {
            let (src, dest) = if back { (to, from) } else { (from, to) };
            let dest = gio::File::for_uri(dest);
            Some(exec::Item {
                src_uri: src.clone(),
                dest_dir_uri: dest.parent()?.uri().to_string(),
                dest_name: dest.basename()?.into_os_string(),
                replace: false,
            })
        })
        .collect()
}
