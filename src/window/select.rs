//! Select Items Matching (Ctrl+S): selects the items of the view whose
//! name matches a pattern (`*.jpg`, `IMG_??.png`, `*.png; *.jpg`, or plain
//! text for "contains"), case-insensitive.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use zyft::ops;

use super::ZyftWindow;
use crate::dialogs;

impl ZyftWindow {
    pub(super) fn install_select_actions(self: &Rc<Self>) {
        let action = gio::SimpleAction::new("select-pattern", None);
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.ask_select_pattern();
            }
        });
        self.add_action(&action);
    }

    /// Positions (in view order) of the items matching `pattern`.
    fn matching_positions(&self, pattern: &str) -> Vec<u32> {
        let sorted = &self.model.sorted;
        (0..sorted.n_items())
            .filter(|&i| {
                sorted
                    .item(i)
                    .and_downcast::<gio::FileInfo>()
                    .is_some_and(|info| ops::pattern_matches(pattern, &info.display_name()))
            })
            .collect()
    }

    fn ask_select_pattern(self: &Rc<Self>) {
        let dialog = dialogs::dialog_window(self.window.upcast_ref(), "Select Items Matching");
        let root = dialogs::padded_box();
        let heading = gtk::Label::new(Some("Select Items Matching"));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        let entry = gtk::Entry::builder()
            .placeholder_text("*.jpg; *.png")
            .hexpand(true)
            .width_chars(30)
            .build();
        let count = gtk::Label::new(Some("* is any text, ? one character; ; separates patterns"));
        count.set_xalign(0.0);
        count.add_css_class("dim-label");
        root.append(&heading);
        root.append(&entry);
        root.append(&count);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let cancel = gtk::Button::with_label("Cancel");
        let ok = gtk::Button::with_label("Select");
        ok.add_css_class("suggested-action");
        ok.set_sensitive(false);
        buttons.append(&cancel);
        buttons.append(&ok);
        root.append(&buttons);
        dialog.set_child(Some(&root));

        // Live count while typing.
        let (weak, c, o) = (Rc::downgrade(self), count.clone(), ok.clone());
        entry.connect_changed(move |e| {
            let Some(this) = weak.upgrade() else { return };
            let text = e.text();
            if text.trim().is_empty() {
                c.set_text("* is any text, ? one character; ; separates patterns");
                o.set_sensitive(false);
                return;
            }
            let n = this.matching_positions(&text).len();
            c.set_text(&match n {
                0 => "No items match".to_owned(),
                1 => "1 item matches".to_owned(),
                n => format!("{n} items match"),
            });
            o.set_sensitive(n > 0);
        });

        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let (d, e, weak) = (dialog.clone(), entry.clone(), Rc::downgrade(self));
        ok.connect_clicked(move |_| {
            d.close();
            if let Some(this) = weak.upgrade() {
                this.select_positions(&this.matching_positions(&e.text()));
            }
        });
        entry.connect_activate(move |_| {
            if ok.is_sensitive() {
                ok.emit_clicked();
            }
        });
        dialog.present();
        entry.grab_focus();
    }

    /// Replaces the selection with `positions` and shows the first.
    pub(super) fn select_positions(self: &Rc<Self>, positions: &[u32]) {
        let n = self.model.sorted.n_items();
        let selected = gtk::Bitset::new_empty();
        for &p in positions {
            selected.add(p);
        }
        self.model
            .selection
            .set_selection(&selected, &gtk::Bitset::new_range(0, n));
        if let Some(&first) = positions.first() {
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    this.list.scroll_to(first, gtk::ListScrollFlags::FOCUS);
                    this.focus_list();
                }
            });
        }
    }
}
