//! Main window: header bar (back / forward / up + path bar), places sidebar,
//! file view area and status bar.

use std::cell::{Cell, RefCell};
use std::path::{Component, Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Instant;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::config;
use crate::history::History;
use crate::open_with;
use crate::sidebar::Sidebar;
use crate::view::changes::ChangeBatch;
use crate::view::list::{FileList, ViewMode};
use crate::view::model::{self, FileModel};

mod archives;
mod batch_rename;
mod composition;
mod create;
mod dnd;
mod empty;
mod extras;
mod fileops;
mod menus;
mod network;
mod preview;
mod recent;
mod search;
mod select;
mod stats;
mod tabs;
mod undo;

#[derive(Clone, Copy, Debug)]
pub enum StartKind {
    /// New process: measured from the start of `main`.
    Cold,
    /// Window opened by an already running instance (daemon or other window).
    Warm,
}

impl StartKind {
    fn as_str(self) -> &'static str {
        match self {
            StartKind::Cold => "cold",
            StartKind::Warm => "warm",
        }
    }
}

const STACK_CRUMBS: &str = "crumbs";
const STACK_ENTRY: &str = "entry";
const HISTORY_LIMIT: usize = 100;
/// Monitor events are collected for this long and applied together.
const BATCH_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
/// Above this many changes in one batch, re-listing the folder is cheaper
/// than applying them one by one.
const RESCAN_THRESHOLD: usize = 500;

type NavFn = fn(&Rc<ZyftWindow>);

/// What to put the keyboard cursor on once a folder has loaded.
enum PendingFocus {
    /// The first row.
    First,
    /// The child we came from, e.g. after going up or back to a parent.
    Child(std::ffi::OsString),
    /// Keep the cursor on this item after a filter change (hidden files
    /// toggled), or near `fallback` if the item is now filtered out. Does
    /// not change the selection.
    Keep {
        name: std::ffi::OsString,
        fallback: u32,
    },
}

pub struct ZyftWindow {
    window: gtk::ApplicationWindow,
    /// Status bar: the folder's makeup by kind, in the palette's colors.
    composition: composition::Composition,
    /// The window this tab is in.
    shell: Weak<tabs::Shell>,
    /// This tab's header bar contents (shown while the tab is current).
    header_box: gtk::Box,
    /// This pane: search bar, sidebar, file view and status bar.
    root: gtk::Box,
    /// This tab's page in the window's notebook: holds `root`, or a split
    /// (`root` and a second pane side by side).
    page: gtk::Box,
    /// The second pane of this tab, while split (F3).
    split: RefCell<Option<tabs::Split>>,
    /// For a second pane: the tab's first pane, which owns it.
    primary: RefCell<Weak<ZyftWindow>>,
    tab_label: gtk::Label,
    /// Every `win.*` action of this tab, added to the window while current.
    actions: RefCell<Vec<gio::SimpleAction>>,
    /// Listens to the app-wide undo history.
    undo_handler: Cell<Option<glib::SignalHandlerId>>,
    /// Quick preview window (Space), when open.
    preview: RefCell<Option<preview::Preview>>,
    home: PathBuf,
    location: RefCell<gio::File>,
    path_stack: gtk::Stack,
    crumbs: gtk::Box,
    path_entry: gtk::Entry,
    sidebar: Sidebar,
    up_action: gio::SimpleAction,
    back_action: gio::SimpleAction,
    forward_action: gio::SimpleAction,
    history: RefCell<History<gio::File>>,
    pending_focus: RefCell<Option<PendingFocus>>,
    /// The list had keyboard focus when the folder changed. Swapping the
    /// model removes the focused row, so focus must be put back explicitly.
    refocus_list: Cell<bool>,
    selection_info: gtk::Label,
    notice: gtk::Label,
    list: FileList,
    model: FileModel,
    /// False until the first frame is drawn; listing starts after that.
    listing_started: Cell<bool>,
    /// When the current listing started, for the `list_ms` log line.
    listing_since: Rc<Cell<Option<Instant>>>,
    /// Shown over the list when there is nothing in it.
    empty: empty::EmptyState,
    /// Shown over the list while files are dragged over it.
    drop_hint: dnd::DropHint,
    /// The list fading in when a folder opens.
    list_fade: crate::anim::Slot,
    /// Watches the current folder: its children change (batched into
    /// `batch`), or the folder itself is deleted or renamed.
    monitor: RefCell<Option<gio::FileMonitor>>,
    batch: RefCell<ChangeBatch>,
    batch_scheduled: Cell<bool>,
    batch_applying: Cell<bool>,
    open_action: gio::SimpleAction,
    open_with_action: gio::SimpleAction,
    context_menu: gtk::PopoverMenu,
    /// Right click on empty space: folder actions only.
    folder_menu: gtk::PopoverMenu,
    trash_menu: gtk::PopoverMenu,
    trash_item_menu: gtk::PopoverMenu,
    settle_scheduled: Cell<bool>,
    /// Handler on the app-wide `show-hidden` action, removed on destroy.
    show_hidden_handler: RefCell<Option<glib::SignalHandlerId>>,
    /// File operations state (progress, undo, type to find, menus).
    ops: fileops::OpsState,
    /// The Recent view's watches and sort.
    recent: recent::RecentState,
    search: search::SearchState,
    /// The Disk Stats panel on the right.
    stats: stats::StatsPanel,
}

impl ZyftWindow {
    /// Builds and presents a window at `location`. Nothing slow runs before
    /// `present()`: the directory listing starts after the first frame.
    pub fn open(app: &gtk::Application, location: gio::File, start: Instant, kind: StartKind) {
        tabs::Shell::open(app, location, start, kind);
    }

    /// Opens a window at the folder holding `file`, with `file` selected
    /// once the folder is listed (`zyft some/file.txt`, like Nautilus).
    pub fn open_selecting(
        app: &gtk::Application,
        file: &gio::File,
        start: Instant,
        kind: StartKind,
    ) {
        let (Some(parent), Some(name)) = (file.parent(), file.basename()) else {
            Self::open(app, file.clone(), start, kind);
            return;
        };
        let tab = tabs::Shell::open(app, parent, start, kind);
        tab.pending_focus
            .replace(Some(PendingFocus::Child(name.into_os_string())));
    }

    /// A new tab in `shell` at `location`. Listing starts with
    /// `start_listing` (after the window's first frame).
    fn new_tab(shell: &Rc<tabs::Shell>, location: gio::File) -> Rc<Self> {
        let this =
            Rc::new_cyclic(|weak: &Weak<ZyftWindow>| Self::build(shell, location.clone(), weak));
        this.install_actions();
        this.navigate_to(location);
        this
    }

    fn sidebar_callbacks(weak: &Weak<ZyftWindow>) -> crate::sidebar::Callbacks {
        let w = weak.clone();
        let navigate = Box::new(move |file| {
            if let Some(this) = w.upgrade() {
                this.navigate_to(file);
            }
        });
        let w = weak.clone();
        let open_in_new_tab = Box::new(move |file| {
            if let Some(shell) = w.upgrade().and_then(|t| t.shell.upgrade()) {
                shell.add_tab(file, true);
            }
        });
        let w = weak.clone();
        let open_in_new_window = Box::new(move |file| {
            if let Some(shell) = w.upgrade().and_then(|t| t.shell.upgrade()) {
                ZyftWindow::open(&shell.app, file, Instant::now(), StartKind::Warm);
            }
        });
        let w = weak.clone();
        let drop = Box::new(
            move |files: Vec<gio::File>, dest: gio::File, state: gdk::ModifierType| {
                let Some(this) = w.upgrade() else { return };
                if dest.has_uri_scheme("trash") {
                    this.trash_files(files);
                } else {
                    this.drop_files(files, dest, dnd::forced_cut(state));
                }
            },
        );
        let w = weak.clone();
        let error = Box::new(move |msg: String| {
            if let Some(this) = w.upgrade() {
                this.notice.add_css_class("error");
                this.notice.set_text(&msg);
            }
        });
        crate::sidebar::Callbacks {
            navigate,
            open_in_new_tab,
            open_in_new_window,
            drop,
            error,
        }
    }

    fn start_listing(self: &Rc<Self>) {
        if !self.listing_started.replace(true) {
            self.load_location();
        }
    }

    /// Keyboard focus to the file view. Otherwise GTK focuses the first
    /// sidebar row, which also selects it (wrong place highlighted).
    fn focus_list(&self) {
        GtkWindowExt::set_focus(&self.window, Some(&self.list.active()));
    }

    fn title(&self) -> String {
        title_for(&self.location.borrow())
    }

    fn is_current(&self) -> bool {
        self.shell.upgrade().is_some_and(|s| s.is_current(self))
    }

