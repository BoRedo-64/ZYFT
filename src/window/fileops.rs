//! File operations in the window: selection status, rename, new folder,
//! cut/copy/paste, trash + undo, type to find, context menu, copy path and
//! open terminal. The planning logic lives in `zyft::ops`; the blocking
//! work runs in `gio::spawn_blocking` workers, never on the main thread.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use zyft::ops::exec::{self, Control, Mode};
use zyft::ops::trash;
use zyft::ops::{self, Resolution, Source};

use super::{title_for, ZyftWindow};
use crate::clipboard;
use crate::dialogs;
use crate::places;
use crate::view::list::ViewMode;
use crate::view::model;

/// Typed characters within this time form one search string.
const FIND_TIMEOUT: Duration = Duration::from_millis(1000);
/// Operations shorter than this never show the progress bar.
const PROGRESS_DELAY: Duration = Duration::from_millis(250);

/// Actions that depend on the selection or the current folder.
const ITEM_ACTIONS: &[&str] = &[
    "cut",
    "copy",
    "paste",
    "rename",
    "trash",
    "new-folder",
    "copy-path",
    "open-terminal",
    "undo",
    "redo",
    "show-menu",
    "clear-selection",
    "empty-trash",
    "open-in-new-tab",
    "open-in-new-window",
    "star",
    "unstar",
    "bookmark",
    "bookmark-selected",
    "properties",
    "compress",
    "extract-here",
    "preview",
    "copy-to-other-pane",
    "move-to-other-pane",
    "restore",
    "delete-permanently",
    "make-link",
];

thread_local! {
    /// Names that running pastes (any window) will create, per folder URI.
    static RESERVED: RefCell<HashMap<String, HashSet<OsString>>> = RefCell::default();
}

/// Holds names in `RESERVED` until dropped (the operation ended).
struct Reservation {
    dir: String,
    names: Vec<OsString>,
}

impl Reservation {
    fn new(dir: String, names: Vec<OsString>) -> Self {
        RESERVED.with(|r| {
            r.borrow_mut()
                .entry(dir.clone())
                .or_default()
                .extend(names.iter().cloned());
        });
        Self { dir, names }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        RESERVED.with(|r| {
            let mut r = r.borrow_mut();
            if let Some(set) = r.get_mut(&self.dir) {
                for n in &self.names {
                    set.remove(n);
                }
                if set.is_empty() {
                    r.remove(&self.dir);
                }
            }
        });
    }
}

/// Names other running pastes will create in `dir`.
fn reserved_in(dir: &str) -> HashSet<OsString> {
    RESERVED.with(|r| r.borrow().get(dir).cloned().unwrap_or_default())
}

/// One running file operation of this window.
pub(super) struct Running {
    pub(super) ctl: Arc<Control>,
    label: String,
    started: Instant,
    /// Its row in the operations list.
    row: gtk::Box,
    bar: gtk::ProgressBar,
    text: gtk::Label,
}

pub(super) struct OpsState {
    pub status_widgets: gtk::Box,
    progress_box: gtk::Box,
    progress_bar: gtk::ProgressBar,
    progress_label: gtk::Label,
    cancel_button: gtk::Button,
    /// Shown instead of Cancel while several operations run: opens the
    /// list of them, each with its own progress and Cancel.
    ops_button: gtk::MenuButton,
    ops_list: gtk::Box,
    /// Polls progress while anything runs.
    poll: RefCell<Option<glib::SourceId>>,
    find_label: gtk::Label,
    pub(super) running: RefCell<Vec<Running>>,
    /// Original paths of the last batch moved to the trash from this window.
    find_buffer: RefCell<String>,
    find_time: Cell<Option<Instant>>,
    actions: HashMap<&'static str, gio::SimpleAction>,
    pub item_menu: gio::Menu,
    pub background_menu: gio::Menu,
    /// Right click on empty space in the Trash (and on the Trash place).
    pub trash_menu: gio::Menu,
    /// Holds the Scripts submenu while there are scripts.
    pub scripts_section: gio::Menu,
    /// New Document submenu, filled from the templates folder on open.
    pub templates_menu: gio::Menu,
    /// Right click on items in the Trash view.
    pub trash_item_menu: gio::Menu,
    /// "Empty Trash" in the status bar, shown while viewing the Trash.
    empty_trash_button: gtk::Button,
    selection_scheduled: Cell<bool>,
    /// A popover inside the list (rename) is open. Its key events pass
    /// through the list's controllers, which must leave them alone.
    rename_open: Cell<bool>,
}

impl OpsState {
    pub fn new() -> Self {
        let progress_label = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::Middle)
            .width_chars(12)
            .max_width_chars(40)
            .build();
        let progress_bar = gtk::ProgressBar::builder()
            .valign(gtk::Align::Center)
            .width_request(160)
            .build();
        let cancel_button = gtk::Button::from_icon_name("process-stop-symbolic");
        cancel_button.set_tooltip_text(Some("Cancel"));
        cancel_button.add_css_class("flat");
        let ops_list = gtk::Box::new(gtk::Orientation::Vertical, 10);
        ops_list.set_margin_top(6);
        ops_list.set_margin_bottom(6);
        ops_list.set_margin_start(6);
        ops_list.set_margin_end(6);
        let ops_button = gtk::MenuButton::builder()
            .icon_name("view-list-symbolic")
            .tooltip_text("Show operations")
            .popover(&gtk::Popover::builder().child(&ops_list).build())
            .visible(false)
            .build();
        ops_button.add_css_class("flat");
        let progress_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        progress_box.append(&progress_label);
        progress_box.append(&progress_bar);
        progress_box.append(&cancel_button);
        progress_box.append(&ops_button);
        progress_box.set_visible(false);

        let find_label = gtk::Label::new(None);
        find_label.add_css_class("dim-label");
        find_label.set_visible(false);

        let empty_trash_button = gtk::Button::with_label("Empty Trash…");
        empty_trash_button.set_action_name(Some("win.empty-trash"));
        empty_trash_button.add_css_class("flat");
        empty_trash_button.set_visible(false);

        let status_widgets = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        status_widgets.append(&progress_box);
        status_widgets.append(&find_label);
        status_widgets.append(&empty_trash_button);

        let actions = ITEM_ACTIONS
            .iter()
            .map(|name| (*name, gio::SimpleAction::new(name, None)))
            .collect();

