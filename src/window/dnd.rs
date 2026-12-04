//! Drag and drop: drag selected items out (to folders, the sidebar, other
//! tabs, windows and apps); drop files onto the view (into the folder under
//! the pointer, else the folder shown) or onto a sidebar place.
//!
//! Like Nautilus: a drop moves within one filesystem and copies across
//! filesystems; Ctrl forces copy, Shift forces move. Conflicts ask, as for
//! paste.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::ZyftWindow;
use crate::view::model;

impl ZyftWindow {
    pub(super) fn install_dnd(self: &Rc<Self>) {
        // Dragging an unselected item drags just it (and selects it).
        let weak = Rc::downgrade(self);
        self.list.set_drag_files(move |pos| {
            let Some(this) = weak.upgrade() else {
                return Vec::new();
            };
            if !this.model.selection.is_selected(pos) {
                this.model.selection.select_item(pos, true);
            }
            let dir = this.location.borrow().clone();
            this.selected_infos()
                .iter()
                .map(|i| model::file_of(i, &dir))
                .collect()
        });

        let target = gtk::DropTarget::new(
            gdk::FileList::static_type(),
            gdk::DragAction::COPY | gdk::DragAction::MOVE,
        );
        let forced: Rc<Cell<Option<bool>>> = Rc::default();
        let f = forced.clone();
        target.connect_motion(move |target, _, _| {
            let state = target.current_event_state();
            let force = forced_cut(state);
            f.set(force);
            if force == Some(false) {
                gdk::DragAction::COPY
            } else {
                gdk::DragAction::MOVE
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            let Ok(list) = value.get::<gdk::FileList>() else {
                return false;
            };
            let files = list.files();
            // Onto a folder item (not one being dragged): into it.
            let under = this
                .list
                .widget
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .and_then(|w| this.list.position_for_widget(&w))
                .and_then(|p| this.model.sorted.item(p))
                .and_downcast::<gio::FileInfo>()
                .filter(model::is_dir)
                .map(|i| model::file_of(&i, &this.location.borrow()))
                .filter(|f| !files.iter().any(|d| d.equal(f)));
            let dest = under.unwrap_or_else(|| this.location.borrow().clone());
            this.drop_files(files, dest, forced.get());
            true
        });
        self.list.widget.add_controller(target);
    }

    /// Copies or moves dropped `files` into `dest`. `forced_cut`: Some(true)
    /// = move, Some(false) = copy, None = decide by filesystem.
    pub(super) fn drop_files(
        self: &Rc<Self>,
        files: Vec<gio::File>,
        dest: gio::File,
        forced_cut: Option<bool>,
    ) {
        if files.is_empty() {
            return;
        }
        if dest.path().is_none() {
            self.show_info("Cannot drop here");
            return;
        }
        if self.ops.running.borrow().is_some() {
            self.show_info("Another operation is still running");
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let cut = match forced_cut {
                Some(cut) => cut,
                None => same_filesystem(&files[0], &dest).await,
            };
            if let Some(this) = weak.upgrade() {
                this.paste_files(files, cut, dest, false).await;
            }
        });
    }
}

/// Ctrl = copy, Shift = move, neither = automatic.
pub(super) fn forced_cut(state: gdk::ModifierType) -> Option<bool> {
    if state.contains(gdk::ModifierType::CONTROL_MASK) {
        Some(false)
    } else if state.contains(gdk::ModifierType::SHIFT_MASK) {
        Some(true)
    } else {
        None
    }
}

async fn same_filesystem(a: &gio::File, b: &gio::File) -> bool {
    let fs = |f: &gio::File| {
        f.query_info_future(
            "id::filesystem",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
    };
    match (fs(a).await, fs(b).await) {
        (Ok(x), Ok(y)) => {
            let (x, y) = (
                x.attribute_string("id::filesystem"),
                y.attribute_string("id::filesystem"),
            );
            x.is_some() && x == y
        }
        _ => false, // unknown: copy, which never loses the source
    }
}
