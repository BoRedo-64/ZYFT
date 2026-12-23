//! What the view shows when there is nothing to list: an empty folder, no
//! search results, an empty Trash... A large faint icon, a title and a
//! hint, faded in over the (empty) list once loading has finished.
//!
//! It never takes clicks (they go to the list underneath, so right click
//! still opens the folder menu, and drops still land), and it is checked
//! at most once per main loop pass, only when the items or the loading
//! state change.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use super::fileops::is_trash_root;
use super::{network, ZyftWindow};

pub(super) struct EmptyState {
    pub(super) revealer: gtk::Revealer,
    icon: gtk::Image,
    title: gtk::Label,
    hint: gtk::Label,
    scheduled: Cell<bool>,
    /// Set while items are still coming that the folder loader does not
    /// know about (Starred).
    pub(super) pending: Cell<bool>,
}

impl EmptyState {
    pub(super) fn new() -> Self {
        let icon = gtk::Image::builder().pixel_size(72).build();
        icon.add_css_class("zyft-empty-icon");
        let title = gtk::Label::new(None);
        title.add_css_class("zyft-empty-title");
        let hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .max_width_chars(60)
            .build();
        hint.add_css_class("zyft-empty-hint");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.append(&icon);
        column.append(&title);
        column.append(&hint);
        column.add_css_class("zyft-empty");
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(180)
            .child(&column)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .can_target(false)
            .build();
        ensure_css();
        Self {
            revealer,
            icon,
            title,
            hint,
            scheduled: Cell::new(false),
            pending: Cell::new(false),
        }
    }

    fn show(&self, icon: &str, title: &str, hint: &str) {
        let art =
            icon == "folder-open-symbolic" && crate::theme::icons() == crate::theme::Icons::Prism;
        if art {
            self.icon.add_css_class("zyft-empty-art");
            self.icon.set_pixel_size(120);
            crate::art::show_empty_folder(&self.icon);
        } else {
            self.icon.remove_css_class("zyft-empty-art");
            self.icon.set_pixel_size(72);
            self.icon.set_icon_name(Some(icon));
        }
        self.title.set_text(title);
        self.hint.set_text(hint);
        self.hint.set_visible(!hint.is_empty());
        self.revealer.set_reveal_child(true);
    }

    fn hide(&self) {
        self.revealer.set_reveal_child(false);
    }
}

impl ZyftWindow {
    pub(super) fn install_empty_state(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.model
            .sort_model
            .connect_items_changed(move |_, _, _, _| {
                if let Some(this) = weak.upgrade() {
                    this.schedule_empty_update();
                }
            });
        for property in ["loading", "error"] {
            let weak = Rc::downgrade(self);
            self.model
                .loader
                .connect_notify_local(Some(property), move |_, _| {
                    if let Some(this) = weak.upgrade() {
                        this.schedule_empty_update();
                    }
                });
        }
        self.schedule_empty_update();
    }

    /// Checks the empty state once the current changes have settled.
    pub(super) fn schedule_empty_update(self: &Rc<Self>) {
        if self.empty.scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = weak.upgrade() {
                this.empty.scheduled.set(false);
                this.update_empty_state();
            }
        });
    }

    fn update_empty_state(&self) {
        let location = self.location.borrow().clone();
        let starred = location.uri() == crate::sidebar::STARRED_URI;
        let recent = super::recent::is_recent_root(&location);
        let searching = self.model.is_searching() && !starred;
        let busy = if searching {
            self.search_running()
        } else if starred || recent {
            self.empty.pending.get()
        } else {
            let loader = &self.model.loader;
            loader.is_loading() || loader.error().is_some()
        };
        if busy || self.model.sort_model.n_items() > 0 || location.uri() == network::NETWORK_URI {
            self.empty.hide();
            return;
        }
        let e = &self.empty;
        if searching {
            e.show(
                "edit-find-symbolic",
                "No Results",
                "Try other words, or change the filters.",
            );
        } else if starred {
            e.show(
                "starred-symbolic",
                "No Starred Files",
                "Right click a file and choose Star to find it here.",
            );
        } else if is_trash_root(&location) {
            e.show("user-trash-symbolic", "Trash Is Empty", "");
        } else if location.has_uri_scheme("recent") {
            e.show(
                "document-open-recent-symbolic",
                "No Recent Files",
                "Files you open, save or download show up here.",
            );
        } else if location.path().is_some() {
            e.show(
                "folder-open-symbolic",
                "This Folder Is Empty",
                "Drop files here, or press Ctrl+Shift+N for a new folder.",
            );
        } else {
            e.show("folder-open-symbolic", "This Folder Is Empty", "");
        }
    }
}

/// Faint and calm, in any theme: the colors come from the text color.
fn ensure_css() {
    thread_local! {
        static LOADED: Cell<bool> = const { Cell::new(false) };
    }
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".zyft-empty { margin: 24px; }\n\
         .zyft-empty-icon { opacity: 0.22; margin-bottom: 6px; }\n\
         .zyft-empty-title { font-size: 1.25em; font-weight: 600; opacity: 0.75; }\n\
         .zyft-empty-hint { opacity: 0.5; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION - 1,
    );
}