    /// Registers a `win.*` action of this tab.
    fn add_action(&self, action: &gio::SimpleAction) {
        self.actions.borrow_mut().push(action.clone());
        if self.is_current() {
            self.window.add_action(action);
        }
    }

    /// The tab is closing (or its window): stop watching and working.
    fn teardown(&self) {
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        self.stats.cancel_scan();
        self.list.detach();
        for op in self.ops.running.borrow().iter() {
            op.ctl.cancel.cancel();
        }
        self.close_search();
        if let Some(p) = self.preview.take() {
            p.close();
        }
        if let Some(id) = self.undo_handler.take() {
            crate::undo::disconnect(id);
        }
        if let (Some(id), Some(app)) = (self.show_hidden_handler.take(), self.window.application())
        {
            if let Some(action) = app.lookup_action("show-hidden") {
                action.disconnect(id);
            }
        }
    }

    fn build(shell: &Rc<tabs::Shell>, location: gio::File, weak: &Weak<ZyftWindow>) -> Self {
        let window = shell.window.clone();
        let app = &shell.app;

        // Header bar: navigation buttons + path bar.
        let back_btn = icon_button("go-previous-symbolic", "Back (Alt+Left)", "win.back");
        let forward_btn = icon_button("go-next-symbolic", "Forward (Alt+Right)", "win.forward");
        let up_btn = icon_button("go-up-symbolic", "Up (Alt+Up, Backspace)", "win.up");
        let history_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        history_box.add_css_class("linked");
        history_box.append(&back_btn);
        history_box.append(&forward_btn);

        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        crumbs.add_css_class("zyft-crumbs");
        let crumbs_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&crumbs)
            .build();
        // Keep the current (last) crumb in view when the path is long.
        crumbs_scroll
            .hadjustment()
            .connect_changed(|adj| adj.set_value(adj.upper() - adj.page_size()));

        let path_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Type a path or location")
            .build();

        let path_stack = gtk::Stack::builder()
            .hexpand(true)
            .hhomogeneous(false)
            .transition_type(gtk::StackTransitionType::None)
            .build();
        path_stack.add_named(&crumbs_scroll, Some(STACK_CRUMBS));
        path_stack.add_named(&path_entry, Some(STACK_ENTRY));
        path_stack.set_visible_child_name(STACK_CRUMBS);

        // This tab's header bar contents.
        let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header_box.set_hexpand(true);
        header_box.append(&history_box);
        header_box.append(&up_btn);
        header_box.append(&path_stack);
        let search = search::SearchState::new();
        header_box.append(&search.button);
        let stats = stats::StatsPanel::new();
        header_box.append(&stats.button);
        header_box.append(&view_controls());
        // Icon buttons keep their own (square) height instead of stretching
        // to the bar's, so their hover / checked circle stays round.
        let mut child = header_box.first_child();
        while let Some(w) = child {
            if w != *path_stack.upcast_ref::<gtk::Widget>() {
                w.set_valign(gtk::Align::Center);
            }
            child = w.next_sibling();
        }

        // Sidebar + file view area.
        let sidebar_weak = weak.clone();
        let sidebar = Sidebar::new(Self::sidebar_callbacks(&sidebar_weak));

        // File list. Hidden files follow the app-wide `show-hidden` action.
        let prefs = config::view_prefs();
        let list = FileList::new(prefs.mode, prefs.list_zoom, prefs.grid_zoom);
        let model = FileModel::new(list.column_view.sorter(), config::show_hidden_state(app));
        list.set_model(&model.selection);

