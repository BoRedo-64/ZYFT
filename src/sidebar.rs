//! Sidebar: places (Recent, Starred, Home, XDG folders), bookmarks, and
//! devices (the filesystem, mounted drives with Eject, unmounted volumes)
//! in a scrolling list, with Trash pinned at the bottom under the collapse
//! arrow. Collapsed, only the icons show. Rows accept dropped files; right
//! click opens a menu.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::places::{self, Device};

/// Location of the Starred view (not a real GIO scheme).
pub const STARRED_URI: &str = "starred:///";

/// Added to the rows' spacing (8), so a name is as far from its icon as the
/// icon is from the sidebar's edge (16, in theme.rs).
const NAME_MARGIN: i32 = 8;
/// Section of the entries pinned at the bottom (Trash).
const BOTTOM: u8 = 3;
/// Width of the sidebar: collapsed (icons only), and at least when expanded.
const COLLAPSED_WIDTH: i32 = 52;
const MIN_WIDTH: i32 = 140;
/// Expanded width of a sidebar that has not been resized.
const DEFAULT_WIDTH: i32 = 156;

thread_local! {
    /// Collapsed or not: the same in every window, saved in the config.
    static COLLAPSED: Cell<bool> = const { Cell::new(false) };
    /// Built-in places removed from the sidebar (their keys), from the config.
    static HIDDEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Every sidebar, so collapsing one collapses all.
    static SIDEBARS: RefCell<Vec<Weak<Inner>>> = const { RefCell::new(Vec::new()) };
}

/// The collapsed state new sidebars start with (from the config).
pub fn set_collapsed(collapsed: bool) {
    COLLAPSED.with(|c| c.set(collapsed));
}

fn collapsed() -> bool {
    COLLAPSED.with(Cell::get)
}

/// The built-in places that are removable, in sidebar order: key and name.
pub const PLACES: [(&str, &str); 11] = [
    ("recent", "Recent"),
    ("starred", "Starred"),
    ("home", "Home"),
    ("documents", "Documents"),
    ("downloads", "Downloads"),
    ("pictures", "Pictures"),
    ("music", "Music"),
    ("videos", "Videos"),
    ("computer", "Computer"),
    ("network", "Network"),
    ("trash", "Trash"),
];

/// The places removed from new sidebars (from the config).
pub fn set_hidden(keys: Vec<String>) {
    HIDDEN.with(|h| *h.borrow_mut() = keys);
}

fn is_hidden(key: &str) -> bool {
    HIDDEN.with(|h| h.borrow().iter().any(|k| k == key))
}

/// What the sidebar asks of its tab.
pub struct Callbacks {
    pub navigate: Box<dyn Fn(gio::File)>,
    pub open_in_new_tab: Box<dyn Fn(gio::File)>,
    pub open_in_new_window: Box<dyn Fn(gio::File)>,
    /// Files dropped on a place, with the keyboard modifiers at drop time.
    pub drop: Box<dyn Fn(Vec<gio::File>, gio::File, gdk::ModifierType)>,
    pub error: Box<dyn Fn(String)>,
}

