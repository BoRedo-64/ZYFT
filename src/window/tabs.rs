//! A window holds tabs. Each tab (`ZyftWindow`) is a full folder view with
//! its own history, header contents (path bar, buttons) and status bar.
//!
//! Window actions (`win.copy`, `win.back`...) belong to the tab: every tab
//! keeps its own `SimpleAction`s and the current tab's are the ones added to
//! the window, so keyboard shortcuts and menus act on the tab in front.
//!
//! Split view (F3): a tab can show a second pane, another `ZyftWindow`
//! owned by the tab's first pane (`split`), side by side without its own
//! sidebar. The pane with keyboard focus is the "current" one: the header
//! bar, title and actions follow it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use super::{on_first_frame, StartKind, ZyftWindow};

/// GTK runs the app's keyboard shortcuts before the focused widget sees a
/// key, so in the search bar, path bar or rename box Ctrl+V pasted files
/// (not text) and Delete trashed the selected files. While a text field has
/// the focus, its editing keys are its own. The window runs its key
/// handlers in the order they were added, and the app's shortcuts are added
/// when the window gets its application: this must come before that.
fn text_fields_first(window: &gtk::ApplicationWindow) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = window.downgrade();
    keys.connect_key_pressed(move |keys, key, _, state| {
        let focus = weak.upgrade().and_then(|w| GtkWindowExt::focus(&w));
        let Some(focus) = focus else {
            return glib::Propagation::Proceed;
        };
        let in_text = focus.is::<gtk::Editable>() || focus.is::<gtk::TextView>();
        if in_text && is_editing_key(key, state) {
            // Even when the field does nothing with it (Ctrl+Z with nothing
            // to undo), it must not reach the files.
            keys.forward(&focus);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
}

/// Keys a text field uses that are also file shortcuts: copy, cut, paste,
/// select all, undo, redo, delete.
fn is_editing_key(key: gdk::Key, state: gdk::ModifierType) -> bool {
    if state.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
        return false;
    }
    if matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete) {
        return true;
    }
    if !state.contains(gdk::ModifierType::CONTROL_MASK) {
        return false;
    }
    let key = key.to_lower();
    // Ctrl+Shift+Z is redo; other Ctrl+Shift keys (Copy Path...) stay
    // file shortcuts.
    if state.contains(gdk::ModifierType::SHIFT_MASK) {
        return key == gdk::Key::z;
    }
    matches!(
        key,
        gdk::Key::c | gdk::Key::x | gdk::Key::v | gdk::Key::a | gdk::Key::z | gdk::Key::y
    )
}

/// The second pane of a split tab, and the `Paned` holding both panes.
pub struct Split {
    pane: Rc<ZyftWindow>,
    paned: gtk::Paned,
}

pub struct Shell {
    pub app: gtk::Application,
    pub window: gtk::ApplicationWindow,
    header: gtk::HeaderBar,
    notebook: gtk::Notebook,
    tabs: RefCell<Vec<Rc<ZyftWindow>>>,
    current: RefCell<Weak<ZyftWindow>>,
    /// False until the window's first frame is drawn.
    started: Cell<bool>,
}

