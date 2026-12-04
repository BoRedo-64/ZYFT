//! Batch rename (F2 with several items selected): rename using a template
//! ("[Original file name]", "[1, 2, 3]"...) or find and replace, with a
//! live preview. Renames never overwrite: clashes are shown and block the
//! Rename button; swaps go through a temporary name.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib, pango};
use zyft::ops::batch::{self, Item, Pattern, Problem};

use super::ZyftWindow;
use crate::dialogs;
use crate::view::model;

/// Preview rows shown (all items are checked).
const PREVIEW_MAX: usize = 300;

struct Dialog {
    window: gtk::Window,
    by_template: gtk::ToggleButton,
    template: gtk::Entry,
    find: gtk::Entry,
    with: gtk::Entry,
    preview: gtk::ListBox,
    status: gtk::Label,
    rename: gtk::Button,
    items: Vec<Item>,
    /// Names in the folder (other than the batch's).
    taken: HashSet<OsString>,
    planned: RefCell<Vec<(String, String)>>,
}

impl ZyftWindow {
    pub(super) fn start_batch_rename(self: &Rc<Self>) {
        let infos = self.selected_infos();
        if infos.len() < 2 {
            return;
        }
        let items: Vec<Item> = infos
            .iter()
            .map(|i| Item {
                name: i.name().to_string_lossy().into_owned(),
                is_dir: model::is_dir(i),
            })
            .collect();
        let dir = self.location.borrow().clone();
        let d = build(self.window.upcast_ref(), items, self.model.names());
        d.window.present();
        d.template.grab_focus();
        d.template.select_region(0, -1);
        d.update();

        let weak = Rc::downgrade(self);
        let dw = Rc::downgrade(&d);
        d.rename.connect_clicked(move |_| {
            let (Some(this), Some(d)) = (weak.upgrade(), dw.upgrade()) else {
                return;
            };
            let renames = d.planned.borrow().clone();
            let taken = d.taken.clone();
            d.window.close();
            this.run_batch_rename(dir.clone(), renames, taken);
        });
    }

    fn run_batch_rename(
        self: &Rc<Self>,
        dir: gio::File,
        renames: Vec<(String, String)>,
        taken: HashSet<OsString>,
    ) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let errors =
                apply_renames(&dir, &renames, |n| taken.contains(&OsString::from(n))).await;
            if errors.is_empty() {
                crate::undo::record(crate::undo::Op::Renamed {
                    dir: dir.uri().to_string(),
                    pairs: renames.iter().filter(|(f, t)| f != t).cloned().collect(),
                });
            }
            let Some(this) = weak.upgrade() else { return };
            if this.location.borrow().equal(&dir) {
                let old: HashSet<OsString> = renames.iter().map(|(f, _)| f.into()).collect();
                this.model.remove_names(&old);
                // Whatever got renamed or not, show what is there now.
                let names: Vec<OsString> = renames
                    .iter()
                    .flat_map(|(f, t)| [OsString::from(f), OsString::from(t)])
                    .collect();
                let mut present = Vec::new();
                for n in names {
                    if dir
                        .child(&n)
                        .query_info_future(
                            "standard::name",
                            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                            glib::Priority::DEFAULT,
                        )
                        .await
                        .is_ok()
                        && !present.contains(&n)
                    {
                        present.push(n);
                    }
                }
                this.add_and_select(present, false);
            }
            if errors.is_empty() {
                let n = renames.iter().filter(|(f, t)| f != t).count();
                this.show_info(&format!(
                    "Renamed {n} item{}",
                    if n == 1 { "" } else { "s" }
                ));
            } else {
                dialogs::show_errors(
                    this.window.upcast_ref(),
                    "Some items could not be renamed",
                    &errors,
                );
            }
        });
    }
}