#[derive(Clone)]
enum Kind {
    /// A built-in place, by its key in PLACES.
    Place(&'static str),
    /// Position among the bookmarks.
    Bookmark(usize),
    Mount(gio::Mount),
    Volume(gio::Volume),
}

#[derive(Clone)]
struct Entry {
    label: String,
    icon: gio::Icon,
    file: Option<gio::File>,
    kind: Kind,
    section: u8,
}

struct Inner {
    /// The scrolling places, bookmarks and devices.
    list: gtk::ListBox,
    /// Pinned at the bottom: Trash.
    bottom: gtk::ListBox,
    root: gtk::Box,
    /// The Collapse row (alone in its own list, so it looks like a place).
    toggle: gtk::ListBoxRow,
    toggle_box: gtk::Box,
    toggle_icon: gtk::Image,
    /// "Collapse", next to the arrow while expanded.
    toggle_label: gtk::Label,
    /// The paned the sidebar is in, sized when collapsing.
    paned: RefCell<Option<glib::WeakRef<gtk::Paned>>>,
    /// Width to restore when expanding again.
    expanded_width: Cell<i32>,
    /// Set while the sidebar moves the paned itself.
    resizing: Cell<bool>,
    /// The collapse / expand slide.
    slide: crate::anim::Slot,
    entries: RefCell<Vec<Entry>>,
    /// The tab's location; its place (if any) is highlighted.
    current: RefCell<Option<gio::File>>,
    syncing: Cell<bool>,
    callbacks: Callbacks,
}

pub struct Sidebar {
    widget: gtk::Box,
    inner: Rc<Inner>,
    handler: Cell<Option<glib::SignalHandlerId>>,
}

impl Drop for Sidebar {
    fn drop(&mut self) {
        if let Some(id) = self.handler.take() {
            places::disconnect(id);
        }
    }
}

impl Sidebar {
    pub fn new(callbacks: Callbacks) -> Self {
        let list = gtk::ListBox::new();
        list.set_header_func(|row, before| {
            let new_section = before.is_some_and(|b| b.widget_name() != row.widget_name());
            if new_section {
                if row.header().is_none() {
                    row.set_header(Some(&gtk::Separator::new(gtk::Orientation::Horizontal)));
                }
            } else {
                row.set_header(None::<&gtk::Widget>);
            }
        });
        let bottom = gtk::ListBox::new();
        for l in [&list, &bottom] {
            l.add_css_class("navigation-sidebar");
            l.set_selection_mode(gtk::SelectionMode::Single);
        }
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .vexpand(true)
            .build();
        // A row like the places (same size and hover): the arrow in the icon
        // column, then its name. Its own list, so it is never selected.
        let toggle_icon = gtk::Image::from_icon_name("pan-start-symbolic");
        let toggle_label = gtk::Label::builder()
            .label("Collapse")
            .xalign(0.0)
            .margin_start(NAME_MARGIN)
            .hexpand(true)
            .build();
        let toggle_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        toggle_box.append(&toggle_icon);
        toggle_box.append(&toggle_label);
        let toggle = gtk::ListBoxRow::new();
        toggle.set_child(Some(&toggle_box));
        let toggle_list = gtk::ListBox::new();
        toggle_list.add_css_class("navigation-sidebar");
        toggle_list.add_css_class("zyft-sidebar-toggle");
        toggle_list.set_selection_mode(gtk::SelectionMode::None);
        toggle_list.append(&toggle);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("zyft-sidebar");
        root.append(&scrolled);
        root.append(&toggle_list);
        root.append(&bottom);

        let inner = Rc::new(Inner {
            list: list.clone(),
            bottom: bottom.clone(),
            root: root.clone(),
            toggle: toggle.clone(),
            toggle_box,
            toggle_icon,
            toggle_label,
            paned: RefCell::default(),
            expanded_width: Cell::new(DEFAULT_WIDTH),
            resizing: Cell::new(false),
            slide: crate::anim::Slot::default(),
            entries: RefCell::default(),
            current: RefCell::default(),
            syncing: Cell::new(false),
            callbacks,
        });
        inner.rebuild();
        SIDEBARS.with(|all| {
            let mut all = all.borrow_mut();
            all.retain(|w| w.strong_count() > 0);
            all.push(Rc::downgrade(&inner));
        });

        for l in [&list, &bottom] {
            let weak = Rc::downgrade(&inner);
            l.connect_row_activated(move |_, row| {
                if let Some(inner) = weak.upgrade() {
                    inner.activate(inner.row_index(row));
                }
            });

            // GTK selects a row when it gets keyboard focus (e.g. when focus
            // falls out of the file list). Put the highlight back.
            let weak = Rc::downgrade(&inner);
            l.connect_row_selected(move |_, _| {
                let Some(inner) = weak.upgrade() else { return };
                if inner.syncing.get() {
                    return;
                }
                let weak = Rc::downgrade(&inner);
                glib::idle_add_local_once(move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.sync_highlight();
                    }
                });
            });
        }

        let weak = Rc::downgrade(&inner);
        toggle_list.connect_row_activated(move |_, _| {
            if let Some(inner) = weak.upgrade() {
                inner.set_collapsed_everywhere(!collapsed());
            }
        });

        inner.install_menu();
        inner.install_drop_to_bookmark();

        let weak = Rc::downgrade(&inner);
        let handler = places::connect_changed(move || {
            if let Some(inner) = weak.upgrade() {
                inner.rebuild();
            }
        });