impl Shell {
    /// Opens a new window with one tab at `location` and presents it.
    pub fn open(
        app: &gtk::Application,
        location: gio::File,
        start: Instant,
        kind: StartKind,
    ) -> Rc<ZyftWindow> {
        let window = gtk::ApplicationWindow::builder()
            .title("ZYFT")
            .default_width(1000)
            .default_height(650)
            .css_classes(["zyft"])
            .build();
        // Before the application: see `text_fields_first`.
        text_fields_first(&window);
        window.set_application(Some(app));
        let header = gtk::HeaderBar::new();
        window.set_titlebar(Some(&header));
        let notebook = gtk::Notebook::builder()
            .show_border(false)
            .show_tabs(false)
            .scrollable(true)
            .build();
        window.set_child(Some(&notebook));
        let shell = Rc::new(Shell {
            app: app.clone(),
            window: window.clone(),
            header,
            notebook,
            tabs: RefCell::default(),
            current: RefCell::default(),
            started: Cell::new(false),
        });
        shell.install_actions();

        let weak = Rc::downgrade(&shell);
        shell.notebook.connect_switch_page(move |_, page, _| {
            if let Some(shell) = weak.upgrade() {
                let tab = shell
                    .tabs
                    .borrow()
                    .iter()
                    .find(|t| t.page == *page)
                    .cloned();
                if let Some(tab) = tab {
                    shell.activate(&tab);
                }
            }
        });

        let tab = shell.add_tab(location, false);
        // The window owns the shell until it closes. GTK only emits `destroy`
        // once nothing holds the window any more, and the shell and its tabs
        // hold it, so they are let go of here instead (or the daemon kept
        // every closed window).
        let keep = RefCell::new(Some(shell.clone()));
        window.connect_close_request(move |_| {
            if let Some(shell) = keep.take() {
                for tab in shell.tabs.take() {
                    if let Some(split) = tab.split.take() {
                        split.pane.teardown();
                    }
                    tab.teardown();
                }
                shell.current.replace(Weak::new());
                // Once GTK has freed the window, give the memory back to
                // the system (the daemon keeps running).
                glib::timeout_add_local_once(Duration::from_millis(500), release_memory);
            }
            glib::Propagation::Proceed
        });
        tab.focus_list();
        window.present();
        let weak = Rc::downgrade(&shell);
        on_first_frame(&window, move |painted_at| {
            let ms = (painted_at.duration_since(start).as_secs_f64() * 10_000.0).round() / 10.0;
            tracing::info!(startup_ms = ms, kind = kind.as_str(), "first frame drawn");
            // Bookmarks, starred files and drives, for the sidebar.
            crate::places::load();
            if let Some(shell) = weak.upgrade() {
                shell.started.set(true);
                for tab in shell.tabs.borrow().iter() {
                    tab.start_listing();
                    if let Some(split) = tab.split.borrow().as_ref() {
                        split.pane.start_listing();
                    }
                }
            }
        });
        tab
    }

    /// Adds a tab at `location`, after the current one.
    pub fn add_tab(self: &Rc<Self>, location: gio::File, switch_to: bool) -> Rc<ZyftWindow> {
        let tab = self.new_pane(location);
        let label = tab_label(self, &tab);
        let position = self
            .current
            .borrow()
            .upgrade()
            .and_then(|c| self.notebook.page_num(&primary_of(&c).page))
            .map(|p| p + 1);
        let index = self.notebook.insert_page(&tab.page, Some(&label), position);
        self.notebook.set_tab_reorderable(&tab.page, true);
        self.tabs.borrow_mut().push(tab.clone());
        self.notebook.set_show_tabs(self.tabs.borrow().len() > 1);
        if self.tabs.borrow().len() == 1 {
            self.activate(&tab);
        } else if switch_to {
            self.notebook.set_current_page(Some(index));
        }
        if self.started.get() {
            tab.start_listing();
        }
        tab
    }

    /// A pane (tab or second pane) at `location`; it makes itself current
    /// when it gets keyboard focus.
    fn new_pane(self: &Rc<Self>, location: gio::File) -> Rc<ZyftWindow> {
        let pane = ZyftWindow::new_tab(self, location);
        let focus = gtk::EventControllerFocus::new();
        let (s, p) = (Rc::downgrade(self), Rc::downgrade(&pane));
        focus.connect_enter(move |_| {
            if let (Some(shell), Some(pane)) = (s.upgrade(), p.upgrade()) {
                if !shell.is_current(&pane) {
                    shell.make_current(&pane);
                }
            }
        });
        pane.root.add_controller(focus);
        pane
    }

    /// Closes the tab `tab` is in (both panes if split).
    pub fn close_tab(self: &Rc<Self>, tab: &Rc<ZyftWindow>) {
        let tab = primary_of(tab);
        if self.tabs.borrow().len() <= 1 {
            self.window.close();
            return;
        }
        let Some(page) = self.notebook.page_num(&tab.page) else {
            return;
        };
        self.tabs.borrow_mut().retain(|t| !Rc::ptr_eq(t, &tab));
        self.notebook.remove_page(Some(page));
        if let Some(split) = tab.split.take() {
            split.pane.teardown();
        }
        tab.teardown();
        self.notebook.set_show_tabs(self.tabs.borrow().len() > 1);
    }