        let item_menu = gio::Menu::new();
        let section = |items: &[(&str, &str)]| {
            let m = gio::Menu::new();
            for (label, action) in items {
                m.append(Some(label), Some(action));
            }
            m
        };
        // Items that only make sense sometimes hide while disabled.
        let optional = |items: &[(&str, &str)]| {
            let m = gio::Menu::new();
            for (label, action) in items {
                let item = gio::MenuItem::new(Some(label), Some(action));
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
                m.append_item(&item);
            }
            m
        };
        let open = section(&[
            ("Open", "win.open"),
            ("Open in New Tab", "win.open-in-new-tab"),
            ("Open in New Window", "win.open-in-new-window"),
            ("Open With…", "win.open-with"),
        ]);
        let open_more = optional(&[
            ("Open Item Location", "win.open-item-location"),
            ("Open as Administrator", "win.open-as-admin"),
        ]);
        for i in 0..open_more.n_items() {
            open.append_item(&gio::MenuItem::from_model(&open_more, i));
        }
        item_menu.append_section(None, &open);
        item_menu.append_section(
            None,
            &section(&[
                ("Cut", "win.cut"),
                ("Copy", "win.copy"),
                ("Paste", "win.paste"),
                ("Copy to…", "win.copy-to"),
                ("Move to…", "win.move-to"),
            ]),
        );
        // Only while the tab is split (hidden while the actions are off).
        let other_pane = gio::Menu::new();
        for (label, action) in [
            ("Copy to Other Pane", "win.copy-to-other-pane"),
            ("Move to Other Pane", "win.move-to-other-pane"),
        ] {
            let item = gio::MenuItem::new(Some(label), Some(action));
            item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
            other_pane.append_item(&item);
        }
        item_menu.append_section(None, &other_pane);
        item_menu.append_section(
            None,
            &section(&[
                ("Rename…", "win.rename"),
                ("Make Link", "win.make-link"),
                ("Move to Trash", "win.trash"),
            ]),
        );
        item_menu.append_section(
            None,
            &section(&[
                ("Compress…", "win.compress"),
                ("Extract Here", "win.extract-here"),
            ]),
        );
        item_menu.append_section(
            None,
            &optional(&[
                ("Set as Wallpaper", "win.set-wallpaper"),
                ("Mount Disk Image", "win.mount-image"),
            ]),
        );
        let scripts_section = gio::Menu::new();
        item_menu.append_section(None, &scripts_section);
        item_menu.append_section(
            None,
            &section(&[
                ("Star", "win.star"),
                ("Unstar", "win.unstar"),
                ("Add to Bookmarks", "win.bookmark-selected"),
            ]),
        );
        item_menu.append_section(None, &section(&[("Properties", "win.properties")]));
        item_menu.append_section(
            None,
            &section(&[
                ("New Folder", "win.new-folder"),
                ("Copy Path", "win.copy-path"),
                ("Open Terminal Here", "win.open-terminal"),
            ]),
        );
        let background_menu = gio::Menu::new();
        background_menu.append_section(None, &section(&[("Paste", "win.paste")]));
        let templates_menu = gio::Menu::new();
        let create = section(&[("New Folder", "win.new-folder")]);
        create.append_submenu(Some("New Document"), &templates_menu);
        create.append(Some("Copy Path"), Some("win.copy-path"));
        create.append(Some("Open Terminal Here"), Some("win.open-terminal"));
        background_menu.append_section(None, &create);
        background_menu.append_section(None, &scripts_section);
        background_menu.append_section(
            None,
            &optional(&[("Open as Administrator", "win.open-as-admin")]),
        );
        background_menu.append_section(
            None,
            &section(&[
                ("Bookmark This Folder", "win.bookmark"),
                ("Properties", "win.properties"),
            ]),
        );

        let trash_menu = gio::Menu::new();
        trash_menu.append(Some("Empty Trash…"), Some("win.empty-trash"));
        let trash_item_menu = gio::Menu::new();
        trash_item_menu.append_section(
            None,
            &section(&[
                ("Restore", "win.restore"),
                ("Delete Permanently…", "win.delete-permanently"),
            ]),
        );
        trash_item_menu.append_section(None, &section(&[("Empty Trash…", "win.empty-trash")]));

        Self {
            status_widgets,
            progress_box,
            progress_bar,
            progress_label,
            cancel_button,
            ops_button,
            ops_list,
            poll: RefCell::new(None),
            find_label,
            running: RefCell::default(),
            find_buffer: RefCell::new(String::new()),
            find_time: Cell::new(None),
            actions,
            item_menu,
            background_menu,
            trash_menu,
            trash_item_menu,
            templates_menu,
            scripts_section,
            empty_trash_button,
            selection_scheduled: Cell::new(false),
            rename_open: Cell::new(false),
        }
    }

    fn action(&self, name: &str) -> Option<&gio::SimpleAction> {
        self.actions.get(name)
    }
}

/// Selected items, read once.
pub(super) struct Selected {
    pub(super) infos: Vec<gio::FileInfo>,
    pub(super) files: Vec<gio::File>,
}