        Self {
            widget: root,
            inner,
            handler: Cell::new(Some(handler)),
        }
    }

    /// Puts the sidebar in `paned` (its start child), which it resizes when
    /// collapsing. Dragging a collapsed sidebar wider expands it.
    pub fn attach(&self, paned: &gtk::Paned) {
        self.inner.paned.replace(Some(paned.downgrade()));
        let weak = Rc::downgrade(&self.inner);
        paned.connect_position_notify(move |paned| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.resizing.get() {
                return;
            }
            if collapsed() && paned.position() > COLLAPSED_WIDTH + 40 {
                inner.expanded_width.set(paned.position().max(MIN_WIDTH));
                inner.set_collapsed_everywhere(false);
            }
        });
        self.inner.apply_collapsed();
    }

    /// Collapses the sidebars to their icons, or expands them.
    pub fn toggle_collapsed(&self) {
        self.inner.set_collapsed_everywhere(!collapsed());
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.widget
    }

    /// Highlights the place matching `location`, or nothing if none matches.
    pub fn select_location(&self, location: &gio::File) {
        self.inner.current.replace(Some(location.clone()));
        self.inner.sync_highlight();
    }
}

impl Inner {
    fn rebuild(self: &Rc<Self>) {
        let entries = entries();
        self.syncing.set(true);
        for list in [&self.list, &self.bottom] {
            while let Some(row) = list.row_at_index(0) {
                list.remove(&row);
            }
        }
        for entry in &entries {
            let list = if entry.section == BOTTOM {
                &self.bottom
            } else {
                &self.list
            };
            list.append(&self.make_row(entry));
        }
        self.entries.replace(entries);
        self.syncing.set(false);
        self.apply_rows();
        self.sync_highlight();
    }

    /// Number of rows in the scrolling list; the bottom rows come after.
    fn main_count(&self) -> i32 {
        let n = self
            .entries
            .borrow()
            .iter()
            .filter(|e| e.section != BOTTOM)
            .count();
        i32::try_from(n).unwrap_or(i32::MAX)
    }

    /// Index of the entry `row` shows.
    fn row_index(&self, row: &gtk::ListBoxRow) -> i32 {
        if row.parent().as_ref() == Some(self.bottom.upcast_ref()) {
            self.main_count() + row.index()
        } else {
            row.index()
        }
    }

    /// The row showing the entry at `index`.
    fn row_at(&self, index: i32) -> Option<gtk::ListBoxRow> {
        let n = self.main_count();
        if index < n {
            self.list.row_at_index(index)
        } else {
            self.bottom.row_at_index(index - n)
        }
    }

    fn set_collapsed_everywhere(self: &Rc<Self>, value: bool) {
        set_collapsed(value);
        let weak = Rc::downgrade(self);
        crate::config::schedule_save("sidebar_collapsed", value.to_string(), move |msg| {
            if let Some(inner) = weak.upgrade() {
                (inner.callbacks.error)(msg);
            }
        });
        let all: Vec<Rc<Inner>> =
            SIDEBARS.with(|all| all.borrow().iter().filter_map(Weak::upgrade).collect());
        for inner in all {
            inner.apply_collapsed();
        }
    }

    /// Removes the built-in place `key` from every sidebar, or adds it back;
    /// saved as `sidebar_hidden`.
    fn set_place_hidden(self: &Rc<Self>, key: &str, hide: bool) {
        let keys: Vec<String> = HIDDEN.with(|h| {
            let mut h = h.borrow_mut();
            h.retain(|k| k != key);
            if hide {
                h.push(key.to_owned());
            }
            // In sidebar order, so the saved list reads naturally.
            PLACES
                .iter()
                .filter(|(k, _)| h.iter().any(|x| x == k))
                .map(|(k, _)| (*k).to_owned())
                .collect()
        });
        set_hidden(keys.clone());
        let weak = Rc::downgrade(self);
        crate::config::schedule_save(
            "sidebar_hidden",
            format!("\"{}\"", keys.join(",")),
            move |msg| {
                if let Some(inner) = weak.upgrade() {
                    (inner.callbacks.error)(msg);
                }
            },
        );
        let all: Vec<Rc<Inner>> =
            SIDEBARS.with(|all| all.borrow().iter().filter_map(Weak::upgrade).collect());
        for inner in all {
            inner.rebuild();
        }
    }