    /// F3: splits the current tab into two panes, or joins them again,
    /// keeping the folder of the pane that had focus.
    fn toggle_split(self: &Rc<Self>) {
        let Some(current) = self.current() else {
            return;
        };
        let tab = primary_of(&current);
        let existing = tab.split.take();
        match existing {
            None => {
                let pane = self.new_pane(current.location.borrow().clone());
                *pane.primary.borrow_mut() = Rc::downgrade(&tab);
                // One sidebar per tab is enough.
                pane.sidebar.widget().set_visible(false);
                // Its root goes into the split, not into a page of its own.
                pane.page.remove(&pane.root);
                let width = tab.page.width();
                tab.page.remove(&tab.root);
                let paned = gtk::Paned::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .start_child(&tab.root)
                    .end_child(&pane.root)
                    .shrink_start_child(false)
                    .shrink_end_child(false)
                    .wide_handle(true)
                    .hexpand(true)
                    .build();
                if width > 0 {
                    // The first pane also holds the sidebar: give it more.
                    paned.set_position(width * 55 / 100);
                }
                tab.page.append(&paned);
                tab.split.replace(Some(Split {
                    pane: pane.clone(),
                    paned,
                }));
                if self.started.get() {
                    pane.start_listing();
                }
                self.activate(&pane);
            }
            Some(split) => {
                let keep =
                    Rc::ptr_eq(&current, &split.pane).then(|| split.pane.location.borrow().clone());
                split.paned.set_start_child(None::<&gtk::Widget>);
                split.paned.set_end_child(None::<&gtk::Widget>);
                tab.page.remove(&split.paned);
                tab.page.append(&tab.root);
                split.pane.teardown();
                if let Some(location) = keep {
                    if !location.equal(&*tab.location.borrow()) {
                        tab.navigate_to(location);
                    }
                }
                self.activate(&tab);
            }
        }
        self.sync_split_state();
    }

    /// The Split View menu check follows the current tab; the pane without
    /// focus is dimmed a little.
    fn sync_split_state(&self) {
        let Some(current) = self.current() else {
            return;
        };
        let tab = primary_of(&current);
        let split = tab.split.borrow();
        if let Some(action) = self.window.lookup_action("split-view") {
            action.change_state(&split.is_some().to_variant());
        }
        for pane in [Some(&tab), split.as_ref().map(|s| &s.pane)]
            .into_iter()
            .flatten()
        {
            let dim = split.is_some() && !Rc::ptr_eq(pane, &current);
            pane.list.widget.set_opacity(if dim { 0.7 } else { 1.0 });
            // "Copy/Move to Other Pane" come and go with the split.
            pane.update_item_actions();
        }
    }

    pub fn is_current(&self, tab: &ZyftWindow) -> bool {
        self.current
            .borrow()
            .upgrade()
            .is_some_and(|c| std::ptr::eq(&*c, tab))
    }

    pub fn current(&self) -> Option<Rc<ZyftWindow>> {
        self.current.borrow().upgrade()
    }

    /// Makes `tab` current and gives its file view keyboard focus.
    fn activate(&self, tab: &Rc<ZyftWindow>) {
        self.make_current(tab);
        tab.focus_list();
    }

    /// Makes `tab` (or pane) the one the window's actions, header and
    /// title belong to.
    fn make_current(&self, tab: &Rc<ZyftWindow>) {
        self.current.replace(Rc::downgrade(tab));
        for action in tab.actions.borrow().iter() {
            self.window.add_action(action);
        }
        self.header.set_title_widget(Some(&tab.header_box));
        self.update_title(tab);
        self.sync_split_state();
    }

    /// Window title and tab label follow the tab's folder.
    pub fn update_title(&self, tab: &ZyftWindow) {
        let title = tab.title();
        tab.tab_label.set_text(&title);
        tab.tab_label
            .set_tooltip_text(Some(&tab.location.borrow().parse_name()));
        if self.is_current(tab) {
            self.window.set_title(Some(&format!("{title} — ZYFT")));
        }
    }