        // Status bar: item count | notice | selection size.
        let item_count = gtk::Label::builder().label("0 items").xalign(0.0).build();
        let notice = gtk::Label::builder()
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Middle)
            .build();
        notice.add_css_class("error");
        let selection_info = gtk::Label::builder().xalign(1.0).build();
        let status_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_start(10)
            .margin_end(10)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        status_bar.append(&item_count);
        let composition = composition::Composition::new();
        status_bar.append(&composition.bar);
        status_bar.append(&notice);
        let ops = fileops::OpsState::new();
        status_bar.append(&ops.status_widgets);
        status_bar.append(&selection_info);

        // The status bar sits under the file view, next to the sidebar
        // (which runs the full height).
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // Over the list: the empty state and the drop hint, neither of
        // which takes clicks.
        let empty = empty::EmptyState::new();
        let drop_hint = dnd::DropHint::new();
        let overlay = gtk::Overlay::builder()
            .child(&list.widget)
            .vexpand(true)
            .build();
        overlay.add_overlay(&empty.revealer);
        overlay.add_overlay(&drop_hint.revealer);
        list.widget.set_vexpand(true);
        content.append(&overlay);
        let status_sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        status_sep.add_css_class("zyft-status-sep");
        content.append(&status_sep);
        status_bar.add_css_class("zyft-status");
        content.append(&status_bar);

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(sidebar.widget())
            .end_child(&content)
            .resize_start_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .position(156)
            .vexpand(true)
            .build();
        paned.add_css_class("zyft-sidebar-paned");
        sidebar.attach(&paned);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&search.bar);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        paned.set_hexpand(true);
        body.append(&paned);
        body.append(&stats.revealer);
        root.append(&body);
        root.set_hexpand(true);
        root.set_vexpand(true);
        let page = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        page.append(&root);

        let listing_since: Rc<Cell<Option<Instant>>> = Rc::default();
        Self::connect_model_status(&model, &list, &item_count, &notice, &listing_since);

        let up_action = gio::SimpleAction::new("up", None);
        let open_action = gio::SimpleAction::new("open", None);
        let open_with_action = gio::SimpleAction::new("open-with", None);

        // Right-click menus: items, or the folder (empty area). Two popovers:
        // swapping the model of one keeps its old size.
        let make_menu = |model: &gio::Menu| {
            let menu = gtk::PopoverMenu::from_model(Some(model));
            menu.set_has_arrow(false);
            menu.set_halign(gtk::Align::Start);
            // Unparented by `FileList::detach` when the tab closes.
            menu.set_parent(&list.widget);
            menu
        };
        let context_menu = make_menu(&ops.item_menu);
        let folder_menu = make_menu(&ops.background_menu);
        let trash_menu = make_menu(&ops.trash_menu);
        let trash_item_menu = make_menu(&ops.trash_item_menu);
        menus::attach(&context_menu, menus::ITEM);
        menus::attach(&folder_menu, menus::BACKGROUND);
        menus::attach(&trash_menu, menus::TRASH);
        menus::attach(&trash_item_menu, menus::TRASH_ITEM);
        let back_action = gio::SimpleAction::new("back", None);
        let forward_action = gio::SimpleAction::new("forward", None);

        Self {
            composition,
            window,
            shell: Rc::downgrade(shell),
            header_box,
            root,
            page,
            split: RefCell::default(),
            primary: RefCell::default(),
            tab_label: gtk::Label::new(None),
            actions: RefCell::default(),
            undo_handler: Cell::new(None),
            preview: RefCell::default(),
            home: glib::home_dir(),
            location: RefCell::new(location),
            path_stack,
            crumbs,
            path_entry,
            sidebar,
            up_action,
            back_action,
            forward_action,
            history: RefCell::new(History::new(HISTORY_LIMIT)),
            pending_focus: RefCell::new(None),
            refocus_list: Cell::new(false),
            selection_info,
            notice,
            list,
            model,
            listing_started: Cell::new(false),
            listing_since,
            empty,
            drop_hint,
            list_fade: crate::anim::Slot::default(),
            monitor: RefCell::new(None),
            batch: RefCell::default(),
            batch_scheduled: Cell::new(false),
            batch_applying: Cell::new(false),
            open_action,
            open_with_action,
            context_menu,
            folder_menu,
            trash_menu,
            trash_item_menu,
            settle_scheduled: Cell::new(false),
            show_hidden_handler: RefCell::new(None),
            ops,
            recent: recent::RecentState::default(),
            search,
            stats,
        }
    }

    /// Keeps the status bar in sync with the model: item count, loading
    /// state and listing errors.
    fn connect_model_status(
        model: &FileModel,
        list: &FileList,
        item_count: &gtk::Label,
        notice: &gtk::Label,
        listing_since: &Rc<Cell<Option<Instant>>>,
    ) {
        // Weak: this runs from the loader's and the models' own signals.
        let update = {
            let item_count = item_count.clone();
            let loader = model.loader.downgrade();
            // Items of the folder itself, not of expanded subfolders.
            let sorted = model.sort_model.downgrade();
            move || {
                let (Some(loader), Some(sorted)) = (loader.upgrade(), sorted.upgrade()) else {
                    return;
                };
                let text = model::item_count_text(sorted.n_items());
                if loader.is_loading() {
                    item_count.set_text(&format!("Loading… {text}"));
                } else {
                    item_count.set_text(&text);
                }
            }
        };
        // While items stream in and get sorted, the list keeps whichever row
        // it first showed anchored, so the view drifts away from the top.
        // Pin it to the first row until the user scrolls or presses a key.
        // Deferred to idle: calling into the view from a model signal, while
        // the models are mid-update, trips a GTK assertion (crash).
        let update_on_change = update.clone();
        let view = list.clone();
        let user_moved = list.user_moved_flag();
        let pin_scheduled = Rc::new(Cell::new(false));
        model.sorted.connect_items_changed(move |sorted, _, _, _| {
            update_on_change();
            if user_moved.get() || pin_scheduled.replace(true) {
                return;
            }
            let (view, sorted, user_moved, pin_scheduled) = (
                view.clone(),
                sorted.clone(),
                user_moved.clone(),
                pin_scheduled.clone(),
            );
            glib::idle_add_local_once(move || {
                pin_scheduled.set(false);
                if !user_moved.get() && sorted.n_items() > 0 {
                    view.scroll_to(0, gtk::ListScrollFlags::NONE);
                }
            });
        });

        let since = listing_since.clone();
        model.loader.connect_loading_notify(move |loader| {
            update();
            if !loader.is_loading() {
                if let Some(start) = since.take() {
                    let ms = (start.elapsed().as_secs_f64() * 10_000.0).round() / 10.0;
                    tracing::info!(list_ms = ms, n_files = loader.n_items(), "listing done");
                }
            }
        });

        let notice = notice.clone();
        model.loader.connect_error_notify(move |loader| {
            if let Some(err) = loader.error() {
                let name = loader
                    .file()
                    .map(|f| f.parse_name().to_string())
                    .unwrap_or_default();
                let message = format!("Cannot list {name}: {}", err.message());
                tracing::warn!("{message}");
                notice.add_css_class("error");
                notice.set_text(&message);
            }
        });
    }

    /// Points the directory list at the current location (async in GIO).
    fn load_location(self: &Rc<Self>) {
        let location = self.location.borrow().clone();
        self.listing_since.set(Some(Instant::now()));
        self.list.begin_load();
        // A short fade as the new folder's items come in; nothing waits
        // for it.
        self.list_fade.fade_in(&self.list.widget, 0.35, 140);
        self.refresh_stats();
        if recent::is_recent_root(&location) {
            self.load_recent();
            return;
        }
        self.leave_recent();
        if location.uri() == crate::sidebar::STARRED_URI {
            self.load_starred();
            return;
        }
        if location.uri() == network::NETWORK_URI {
            self.notice.remove_css_class("error");
            self.notice
                .set_text("To connect to a server, press Ctrl+L and type e.g. sftp://user@host/");
        }
        self.model.load(&location);
        if self.refocus_list.get() {
            self.list.grab_focus();
        }
        self.watch_location(&location);
    }

    /// The Starred view: every starred file that still exists, with its
    /// folder in the Location column.
    fn load_starred(self: &Rc<Self>) {
        if let Some(old) = self.monitor.take() {
            old.cancel();
        }
        self.model.clear();
        self.model.begin_search();
        self.empty.pending.set(true);
        self.list.set_location_column(true);
        if self.refocus_list.get() {
            self.list.grab_focus();
        }
        let uris = crate::places::starred();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let home = glib::home_dir();
            let mut infos = Vec::new();
            for uri in uris {
                let file = gio::File::for_uri(&uri);
                let Ok(info) = file
                    .query_info_future(
                        &model::list_attributes(&file),
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        glib::Priority::DEFAULT,
                    )
                    .await
                else {
                    continue; // gone: not shown
                };
                info.set_attribute_object("standard::file", &file);
                let folder = file
                    .parent()
                    .and_then(|p| p.path())
                    .map(|p| match p.strip_prefix(&home) {
                        Ok(rel) if rel.as_os_str().is_empty() => "~".to_owned(),
                        Ok(rel) => format!("~/{}", rel.display()),
                        Err(_) => p.display().to_string(),
                    })
                    .unwrap_or_default();
                info.set_attribute_string(crate::search::LOCATION_ATTR, &folder);
                infos.push(info);
            }
            let Some(this) = weak.upgrade() else { return };
            if this.location.borrow().uri() != crate::sidebar::STARRED_URI {
                return;
            }
            this.model.add_results(&infos);
            this.empty.pending.set(false);
            this.schedule_empty_update();
        });
    }

    /// Replaces the folder monitor with one on `location`. Local folders
    /// only: for gvfs locations (trash) creating a monitor is a synchronous
    /// D-Bus call, so those update on F5.
    fn watch_location(self: &Rc<Self>, location: &gio::File) {
        if let Some(old) = self.monitor.take() {
            old.cancel();
        }
        self.batch.take();
        if location.path().is_none() {
            return;
        }
        let monitor = match location
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(m) => m,
            Err(err) => {
                tracing::warn!(location = %location.parse_name(), "cannot watch folder: {err}");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, event| {
            let Some(this) = weak.upgrade() else { return };
            let current = this.location.borrow().clone();
            if !file.equal(&current) {
                this.on_child_event(&current, event, file, other);
                return;
            }
            match event {
                gio::FileMonitorEvent::Renamed | gio::FileMonitorEvent::Moved => match other {
                    Some(new_location) => {
                        tracing::info!(to = %new_location.parse_name(), "current folder renamed");
                        this.show(new_location.clone());
                    }
                    None => this.leave_missing_location(current),
                },
                gio::FileMonitorEvent::Deleted
                | gio::FileMonitorEvent::MovedOut
                | gio::FileMonitorEvent::Unmounted => this.leave_missing_location(current),
                _ => {}
            }
        });
        self.monitor.replace(Some(monitor));
    }

    /// Records a monitor event about a child of `dir` and schedules the batch.
    fn on_child_event(
        self: &Rc<Self>,
        dir: &gio::File,
        event: gio::FileMonitorEvent,
        file: &gio::File,
        other: Option<&gio::File>,
    ) {
        let name_in_dir = |f: &gio::File| {
            f.parent()
                .filter(|p| p.equal(dir))
                .and_then(|_| f.basename())
                .map(PathBuf::into_os_string)
        };
        {
            use gio::FileMonitorEvent as E;
            let mut batch = self.batch.borrow_mut();
            match event {
                E::Created | E::MovedIn => {
                    if let Some(n) = name_in_dir(file) {
                        batch.created(n);
                    }
                }
                E::Deleted | E::MovedOut => {
                    if let Some(n) = name_in_dir(file) {
                        batch.deleted(n);
                    }
                }
                E::Renamed => match (name_in_dir(file), other.and_then(name_in_dir)) {
                    (Some(from), Some(to)) => batch.renamed(from, to),
                    (Some(from), None) => batch.deleted(from),
                    (None, Some(to)) => batch.created(to),
                    (None, None) => return,
                },
                E::Changed | E::ChangesDoneHint | E::AttributeChanged => {
                    if let Some(n) = name_in_dir(file) {
                        batch.changed(n);
                    }
                }
                _ => return,
            }
        }
        self.schedule_batch();
    }

    fn schedule_batch(self: &Rc<Self>) {
        if self.batch_scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(BATCH_DELAY, move || {
            if let Some(this) = weak.upgrade() {
                this.batch_scheduled.set(false);
                this.apply_batch();
            }
        });
    }

    /// Applies the collected changes: removals in one pass, then queries
    /// created and changed files in the background and adds new ones in one
    /// model update. Very large batches re-list the folder instead.
    fn apply_batch(self: &Rc<Self>) {
        if self.batch.borrow().is_empty() {
            return;
        }
        // The store must not change under the loader, and only one apply
        // runs at a time; try again shortly.
        if self.model.is_loading() || self.batch_applying.get() {
            self.schedule_batch();
            return;
        }
        let batch = self.batch.take();
        if batch.len() > RESCAN_THRESHOLD {
            tracing::info!(changes = batch.len(), "many changes, re-listing folder");
            self.refresh();
            return;
        }

        // Removing the row under the keyboard cursor leaves focus on a dead
        // row widget; remember the cursor position to put it back.
        let had_focus = self
            .list_has_focus()
            .then(|| self.list.cursor_position(GtkWindowExt::focus(&self.window)));
        self.model.remove_names(&batch.deleted);
        let to_query: Vec<_> = batch.created.into_iter().chain(batch.changed).collect();
        if to_query.is_empty() {
            self.restore_list_focus_later(had_focus);
            return;
        }

        self.batch_applying.set(true);
        let location = self.location.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut new_items = Vec::new();
            let mut updated_any = false;
            for name in to_query {
                let file = location.child(&name);
                let result = file
                    .query_info_future(
                        &model::list_attributes(&file),
                        gio::FileQueryInfoFlags::NONE,
                        glib::Priority::LOW,
                    )
                    .await;
                let Some(this) = weak.upgrade() else { return };
                if !this.location.borrow().equal(&location) {
                    this.batch_applying.set(false);
                    return; // user moved on; the new folder has its own state
                }
                match result {
                    Ok(info) => {
                        info.set_attribute_object("standard::file", &file);
                        match this.model.update_info(&info, &file) {
                            Some(item) => {
                                this.list.refresh_row(&item);
                                updated_any = true;
                            }
                            None => new_items.push(info),
                        }
                    }
                    // Usually removed again meanwhile; a later event says so.
                    Err(err) => tracing::debug!(name = ?name, "query after change failed: {err}"),
                }
            }
            let Some(this) = weak.upgrade() else { return };
            this.model.append(new_items);
            if updated_any {
                this.list.resort_if_needed();
            }
            this.restore_list_focus_later(had_focus);
            this.batch_applying.set(false);
            if !this.batch.borrow().is_empty() {
                this.schedule_batch();
            }
        });
    }

    /// After a live update: if the list had focus and its focused row was
    /// removed, focus the row now at the old cursor position (the next
    /// item). `had_focus` is `None` if the list did not have focus, else the
    /// cursor position before the update. Runs on idle, after the view has
    /// processed the model changes.
    fn restore_list_focus_later(self: &Rc<Self>, had_focus: Option<Option<u32>>) {
        let Some(old_cursor) = had_focus else { return };
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = weak.upgrade() else { return };
            let focus = GtkWindowExt::focus(&this.window);
            let in_entry = focus.as_ref().is_some_and(|w| {
                w == this.path_entry.upcast_ref::<gtk::Widget>() || w.is_ancestor(&this.path_entry)
            });
            let focus_elsewhere = focus.is_some() && !this.list_has_focus();
            let cursor_ok = this.list.cursor_position(focus).is_some();
            let n = this.model.sorted.n_items();
            if in_entry || focus_elsewhere || cursor_ok || n == 0 {
                return;
            }
            let pos = old_cursor.unwrap_or(0).min(n - 1);
            this.list.scroll_to(pos, gtk::ListScrollFlags::FOCUS);
        });
    }

    /// The current folder disappeared: after confirming it is really gone,
    /// go to the nearest ancestor that still exists. All checks are async.
    fn leave_missing_location(self: &Rc<Self>, gone: gio::File) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if is_directory(&gone).await {
                return; // replaced or recreated in place
            }
            let mut candidate = gone.parent();
            while let Some(dir) = candidate {
                if is_directory(&dir).await {
                    let Some(this) = weak.upgrade() else { return };
                    // Only if the user has not moved on in the meantime.
                    if this.location.borrow().equal(&gone) {
                        tracing::info!(to = %dir.parse_name(), "current folder was removed");
                        this.navigate_to(dir);
                        this.report_error(&format!(
                            "{} was removed or moved away",
                            gone.parse_name()
                        ));
                    }
                    return;
                }
                candidate = dir.parent();
            }
        });
    }

    /// F5: reload the folder from disk, keeping the cursor on the first
    /// selected item if it is still there.
    fn refresh(self: &Rc<Self>) {
        let selected = self.model.selection.selection();
        let selected_name = (!selected.is_empty())
            .then(|| self.model.sorted.item(selected.minimum()))
            .flatten()
            .and_downcast::<gio::FileInfo>()
            .map(|info| info.name().into_os_string());
        self.refocus_list.set(self.list_has_focus());
        self.pending_focus.replace(Some(match selected_name {
            Some(name) => PendingFocus::Child(name),
            None => PendingFocus::First,
        }));
        self.notice.set_text("");
        self.load_location();
    }

    fn install_actions(self: &Rc<Self>) {
        let nav: [(&gio::SimpleAction, NavFn); 3] = [
            (&self.up_action, Self::go_up),
            (&self.back_action, Self::go_back),
            (&self.forward_action, Self::go_forward),
        ];
        for (action, handler) in nav {
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    handler(&this);
                }
            });
            self.add_action(action);
        }

        self.install_view_actions();
        self.install_search();
        self.install_dnd();
        self.install_empty_state();
        self.install_network();
        self.install_undo();
        self.install_preview();
        self.install_create_actions();
        self.install_select_actions();
        self.install_extra_actions();
        self.install_composition();
        self.install_stats();

        // Files on the clipboard are drawn faded, with scissors or a copy
        // sign, in every tab.
        let weak = Rc::downgrade(self);
        crate::clipboard::connect_files_changed(&self.window.clipboard(), move || {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            this.list.refresh_all();
            true
        });

        // Closing a right-click menu must leave focus in the view.
        for menu in [
            &self.context_menu,
            &self.folder_menu,
            &self.trash_menu,
            &self.trash_item_menu,
        ] {
            let weak = Rc::downgrade(self);
            menu.connect_closed(move |_| {
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(this) = weak.upgrade() {
                        this.refocus_view_if_lost();
                    }
                });
            });
        }

        // Mouse back/forward side buttons anywhere in the window.
        let side_buttons = gtk::GestureClick::builder().button(0).build();
        side_buttons.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        side_buttons.connect_pressed(move |gesture, _, _, _| {
            let Some(this) = weak.upgrade() else { return };
            if !this.is_current() {
                return;
            }
            match gesture.current_button() {
                8 => this.go_back(),
                9 => this.go_forward(),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        self.window.add_controller(side_buttons);

        // Double click or Enter on a row.
        let weak = Rc::downgrade(self);
        self.list.connect_activate(move |position| {
            if let Some(this) = weak.upgrade() {
                this.activate_item(position);
            }
        });

        // Backspace goes up, but only while the list has focus, so it never
        // fires while typing in the path entry.
        self.list.add_view_controller(|| {
            let list_keys = gtk::ShortcutController::new();
            list_keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string("BackSpace"),
                Some(gtk::NamedAction::new("win.up")),
            ));
            list_keys
        });

        // List view: Right expands the folder at the cursor, Left
        // collapses it or goes to its parent folder's row.
        self.model
            .set_expandable(self.list.mode() == ViewMode::List);
        let weak = Rc::downgrade(self);
        self.list.add_view_controller(move || {
            let keys = gtk::EventControllerKey::new();
            // Before the list itself, which takes Left and Right too.
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = weak.clone();
            keys.connect_key_pressed(move |_, key, _, state| {
                let Some(this) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let plain = !state.intersects(
                    gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::SHIFT_MASK
                        | gdk::ModifierType::ALT_MASK,
                );
                if !plain || this.list.mode() != ViewMode::List {
                    return glib::Propagation::Proceed;
                }
                let right = key == gdk::Key::Right || key == gdk::Key::KP_Right;
                let left = key == gdk::Key::Left || key == gdk::Key::KP_Left;
                if !right && !left {
                    return glib::Propagation::Proceed;
                }
                let focus = GtkWindowExt::focus(&this.window);
                // Typing a new name: the arrows move in the text.
                if focus.as_ref().is_some_and(|w| w.is::<gtk::Editable>()) {
                    return glib::Propagation::Proceed;
                }
                let Some(row) = this
                    .list
                    .cursor_position(focus)
                    .and_then(|pos| this.model.sorted.row(pos))
                else {
                    return glib::Propagation::Proceed;
                };
                if right && row.is_expandable() && !row.is_expanded() {
                    row.set_expanded(true);
                } else if left && row.is_expanded() {
                    row.set_expanded(false);
                } else if left {
                    if let Some(parent) = row.parent() {
                        this.list.scroll_to(
                            parent.position(),
                            gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
                        );
                    }
                } else {
                    return glib::Propagation::Proceed;
                }
                glib::Propagation::Stop
            });
            keys
        });

        // Put the cursor on a row once the listing has fully loaded and sorted.
        let weak = Rc::downgrade(self);
        let settle = move || {
            if let Some(this) = weak.upgrade() {
                this.schedule_settle();
            }
        };
        let s = settle.clone();
        self.model.loader.connect_loading_notify(move |_| s());
        let s = settle.clone();
        self.model.filtered.connect_pending_notify(move |_| s());
        self.model
            .sort_model
            .connect_pending_notify(move |_| settle());

        // Hidden files: Ctrl+H flips the app-wide action (all windows follow)
        // and saves the setting.
        let toggle_hidden = gio::SimpleAction::new("toggle-hidden", None);
        let weak = Rc::downgrade(self);
        toggle_hidden.connect_activate(move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            let Some(app) = this.window.application() else {
                return;
            };
            let show = !config::show_hidden_state(&app);
            app.change_action_state("show-hidden", &show.to_variant());
            let sink = this.error_sink();
            config::schedule_save_show_hidden(&app, move |msg| sink(msg));
        });
        self.add_action(&toggle_hidden);

        if let Some(app) = self.window.application() {
            if let Some(action) = app.lookup_action("show-hidden") {
                let weak = Rc::downgrade(self);
                let app_weak = app.downgrade();
                let id = action.connect_state_notify(move |_| {
                    if let (Some(this), Some(app)) = (weak.upgrade(), app_weak.upgrade()) {
                        this.apply_show_hidden(config::show_hidden_state(&app));
                    }
                });
                self.show_hidden_handler.replace(Some(id));
            }
        }

        let weak = Rc::downgrade(self);
        self.open_action.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.open_selected();
            }
        });
        self.add_action(&self.open_action);
        let weak = Rc::downgrade(self);
        self.open_with_action.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.open_selected_with();
            }
        });
        self.add_action(&self.open_with_action);

        // Right click: select the row under the pointer (unless it is part
        // of the selection already) and show the menu.
        let right_click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(self);
        right_click.connect_pressed(move |gesture, _, x, y| {
            let Some(this) = weak.upgrade() else { return };
            let view = &this.list.widget;
            let picked = view.pick(x, y, gtk::PickFlags::DEFAULT);
            // Clicks on the column headers are not for us.
            if picked.as_ref().is_some_and(|w| {
                w.css_name() == "button" || w.ancestor(gtk::Button::static_type()).is_some()
            }) {
                return;
            }
            let pos = picked.and_then(|w| this.list.position_for_widget(&w));
            gesture.set_state(gtk::EventSequenceState::Claimed);
            this.show_context_menu(pos, x, y);
        });
        self.list.widget.add_controller(right_click);

        // Middle click on a folder: open it in a new tab, in the background.
        let middle = gtk::GestureClick::builder()
            .button(gdk::BUTTON_MIDDLE)
            .build();
        let weak = Rc::downgrade(self);
        middle.connect_pressed(move |gesture, _, x, y| {
            let Some(this) = weak.upgrade() else { return };
            let picked = this.list.widget.pick(x, y, gtk::PickFlags::DEFAULT);
            let Some(pos) = picked.and_then(|w| this.list.position_for_widget(&w)) else {
                return;
            };
            let info = this.model.sorted.item(pos).and_downcast::<gio::FileInfo>();
            if let Some(info) = info.filter(model::is_dir) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let file = model::file_of(&info, &this.location.borrow());
                if let Some(shell) = this.shell.upgrade() {
                    shell.add_tab(file, false);
                }
            }
        });
        self.list.widget.add_controller(middle);

        let refresh = gio::SimpleAction::new("refresh", None);
        let weak = Rc::downgrade(self);
        refresh.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
        });
        self.add_action(&refresh);

        // F9 or the arrow above Trash: sidebar collapsed to icons or not.
        let toggle_sidebar = gio::SimpleAction::new("toggle-sidebar", None);
        let weak = Rc::downgrade(self);
        toggle_sidebar.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.sidebar.toggle_collapsed();
            }
        });
        self.add_action(&toggle_sidebar);

        let edit_location = gio::SimpleAction::new("edit-location", None);
        let weak = Rc::downgrade(self);
        edit_location.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.show_entry();
            }
        });
        self.add_action(&edit_location);

        // Path entry: Enter navigates, Escape or focus moving away cancels.
        let weak = Rc::downgrade(self);
        self.path_entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit_entry();
            }
        });
        self.path_entry.connect_changed(|entry| {
            entry.remove_css_class("error");
        });

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(this) = weak.upgrade() {
                    this.show_crumbs();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.path_entry.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            let weak = weak.clone();
            // Decide after focus has settled, and ignore the whole window
            // losing focus (e.g. switching workspaces).
            glib::idle_add_local_once(move || {
                let Some(this) = weak.upgrade() else { return };
                let focus_in_entry = gtk::prelude::GtkWindowExt::focus(&this.window)
                    .is_some_and(|w| w.is_ancestor(&this.path_entry) || w == this.path_entry);
                if this.window.is_active() && !focus_in_entry {
                    this.show_crumbs();
                }
            });
        });
        self.path_entry.add_controller(focus);

        self.install_file_actions();
    }

    /// Goes to `location` as a new history entry. Does no I/O.
    /// List / Icons, zoom and sorting.
    fn install_view_actions(self: &Rc<Self>) {
        // ☰ > Visible Columns: one check action per optional column.
        let shown = config::columns();
        for (key, _, _) in crate::view::list::OPTIONAL_COLUMNS {
            let on = shown.iter().any(|c| c == key);
            self.list.set_column_visible(key, on);
            let action =
                gio::SimpleAction::new_stateful(&format!("column-{key}"), None, &on.to_variant());
            let weak = Rc::downgrade(self);
            action.connect_activate(move |action, _| {
                let Some(this) = weak.upgrade() else { return };
                let on = !action
                    .state()
                    .and_then(|s| s.get::<bool>())
                    .unwrap_or(false);
                action.set_state(&on.to_variant());
                this.list.set_column_visible(key, on);
                let mut cols = config::columns();
                cols.retain(|c| c != key);
                if on {
                    cols.push((*key).to_owned());
                }
                let sink = this.error_sink();
                config::save_columns(cols, move |msg| sink(msg));
            });
            self.add_action(&action);
        }
        let mode = gio::SimpleAction::new_stateful(
            "view-mode",
            Some(glib::VariantTy::STRING),
            &self.list.mode().as_str().to_variant(),
        );
        let weak = Rc::downgrade(self);
        mode.connect_activate(move |action, target| {
            let Some(this) = weak.upgrade() else { return };
            let Some(mode) = target
                .and_then(|t| t.get::<String>())
                .and_then(|t| ViewMode::parse(&t))
            else {
                return;
            };
            action.set_state(&mode.as_str().to_variant());
            this.set_view_mode(mode);
        });
        self.add_action(&mode);

        for (name, step) in [("zoom-in", 1i8), ("zoom-out", -1), ("zoom-reset", 0)] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    this.zoom(step);
                }
            });
            self.add_action(&action);
        }

        // Ctrl + wheel zooms.
        let wheel = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        wheel.connect_scroll(move |ctl, _, dy| {
            let ctrl = ctl
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK);
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !ctrl || dy == 0.0 {
                return glib::Propagation::Proceed;
            }
            this.zoom(if dy < 0.0 { 1 } else { -1 });
            glib::Propagation::Stop
        });
        self.list.widget.add_controller(wheel);

        // Sorting, kept in step with clicks on the list's column headers.
        let sort_by = gio::SimpleAction::new_stateful(
            "sort-by",
            Some(glib::VariantTy::STRING),
            &"name".to_variant(),
        );
        let descending =
            gio::SimpleAction::new_stateful("sort-descending", None, &false.to_variant());
        let weak = Rc::downgrade(self);
        sort_by.connect_activate(move |_, target| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(key) = target.and_then(|t| t.get::<String>()) {
                let order = this.sort_state().1;
                this.sort_by(&key, order);
            }
        });
        let weak = Rc::downgrade(self);
        descending.connect_activate(move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            let (key, order) = this.sort_state();
            let flipped = if order == gtk::SortType::Ascending {
                gtk::SortType::Descending
            } else {
                gtk::SortType::Ascending
            };
            this.sort_by(&key, flipped);
        });
        self.add_action(&sort_by);
        self.add_action(&descending);
        if let Some(sorter) = self.list.column_view.sorter() {
            let weak = Rc::downgrade(self);
            sorter.connect_changed(move |_, _| {
                let Some(this) = weak.upgrade() else { return };
                let (key, order) = this.sort_state();
                sort_by.set_state(&key.to_variant());
                descending.set_state(&(order == gtk::SortType::Descending).to_variant());
            });
        }
    }

    /// Current sort column key ("name", "size", "modified") and order.
    fn sort_state(&self) -> (String, gtk::SortType) {
        let sorter = self
            .list
            .column_view
            .sorter()
            .and_downcast::<gtk::ColumnViewSorter>();
        let column = sorter.as_ref().and_then(|s| s.primary_sort_column());
        let key = column
            .and_then(|c| c.title())
            .map(|t| t.to_lowercase())
            .unwrap_or_else(|| "name".to_owned());
        let order = sorter
            .map(|s| s.primary_sort_order())
            .unwrap_or(gtk::SortType::Ascending);
        (key, order)
    }

    fn sort_by(&self, key: &str, order: gtk::SortType) {
        let columns = self.list.column_view.columns();
        let column = (0..columns.n_items())
            .filter_map(|i| columns.item(i).and_downcast::<gtk::ColumnViewColumn>())
            .find(|c| c.title().is_some_and(|t| t.to_lowercase() == key));
        if let Some(column) = column {
            self.list.column_view.sort_by_column(Some(&column), order);
        }
    }

    fn set_view_mode(self: &Rc<Self>, mode: ViewMode) {
        if self.list.mode() == mode {
            return;
        }
        // The icon view shows the folder itself only: collapse first, so
        // the positions saved below stay right.
        self.model.set_expandable(mode == ViewMode::List);
        let had_focus = self.list_has_focus();
        let selection = self.model.selection.selection();
        let cursor = self
            .list
            .cursor_position(GtkWindowExt::focus(&self.window))
            .or_else(|| (!selection.is_empty()).then(|| selection.minimum()));
        self.list.set_mode(mode);
        // Focus leaves the hidden view now; the item is focused once the new
        // view has made its rows.
        if had_focus {
            self.list.grab_focus();
        }
        if let Some(pos) = cursor {
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                let Some(this) = weak.upgrade() else { return };
                if pos < this.model.sorted.n_items() {
                    let flags = if had_focus && this.list_has_focus() {
                        gtk::ListScrollFlags::FOCUS
                    } else {
                        gtk::ListScrollFlags::NONE
                    };
                    this.list.scroll_to(pos, flags);
                }
            });
        }
        self.save_view_prefs();
    }

    /// `step` 1 = bigger, -1 = smaller, 0 = default size.
    fn zoom(self: &Rc<Self>, step: i8) {
        let default = match self.list.mode() {
            ViewMode::List => crate::view::list::DEFAULT_LIST_ZOOM,
            ViewMode::Grid => crate::view::list::DEFAULT_GRID_ZOOM,
        };
        let current = self.list.zoom();
        let level = match step {
            0 => default,
            s if s > 0 => current.saturating_add(1),
            _ => current.saturating_sub(1),
        };
        if self.list.set_zoom(level) != current {
            self.save_view_prefs();
        }
    }

    fn save_view_prefs(self: &Rc<Self>) {
        let mut prefs = config::view_prefs();
        prefs.mode = self.list.mode();
        match prefs.mode {
            ViewMode::List => prefs.list_zoom = self.list.zoom(),
            ViewMode::Grid => prefs.grid_zoom = self.list.zoom(),
        }
        let sink = self.error_sink();
        config::save_view_prefs(prefs, move |msg| sink(msg));
    }

    pub fn navigate_to(self: &Rc<Self>, location: gio::File) {
        let current = self.location.borrow().clone();
        if !location.equal(&current) {
            self.history.borrow_mut().visit(current);
        }
        self.show(location);
    }

    fn go_back(self: &Rc<Self>) {
        let current = self.location.borrow().clone();
        let prev = self.history.borrow_mut().go_back(current);
        if let Some(prev) = prev {
            self.show(prev);
        }
    }

    fn go_forward(self: &Rc<Self>) {
        let current = self.location.borrow().clone();
        let next = self.history.borrow_mut().go_forward(current);
        if let Some(next) = next {
            self.show(next);
        }
    }

    fn activate_item(self: &Rc<Self>, position: u32) {
        let Some(info) = self
            .model
            .sorted
            .item(position)
            .and_downcast::<gio::FileInfo>()
        else {
            return;
        };
        // Enter on a row that is part of a multi-selection opens them all.
        let selection = self.model.selection.selection();
        if self.model.selection.is_selected(position) && selection.size() > 1 {
            self.open_selected();
            return;
        }
        let file = model::file_of(&info, &self.location.borrow());
        if model::is_dir(&info) || model::is_place(&info) {
            self.navigate_to(file);
        } else {
            open_with::open_default(self.window.upcast_ref(), file, self.error_sink());
        }
    }

    /// Shows errors from async work in the status bar.
    fn error_sink(self: &Rc<Self>) -> open_with::ErrorSink {
        let weak = Rc::downgrade(self);
        Rc::new(move |message: String| {
            tracing::warn!("{message}");
            if let Some(this) = weak.upgrade() {
                this.notice.add_css_class("error");
                this.notice.set_text(&message);
            }
        })
    }

    fn selected_infos(&self) -> Vec<gio::FileInfo> {
        let bitset = self.model.selection.selection();
        let mut out = Vec::new();
        if let Some((mut iter, first)) = gtk::BitsetIter::init_first(&bitset) {
            let mut pos = Some(first);
            while let Some(p) = pos {
                if let Some(info) = self.model.sorted.item(p).and_downcast::<gio::FileInfo>() {
                    out.push(info);
                }
                pos = iter.next();
            }
        }
        out
    }

    /// Opens the selection: a single folder is entered; files open with
    /// their default apps (folders in a mixed selection are skipped).
    fn open_selected(self: &Rc<Self>) {
        const MAX_OPEN: usize = 20;
        let selected = self.selected_infos();
        let dir = self.location.borrow().clone();
        if let [only] = selected.as_slice() {
            if model::is_dir(only) {
                self.navigate_to(model::file_of(only, &dir));
                return;
            }
        }
        let files: Vec<gio::File> = selected
            .iter()
            .filter(|i| !model::is_dir(i))
            .map(|i| model::file_of(i, &dir))
            .collect();
        if files.len() > MAX_OPEN {
            self.report_error(&format!("Select at most {MAX_OPEN} files to open at once"));
            return;
        }
        for file in files {
            open_with::open_default(self.window.upcast_ref(), file, self.error_sink());
        }
    }

    /// Opens the selected folders in new tabs (`tab`) or new windows.
    /// `background`: new tabs open without switching to them.
    fn open_selected_folders(self: &Rc<Self>, tab: bool, background: bool) {
        let dir = self.location.borrow().clone();
        let folders: Vec<gio::File> = self
            .selected_infos()
            .iter()
            .filter(|i| model::is_dir(i))
            .map(|i| model::file_of(i, &dir))
            .collect();
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        for (n, folder) in folders.into_iter().enumerate() {
            if tab {
                shell.add_tab(folder, !background && n == 0);
            } else {
                ZyftWindow::open(&shell.app, folder, Instant::now(), StartKind::Warm);
            }
        }
    }

    fn open_selected_with(self: &Rc<Self>) {
        let selected = self.selected_infos();
        if let [only] = selected.as_slice() {
            if !model::is_dir(only) {
                let file = model::file_of(only, &self.location.borrow());
                open_with::show_chooser(self.window.upcast_ref(), file, self.error_sink());
            }
        }
    }

    /// Displays `location` without touching history. Does no I/O.
    fn show(self: &Rc<Self>, location: gio::File) {
        tracing::debug!(location = %location.parse_name(), "navigate");
        // Coming back up from a subfolder: put the cursor on that subfolder.
        let came_from = location
            .relative_path(&*self.location.borrow())
            .and_then(|rel| rel.components().next().map(|c| c.as_os_str().to_owned()));
        self.refocus_list.set(self.list_has_focus());
        self.pending_focus.replace(Some(match came_from {
            Some(name) => PendingFocus::Child(name),
            None => PendingFocus::First,
        }));
        self.up_action.set_enabled(location.parent().is_some());
        {
            let history = self.history.borrow();
            self.back_action.set_enabled(history.can_go_back());
            self.forward_action.set_enabled(history.can_go_forward());
        }
        self.close_search();
        self.sidebar.select_location(&location);
        self.rebuild_crumbs(&location);
        self.notice.set_text("");
        self.selection_info.set_text("");
        self.location.replace(location);
        if let Some(shell) = self.shell.upgrade() {
            shell.update_title(self);
        }
        self.show_crumbs();
        self.update_item_actions();
        if self.listing_started.get() {
            self.load_location();
        }
    }

    fn go_up(self: &Rc<Self>) {
        let parent = self.location.borrow().parent();
        if let Some(parent) = parent {
            self.navigate_to(parent);
        }
    }

    fn list_has_focus(&self) -> bool {
        GtkWindowExt::focus(&self.window).is_some_and(|w| self.list.contains(&w))
    }

    /// Once loading and sorting are done, puts the keyboard cursor on the
    /// folder we came from (selected), or on the first row. Skipped if the
    /// user already scrolled or pressed a key in the list.
    /// Runs `apply_pending_focus` on idle (once), never inside a model
    /// signal handler.
    fn schedule_settle(self: &Rc<Self>) {
        if self.settle_scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = weak.upgrade() {
                this.settle_scheduled.set(false);
                this.apply_pending_focus();
            }
        });
    }

    /// Shows or hides hidden files, keeping the cursor on the same item.
    fn apply_show_hidden(self: &Rc<Self>, show: bool) {
        if self.model.show_hidden() == show {
            return;
        }
        let cursor = self.list.cursor_position(GtkWindowExt::focus(&self.window));
        let name = cursor
            .and_then(|p| self.model.sorted.item(p))
            .and_downcast::<gio::FileInfo>()
            .map(|info| info.name().into_os_string());
        if let (Some(name), Some(fallback)) = (name, cursor) {
            self.refocus_list.set(self.list_has_focus());
            self.pending_focus
                .replace(Some(PendingFocus::Keep { name, fallback }));
        }
        self.model.set_show_hidden(show);
        self.schedule_settle();
    }

    fn apply_pending_focus(&self) {
        let model = &self.model;
        if model.is_loading() || model.filtered.pending() > 0 || model.sort_model.pending() > 0 {
            return;
        }
        let Some(pending) = self.pending_focus.take() else {
            return;
        };
        let n = model.sorted.n_items();
        let keep = matches!(pending, PendingFocus::Keep { .. });
        if n == 0 || (self.list.user_moved_flag().get() && !keep) {
            return;
        }
        let find = |name: &std::ffi::OsStr| {
            (0..n).find(|&i| {
                model.sorted.row(i).is_none_or(|r| r.depth() == 0)
                    && model
                        .sorted
                        .item(i)
                        .and_downcast::<gio::FileInfo>()
                        .is_some_and(|info| info.name().as_os_str() == name)
            })
        };
        let focus = if self.refocus_list.take() || self.list_has_focus() {
            gtk::ListScrollFlags::FOCUS
        } else {
            gtk::ListScrollFlags::NONE
        };
        if let PendingFocus::Keep { name, fallback } = &pending {
            let pos = find(name).unwrap_or((*fallback).min(n - 1));
            self.list.scroll_to(pos, focus);
            return;
        }
        let child_pos = match &pending {
            PendingFocus::Child(name) => find(name),
            PendingFocus::First | PendingFocus::Keep { .. } => None,
        };
        match child_pos {
            Some(pos) => {
                // Stop the keep-at-top pinning, the view now follows this row.
                self.list.user_moved_flag().set(true);
                self.list
                    .scroll_to(pos, focus | gtk::ListScrollFlags::SELECT);
            }
            None if focus == gtk::ListScrollFlags::FOCUS => {
                self.list.scroll_to(0, focus | gtk::ListScrollFlags::SELECT);
            }
            None => {}
        }
    }

    fn show_entry(&self) {
        let text = self.location.borrow().parse_name();
        self.path_entry.set_text(&text);
        self.path_stack.set_visible_child_name(STACK_ENTRY);
        self.path_entry.grab_focus();
        self.path_entry.select_region(0, -1);
    }

    fn show_crumbs(&self) {
        // Hiding the entry while it has focus would leave nothing focused;
        // hand focus back to the file list instead.
        let entry_had_focus = GtkWindowExt::focus(&self.window).is_some_and(|w| {
            w == *self.path_entry.upcast_ref::<gtk::Widget>() || w.is_ancestor(&self.path_entry)
        });
        self.path_entry.remove_css_class("error");
        self.path_entry.set_tooltip_text(None);
        self.path_stack.set_visible_child_name(STACK_CRUMBS);
        // Coming back from the entry the crumbs keep a stale scroll
        // position; show the end (current folder) once laid out.
        if let Some(scroll) = self
            .crumbs
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        {
            scroll_to_end_soon(&scroll);
        }
        if entry_had_focus {
            // The new folder may still be empty; focus its first row once
            // listed (see `apply_pending_focus`).
            self.refocus_list.set(true);
            self.list.grab_focus();
        }
    }

    fn submit_entry(self: &Rc<Self>) {
        let text = self.path_entry.text();
        let text = text.trim();
        if text.is_empty() {
            self.show_crumbs();
            return;
        }
        let file = match parse_location_text(text, &self.home) {
            ParsedLocation::Path(p) => gio::File::for_path(p),
            ParsedLocation::Uri(u) => gio::File::for_uri(&u),
            ParsedLocation::Relative(p) => self.location.borrow().resolve_relative_path(p),
        };
        // Views of our own: nothing to ask gvfs.
        if file.uri() == crate::sidebar::STARRED_URI || recent::is_recent_root(&file) {
            self.navigate_to(file);
            return;
        }

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = file
                .query_info_future(
                    gio::FILE_ATTRIBUTE_STANDARD_TYPE,
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await;
            let Some(this) = weak.upgrade() else { return };
            match result {
                Ok(info) if info.file_type() == gio::FileType::Directory => this.navigate_to(file),
                // Network locations mount when listed (see `network`).
                Err(err) if err.matches(gio::IOErrorEnum::NotMounted) => this.navigate_to(file),
                Ok(_) => this.show_entry_error(&format!("Not a folder: {}", file.parse_name())),
                Err(err) => {
                    this.show_entry_error(&format!("{}: {}", file.parse_name(), err.message()))
                }
            }
        });
    }

    fn show_entry_error(&self, message: &str) {
        self.path_entry.add_css_class("error");
        self.path_entry.set_tooltip_text(Some(message));
        self.report_error(message);
    }

    fn rebuild_crumbs(self: &Rc<Self>, location: &gio::File) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child);
        }

        let items: Vec<(String, Option<&'static str>, gio::File)> = match location.path() {
            Some(path) => crumbs_for(&path, &self.home)
                .into_iter()
                .map(|c| (c.label, c.icon, gio::File::for_path(c.path)))
                .collect(),
            None if location.has_uri_scheme("trash") => {
                let root = gio::File::for_uri("trash:///");
                let mut v = vec![(
                    "Trash".to_owned(),
                    Some("user-trash-symbolic"),
                    root.clone(),
                )];
                if !location.equal(&root) {
                    v.push((title_for(location), None, location.clone()));
                }
                v
            }
            None if location.uri() == crate::sidebar::STARRED_URI => {
                vec![(
                    "Starred".to_owned(),
                    Some("starred-symbolic"),
                    location.clone(),
                )]
            }
            None if location.uri() == network::NETWORK_URI => vec![(
                "Network".to_owned(),
                Some("network-workgroup-symbolic"),
                location.clone(),
            )],
            None if location.has_uri_scheme("recent") => vec![(
                "Recent".to_owned(),
                Some("document-open-recent-symbolic"),
                location.clone(),
            )],
            None => vec![(location.parse_name().to_string(), None, location.clone())],
        };

        let bold = pango::AttrList::new();
        bold.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
        let last = items.len().saturating_sub(1);

        for (i, (label, icon, file)) in items.into_iter().enumerate() {
            if i > 0 {
                let sep = gtk::Label::new(Some("/"));
                sep.add_css_class("dim-label");
                sep.add_css_class("zyft-crumb-sep");
                self.crumbs.append(&sep);
            }
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            if let Some(icon) = icon {
                content.append(&gtk::Image::from_icon_name(icon));
            }
            if !label.is_empty() {
                let l = gtk::Label::new(Some(&label));
                if i == last {
                    l.set_attributes(Some(&bold));
                }
                content.append(&l);
            }
            let button = gtk::Button::builder().child(&content).build();
            button.add_css_class("flat");
            if i == last {
                button.add_css_class("zyft-crumb-current");
            }
            button.set_tooltip_text(Some(&file.parse_name()));
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.navigate_to(file.clone());
                }
            });
            self.crumbs.append(&button);
        }
    }
}