    /// Shows the sidebar collapsed or expanded, as the shared state says,
    /// sliding to the new width when it is on screen (160 ms). Collapsing
    /// shows the icon-only look first, then narrows; expanding widens
    /// first, then shows the names, so nothing is squeezed on the way.
    fn apply_collapsed(self: &Rc<Self>) {
        let c = collapsed();
        let paned = self.paned.borrow().as_ref().and_then(|w| w.upgrade());
        let Some(paned) = paned else {
            self.apply_look(c);
            return;
        };
        let from = paned.position();
        let to = if c {
            if from > COLLAPSED_WIDTH + 40 {
                self.expanded_width.set(from);
            }
            COLLAPSED_WIDTH
        } else if from < MIN_WIDTH {
            self.expanded_width.get()
        } else {
            from
        };
        if c {
            self.apply_look(true);
        }
        self.resizing.set(true);
        let (weak, p) = (Rc::downgrade(self), paned.downgrade());
        self.slide.run(&paned, 160, move |t| {
            let (Some(inner), Some(paned)) = (weak.upgrade(), p.upgrade()) else {
                return;
            };
            paned.set_position(from + (f64::from(to - from) * t).round() as i32);
            if t >= 1.0 {
                if !c {
                    inner.apply_look(false);
                }
                inner.resizing.set(false);
            }
        });
    }

    /// The collapsed or expanded look, without the width.
    fn apply_look(&self, c: bool) {
        if c {
            self.root.add_css_class("collapsed");
        } else {
            self.root.remove_css_class("collapsed");
        }
        self.root
            .set_width_request(if c { COLLAPSED_WIDTH } else { MIN_WIDTH });
        self.toggle_icon.set_icon_name(Some(if c {
            "pan-end-symbolic"
        } else {
            "pan-start-symbolic"
        }));
        self.toggle_label.set_visible(!c);
        self.toggle.set_tooltip_text(Some(if c {
            "Expand Sidebar"
        } else {
            "Collapse Sidebar"
        }));
        self.toggle_box.set_halign(if c {
            gtk::Align::Center
        } else {
            gtk::Align::Fill
        });
        self.apply_rows_as(c);
    }

    /// Collapsed rows show only their icon, centered, with the name as
    /// tooltip; expanded rows show the name and the location as tooltip.
    fn apply_rows(&self) {
        self.apply_rows_as(collapsed());
    }

    fn apply_rows_as(&self, c: bool) {
        let entries = self.entries.borrow();
        for (i, entry) in entries.iter().enumerate() {
            let Some(row) = i32::try_from(i).ok().and_then(|i| self.row_at(i)) else {
                continue;
            };
            let Some(row_box) = row.child() else { continue };
            row_box.set_halign(if c {
                gtk::Align::Center
            } else {
                gtk::Align::Fill
            });
            let mut child = row_box.first_child().and_then(|icon| icon.next_sibling());
            while let Some(widget) = child {
                widget.set_visible(!c);
                child = widget.next_sibling();
            }
            let tooltip = match (&entry.file, c) {
                (Some(file), false) => Some(file.parse_name().to_string()),
                (None, false) => None,
                (_, true) => Some(entry.label.clone()),
            };
            row.set_tooltip_text(tooltip.as_deref());
        }
    }