/// Renames `from -> to` in `dir` in a safe order (swaps go through a
/// temporary name; never overwrites). On failure, items moved aside get
/// their old names back. Returns the errors.
pub(super) async fn apply_renames(
    dir: &gio::File,
    renames: &[(String, String)],
    exists: impl Fn(&str) -> bool,
) -> Vec<String> {
    let steps = batch::order(renames, exists);
    // current name -> original name, for items moved aside.
    let mut aside: Vec<(String, String)> = Vec::new();
    let mut errors = Vec::new();
    for step in &steps {
        let result = dir
            .child(&step.from)
            .set_display_name_future(&step.to, glib::Priority::DEFAULT)
            .await;
        match result {
            Ok(_) => {
                if let Some(i) = aside.iter().position(|(cur, _)| *cur == step.from) {
                    aside.remove(i);
                }
                if step.to.starts_with(".zyft-rename-") {
                    aside.push((step.to.clone(), step.from.clone()));
                }
            }
            Err(e) => {
                errors.push(format!("Cannot rename “{}”: {}", step.from, e.message()));
                break;
            }
        }
    }
    for (cur, orig) in aside {
        if let Err(e) = dir
            .child(&cur)
            .set_display_name_future(&orig, glib::Priority::DEFAULT)
            .await
        {
            errors.push(format!("“{orig}” was left as “{cur}”: {}", e.message()));
        }
    }
    errors
}

fn build(parent: &gtk::Window, items: Vec<Item>, mut taken: HashSet<OsString>) -> Rc<Dialog> {
    for i in &items {
        taken.remove(&OsString::from(&i.name));
    }
    let window = dialogs::dialog_window(parent, &format!("Rename {} Items", items.len()));
    window.set_resizable(true);
    window.set_default_size(560, 500);
    let root = dialogs::padded_box();

    let by_template = gtk::ToggleButton::with_label("Rename using a template");
    let by_replace = gtk::ToggleButton::with_label("Find and replace text");
    by_replace.set_group(Some(&by_template));
    by_template.set_active(true);
    let modes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    modes.add_css_class("linked");
    modes.set_halign(gtk::Align::Center);
    modes.append(&by_template);
    modes.append(&by_replace);
    root.append(&modes);

    let stack = gtk::Stack::new();
    // Template page: entry + "Add" menu of tokens.
    let template = gtk::Entry::builder()
        .text(batch::ORIGINAL)
        .hexpand(true)
        .build();
    let add_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let add = gtk::MenuButton::builder().label("Add").build();
    let popover = gtk::Popover::new();
    popover.set_child(Some(&add_box));
    add.set_popover(Some(&popover));
    for (label, token) in [
        ("Original file name", batch::ORIGINAL),
        ("1, 2, 3, 4", batch::NUMBER_1),
        ("01, 02, 03, 04", batch::NUMBER_01),
        ("001, 002, 003, 004", batch::NUMBER_001),
    ] {
        let b = gtk::Button::with_label(label);
        b.add_css_class("flat");
        let (t, p) = (template.clone(), popover.clone());
        b.connect_clicked(move |_| {
            let mut pos = t.position();
            t.insert_text(token, &mut pos);
            t.set_position(pos);
            p.popdown();
            t.grab_focus_without_selecting();
        });
        add_box.append(&b);
    }
    let template_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    template_row.append(&template);
    template_row.append(&add);
    stack.add_named(&template_row, Some("template"));

    let find = gtk::Entry::builder()
        .placeholder_text("Existing text")
        .hexpand(true)
        .build();
    let with = gtk::Entry::builder()
        .placeholder_text("Replace with")
        .hexpand(true)
        .build();
    let replace_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    replace_row.append(&find);
    replace_row.append(&with);
    stack.add_named(&replace_row, Some("replace"));
    root.append(&stack);

    let preview = gtk::ListBox::new();
    preview.set_selection_mode(gtk::SelectionMode::None);
    preview.add_css_class("boxed-list");
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&preview)
        .build();
    root.append(&scroll);

    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_hexpand(true);
    status.set_wrap(true);
    let cancel = gtk::Button::with_label("Cancel");
    let rename = gtk::Button::with_label("Rename");
    rename.add_css_class("suggested-action");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.append(&status);
    buttons.append(&cancel);
    buttons.append(&rename);
    root.append(&buttons);
    window.set_child(Some(&root));
    let w = window.clone();
    cancel.connect_clicked(move |_| w.close());

    let d = Rc::new(Dialog {
        window,
        by_template: by_template.clone(),
        template: template.clone(),
        find: find.clone(),
        with: with.clone(),
        preview,
        status,
        rename: rename.clone(),
        items,
        taken,
        planned: RefCell::default(),
    });
    let (dw, st) = (Rc::downgrade(&d), stack.clone());
    by_template.connect_toggled(move |b| {
        let Some(d) = dw.upgrade() else { return };
        if b.is_active() {
            st.set_visible_child_name("template");
            d.template.grab_focus_without_selecting();
        } else {
            st.set_visible_child_name("replace");
            d.find.grab_focus();
        }
        d.update();
    });
    for entry in [&template, &find, &with] {
        let dw = Rc::downgrade(&d);
        entry.connect_changed(move |_| {
            if let Some(d) = dw.upgrade() {
                d.update();
            }
        });
        // Enter renames when allowed.
        let r = rename.clone();
        entry.connect_activate(move |_| {
            if r.is_sensitive() {
                r.emit_clicked();
            }
        });
    }
    // The dialog owns itself until closed.
    let keep = RefCell::new(Some(d.clone()));
    d.window.connect_destroy(move |_| {
        keep.take();
    });
    d
}

