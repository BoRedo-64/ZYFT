//! Drag and drop: drag selected items out (to folders, the sidebar, other
//! tabs, windows and apps); drop files onto the view (into the folder under
//! the pointer, else the folder shown) or onto a sidebar place.
//!
//! Like Nautilus: a drop moves within one filesystem and copies across
//! filesystems; Ctrl forces copy, Shift forces move. Conflicts ask, as for
//! paste.
//!
//! While files are dragged over the view, the folder under the pointer is
//! outlined and a hint at the bottom says what the drop will do ("Move to
//! Projects", "Copy here"). Whether a drop moves needs one filesystem
//! query per destination, made when the pointer reaches a new one and
//! remembered for the rest of the drag.

use std::cell::{Cell, RefCell};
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
        // The dragged files are known during the drag (for the hint).
        target.set_preload(true);
        let forced: Rc<Cell<Option<bool>>> = Rc::default();
        let f = forced.clone();
        let weak = Rc::downgrade(self);
        target.connect_motion(move |target, x, y| {
            let state = target.current_event_state();
            let force = forced_cut(state);
            f.set(force);
            let files = dragged(target);
            let Some(this) = weak.upgrade() else {
                return gdk::DragAction::MOVE;
            };
            let (dest, row) = this.drop_destination(&files, x, y);
            this.drop_hint.highlight(row);
            let cut = force.or_else(|| this.drop_hint.same_fs(&files, &dest));
            this.drop_hint
                .describe(&files, &dest, &this.location.borrow(), cut);
            if cut == Some(false) {
                gdk::DragAction::COPY
            } else {
                gdk::DragAction::MOVE
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.drop_hint.clear();
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            this.drop_hint.clear();
            let Ok(list) = value.get::<gdk::FileList>() else {
                return false;
            };
            let files = list.files();
            let (dest, _) = this.drop_destination(&files, x, y);
            this.drop_files(files, dest, forced.get());
            true
        });
        self.list.widget.add_controller(target);
    }

    /// Where a drop at (x, y) goes: onto a folder item (not one being
    /// dragged), into it, with its row; else the folder shown.
    fn drop_destination(
        &self,
        files: &[gio::File],
        x: f64,
        y: f64,
    ) -> (gio::File, Option<gtk::Widget>) {
        let picked = self.list.widget.pick(x, y, gtk::PickFlags::DEFAULT);
        let folder = picked
            .as_ref()
            .and_then(|w| self.list.position_for_widget(w))
            .and_then(|p| self.model.sorted.item(p))
            .and_then(|item| {
                item.downcast_ref::<gtk::TreeListRow>()
                    .and_then(gtk::TreeListRow::item)
                    .or(Some(item))
            })
            .and_downcast::<gio::FileInfo>()
            .filter(model::is_dir)
            .map(|i| model::file_of(&i, &self.location.borrow()))
            .filter(|f| !files.iter().any(|d| d.equal(f)));
        match folder {
            Some(folder) => (folder, picked.and_then(|w| item_widget(&w))),
            None => (self.location.borrow().clone(), None),
        }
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

/// The files being dragged, once GTK has loaded them (`preload`).
fn dragged(target: &gtk::DropTarget) -> Vec<gio::File> {
    target
        .value()
        .and_then(|v| v.get::<gdk::FileList>().ok())
        .map(|l| l.files())
        .unwrap_or_default()
}

/// The list row or icon tile that `widget` is part of.
fn item_widget(widget: &gtk::Widget) -> Option<gtk::Widget> {
    let mut w = Some(widget.clone());
    while let Some(c) = w {
        let name = c.css_name();
        if name == "row" || name == "child" {
            return Some(c);
        }
        w = c.parent();
    }
    None
}

/// The outline on the folder under the pointer and the hint at the
/// bottom of the view, while files are dragged over it.
pub(super) struct DropHint {
    pub(super) revealer: gtk::Revealer,
    icon: gtk::Image,
    label: gtk::Label,
    row: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    /// Destination URI -> whether a drop there moves (same filesystem).
    fs_cache: Rc<RefCell<Vec<(String, bool)>>>,
    /// Destinations being queried.
    asking: Rc<RefCell<Vec<String>>>,
}

impl DropHint {
    pub(super) fn new() -> Self {
        let icon = gtk::Image::new();
        let label = gtk::Label::new(None);
        let pill = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        pill.append(&icon);
        pill.append(&label);
        pill.add_css_class("zyft-drop-hint");
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(120)
            .child(&pill)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(18)
            .can_target(false)
            .build();
        ensure_css();
        Self {
            revealer,
            icon,
            label,
            row: RefCell::default(),
            fs_cache: Rc::default(),
            asking: Rc::default(),
        }
    }

    /// Outlines `row` (and no other).
    fn highlight(&self, row: Option<gtk::Widget>) {
        let old = self.row.borrow().as_ref().and_then(glib::WeakRef::upgrade);
        if old == row {
            return;
        }
        if let Some(old) = old {
            old.remove_css_class("zyft-drop-row");
            crate::art::set_open_in(&old, false);
        }
        if let Some(row) = &row {
            row.add_css_class("zyft-drop-row");
            crate::art::set_open_in(row, true);
        }
        self.row.replace(row.map(|r| r.downgrade()));
    }

    /// Whether dropping `files` into `dest` moves them, if known; asks
    /// (once per destination) otherwise, and the next motion has it.
    fn same_fs(&self, files: &[gio::File], dest: &gio::File) -> Option<bool> {
        let first = files.first()?;
        let uri = dest.uri().to_string();
        if let Some((_, same)) = self.fs_cache.borrow().iter().find(|(u, _)| *u == uri) {
            return Some(*same);
        }
        if self.asking.borrow().contains(&uri) {
            return None;
        }
        self.asking.borrow_mut().push(uri.clone());
        let (cache, asking) = (self.fs_cache.clone(), self.asking.clone());
        let (first, dest) = (first.clone(), dest.clone());
        glib::spawn_future_local(async move {
            let same = same_filesystem(&first, &dest).await;
            asking.borrow_mut().retain(|u| *u != uri);
            cache.borrow_mut().push((uri, same));
        });
        None
    }

    /// Shows what dropping `files` on `dest` does; nothing when it would
    /// leave them where they are.
    fn describe(
        &self,
        files: &[gio::File],
        dest: &gio::File,
        shown: &gio::File,
        cut: Option<bool>,
    ) {
        let stays = !files.is_empty()
            && files
                .iter()
                .all(|f| f.parent().is_some_and(|p| p.equal(dest)));
        if stays {
            self.revealer.set_reveal_child(false);
            return;
        }
        let (icon, text) = if dest.path().is_none() {
            ("action-unavailable-symbolic", "Cannot drop here".to_owned())
        } else {
            let verb = if cut == Some(false) { "Copy" } else { "Move" };
            let icon = if cut == Some(false) {
                "edit-copy-symbolic"
            } else {
                "go-jump-symbolic"
            };
            if dest.equal(shown) {
                (icon, format!("{verb} here"))
            } else {
                let name = dest
                    .basename()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (icon, format!("{verb} to {name}"))
            }
        };
        self.icon.set_icon_name(Some(icon));
        self.label.set_text(&text);
        self.revealer.set_reveal_child(true);
    }

    /// The drag left the view or ended.
    fn clear(&self) {
        self.highlight(None);
        self.revealer.set_reveal_child(false);
        self.fs_cache.borrow_mut().clear();
    }
}

/// Outline and hint in any theme (the Omarchy look tints them).
fn ensure_css() {
    thread_local! {
        static LOADED: Cell<bool> = const { Cell::new(false) };
    }
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        // GTK outlines everything that takes drops (the whole view, the
        // sidebar) in green: only the place under the pointer is marked.
        ":drop(active) { box-shadow: none; border-color: transparent; }\n\
         .zyft-sidebar row:drop(active) { \
           color: inherit; background: alpha(@theme_selected_bg_color, 0.35); }\n\
         columnview > listview > row.zyft-drop-row, gridview > child.zyft-drop-row { \
           background: alpha(@theme_selected_bg_color, 0.25); \
           box-shadow: inset 0 0 0 2px @theme_selected_bg_color; }\n\
         .zyft-drop-hint { padding: 8px 16px; border-radius: 999px; \
           background: @theme_selected_bg_color; color: @theme_selected_fg_color; \
           font-weight: 600; box-shadow: 0 4px 16px alpha(black, 0.3); margin: 8px; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION - 1,
    );
}