    fn make_row(self: &Rc<Self>, entry: &Entry) -> gtk::ListBoxRow {
        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row_box.append(&gtk::Image::from_gicon(&entry.icon));
        let label = gtk::Label::builder()
            .label(&entry.label)
            .xalign(0.0)
            .margin_start(NAME_MARGIN)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        row_box.append(&label);
        if let Kind::Mount(mount) = &entry.kind {
            if mount.can_eject() || mount.can_unmount() {
                let eject = gtk::Button::from_icon_name("media-eject-symbolic");
                eject.add_css_class("flat");
                eject.set_valign(gtk::Align::Center);
                eject.set_tooltip_text(Some(if mount.can_eject() {
                    "Eject"
                } else {
                    "Unmount"
                }));
                let (weak, mount) = (Rc::downgrade(self), mount.clone());
                eject.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        inner.eject(&mount);
                    }
                });
                row_box.append(&eject);
            }
        }
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&row_box));
        row.set_widget_name(&format!("section-{}", entry.section));

        // Drop files on a place: copy/move into it (trash for Trash).
        if let Some(dest) = entry.file.clone().filter(|f| !is_virtual(f)) {
            let target = gtk::DropTarget::new(
                gdk::FileList::static_type(),
                gdk::DragAction::COPY | gdk::DragAction::MOVE,
            );
            let weak = Rc::downgrade(self);
            target.connect_drop(move |target, value, _, _| {
                let (Some(inner), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                    return false;
                };
                (inner.callbacks.drop)(list.files(), dest.clone(), target.current_event_state());
                true
            });
            row.add_controller(target);
        }
        if let (Kind::Bookmark(index), Some(file)) = (&entry.kind, &entry.file) {
            self.install_bookmark_reorder(&row, *index, file.uri().to_string());
        }
        row
    }

    /// Bookmark rows can be dragged onto another bookmark to take its
    /// place. The drag carries the bookmark's URI as a string; drops of
    /// any other text are refused.
    fn install_bookmark_reorder(self: &Rc<Self>, row: &gtk::ListBoxRow, index: usize, uri: String) {
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::MOVE);
        let value = uri.clone();
        source.connect_prepare(move |_, _, _| {
            Some(gdk::ContentProvider::for_value(&value.to_value()))
        });
        let r = row.clone();
        source.connect_drag_begin(move |source, _| {
            // Drag a picture of the row itself.
            source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&r))), 0, 0);
        });
        row.add_controller(source);

        let target = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(inner), Ok(dragged)) = (weak.upgrade(), value.get::<String>()) else {
                return false;
            };
            if dragged == uri || !places::is_bookmarked(&dragged) {
                return false;
            }
            places::move_bookmark(&dragged, index, move |msg| (inner.callbacks.error)(msg));
            true
        });
        row.add_controller(target);
    }

    /// Asks for a new name for a bookmark. Empty brings back the folder's
    /// own name.
    fn rename_bookmark(self: &Rc<Self>, entry: Entry) {
        let (Some(file), Some(parent)) = (entry.file, self.window()) else {
            return;
        };
        let uri = file.uri().to_string();
        let dialog = crate::dialogs::dialog_window(&parent, "Rename Bookmark");
        let root = crate::dialogs::padded_box();
        let heading = gtk::Label::new(Some("Rename Bookmark"));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        let entry_widget = gtk::Entry::builder()
            .text(&entry.label)
            .hexpand(true)
            .build();
        let folder_name = file
            .basename()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.parse_name().to_string());
        entry_widget.set_placeholder_text(Some(&folder_name));
        let hint = gtk::Label::new(Some("Leave empty to use the folder's name."));
        hint.set_xalign(0.0);
        hint.add_css_class("dim-label");
        root.append(&heading);
        root.append(&entry_widget);
        root.append(&hint);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let cancel = gtk::Button::with_label("Cancel");
        let ok = gtk::Button::with_label("Rename");
        ok.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&ok);
        root.append(&buttons);
        dialog.set_child(Some(&root));

        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let (d, e, weak) = (dialog.clone(), entry_widget.clone(), Rc::downgrade(self));
        ok.connect_clicked(move |_| {
            d.close();
            let weak = weak.clone();
            places::rename_bookmark(&uri, &e.text(), move |msg| {
                if let Some(inner) = weak.upgrade() {
                    (inner.callbacks.error)(msg);
                }
            });
        });
        entry_widget.connect_activate(move |_| ok.emit_clicked());
        dialog.present();
        entry_widget.grab_focus();
    }

    fn sync_highlight(&self) {
        let current = self.current.borrow().clone();
        let index = current.and_then(|loc| {
            self.entries
                .borrow()
                .iter()
                .position(|e| e.file.as_ref().is_some_and(|f| f.equal(&loc)))
        });
        self.syncing.set(true);
        let row = index
            .and_then(|i| i32::try_from(i).ok())
            .and_then(|i| self.row_at(i));
        for list in [&self.list, &self.bottom] {
            match &row {
                Some(row) if row.parent().as_ref() == Some(list.upcast_ref()) => {
                    list.select_row(Some(row));
                }
                _ => list.unselect_all(),
            }
        }
        self.syncing.set(false);
    }

    fn entry(&self, index: i32) -> Option<Entry> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.entries.borrow().get(i).cloned())
    }

    fn activate(self: &Rc<Self>, index: i32) {
        let Some(entry) = self.entry(index) else {
            return;
        };
        match (&entry.kind, entry.file) {
            (Kind::Volume(volume), _) => self.mount_and_open(volume),
            (_, Some(file)) => (self.callbacks.navigate)(file),
            _ => {}
        }
    }

    fn window(&self) -> Option<gtk::Window> {
        self.list.root().and_downcast::<gtk::Window>()
    }

    fn mount_and_open(self: &Rc<Self>, volume: &gio::Volume) {
        let op = gtk::MountOperation::new(self.window().as_ref());
        let (weak, volume) = (Rc::downgrade(self), volume.clone());
        glib::spawn_future_local(async move {
            let result = volume
                .mount_future(gio::MountMountFlags::NONE, Some(&op))
                .await;
            let Some(inner) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    if let Some(root) = volume.get_mount().map(|m| m.root()) {
                        (inner.callbacks.navigate)(root);
                    }
                }
                Err(e) if e.matches(gio::IOErrorEnum::FailedHandled) => {}
                Err(e) => (inner.callbacks.error)(format!(
                    "Cannot mount {}: {}",
                    volume.name(),
                    e.message()
                )),
            }
        });
    }

    fn eject(self: &Rc<Self>, mount: &gio::Mount) {
        let op = gtk::MountOperation::new(self.window().as_ref());
        let (weak, mount) = (Rc::downgrade(self), mount.clone());
        glib::spawn_future_local(async move {
            let flags = gio::MountUnmountFlags::NONE;
            let result = if mount.can_eject() {
                mount.eject_with_operation_future(flags, Some(&op)).await
            } else {
                mount.unmount_with_operation_future(flags, Some(&op)).await
            };
            if let (Err(e), Some(inner)) = (result, weak.upgrade()) {
                if !e.matches(gio::IOErrorEnum::FailedHandled) {
                    (inner.callbacks.error)(format!(
                        "Cannot eject {}: {}",
                        mount.name(),
                        e.message()
                    ));
                }
            }
        });
    }

    /// Right click on a row: open in new tab/window, and per kind: Empty
    /// Trash, Remove from Bookmarks, Eject.
    fn install_menu(self: &Rc<Self>) {
        let group = gio::SimpleActionGroup::new();
        type EntryFn = fn(&Rc<Inner>, Entry);
        let actions: [(&str, EntryFn); 6] = [
            ("hide-place", |inner, e| {
                if let Kind::Place(key) = e.kind {
                    inner.set_place_hidden(key, true);
                }
            }),
            ("open-tab", |inner, e| {
                if let Some(f) = e.file {
                    (inner.callbacks.open_in_new_tab)(f);
                }
            }),
            ("open-window", |inner, e| {
                if let Some(f) = e.file {
                    (inner.callbacks.open_in_new_window)(f);
                }
            }),
            ("remove-bookmark", |inner, e| {
                if let Some(f) = e.file {
                    let weak = Rc::downgrade(inner);
                    places::set_bookmarked(&f, false, move |msg| {
                        if let Some(inner) = weak.upgrade() {
                            (inner.callbacks.error)(msg);
                        }
                    });
                }
            }),
            ("rename-bookmark", |inner, e| inner.rename_bookmark(e)),
            ("eject", |inner, e| {
                if let Kind::Mount(m) = e.kind {
                    inner.eject(&m);
                }
            }),
        ];
        for (name, handler) in actions {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::INT32));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, index| {
                let Some(inner) = weak.upgrade() else { return };
                if let Some(entry) = index
                    .and_then(|i| i.get::<i32>())
                    .and_then(|i| inner.entry(i))
                {
                    handler(&inner, entry);
                }
            });
            group.add_action(&action);
        }
        let show = gio::SimpleAction::new("show-place", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        show.connect_activate(move |_, key| {
            let Some(inner) = weak.upgrade() else { return };
            if let Some(key) = key.and_then(|k| k.get::<String>()) {
                inner.set_place_hidden(&key, false);
            }
        });
        group.add_action(&show);
        self.root.insert_action_group("sidebar", Some(&group));

        // On the Collapse row: only "Add Back to Sidebar", so removed places
        // can come back even when no other row is left.
        if let Some(toggle_list) = self.toggle.parent() {
            let click = gtk::GestureClick::builder()
                .button(gdk::BUTTON_SECONDARY)
                .build();
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, _, x, y| {
                let Some(inner) = weak.upgrade() else { return };
                let Some(restore) = restore_item() else {
                    return;
                };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let menu = gio::Menu::new();
                menu.append_item(&restore);
                inner.popup(&menu, &inner.toggle, x, y);
            });
            toggle_list.add_controller(click);
        }

        for list in [&self.list, &self.bottom] {
            let click = gtk::GestureClick::builder()
                .button(gdk::BUTTON_SECONDARY)
                .build();
            let (weak, l) = (Rc::downgrade(self), list.downgrade());
            click.connect_pressed(move |gesture, _, x, y| {
                let (Some(inner), Some(list)) = (weak.upgrade(), l.upgrade()) else {
                    return;
                };
                let Some(row) = list.row_at_y(y as i32) else {
                    return;
                };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                inner.show_menu(inner.row_index(&row), x, y);
            });
            list.add_controller(click);
        }
    }

    /// Right-click menu for the row at `index`, pointing at (x, y).
    fn show_menu(self: &Rc<Self>, index: i32, x: f64, y: f64) {
        let Some(entry) = self.entry(index) else {
            return;
        };
        let menu = gio::Menu::new();
        let item = |label: &str, action: &str| {
            let i = gio::MenuItem::new(Some(label), None);
            i.set_action_and_target_value(Some(action), Some(&index.to_variant()));
            i
        };
        let open = gio::Menu::new();
        if entry.file.is_some() {
            open.append_item(&item("Open in New Tab", "sidebar.open-tab"));
            open.append_item(&item("Open in New Window", "sidebar.open-window"));
        }
        menu.append_section(None, &open);
        let extra = gio::Menu::new();
        match &entry.kind {
            Kind::Bookmark(_) => {
                extra.append_item(&item("Rename…", "sidebar.rename-bookmark"));
                extra.append_item(&item("Remove from Bookmarks", "sidebar.remove-bookmark"));
            }
            Kind::Mount(m) if m.can_eject() || m.can_unmount() => {
                let label = if m.can_eject() { "Eject" } else { "Unmount" };
                extra.append_item(&item(label, "sidebar.eject"));
            }
            _ => {}
        }
        let place_section = gio::Menu::new();
        if let Kind::Place(_) = entry.kind {
            place_section.append_item(&item("Remove from Sidebar", "sidebar.hide-place"));
        }
        if entry
            .file
            .as_ref()
            .is_some_and(|f| f.has_uri_scheme("trash"))
        {
            extra.append(Some("Empty Trash…"), Some("win.empty-trash"));
        }
        menu.append_section(None, &extra);
        if let Some(restore) = restore_item() {
            place_section.append_item(&restore);
        }
        menu.append_section(None, &place_section);
        let Some(row) = self.row_at(index) else {
            return;
        };
        self.popup(&menu, &row, x, y);
    }

    /// Pops up `menu` from `row`, pointing at (x, y) in the row's list.
    fn popup(&self, menu: &gio::Menu, row: &gtk::ListBoxRow, x: f64, y: f64) {
        let popover = gtk::PopoverMenu::from_model(Some(menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        // Parented to the row (not the list inside the scrolled window, where
        // GTK sized the menu too short and made it scroll).
        let Some(list) = row.parent() else { return };
        let at = list
            .compute_point(row, &gtk::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk::graphene::Point::new(x as f32, y as f32));
        popover.set_parent(row);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(
            at.x() as i32,
            at.y() as i32,
            1,
            1,
        )));
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        popover.popup();
    }

    /// Dropping folders on the sidebar outside a row bookmarks them.
    fn install_drop_to_bookmark(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(
            gdk::FileList::static_type(),
            gdk::DragAction::COPY | gdk::DragAction::MOVE,
        );
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(inner), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            let weak = Rc::downgrade(&inner);
            let files = list.files();
            glib::spawn_future_local(async move {
                for file in files {
                    let is_dir = file
                        .query_info_future(
                            "standard::type",
                            gio::FileQueryInfoFlags::NONE,
                            glib::Priority::DEFAULT,
                        )
                        .await
                        .is_ok_and(|i| i.file_type() == gio::FileType::Directory);
                    if is_dir {
                        let weak = weak.clone();
                        places::set_bookmarked(&file, true, move |msg| {
                            if let Some(inner) = weak.upgrade() {
                                (inner.callbacks.error)(msg);
                            }
                        });
                    }
                }
            });
            true
        });
        self.list.add_controller(target);
    }
}