impl Dialog {
    fn pattern(&self) -> Pattern {
        if self.by_template.is_active() {
            Pattern::Template(self.template.text().to_string())
        } else {
            Pattern::Replace {
                find: self.find.text().to_string(),
                with: self.with.text().to_string(),
            }
        }
    }

    fn update(&self) {
        let new = batch::new_names(&self.items, &self.pattern());
        let taken = &self.taken;
        let problems = batch::check(&self.items, &new, |n| taken.contains(&OsString::from(n)));
        while let Some(row) = self.preview.row_at_index(0) {
            self.preview.remove(&row);
        }
        let mut changed = 0;
        for (k, ((item, name), problem)) in self.items.iter().zip(&new).zip(&problems).enumerate() {
            if item.name != *name {
                changed += 1;
            }
            if k < PREVIEW_MAX {
                self.preview
                    .append(&preview_row(&item.name, name, problem.as_ref()));
            }
        }
        if self.items.len() > PREVIEW_MAX {
            let more = gtk::Label::new(Some(&format!(
                "…and {} more",
                self.items.len() - PREVIEW_MAX
            )));
            more.add_css_class("dim-label");
            self.preview.append(&more);
        }
        let bad = problems.iter().filter(|p| p.is_some()).count();
        if bad > 0 {
            self.status.add_css_class("error");
            self.status.set_text(&format!(
                "{bad} name{} cannot be used",
                if bad == 1 { "" } else { "s" }
            ));
        } else {
            self.status.remove_css_class("error");
            self.status.set_text(&format!(
                "{changed} of {} will be renamed",
                self.items.len()
            ));
        }
        self.rename.set_sensitive(bad == 0 && changed > 0);
        self.planned
            .replace(self.items.iter().map(|i| i.name.clone()).zip(new).collect());
    }
}

fn preview_row(old: &str, new: &str, problem: Option<&Problem>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_homogeneous(true);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    row.set_margin_start(8);
    row.set_margin_end(8);
    let label = |text: &str| {
        let l = gtk::Label::new(Some(text));
        l.set_xalign(0.0);
        l.set_hexpand(true);
        l.set_width_chars(1);
        l.set_ellipsize(pango::EllipsizeMode::Middle);
        l
    };
    let from = label(old);
    from.add_css_class("dim-label");
    let to = label(&format!("→  {new}"));
    if let Some(p) = problem {
        to.add_css_class("error");
        to.set_tooltip_text(Some(&p.to_string()));
        to.set_text(&format!("→  {new}  ({p})"));
    }
    row.append(&from);
    row.append(&to);
    row
}