/// Keeps a horizontal scroll at its end for the next few frames, until
/// the content's new width has been laid out.
fn scroll_to_end_soon(scroll: &gtk::ScrolledWindow) {
    let frames = Cell::new(0u32);
    scroll.add_tick_callback(move |scroll, _| {
        let adj = scroll.hadjustment();
        let end = adj.upper() - adj.page_size();
        if (adj.value() - end).abs() > 0.5 {
            adj.set_value(end);
        }
        // The viewport does not always re-place its child after a value
        // change made while the content size is changing.
        if let Some(viewport) = scroll.child() {
            viewport.queue_allocate();
        }
        frames.set(frames.get() + 1);
        if frames.get() < 6 {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

/// True if `file` exists and is a directory (async, follows symlinks).
async fn is_directory(file: &gio::File) -> bool {
    file.query_info_future(
        gio::FILE_ATTRIBUTE_STANDARD_TYPE,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
    )
    .await
    .is_ok_and(|info| info.file_type() == gio::FileType::Directory)
}

/// Header bar: List / Icons toggle and a menu with zoom and sorting.
fn view_controls() -> gtk::Box {
    let toggles = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    toggles.add_css_class("linked");
    let mut group: Option<gtk::ToggleButton> = None;
    for (icon, tooltip, mode) in [
        ("view-list-symbolic", "List (Ctrl+1)", ViewMode::List),
        ("view-grid-symbolic", "Icons (Ctrl+2)", ViewMode::Grid),
    ] {
        let button = gtk::ToggleButton::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .action_name("win.view-mode")
            .action_target(&mode.as_str().to_variant())
            .build();
        button.set_group(group.as_ref());
        group.get_or_insert(button.clone());
        toggles.append(&button);
    }

    let menu = gio::Menu::new();
    let edit = gio::Menu::new();
    edit.append(Some("Undo"), Some("win.undo"));
    edit.append(Some("Redo"), Some("win.redo"));
    edit.append(Some("Select Items Matching…"), Some("win.select-pattern"));
    menu.append_section(None, &edit);
    let panes = gio::Menu::new();
    panes.append(Some("Split View"), Some("win.split-view"));
    menu.append_section(None, &panes);
    let zoom = gio::Menu::new();
    zoom.append(Some("Zoom In"), Some("win.zoom-in"));
    zoom.append(Some("Zoom Out"), Some("win.zoom-out"));
    zoom.append(Some("Reset Zoom"), Some("win.zoom-reset"));
    menu.append_section(None, &zoom);
    let density = gio::Menu::new();
    density.append(Some("Compact"), Some("app.density::compact"));
    density.append(Some("Comfortable"), Some("app.density::comfortable"));
    menu.append_section(Some("Row Spacing"), &density);
    let sort = gio::Menu::new();
    for (label, key) in [
        ("Name", "name"),
        ("Size", "size"),
        ("Type", "type"),
        ("Modified", "modified"),
    ] {
        sort.append(Some(label), Some(&format!("win.sort-by::{key}")));
    }
    sort.append(Some("Reverse Order"), Some("win.sort-descending"));
    menu.append_section(Some("Sort By"), &sort);
    let columns = gio::Menu::new();
    for (key, title, _) in crate::view::list::OPTIONAL_COLUMNS {
        columns.append(Some(title), Some(&format!("win.column-{key}")));
    }
    let more_columns = gio::Menu::new();
    more_columns.append_submenu(Some("Visible Columns"), &columns);
    menu.append_section(None, &more_columns);
    let more = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("View options")
        .menu_model(&menu)
        .build();

    toggles.set_valign(gtk::Align::Center);
    more.set_valign(gtk::Align::Center);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    controls.append(&toggles);
    controls.append(&more);
    controls
}

fn icon_button(icon: &str, tooltip: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tooltip));
    button.set_action_name(Some(action));
    button
}

fn title_for(location: &gio::File) -> String {
    if location.has_uri_scheme("trash") && location.parent().is_none() {
        return "Trash".to_owned();
    }
    if location.uri() == crate::sidebar::STARRED_URI {
        return "Starred".to_owned();
    }
    if location.has_uri_scheme("recent") && location.parent().is_none() {
        return "Recent".to_owned();
    }
    if location.uri() == network::NETWORK_URI {
        return "Network".to_owned();
    }
    match location.basename() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => location.parse_name().to_string(),
    }
}

/// Runs `f` once, right after the window's first frame is painted. If the
/// window has no frame clock (should not happen after `present`), runs it
/// on the next idle instead so the listing still starts.
/// `f` gets the time the frame finished painting.
fn on_first_frame(window: &gtk::ApplicationWindow, f: impl FnOnce(Instant) + 'static) {
    let f = Rc::new(RefCell::new(Some(f)));
    let Some(clock) = window.frame_clock() else {
        tracing::warn!("window has no frame clock; startup_ms not measured");
        glib::idle_add_local_once(move || {
            if let Some(f) = f.borrow_mut().take() {
                f(Instant::now());
            }
        });
        return;
    };
    let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
    let handler_inner = handler.clone();
    let id = clock.connect_after_paint(move |clock| {
        let painted_at = Instant::now();
        if let Some(id) = handler_inner.borrow_mut().take() {
            clock.disconnect(id);
        }
        // Defer to idle so the work never runs inside the paint cycle.
        if let Some(f) = f.borrow_mut().take() {
            glib::idle_add_local_once(move || f(painted_at));
        }
    });
    handler.replace(Some(id));
}

// ---------------------------------------------------------------------------
// Pure helpers (no GTK), unit tested below.

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Crumb {
    pub label: String,
    pub path: PathBuf,
    pub icon: Option<&'static str>,
}

/// Breadcrumbs for an absolute local path. Paths inside `home` start with a
/// "Home" crumb; everything else starts at the filesystem root.
pub(crate) fn crumbs_for(path: &Path, home: &Path) -> Vec<Crumb> {
    let mut out = Vec::new();
    let in_home = home.parent().is_some() && path.starts_with(home);
    let (mut acc, rest) = if in_home {
        out.push(Crumb {
            label: "Home".to_owned(),
            path: home.to_path_buf(),
            icon: Some("user-home-symbolic"),
        });
        (
            home.to_path_buf(),
            path.strip_prefix(home).unwrap_or(Path::new("")),
        )
    } else {
        out.push(Crumb {
            label: String::new(),
            path: PathBuf::from("/"),
            icon: Some("drive-harddisk-symbolic"),
        });
        (PathBuf::from("/"), path)
    };
    for component in rest.components() {
        if let Component::Normal(name) = component {
            acc.push(name);
            out.push(Crumb {
                label: name.to_string_lossy().into_owned(),
                path: acc.clone(),
                icon: None,
            });
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParsedLocation {
    Path(PathBuf),
    Relative(PathBuf),
    Uri(String),
}

/// Interprets text typed in the location entry.
pub(crate) fn parse_location_text(text: &str, home: &Path) -> ParsedLocation {
    if text == "~" {
        return ParsedLocation::Path(home.to_path_buf());
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return ParsedLocation::Path(home.join(rest));
    }
    if let Some(idx) = text.find("://") {
        let scheme = &text[..idx];
        let valid_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if valid_scheme {
            return ParsedLocation::Uri(text.to_owned());
        }
    }
    if text.starts_with('/') {
        ParsedLocation::Path(PathBuf::from(text))
    } else {
        ParsedLocation::Relative(PathBuf::from(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(crumbs: &[Crumb]) -> Vec<&str> {
        crumbs.iter().map(|c| c.label.as_str()).collect()
    }

    #[test]
    fn crumbs_inside_home() {
        let c = crumbs_for(Path::new("/home/u/Documents/work"), Path::new("/home/u"));
        assert_eq!(labels(&c), ["Home", "Documents", "work"]);
        assert_eq!(c[2].path, PathBuf::from("/home/u/Documents/work"));
        assert_eq!(c[0].icon, Some("user-home-symbolic"));
    }

    #[test]
    fn crumbs_home_itself() {
        let c = crumbs_for(Path::new("/home/u"), Path::new("/home/u"));
        assert_eq!(labels(&c), ["Home"]);
    }

    #[test]
    fn crumbs_outside_home() {
        let c = crumbs_for(Path::new("/usr/share"), Path::new("/home/u"));
        assert_eq!(labels(&c), ["", "usr", "share"]);
        assert_eq!(c[0].path, PathBuf::from("/"));
        assert_eq!(c[1].path, PathBuf::from("/usr"));
    }

    #[test]
    fn crumbs_sibling_with_home_prefix_is_not_home() {
        let c = crumbs_for(Path::new("/home/user2"), Path::new("/home/user"));
        assert_eq!(labels(&c), ["", "home", "user2"]);
    }

    #[test]
    fn crumbs_root_and_root_home() {
        assert_eq!(
            labels(&crumbs_for(Path::new("/"), Path::new("/home/u"))),
            [""]
        );
        // A home of "/" (unusual) does not produce a Home crumb.
        assert_eq!(
            labels(&crumbs_for(Path::new("/etc"), Path::new("/"))),
            ["", "etc"]
        );
    }

    #[test]
    fn parse_tilde_and_paths() {
        let home = Path::new("/home/u");
        assert_eq!(
            parse_location_text("~", home),
            ParsedLocation::Path(home.into())
        );
        assert_eq!(
            parse_location_text("~/Music", home),
            ParsedLocation::Path("/home/u/Music".into())
        );
        assert_eq!(
            parse_location_text("/etc", home),
            ParsedLocation::Path("/etc".into())
        );
        assert_eq!(
            parse_location_text("sub/dir", home),
            ParsedLocation::Relative("sub/dir".into())
        );
    }

    #[test]
    fn parse_uris() {
        let home = Path::new("/home/u");
        assert_eq!(
            parse_location_text("trash:///", home),
            ParsedLocation::Uri("trash:///".into())
        );
        assert_eq!(
            parse_location_text("file:///tmp", home),
            ParsedLocation::Uri("file:///tmp".into())
        );
        // Not a scheme: starts with a digit / contains a slash before "://".
        assert_eq!(
            parse_location_text("1x://a", home),
            ParsedLocation::Relative("1x://a".into())
        );
        assert_eq!(
            parse_location_text("/a://b", home),
            ParsedLocation::Path("/a://b".into())
        );
    }
}