/// Recent and Starred are views, not folders to drop into.
/// "Add Back to Sidebar", a submenu of the removed places (None if none).
fn restore_item() -> Option<gio::MenuItem> {
    let sub = gio::Menu::new();
    for (key, label) in PLACES.iter().filter(|(k, _)| is_hidden(k)) {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("sidebar.show-place"), Some(&key.to_variant()));
        sub.append_item(&item);
    }
    if sub.n_items() == 0 {
        return None;
    }
    Some(gio::MenuItem::new_submenu(
        Some("Add Back to Sidebar"),
        &sub,
    ))
}

fn is_virtual(file: &gio::File) -> bool {
    file.has_uri_scheme("recent") || file.has_uri_scheme("network") || file.uri() == STARRED_URI
}

fn themed(name: &str) -> gio::Icon {
    gio::ThemedIcon::new(name).upcast()
}

fn entries() -> Vec<Entry> {
    let home = glib::home_dir();
    let xdg = |dir: glib::UserDirectory, fallback: &str| -> PathBuf {
        match glib::user_special_dir(dir) {
            // XDG sets unconfigured folders to $HOME itself; ignore those.
            Some(path) if path != home => path,
            _ => home.join(fallback),
        }
    };
    let place = |key: &'static str, icon: &str, file: gio::File| Entry {
        label: PLACES
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(key, |(_, l)| l)
            .to_owned(),
        icon: themed(icon),
        file: Some(file),
        kind: Kind::Place(key),
        section: 0,
    };
    let mut out = vec![
        place(
            "recent",
            "document-open-recent-symbolic",
            gio::File::for_uri("recent:///"),
        ),
        place(
            "starred",
            "starred-symbolic",
            gio::File::for_uri(STARRED_URI),
        ),
        place("home", "user-home-symbolic", gio::File::for_path(&home)),
        place(
            "documents",
            "folder-documents-symbolic",
            gio::File::for_path(xdg(glib::UserDirectory::Documents, "Documents")),
        ),
        place(
            "downloads",
            "folder-download-symbolic",
            gio::File::for_path(xdg(glib::UserDirectory::Downloads, "Downloads")),
        ),
        place(
            "pictures",
            "folder-pictures-symbolic",
            gio::File::for_path(xdg(glib::UserDirectory::Pictures, "Pictures")),
        ),
        place(
            "music",
            "folder-music-symbolic",
            gio::File::for_path(xdg(glib::UserDirectory::Music, "Music")),
        ),
        place(
            "videos",
            "folder-videos-symbolic",
            gio::File::for_path(xdg(glib::UserDirectory::Videos, "Videos")),
        ),
    ];
    for (i, b) in places::bookmarks().into_iter().enumerate() {
        let file = gio::File::for_uri(&b.uri);
        let label = b.label.clone().unwrap_or_else(|| {
            file.basename()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| file.parse_name().to_string())
        });
        let icon = if file.path().is_some() {
            "folder-symbolic"
        } else {
            "folder-remote-symbolic"
        };
        out.push(Entry {
            label,
            icon: themed(icon),
            file: Some(file),
            kind: Kind::Bookmark(i),
            section: 1,
        });
    }
    out.push(Entry {
        section: 2,
        ..place(
            "computer",
            "drive-harddisk-symbolic",
            gio::File::for_path("/"),
        )
    });
    out.push(Entry {
        section: 2,
        ..place(
            "network",
            "network-workgroup-symbolic",
            gio::File::for_uri("network:///"),
        )
    });
    for device in places::devices() {
        match device {
            Device::Mount(mount) => out.push(Entry {
                label: mount.name().to_string(),
                icon: mount.symbolic_icon(),
                file: Some(mount.root()),
                kind: Kind::Mount(mount),
                section: 2,
            }),
            Device::Volume(volume) => out.push(Entry {
                label: volume.name().to_string(),
                icon: volume.symbolic_icon(),
                file: None,
                kind: Kind::Volume(volume),
                section: 2,
            }),
        }
    }
    out.push(Entry {
        section: BOTTOM,
        ..place(
            "trash",
            "user-trash-symbolic",
            gio::File::for_uri("trash:///"),
        )
    });
    out.retain(|e| !matches!(e.kind, Kind::Place(key) if is_hidden(key)));
    out
}