impl ZyftWindow {
    pub(super) fn install_file_actions(self: &Rc<Self>) {
        type Handler = fn(&Rc<ZyftWindow>);
        let handlers: [(&str, Handler); 28] = [
            ("cut", |w| w.copy_selection(true)),
            ("copy", |w| w.copy_selection(false)),
            ("paste", Self::paste),
            ("rename", Self::start_rename_selected),
            ("trash", Self::trash_selected),
            ("new-folder", Self::new_folder),
            ("copy-path", Self::copy_path),
            ("open-terminal", Self::open_terminal),
            ("undo", Self::undo_last),
            ("redo", Self::redo_last),
            ("show-menu", Self::show_menu_from_keyboard),
            ("clear-selection", |w| {
                w.model.selection.unselect_all();
            }),
            ("empty-trash", Self::empty_trash),
            ("open-in-new-tab", |w| w.open_selected_folders(true, false)),
            ("open-in-new-window", |w| {
                w.open_selected_folders(false, false)
            }),
            ("star", |w| w.star_selected(true)),
            ("unstar", |w| w.star_selected(false)),
            ("bookmark", Self::toggle_bookmark),
            ("bookmark-selected", Self::bookmark_selected),
            ("properties", Self::show_properties),
            ("compress", Self::compress_selected),
            ("extract-here", Self::extract_selected),
            ("preview", Self::toggle_preview),
            ("copy-to-other-pane", |w| w.send_to_other_pane(false)),
            ("move-to-other-pane", |w| w.send_to_other_pane(true)),
            ("restore", Self::restore_selected),
            ("delete-permanently", Self::delete_selected_permanently),
            ("make-link", Self::make_links),
        ];
        for (name, handler) in handlers {
            let Some(action) = self.ops.action(name) else {
                continue;
            };
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    handler(&this);
                }
            });
            self.add_action(action);
        }

        // Escape clears the selection, Menu / Shift+F10 opens the menu: on
        // the list only, so they never steal keys from entries.
        self.list.add_view_controller(|| {
            let keys = gtk::ShortcutController::new();
            for (trigger, action) in [
                ("Escape", "win.clear-selection"),
                ("Menu", "win.show-menu"),
                ("<Shift>F10", "win.show-menu"),
            ] {
                keys.add_shortcut(gtk::Shortcut::new(
                    gtk::ShortcutTrigger::parse_string(trigger),
                    Some(gtk::NamedAction::new(action)),
                ));
            }
            keys
        });

        let weak = Rc::downgrade(self);
        self.ops.cancel_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Some(op) = this.ops.running.borrow().first() {
                    op.ctl.cancel.cancel();
                    this.ops.progress_label.set_text("Cancelling…");
                }
            }
        });

        // Selection: status bar summary and action states, coalesced.
        let weak = Rc::downgrade(self);
        self.model
            .selection
            .connect_selection_changed(move |_, _, _| {
                if let Some(this) = weak.upgrade() {
                    this.schedule_selection_update();
                }
            });
        let weak = Rc::downgrade(self);
        self.model.sorted.connect_items_changed(move |_, _, _, _| {
            if let Some(this) = weak.upgrade() {
                this.schedule_selection_update();
            }
        });

        self.install_type_to_find();
        self.update_item_actions();
    }

    // ---------------------------------------------------------------------
    // Selection

    fn schedule_selection_update(self: &Rc<Self>) {
        if self.ops.selection_scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = weak.upgrade() {
                this.ops.selection_scheduled.set(false);
                this.update_item_actions();
            }
        });
    }

    /// Updates the status bar selection summary and enables the actions
    /// that apply to the current selection and folder.
    pub(super) fn update_item_actions(&self) {
        let infos = self.selected_infos();
        let (mut files, mut folders, mut bytes) = (0usize, 0usize, 0u64);
        for info in &infos {
            if model::is_dir(info) {
                folders += 1;
            } else {
                files += 1;
                bytes += u64::try_from(info.size()).unwrap_or(0);
            }
        }
        self.selection_info
            .set_text(&ops::selection_summary(files, folders, bytes, |b| {
                glib::format_size(b).to_string()
            }));

        let location = self.location.borrow().clone();
        let local = location.path().is_some();
        // Items can be real files even where the folder is not (Recent,
        // Starred, search results).
        let items_local = infos
            .iter()
            .all(|i| model::file_of(i, &location).path().is_some());
        let any = !infos.is_empty();
        let set = |name: &str, on: bool| {
            if let Some(a) = self.ops.action(name) {
                a.set_enabled(on);
            }
        };
        self.open_action.set_enabled(any);
        self.open_with_action
            .set_enabled(infos.len() == 1 && !model::is_dir(&infos[0]));
        set("copy", any);
        set("cut", any && items_local);
        let split = self.other_pane().is_some();
        set("copy-to-other-pane", split && any);
        set("move-to-other-pane", split && any && items_local);
        let searching = self.model.is_searching();
        set("make-link", any && local && items_local && !searching);
        if let Some(a) = self
            .actions
            .borrow()
            .iter()
            .find(|a| a.name() == "new-document")
        {
            a.set_enabled(local && !searching);
        }
        self.update_extra_actions(&infos);
        let in_trash = is_trash_root(&location);
        set("restore", in_trash && any);
        set("delete-permanently", in_trash && any);
        // Batch rename and compress work on names in the current folder:
        // not for items inside an expanded subfolder.
        let all_here = infos.iter().all(|i| {
            model::file_of(i, &location)
                .parent()
                .is_some_and(|p| p.equal(&location))
        });
        set(
            "rename",
            (infos.len() == 1 && items_local)
                || (infos.len() > 1 && local && all_here && !self.model.is_searching()),
        );
        set("trash", any && items_local);
        let starred: Vec<bool> = infos
            .iter()
            .map(|i| places::is_starred(&model::file_of(i, &location).uri()))
            .collect();
        set("star", any && items_local && starred.iter().any(|s| !s));
        set("unstar", starred.iter().any(|s| *s));
        set("bookmark", true);
        set(
            "compress",
            any && local && all_here && !self.model.is_searching(),
        );
        set(
            "extract-here",
            items_local && Self::selection_is_archives(&infos),
        );
        set("properties", !is_virtual_location(&location) || any);
        set("bookmark-selected", any && infos.iter().all(model::is_dir));
        set("paste", local);
        set("new-folder", local);
        set("open-terminal", local);
        set("undo", crate::undo::can(true));
        set("redo", crate::undo::can(false));
        set("empty-trash", true);
        let folders = !infos.is_empty() && infos.iter().all(model::is_dir);
        set("open-in-new-tab", folders);
        set("open-in-new-window", folders);
        self.ops
            .empty_trash_button
            .set_visible(is_trash_root(&location));
    }

    /// Copies or moves the selection into the other pane's folder.
    fn send_to_other_pane(self: &Rc<Self>, cut: bool) {
        let Some(other) = self.other_pane() else {
            return;
        };
        let dest = other.location.borrow().clone();
        if dest.equal(&*self.location.borrow()) {
            self.show_info("Both panes show the same folder");
            return;
        }
        self.drop_files(self.selected().files, dest, Some(cut));
    }

    pub(super) fn selected(&self) -> Selected {
        let infos = self.selected_infos();
        let dir = self.location.borrow().clone();
        let files = infos.iter().map(|i| model::file_of(i, &dir)).collect();
        Selected { infos, files }
    }

    /// Selects the items with these names once they are in the sorted
    /// model, focusing the first. Optionally starts renaming it.
    /// Retries on idle for a short while (the monitor or a re-sort may
    /// still be pending).
    pub(super) fn select_names(self: &Rc<Self>, names: Vec<OsString>, then_rename: bool) {
        self.select_names_attempt(names, then_rename, 0);
    }

    fn select_names_attempt(
        self: &Rc<Self>,
        names: Vec<OsString>,
        then_rename: bool,
        attempt: u32,
    ) {
        let weak = Rc::downgrade(self);
        let delay = Duration::from_millis(if attempt == 0 { 0 } else { 50 });
        glib::timeout_add_local_once(delay, move || {
            let Some(this) = weak.upgrade() else { return };
            let model = &this.model;
            let busy = model.is_loading()
                || model.sort_model.pending() > 0
                || model.filtered.pending() > 0;
            let wanted: HashSet<&OsStr> = names.iter().map(OsString::as_os_str).collect();
            let mut found = Vec::new();
            if !busy {
                let n = model.sorted.n_items();
                for i in 0..n {
                    // Items of the folder itself, not of expanded subfolders.
                    if model.sorted.row(i).is_some_and(|r| r.depth() > 0) {
                        continue;
                    }
                    if let Some(info) = model.sorted.item(i).and_downcast::<gio::FileInfo>() {
                        if wanted.contains(info.name().as_os_str()) {
                            found.push(i);
                        }
                    }
                }
            }
            if found.len() < names.len() && attempt < 40 {
                // Not all there yet (or filtered out: hidden files).
                if busy || found.is_empty() || attempt < 10 {
                    this.select_names_attempt(names, then_rename, attempt + 1);
                    return;
                }
            }
            let Some(&first) = found.first() else { return };
            let selected = gtk::Bitset::new_empty();
            for &p in &found {
                selected.add(p);
            }
            let all = gtk::Bitset::new_range(0, model.sorted.n_items());
            model.selection.set_selection(&selected, &all);
            this.list.user_moved_flag().set(true);
            this.list.scroll_to(first, gtk::ListScrollFlags::FOCUS);
            if then_rename {
                this.start_rename_at(first);
            }
        });
    }

    /// Queries files just created in the current folder and adds them to
    /// the list right away (the monitor would add them a moment later),
    /// then selects them.
    pub(super) fn add_and_select(self: &Rc<Self>, names: Vec<OsString>, then_rename: bool) {
        if names.is_empty() {
            return;
        }
        let dir = self.location.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut infos = Vec::new();
            for name in &names {
                let file = dir.child(name);
                if let Ok(info) = file
                    .query_info_future(
                        model::LIST_ATTRIBUTES,
                        gio::FileQueryInfoFlags::NONE,
                        glib::Priority::DEFAULT,
                    )
                    .await
                {
                    info.set_attribute_object("standard::file", &file);
                    infos.push((info, file));
                }
            }
            let Some(this) = weak.upgrade() else { return };
            if !this.location.borrow().equal(&dir) || this.model.is_loading() {
                return;
            }
            let mut new = Vec::new();
            for (info, file) in infos {
                match this.model.update_info(&info, &file) {
                    Some(item) => this.list.refresh_row(&item),
                    None => new.push(info),
                }
            }
            this.model.append(new);
            this.select_names(names, then_rename);
        });
    }

    // ---------------------------------------------------------------------
    // Rename and new folder

    fn start_rename_selected(self: &Rc<Self>) {
        let selection = self.model.selection.selection();
        if selection.size() > 1 {
            self.start_batch_rename();
            return;
        }
        if selection.size() != 1 {
            return;
        }
        let pos = selection.minimum();
        self.list.scroll_to(pos, gtk::ListScrollFlags::FOCUS);
        let weak = Rc::downgrade(self);
        // After the scroll, so the row widget exists.
        glib::idle_add_local_once(move || {
            if let Some(this) = weak.upgrade() {
                this.start_rename_at(pos);
            }
        });
    }

    /// Shows the rename popover for the item at `pos`, with the name
    /// minus its extension preselected.
    fn start_rename_at(self: &Rc<Self>, pos: u32) {
        if self.ops.rename_open.get() {
            return;
        }
        let Some(info) = self.model.sorted.item(pos).and_downcast::<gio::FileInfo>() else {
            return;
        };
        let dir = self.location.borrow().clone();
        let file = model::file_of(&info, &dir);
        let old_name = info.name().into_os_string();
        let old_text = info.display_name().to_string();
        let is_dir = model::is_dir(&info);

        let popover = gtk::Popover::new();
        popover.set_position(gtk::PositionType::Bottom);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let heading = gtk::Label::new(Some(if is_dir { "Folder name" } else { "File name" }));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        let entry = gtk::Entry::builder()
            .text(&old_text)
            .width_chars(32)
            .activates_default(false)
            .build();
        // Always present (blank when valid): resizing an open popover
        // makes it close on Wayland.
        let error = gtk::Label::new(Some(" "));
        error.set_xalign(0.0);
        error.set_ellipsize(pango::EllipsizeMode::End);
        error.set_width_chars(1);
        error.add_css_class("error");
        let button = gtk::Button::with_label("Rename");
        button.add_css_class("suggested-action");
        button.set_halign(gtk::Align::End);
        content.append(&heading);
        content.append(&entry);
        content.append(&error);
        content.append(&button);
        popover.set_child(Some(&content));
        popover.set_parent(&self.list.widget);
        let grid = self.list.mode() == ViewMode::Grid;
        let rect = self
            .list
            .row_bounds(pos)
            .map(|b| {
                if grid {
                    gdk::Rectangle::new(
                        b.x() as i32,
                        b.y() as i32,
                        b.width() as i32,
                        b.height() as i32,
                    )
                } else {
                    gdk::Rectangle::new(b.x() as i32 + 24, b.y() as i32, 200, b.height() as i32)
                }
            })
            .unwrap_or_else(|| gdk::Rectangle::new(24, 24, 1, 1));
        popover.set_pointing_to(Some(&rect));

        // Live validation while typing.
        let validate = {
            let (this, old_text) = (Rc::downgrade(self), old_text.clone());
            move |text: &str| -> Result<bool, ops::NameError> {
                let Some(this) = this.upgrade() else {
                    return Ok(false);
                };
                ops::validate_name(text, Some(&old_text), |n| {
                    this.model.contains(OsStr::new(n))
                })
            }
        };
        let validate = Rc::new(validate);
        {
            let (validate, error, button) = (validate.clone(), error.clone(), button.clone());
            entry.connect_changed(move |entry| {
                let result = validate(&entry.text());
                match &result {
                    Err(e) => error.set_text(&e.to_string()),
                    Ok(_) => error.set_text(" "),
                }
                error.set_tooltip_text(result.as_ref().err().map(|e| e.to_string()).as_deref());
                button.set_sensitive(result.is_ok());
            });
        }

        let submit = {
            let (this, popover, entry, error) = (
                Rc::downgrade(self),
                popover.clone(),
                entry.clone(),
                error.clone(),
            );
            move || {
                let Some(this) = this.upgrade() else { return };
                let text = entry.text().to_string();
                match validate(&text) {
                    Err(e) => error.set_text(&e.to_string()),
                    Ok(false) => popover.popdown(),
                    Ok(true) => {
                        popover.popdown();
                        this.rename(file.clone(), old_name.clone(), text);
                    }
                }
            }
        };
        let submit = Rc::new(submit);
        let s = submit.clone();
        entry.connect_activate(move |_| s());
        button.connect_clicked(move |_| submit());

        let weak = Rc::downgrade(self);
        popover.connect_closed(move |popover| {
            let popover = popover.clone();
            let weak = weak.clone();
            if let Some(this) = weak.upgrade() {
                this.ops.rename_open.set(false);
            }
            glib::idle_add_local_once(move || {
                popover.unparent();
                if let Some(this) = weak.upgrade() {
                    this.refocus_view_if_lost();
                }
            });
        });

        self.ops.rename_open.set(true);
        popover.popup();
        entry.grab_focus();
        let len = ops::rename_selection_len(&old_text, is_dir);
        entry.select_region(0, i32::try_from(len).unwrap_or(-1));
    }

    fn rename(self: &Rc<Self>, file: gio::File, old_name: OsString, new_text: String) {
        let dir = self.location.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // GIO refuses (EXISTS) if the name got taken meanwhile.
            let result = file
                .set_display_name_future(&new_text, glib::Priority::DEFAULT)
                .await;
            let Some(this) = weak.upgrade() else { return };
            match result {
                Ok(new_file) => {
                    tracing::info!(from = ?old_name, to = %new_text, "renamed");
                    // The item's own folder (search results live elsewhere).
                    if let (Some(new_name), Some(parent)) = (new_file.basename(), file.parent()) {
                        crate::undo::record(crate::undo::Op::Renamed {
                            dir: parent.uri().to_string(),
                            pairs: vec![(
                                old_name.to_string_lossy().into_owned(),
                                new_name.to_string_lossy().into_owned(),
                            )],
                        });
                    }
                    if this.location.borrow().equal(&dir) {
                        this.model.remove_names(&HashSet::from([old_name]));
                        if let Some(name) = new_file.basename() {
                            this.add_and_select(vec![name.into_os_string()], false);
                        }
                    }
                }
                Err(err) => {
                    let msg = format!("Cannot rename “{}”: {}", title_for(&file), err.message());
                    this.report_error(&msg);
                }
            }
        });
    }

    fn new_folder(self: &Rc<Self>) {
        let dir = self.location.borrow().clone();
        if dir.path().is_none() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut taken: HashSet<OsString> = match weak.upgrade() {
                Some(this) => this.model.names(),
                None => return,
            };
            for _ in 0..10 {
                let name = ops::unique_name(OsStr::new("New Folder"), true, |n| taken.contains(n));
                let result = dir
                    .child(&name)
                    .make_directory_future(glib::Priority::DEFAULT)
                    .await;
                let Some(this) = weak.upgrade() else { return };
                match result {
                    Ok(()) => {
                        crate::undo::record(crate::undo::Op::NewFolder(
                            dir.child(&name).uri().to_string(),
                        ));
                        if this.location.borrow().equal(&dir) {
                            this.add_and_select(vec![name], true);
                        }
                        return;
                    }
                    // Created by someone else meanwhile (or not listed yet).
                    Err(e) if e.matches(gio::IOErrorEnum::Exists) => {
                        taken.insert(name);
                    }
                    Err(e) => {
                        this.report_error(&format!("Cannot create folder: {}", e.message()));
                        return;
                    }
                }
            }
        });
    }

    // ---------------------------------------------------------------------
    // Clipboard

    fn copy_selection(self: &Rc<Self>, cut: bool) {
        let selected = self.selected();
        if selected.files.is_empty() {
            return;
        }
        clipboard::set_files(&self.window.clipboard(), &selected.files, cut);
        let n = selected.files.len();
        let what = if n == 1 {
            format!("“{}”", selected.infos[0].display_name())
        } else {
            format!("{n} items")
        };
        self.show_info(&format!("{} {what}", if cut { "Cut" } else { "Copied" }));
    }

    fn copy_path(self: &Rc<Self>) {
        let selected = self.selected();
        let text = if selected.files.is_empty() {
            self.location.borrow().parse_name().to_string()
        } else {
            selected
                .files
                .iter()
                .map(|f| f.parse_name().to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        clipboard::set_text(&self.window.clipboard(), &text);
        self.show_info("Copied path");
    }

    fn paste(self: &Rc<Self>) {
        let dest = self.location.borrow().clone();
        if dest.path().is_none() {
            self.show_info("Cannot paste here");
            return;
        }
        let weak = Rc::downgrade(self);
        let clip = self.window.clipboard();
        glib::spawn_future_local(async move {
            let Some((files, cut)) = clipboard::read_files(&clip).await else {
                if let Some(this) = weak.upgrade() {
                    this.show_info("Nothing to paste");
                }
                return;
            };
            if let Some(this) = weak.upgrade() {
                this.paste_files(files, cut, dest, true).await;
            }
        });
    }

    /// Copies or moves (`cut`) `files` into `dest`, asking about conflicts.
    /// `from_clipboard`: a finished cut empties the clipboard.
    pub(super) async fn paste_files(
        self: &Rc<Self>,
        files: Vec<gio::File>,
        cut: bool,
        dest: gio::File,
        from_clipboard: bool,
    ) {
        let mode = if cut { Mode::Move } else { Mode::Copy };
        let mut errors = Vec::new();

        // Sources: name and kind, links not followed.
        let mut sources = Vec::new();
        let mut source_files = Vec::new();
        for file in files {
            if cut && file.parent().is_some_and(|p| p.equal(&dest)) {
                continue; // cut and pasted in the same folder: nothing to do
            }
            match file
                .query_info_future(
                    "standard::name,standard::type",
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    glib::Priority::DEFAULT,
                )
                .await
            {
                Ok(info) => {
                    sources.push(Source {
                        name: info.name().into_os_string(),
                        is_dir: info.file_type() == gio::FileType::Directory,
                    });
                    source_files.push(file);
                }
                Err(e) => errors.push(format!("“{}”: {}", title_for(&file), e.message())),
            }
        }

        // Names taken in the destination: the listing (if it is the current
        // folder) plus a direct check of every source name.
        let mut existing: HashSet<OsString> = HashSet::new();
        if self.location.borrow().equal(&dest) {
            existing = self.model.names();
        }
        for s in &sources {
            if !existing.contains(&s.name) {
                let taken = dest
                    .child(&s.name)
                    .query_info_future(
                        "standard::type",
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        glib::Priority::DEFAULT,
                    )
                    .await
                    .is_ok();
                if taken {
                    existing.insert(s.name.clone());
                }
            }
        }

        // Names a paste still running will create count as taken too, so
        // two quick pastes never pick the same new name.
        existing.extend(reserved_in(&dest.uri()));

        // Conflicts: copies into the source's own folder get a new name
        // without asking; others ask (with "apply to all").
        let mut resolutions = HashMap::new();
        let mut ask = Vec::new();
        for i in ops::conflicts(&sources, &existing) {
            if source_files[i].parent().is_some_and(|p| p.equal(&dest)) {
                resolutions.insert(i, Resolution::KeepBoth);
            } else {
                ask.push(i);
            }
        }
        let mut apply_all: Option<Resolution> = None;
        for (k, &i) in ask.iter().enumerate() {
            if let Some(r) = apply_all {
                resolutions.insert(i, r);
                continue;
            }
            let answer = dialogs::ask_conflict(
                self.window.upcast_ref(),
                &sources[i].name.to_string_lossy(),
                &title_for(&dest),
                sources[i].is_dir,
                ask.len() - k - 1,
                &dest.child(&sources[i].name),
                &source_files[i],
            )
            .await;
            let Some((resolution, all)) = answer else {
                self.show_info("Paste cancelled");
                return;
            };
            resolutions.insert(i, resolution);
            if all {
                apply_all = Some(resolution);
            }
        }

        // Planned again here: dialogs above may have taken a while.
        existing.extend(reserved_in(&dest.uri()));
        let planned = ops::plan(&sources, &existing, &resolutions);
        let dest_uri = dest.uri().to_string();
        let _reserved = Reservation::new(
            dest_uri.clone(),
            planned.iter().map(|p| p.dest_name.clone()).collect(),
        );
        let items: Vec<exec::Item> = planned
            .iter()
            .map(|p| exec::Item {
                src_uri: source_files[p.index].uri().to_string(),
                dest_dir_uri: dest_uri.clone(),
                dest_name: p.dest_name.clone(),
                replace: p.replace,
            })
            .collect();
        if items.is_empty() {
            if !errors.is_empty() {
                dialogs::show_errors(
                    self.window.upcast_ref(),
                    "Some items could not be pasted",
                    &errors,
                );
            }
            return;
        }

        let label = format!(
            "{} {} item{}",
            if cut { "Moving" } else { "Copying" },
            items.len(),
            if items.len() == 1 { "" } else { "s" }
        );
        let Some(report) = self
            .run_operation(&label, move |ctl| exec::run(mode, &items, &ctl))
            .await
        else {
            return;
        };
        let op = if cut {
            crate::undo::Op::Moved(report.done.clone())
        } else {
            crate::undo::Op::Copied(report.done.clone())
        };
        crate::undo::record(op.with_replaced(report.replaced.clone()));
        errors.extend(report.errors);
        if from_clipboard && cut && errors.is_empty() && !report.cancelled {
            clipboard::clear_after_cut(&self.window.clipboard());
        }
        if report.cancelled {
            self.show_info("Cancelled");
        }
        if !errors.is_empty() {
            dialogs::show_errors(
                self.window.upcast_ref(),
                "Some items could not be pasted",
                &errors,
            );
        }
        if self.location.borrow().equal(&dest) {
            self.add_and_select(report.created, false);
        }
    }

    /// Runs `work` in a worker thread with progress and Cancel in the
    /// status bar. Several can run at once. Returns `None` if the worker
    /// panicked (reported).
    pub(super) async fn run_operation<R: Send + 'static>(
        self: &Rc<Self>,
        label: &str,
        work: impl FnOnce(Arc<Control>) -> R + Send + 'static,
    ) -> Option<R> {
        let ctl = Arc::new(Control::new());
        let started = Instant::now();

        // Its row in the operations list (shown with 2+ operations).
        let text = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::Middle)
            .max_width_chars(40)
            .build();
        let bar = gtk::ProgressBar::builder().width_request(220).build();
        let stop = gtk::Button::from_icon_name("process-stop-symbolic");
        stop.set_tooltip_text(Some("Cancel"));
        stop.add_css_class("flat");
        stop.set_valign(gtk::Align::Center);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        column.append(&text);
        column.append(&bar);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&column);
        row.append(&stop);
        let (c, t) = (ctl.clone(), text.clone());
        stop.connect_clicked(move |_| {
            c.cancel.cancel();
            t.set_text("Cancelling…");
        });
        self.ops.ops_list.append(&row);
        self.ops.running.borrow_mut().push(Running {
            ctl: ctl.clone(),
            label: label.to_owned(),
            started,
            row: row.clone(),
            bar,
            text,
        });
        self.update_item_actions();
        self.start_progress_poll();

        let worker_ctl = ctl.clone();
        let result = gio::spawn_blocking(move || work(worker_ctl)).await;
        self.ops
            .running
            .borrow_mut()
            .retain(|op| !Arc::ptr_eq(&op.ctl, &ctl));
        self.ops.ops_list.remove(&row);
        self.show_progress();
        self.update_item_actions();
        tracing::info!(
            op = label,
            ms = started.elapsed().as_millis() as u64,
            "operation done"
        );
        match result {
            Ok(r) => Some(r),
            Err(_) => {
                self.report_error(&format!("{label} failed unexpectedly"));
                None
            }
        }
    }

    /// One timer per window refreshes the progress while anything runs.
    fn start_progress_poll(self: &Rc<Self>) {
        if self.ops.poll.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.ops.running.borrow().is_empty() {
                this.ops.poll.take();
                return glib::ControlFlow::Break;
            }
            this.show_progress();
            glib::ControlFlow::Continue
        });
        self.ops.poll.replace(Some(id));
    }

    /// Status bar progress: one operation as before (label, bar, Cancel);
    /// several as "N operations" with their combined progress and a button
    /// listing each. Shown only once something has run for a moment.
    fn show_progress(&self) {
        let running = self.ops.running.borrow();
        let visible: Vec<&Running> = running
            .iter()
            .filter(|op| op.started.elapsed() >= PROGRESS_DELAY)
            .collect();
        if visible.is_empty() {
            self.ops.progress_box.set_visible(false);
            self.ops.progress_bar.set_fraction(0.0);
            self.ops.ops_button.popdown();
            return;
        }
        let mut total = 0.0;
        for op in running.iter() {
            let p = op
                .ctl
                .progress
                .lock()
                .map(|p| p.clone())
                .unwrap_or_default();
            op.bar.set_fraction(p.fraction());
            if !op.ctl.cancel.is_cancelled() {
                op.text.set_text(&if p.total_entries > 1 {
                    format!("{} ({} / {})", op.label, p.done_entries, p.total_entries)
                } else {
                    op.label.clone()
                });
                op.row.set_tooltip_text(Some(&p.current));
            }
            total += p.fraction();
        }
        self.ops
            .progress_bar
            .set_fraction(total / running.len() as f64);
        let single = running.len() == 1;
        self.ops.cancel_button.set_visible(single);
        self.ops.ops_button.set_visible(!single);
        if single {
            let op = &running[0];
            if !op.ctl.cancel.is_cancelled() {
                let p = op
                    .ctl
                    .progress
                    .lock()
                    .map(|p| p.clone())
                    .unwrap_or_default();
                let text = if p.total_entries > 1 {
                    format!("{} / {}", p.done_entries, p.total_entries)
                } else {
                    op.label.clone()
                };
                self.ops.progress_label.set_text(&text);
                self.ops
                    .progress_box
                    .set_tooltip_text(Some(&format!("{}\n{}", op.label, p.current)));
            }
        } else {
            self.ops
                .progress_label
                .set_text(&format!("{} operations", running.len()));
            self.ops.progress_box.set_tooltip_text(None);
        }
        if !self.ops.progress_box.is_visible() {
            self.notice.set_text("");
        }
        self.ops.progress_box.set_visible(true);
    }

    // ---------------------------------------------------------------------
    // Trash

    fn trash_selected(self: &Rc<Self>) {
        // In the Trash, Delete means delete for good (after asking).
        if is_trash_root(&self.location.borrow()) {
            self.delete_selected_permanently();
            return;
        }
        let selected = self.selected();
        self.trash_files(selected.files);
    }

    /// The selected items of the Trash view, with what identifies each one
    /// in the trash folders (asked from gvfsd-trash, a few at a time).
    async fn selected_trashed(&self) -> (Vec<trash::Trashed>, Vec<String>) {
        let mut items = Vec::new();
        let mut errors = Vec::new();
        for file in self.selected().files {
            match file
                .query_info_future(
                    "trash::orig-path,trash::deletion-date,standard::display-name",
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    glib::Priority::DEFAULT,
                )
                .await
            {
                Ok(info) => match info.attribute_byte_string("trash::orig-path") {
                    Some(orig) => items.push(trash::Trashed {
                        orig: std::path::PathBuf::from(orig.as_str()),
                        date: info
                            .attribute_string("trash::deletion-date")
                            .map(|d| d.to_string()),
                    }),
                    None => errors.push(format!(
                        "“{}”: its original location is unknown",
                        info.display_name()
                    )),
                },
                Err(e) => errors.push(format!("“{}”: {}", file.parse_name(), e.message())),
            }
        }
        (items, errors)
    }

    /// Restore (Trash view): puts the selected items back where they were.
    fn restore_selected(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(this) = weak.upgrade() else { return };
            let (items, mut errors) = this.selected_trashed().await;
            if !items.is_empty() {
                let Some(report) = this
                    .run_operation("Restoring from the trash", move |_| {
                        trash::restore_items(&items)
                    })
                    .await
                else {
                    return;
                };
                errors.extend(report.errors);
                let n = report.restored.len();
                crate::undo::record(crate::undo::Op::Restored(report.restored));
                if n > 0 {
                    this.show_info(&format!(
                        "Restored {n} item{} (Ctrl+Z to undo)",
                        if n == 1 { "" } else { "s" }
                    ));
                }
            }
            this.refresh();
            if !errors.is_empty() {
                dialogs::show_errors(
                    this.window.upcast_ref(),
                    "Some items were not restored",
                    &errors,
                );
            }
        });
    }

    /// Delete Permanently… (Trash view, or Delete there), after asking.
    fn delete_selected_permanently(self: &Rc<Self>) {
        let n = self.selected_infos().len();
        if n == 0 {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(this) = weak.upgrade() else { return };
            let body = format!(
                "{n} item{} will be permanently deleted. This cannot be undone.",
                if n == 1 { "" } else { "s" }
            );
            let parent = this.window.clone().upcast::<gtk::Window>();
            if !dialogs::confirm(&parent, "Delete permanently?", &body, "Delete").await {
                return;
            }
            let (items, mut errors) = this.selected_trashed().await;
            if !items.is_empty() {
                let Some(report) = this
                    .run_operation("Deleting from the trash", move |ctl| {
                        trash::delete_items(&items, &ctl)
                    })
                    .await
                else {
                    return;
                };
                errors.extend(report.errors);
                this.show_info(&format!(
                    "Deleted {} item{}",
                    report.deleted,
                    if report.deleted == 1 { "" } else { "s" }
                ));
            }
            this.refresh();
            if !errors.is_empty() {
                dialogs::show_errors(
                    this.window.upcast_ref(),
                    "Some items were not deleted",
                    &errors,
                );
            }
        });
    }

    /// Moves `files` to the trash (Delete, or a drop on the Trash place).
    pub(super) fn trash_files(self: &Rc<Self>, files: Vec<gio::File>) {
        if files.is_empty() {
            return;
        }
        let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        let n = uris.len();
        let dir = self.location.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(this) = weak.upgrade() else { return };
            let label = format!(
                "Moving {n} item{} to the trash",
                if n == 1 { "" } else { "s" }
            );
            let Some(report) = this
                .run_operation(&label, move |ctl| exec::trash(&uris, &ctl))
                .await
            else {
                return;
            };
            let count = report.trashed.len();
            if this.model.is_searching() {
                let gone = report
                    .trashed
                    .iter()
                    .map(|p| gio::File::for_path(p).uri().to_string())
                    .collect();
                this.model.remove_results(&gone);
            }
            if count > 0 {
                crate::undo::record(crate::undo::Op::Trashed(report.trashed));
                this.update_item_actions();
                this.show_info(&format!(
                    "Moved {count} item{} to the trash (Ctrl+Z to undo)",
                    if count == 1 { "" } else { "s" }
                ));
            }
            if !report.errors.is_empty() {
                dialogs::show_errors(
                    this.window.upcast_ref(),
                    "Some items could not be moved to the trash",
                    &report.errors,
                );
            }
            // Folders without a monitor (none here today) need a re-list.
            if this.location.borrow().equal(&dir) && this.monitor.borrow().is_none() {
                this.refresh();
            }
        });
    }

    fn star_selected(self: &Rc<Self>, on: bool) {
        let selected = self.selected();
        if selected.files.is_empty() {
            return;
        }
        let sink = self.error_sink();
        places::set_starred(&selected.files, on, move |m| sink(m));
        for info in &selected.infos {
            self.list.refresh_row(info);
        }
        if !on && self.location.borrow().uri() == crate::sidebar::STARRED_URI {
            let gone = selected.files.iter().map(|f| f.uri().to_string()).collect();
            self.model.remove_results(&gone);
            self.refocus_view_if_lost();
        }
        self.update_item_actions();
        let n = selected.files.len();
        self.show_info(&format!(
            "{} {n} item{}",
            if on { "Starred" } else { "Unstarred" },
            if n == 1 { "" } else { "s" }
        ));
    }

    /// Properties of the selection, or of the folder shown.
    fn show_properties(self: &Rc<Self>) {
        let mut files = self.selected().files;
        if files.is_empty() {
            let location = self.location.borrow().clone();
            if is_virtual_location(&location) {
                return;
            }
            files.push(location);
        }
        crate::properties::show(self.window.upcast_ref(), files);
    }

    /// Ctrl+D: bookmarks the current folder, or removes its bookmark.
    fn toggle_bookmark(self: &Rc<Self>) {
        let location = self.location.borrow().clone();
        if location.uri() == crate::sidebar::STARRED_URI || location.has_uri_scheme("recent") {
            return;
        }
        let on = !places::is_bookmarked(&location.uri());
        let sink = self.error_sink();
        places::set_bookmarked(&location, on, move |m| sink(m));
        self.show_info(if on {
            "Bookmark added"
        } else {
            "Bookmark removed"
        });
    }

    fn bookmark_selected(self: &Rc<Self>) {
        let selected = self.selected();
        for (info, file) in selected.infos.iter().zip(&selected.files) {
            if model::is_dir(info) {
                let sink = self.error_sink();
                places::set_bookmarked(file, true, move |m| sink(m));
            }
        }
        self.show_info("Bookmark added");
    }

    /// Asks, then permanently deletes everything in the trash. The only
    /// permanent delete in ZYFT, and only ever of what is already trashed.
    fn empty_trash(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(count) = gio::spawn_blocking(trash::count).await else {
                return;
            };
            let Some(this) = weak.upgrade() else { return };
            if count == 0 {
                this.show_info("The trash is already empty");
                return;
            }
            let body = format!(
                "{count} item{} will be permanently deleted. This cannot be undone.",
                if count == 1 { "" } else { "s" }
            );
            let parent = this.window.clone().upcast::<gtk::Window>();
            if !dialogs::confirm(&parent, "Empty the trash?", &body, "Empty Trash").await {
                return;
            }
            let Some(report) = this
                .run_operation("Emptying the trash", |ctl| trash::empty(&ctl))
                .await
            else {
                return;
            };
            // Trashed items are gone for good: nothing left to undo.
            crate::undo::forget_trashed();
            this.update_item_actions();
            if report.cancelled {
                this.show_info(&format!(
                    "Stopped: {} item{} deleted",
                    report.deleted,
                    if report.deleted == 1 { "" } else { "s" }
                ));
            } else if report.errors.is_empty() {
                this.show_info("Trash emptied");
            }
            if !report.errors.is_empty() {
                dialogs::show_errors(
                    this.window.upcast_ref(),
                    "Some items could not be deleted",
                    &report.errors,
                );
            }
            // The trash view has no folder monitor.
            if is_trash_root(&this.location.borrow()) {
                this.refresh();
            }
        });
    }

    // ---------------------------------------------------------------------
    // Terminal

    fn open_terminal(self: &Rc<Self>) {
        let Some(dir) = self.location.borrow().path() else {
            return;
        };
        let mut candidates: Vec<Vec<OsString>> = Vec::new();
        if let Some(term) = std::env::var_os("TERMINAL").filter(|t| !t.is_empty()) {
            match glib::shell_parse_argv(&term) {
                Ok(argv) if !argv.is_empty() => candidates.push(argv),
                _ => candidates.push(vec![term]),
            }
        }
        candidates.push(vec!["xdg-terminal-exec".into()]);
        candidates.push(vec!["alacritty".into()]);

        let mut last_error = String::new();
        for argv in candidates {
            let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
            launcher.set_cwd(&dir);
            // Terminals that ignore the working directory still get $PWD.
            launcher.setenv("PWD", &dir, true);
            let args: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
            match launcher.spawn(&args) {
                Ok(_) => {
                    tracing::info!(cmd = ?argv, dir = %dir.display(), "terminal started");
                    return;
                }
                Err(e) => {
                    tracing::debug!(cmd = ?argv, "cannot start terminal: {e}");
                    last_error = e.message().to_owned();
                }
            }
        }
        self.report_error(&format!("Cannot open a terminal: {last_error}"));
    }

    // ---------------------------------------------------------------------
    // Context menu

    /// Right click: on a row, selects it (unless already selected) and
    /// shows the item menu; on empty space, clears the selection and shows
    /// the folder menu.
    pub(super) fn show_context_menu(self: &Rc<Self>, row: Option<u32>, x: f64, y: f64) {
        let menu = match row {
            Some(pos) => {
                if !self.model.selection.is_selected(pos) {
                    self.model.selection.select_item(pos, true);
                }
                if is_trash_root(&self.location.borrow()) {
                    &self.trash_item_menu
                } else {
                    self.refresh_scripts_menu();
                    &self.context_menu
                }
            }
            None => {
                self.model.selection.unselect_all();
                if is_trash_root(&self.location.borrow()) {
                    &self.trash_menu
                } else {
                    self.refresh_templates_menu();
                    self.refresh_scripts_menu();
                    &self.folder_menu
                }
            }
        };
        self.update_item_actions();
        let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
        menu.set_pointing_to(Some(&at));
        menu.popup();
    }

    /// Menu key or Shift+F10: the menu for the selection, under the cursor
    /// row (or the folder menu when nothing is selected).
    fn show_menu_from_keyboard(self: &Rc<Self>) {
        let selection = self.model.selection.selection();
        if selection.is_empty() {
            self.show_context_menu(None, 40.0, 40.0);
            return;
        }
        let cursor = self
            .list
            .cursor_position(GtkWindowExt::focus(&self.window))
            .filter(|p| selection.contains(*p))
            .unwrap_or(selection.minimum());
        let (x, y) = self
            .list
            .row_bounds(cursor)
            .map(|b| (f64::from(b.x()) + 40.0, f64::from(b.y() + b.height())))
            .unwrap_or((40.0, 40.0));
        self.show_context_menu(Some(cursor), x, y);
    }

    // ---------------------------------------------------------------------
    // Type to find

    fn install_type_to_find(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            // Not while typing in a popover inside the list (rename) or
            // using the context menu.
            let in_popover = this.ops.rename_open.get()
                || this.context_menu.is_visible()
                || this.folder_menu.is_visible();
            let mods = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK;
            if in_popover || state.intersects(mods) {
                return glib::Propagation::Proceed;
            }
            // Space: quick preview, unless it continues a type-to-find.
            if key == gdk::Key::space && !this.finding() {
                this.toggle_preview();
                return glib::Propagation::Stop;
            }
            if this.type_to_find(key) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.list.widget.add_controller(keys);
    }

    /// True while a type-to-find search is being typed.
    fn finding(&self) -> bool {
        self.ops
            .find_time
            .get()
            .is_some_and(|t| t.elapsed() < FIND_TIMEOUT)
            && !self.ops.find_buffer.borrow().is_empty()
    }

    /// Handles one key for type-to-find. Returns true if it was used.
    fn type_to_find(self: &Rc<Self>, key: gdk::Key) -> bool {
        let fresh = self
            .ops
            .find_time
            .get()
            .is_some_and(|t| t.elapsed() < FIND_TIMEOUT);
        if !fresh {
            self.ops.find_buffer.borrow_mut().clear();
        }
        let typing = !self.ops.find_buffer.borrow().is_empty();
        if key == gdk::Key::BackSpace {
            if !typing {
                return false; // Backspace = go up
            }
            self.ops.find_buffer.borrow_mut().pop();
        } else {
            let Some(c) = key.to_unicode() else {
                return false;
            };
            // Space toggles selection unless it continues a search.
            if c.is_control() || (c == ' ' && !typing) {
                return false;
            }
            self.ops.find_buffer.borrow_mut().push(c);
        }
        self.ops.find_time.set(Some(Instant::now()));
        let typed = self.ops.find_buffer.borrow().clone();
        self.ops.find_label.set_text(&format!("Find: {typed}"));
        self.ops.find_label.set_visible(!typed.is_empty());
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(FIND_TIMEOUT, move || {
            if let Some(this) = weak.upgrade() {
                let expired = this
                    .ops
                    .find_time
                    .get()
                    .is_none_or(|t| t.elapsed() >= FIND_TIMEOUT);
                if expired {
                    this.ops.find_label.set_visible(false);
                }
            }
        });
        if typed.is_empty() {
            return true;
        }

        let n = self.model.sorted.n_items();
        let found = (0..n).find(|&i| {
            self.model
                .sorted
                .item(i)
                .and_downcast::<gio::FileInfo>()
                .is_some_and(|info| name_matches(&info.display_name(), &typed))
        });
        match found {
            Some(pos) => {
                self.ops.find_label.remove_css_class("error");
                self.list.scroll_to(
                    pos,
                    gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
                );
            }
            None => self.ops.find_label.add_css_class("error"),
        }
        true
    }

    /// After a popover on the view closes, GTK may leave focus nowhere or on
    /// one of the view's containers (e.g. the paned); put it back on the item
    /// under the cursor.
    pub(super) fn refocus_view_if_lost(&self) {
        let focus = GtkWindowExt::focus(&self.window);
        let lost = focus.is_none_or(|w| {
            let stack = self.list.widget.upcast_ref::<gtk::Widget>();
            !w.is_visible() || !w.is_mapped() || w == *stack || stack.is_ancestor(&w)
        });
        if lost {
            self.list.grab_focus();
        }
    }

    // ---------------------------------------------------------------------
    // Messages

    /// A short, non-error message in the status bar.
    pub(super) fn show_info(&self, message: &str) {
        self.notice.remove_css_class("error");
        self.notice.set_text(message);
    }

    pub(super) fn report_error(&self, message: &str) {
        tracing::warn!("{message}");
        self.notice.add_css_class("error");
        self.notice.set_text(message);
    }
}

/// Type-to-find match: the name starts with the typed text, ignoring case.
pub(crate) fn name_matches(name: &str, typed: &str) -> bool {
    let mut name = name.chars().flat_map(char::to_lowercase);
    typed
        .chars()
        .flat_map(char::to_lowercase)
        .all(|c| name.next() == Some(c))
}

/// True for `trash:///` itself.
pub(super) fn is_trash_root(location: &gio::File) -> bool {
    location.has_uri_scheme("trash") && location.parent().is_none()
}

/// Recent, Starred and the Trash root are views, not folders with
/// properties of their own.
fn is_virtual_location(location: &gio::File) -> bool {
    location.uri() == crate::sidebar::STARRED_URI
        || (location.parent().is_none()
            && (location.has_uri_scheme("recent")
                || location.has_uri_scheme("trash")
                || location.has_uri_scheme("network")))
}

#[cfg(test)]
mod tests {
    use super::name_matches;

    #[test]
    fn find_prefix() {
        assert!(name_matches("Documents", "doc"));
        assert!(name_matches("Été", "ét"));
        assert!(name_matches("abc", ""));
        assert!(!name_matches("abc", "abcd"));
        assert!(!name_matches("Music", "doc"));
    }
}