    fn install_actions(self: &Rc<Self>) {
        type ShellFn = fn(&Rc<Shell>);
        let actions: [(&str, ShellFn); 5] = [
            ("new-tab", |s| {
                if let Some(tab) = s.current() {
                    let location = tab.location.borrow().clone();
                    s.add_tab(location, true);
                }
            }),
            ("close-tab", |s| {
                if let Some(tab) = s.current() {
                    s.close_tab(&tab);
                }
            }),
            ("next-tab", |s| s.cycle(1)),
            ("previous-tab", |s| s.cycle(-1)),
            ("new-window", |s| {
                if let Some(tab) = s.current() {
                    let location = tab.location.borrow().clone();
                    Shell::open(&s.app, location, Instant::now(), StartKind::Warm);
                }
            }),
        ];
        for (name, handler) in actions {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(shell) = weak.upgrade() {
                    handler(&shell);
                }
            });
            self.window.add_action(&action);
        }
        // Alt+1..9: go to tab N.
        let goto = gio::SimpleAction::new("goto-tab", Some(glib::VariantTy::INT32));
        let weak = Rc::downgrade(self);
        goto.connect_activate(move |_, n| {
            if let (Some(shell), Some(n)) = (weak.upgrade(), n.and_then(|n| n.get::<i32>())) {
                let pages = shell.notebook.n_pages();
                if pages > 1 {
                    let page = u32::try_from(n - 1).unwrap_or(0).min(pages - 1);
                    shell.notebook.set_current_page(Some(page));
                }
            }
        });
        self.window.add_action(&goto);

        let split = gio::SimpleAction::new_stateful("split-view", None, &false.to_variant());
        let weak = Rc::downgrade(self);
        split.connect_activate(move |_, _| {
            if let Some(shell) = weak.upgrade() {
                shell.toggle_split();
            }
        });
        self.window.add_action(&split);
    }

    fn cycle(&self, step: i32) {
        let pages = self.notebook.n_pages();
        if pages < 2 {
            return;
        }
        let current = self.notebook.current_page().unwrap_or(0);
        let next = (i64::from(current) + i64::from(step)).rem_euclid(i64::from(pages));
        self.notebook
            .set_current_page(Some(u32::try_from(next).unwrap_or(0)));
    }
}

impl ZyftWindow {
    /// The other pane of this pane's tab, while split.
    pub(super) fn other_pane(&self) -> Option<Rc<ZyftWindow>> {
        if let Some(primary) = self.primary.borrow().upgrade() {
            return Some(primary);
        }
        self.split.borrow().as_ref().map(|s| s.pane.clone())
    }
}

/// The tab's first pane: `pane` itself, or the pane that owns it.
fn primary_of(pane: &Rc<ZyftWindow>) -> Rc<ZyftWindow> {
    pane.primary
        .borrow()
        .upgrade()
        .unwrap_or_else(|| pane.clone())
}

/// Tab label: folder name and a close button; middle click closes.
fn tab_label(shell: &Rc<Shell>, tab: &Rc<ZyftWindow>) -> gtk::Box {
    let label = tab.tab_label.clone();
    label.set_ellipsize(pango::EllipsizeMode::Middle);
    label.set_width_chars(8);
    label.set_max_width_chars(24);
    label.set_hexpand(true);
    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.add_css_class("circular");
    close.set_tooltip_text(Some("Close Tab (Ctrl+W)"));
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    b.append(&label);
    b.append(&close);
    let (s, t) = (Rc::downgrade(shell), Rc::downgrade(tab));
    close.connect_clicked(move |_| {
        if let (Some(shell), Some(tab)) = (s.upgrade(), t.upgrade()) {
            shell.close_tab(&tab);
        }
    });
    let middle = gtk::GestureClick::builder().button(2).build();
    let (s, t) = (Rc::downgrade(shell), Rc::downgrade(tab));
    middle.connect_released(move |_, _, _, _| {
        if let (Some(shell), Some(tab)) = (s.upgrade(), t.upgrade()) {
            shell.close_tab(&tab);
        }
    });
    b.add_controller(middle);
    b
}

/// Returns freed heap memory to the system. glibc keeps memory freed in the
/// middle of the heap for reuse, so without this a daemon that has closed
/// its windows still shows their memory as used.
fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: malloc_trim only releases free memory; any thread may call it.
        unsafe {
            malloc_trim(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_editing_key;
    use gtk::gdk::{Key, ModifierType as M};

    #[test]
    fn editing_keys() {
        assert!(is_editing_key(Key::v, M::CONTROL_MASK));
        assert!(is_editing_key(Key::V, M::CONTROL_MASK | M::LOCK_MASK));
        assert!(is_editing_key(Key::Delete, M::empty()));
        assert!(is_editing_key(Key::Delete, M::SHIFT_MASK));
        assert!(is_editing_key(Key::Z, M::CONTROL_MASK | M::SHIFT_MASK));
        assert!(!is_editing_key(Key::C, M::CONTROL_MASK | M::SHIFT_MASK));
        assert!(!is_editing_key(Key::v, M::empty()));
        assert!(!is_editing_key(Key::f, M::CONTROL_MASK));
        assert!(!is_editing_key(Key::v, M::CONTROL_MASK | M::ALT_MASK));
    }
}
