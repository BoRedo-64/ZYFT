//! A window holds tabs. Each tab (`ZyftWindow`) is a full folder view with
//! its own history, header contents (path bar, buttons) and status bar.
//!
//! Window actions (`win.copy`, `win.back`...) belong to the tab: every tab
//! keeps its own `SimpleAction`s and the current tab's are the ones added to
//! the window, so keyboard shortcuts and menus act on the tab in front.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::{on_first_frame, StartKind, ZyftWindow};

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
    pub fn open(app: &gtk::Application, location: gio::File, start: Instant, kind: StartKind) {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("ZYFT")
            .default_width(1000)
            .default_height(650)
            .build();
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
                let tab = shell.tabs.borrow().iter().find(|t| t.root == *page).cloned();
                if let Some(tab) = tab {
                    shell.activate(&tab);
                }
            }
        });

        let tab = shell.add_tab(location, false);
        // The window owns the shell; released when the window is destroyed.
        let keep = shell.clone();
        window.connect_destroy(move |_| {
            for tab in keep.tabs.take() {
                tab.teardown();
            }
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
                }
            }
        });
    }

    /// Adds a tab at `location`, after the current one.
    pub fn add_tab(self: &Rc<Self>, location: gio::File, switch_to: bool) -> Rc<ZyftWindow> {
        let tab = ZyftWindow::new_tab(self, location);
        let label = tab_label(self, &tab);
        let position = self
            .current
            .borrow()
            .upgrade()
            .and_then(|c| self.notebook.page_num(&c.root))
            .map(|p| p + 1);
        let index = self.notebook.insert_page(&tab.root, Some(&label), position);
        self.notebook.set_tab_reorderable(&tab.root, true);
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

    pub fn close_tab(self: &Rc<Self>, tab: &Rc<ZyftWindow>) {
        if self.tabs.borrow().len() <= 1 {
            self.window.close();
            return;
        }
        let Some(page) = self.notebook.page_num(&tab.root) else {
            return;
        };
        self.tabs.borrow_mut().retain(|t| !Rc::ptr_eq(t, tab));
        self.notebook.remove_page(Some(page));
        tab.teardown();
        self.notebook.set_show_tabs(self.tabs.borrow().len() > 1);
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

    /// Makes `tab` the one the window's actions, header and title belong to.
    fn activate(&self, tab: &Rc<ZyftWindow>) {
        self.current.replace(Rc::downgrade(tab));
        for action in tab.actions.borrow().iter() {
            self.window.add_action(action);
        }
        self.header.set_title_widget(Some(&tab.header_box));
        self.update_title(tab);
        tab.focus_list();
    }

    /// Window title and tab label follow the tab's folder.
    pub fn update_title(&self, tab: &ZyftWindow) {
        let title = tab.title();
        tab.tab_label.set_text(&title);
        tab.tab_label.set_tooltip_text(Some(&tab.location.borrow().parse_name()));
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
