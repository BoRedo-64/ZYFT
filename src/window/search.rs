//! The search bar: Ctrl+F (or the header button) searches the current
//! folder and its subfolders by name while typing. Escape, or going to
//! another folder, closes it and shows the folder again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::ZyftWindow;
use crate::search::{self, Msg};
use crate::view::model;

pub(super) struct SearchState {
    pub bar: gtk::SearchBar,
    entry: gtk::SearchEntry,
    when: gtk::DropDown,
    kind: gtk::DropDown,
    contents: gtk::CheckButton,
    pub button: gtk::ToggleButton,
    /// The running search, if any.
    running: RefCell<Option<gio::Cancellable>>,
    /// Bumped for every new search, so a stale poll stops.
    generation: Cell<u64>,
    /// Set while the filters are put back, so that does not search.
    resetting: Cell<bool>,
}

impl SearchState {
    pub fn new() -> Self {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search in this folder and subfolders")
            .hexpand(true)
            .search_delay(150)
            .build();
        let when_labels: Vec<&str> = search::When::ALL.iter().map(|(_, l)| *l).collect();
        let when = gtk::DropDown::from_strings(&when_labels);
        when.set_tooltip_text(Some("Modified"));
        let kind_labels: Vec<&str> = search::Kind::ALL.iter().map(|(_, l)| *l).collect();
        let kind = gtk::DropDown::from_strings(&kind_labels);
        kind.set_tooltip_text(Some("Type"));
        let contents = gtk::CheckButton::with_label("Contents");
        contents.set_tooltip_text(Some("Also search inside text files"));
        let clamp = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        clamp.set_size_request(420, -1);
        clamp.append(&entry);
        clamp.append(&when);
        clamp.append(&kind);
        clamp.append(&contents);
        let bar = gtk::SearchBar::builder()
            .child(&clamp)
            .show_close_button(false)
            .build();
        bar.connect_entry(&entry);
        let button = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Search (Ctrl+F)")
            .build();
        bar.bind_property("search-mode-enabled", &button, "active")
            .bidirectional()
            .sync_create()
            .build();
        Self {
            bar,
            entry,
            when,
            kind,
            contents,
            button,
            running: RefCell::new(None),
            generation: Cell::new(0),
            resetting: Cell::new(false),
        }
    }
}

impl ZyftWindow {
    pub(super) fn install_search(self: &Rc<Self>) {
        let action = gio::SimpleAction::new("search", None);
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.search.bar.set_search_mode(true);
                this.search.entry.grab_focus();
                this.search.entry.select_region(0, -1);
            }
        });
        self.add_action(&action);

        let weak = Rc::downgrade(self);
        self.search.entry.connect_search_changed(move |entry| {
            if let Some(this) = weak.upgrade() {
                this.run_search(&entry.text());
            }
        });
        // Changing a filter searches again.
        let rerun = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(this) = weak.upgrade() {
                    if !this.search.resetting.get() {
                        let text = this.search.entry.text();
                        this.run_search(&text);
                    }
                }
            }
        };
        let r = rerun.clone();
        self.search.when.connect_selected_notify(move |_| r());
        let r = rerun.clone();
        self.search.kind.connect_selected_notify(move |_| r());
        self.search.contents.connect_toggled(move |_| rerun());
        // Enter: go to the first result.
        let weak = Rc::downgrade(self);
        self.search.entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                if this.model.sorted.n_items() > 0 {
                    this.list.scroll_to(
                        0,
                        gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
                    );
                }
            }
        });
        // Down arrow moves into the results.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key == gtk::gdk::Key::Down && this.model.sorted.n_items() > 0 {
                this.list.scroll_to(
                    0,
                    gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
                );
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.search.entry.add_controller(keys);
        let weak = Rc::downgrade(self);
        self.search.entry.connect_stop_search(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close_search();
                this.list.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.search
            .bar
            .connect_search_mode_enabled_notify(move |bar| {
                if let Some(this) = weak.upgrade() {
                    if bar.is_search_mode() {
                        this.search.entry.grab_focus();
                    } else {
                        this.stop_search();
                    }
                }
            });
    }

    /// Hides the bar and shows the folder again.
    pub(super) fn close_search(&self) {
        self.search.bar.set_search_mode(false);
        self.stop_search();
    }

    /// True while a search is still looking.
    pub(super) fn search_running(&self) -> bool {
        self.search.running.borrow().is_some()
    }

    fn stop_search(&self) {
        if let Some(cancel) = self.search.running.take() {
            cancel.cancel();
        }
        self.search.generation.set(self.search.generation.get() + 1);
        if self.model.is_searching() {
            self.model.end_search();
            self.list.set_location_column(false);
            self.notice.set_text("");
        }
        if !self.search.entry.text().is_empty() {
            self.search.entry.set_text("");
        }
        // Filters reset with the bar.
        self.search.resetting.set(true);
        if self.search.when.selected() != 0 {
            self.search.when.set_selected(0);
        }
        if self.search.kind.selected() != 0 {
            self.search.kind.set_selected(0);
        }
        if self.search.contents.is_active() {
            self.search.contents.set_active(false);
        }
        self.search.resetting.set(false);
    }

    fn run_search(self: &Rc<Self>, query: &str) {
        if let Some(cancel) = self.search.running.take() {
            cancel.cancel();
        }
        let generation = self.search.generation.get() + 1;
        self.search.generation.set(generation);
        let terms = model::search_terms(query);
        let pick = |d: &gtk::DropDown| d.selected() as usize;
        let filters = search::Filters {
            when: search::When::ALL
                .get(pick(&self.search.when))
                .map_or_else(Default::default, |w| w.0),
            kind: search::Kind::ALL
                .get(pick(&self.search.kind))
                .map_or_else(Default::default, |k| k.0),
            contents: self.search.contents.is_active(),
        };
        if terms.is_empty() && filters.is_default() {
            if self.model.is_searching() {
                self.model.end_search();
                self.list.set_location_column(false);
                self.notice.set_text("");
            }
            return;
        }
        self.model.begin_search();
        self.list.set_location_column(true);
        self.list.user_moved_flag().set(false);
        let root = self.location.borrow().clone();
        if super::recent::is_recent_root(&root) {
            self.search_recent(&terms, filters);
            return;
        }
        let (cancel, rx) = search::start(root, terms, filters, self.model.show_hidden());
        self.search.running.replace(Some(cancel));
        self.show_info("Searching…");

        let weak = Rc::downgrade(self);
        let mut found = 0usize;
        glib::timeout_add_local(Duration::from_millis(80), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.search.generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            let mut infos = Vec::new();
            loop {
                match rx.try_recv() {
                    Ok(Msg::Hits(hits)) => infos.extend(hits.into_iter().map(search::to_info)),
                    Ok(Msg::Done { truncated }) => {
                        found += infos.len();
                        this.model.add_results(&infos);
                        this.search.running.take();
                        this.schedule_empty_update();
                        let text = match (found, truncated) {
                            (0, _) => "No results".to_owned(),
                            (n, true) => format!("Showing the first {n} results"),
                            (1, false) => "1 result".to_owned(),
                            (n, false) => format!("{n} results"),
                        };
                        this.show_info(&text);
                        return glib::ControlFlow::Break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        this.search.running.take();
                        this.schedule_empty_update();
                        return glib::ControlFlow::Break;
                    }
                }
            }
            if !infos.is_empty() {
                found += infos.len();
                this.model.add_results(&infos);
                this.show_info(&format!("Searching… {found} found"));
            }
            glib::ControlFlow::Continue
        });
    }
}
