//! Compress… (name + format dialog) and Extract Here, run as file
//! operations (progress bar with Cancel in the status bar).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use gtk::prelude::*;
use gtk::{gio, glib};
use zyft::ops::archive::{self, ExtractError, Format};
use zyft::ops::{self, props};

use super::ZyftWindow;
use crate::dialogs;
use crate::view::model;

impl ZyftWindow {
    /// True if every selected item is an archive bsdtar can extract.
    pub(super) fn selection_is_archives(infos: &[gio::FileInfo]) -> bool {
        !infos.is_empty()
            && infos.iter().all(|i| {
                i.file_type() == gio::FileType::Regular
                    && i.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
                        .or_else(|| i.content_type())
                        .is_some_and(|ct| archive::is_archive(&ct))
            })
    }

    pub(super) fn compress_selected(self: &Rc<Self>) {
        let infos = self.selected_infos();
        let dir = self.location.borrow().clone();
        let Some(dir_path) = dir.path() else { return };
        if infos.is_empty() || self.model.is_searching() {
            return;
        }
        let names: Vec<OsString> = infos.iter().map(|i| i.name().into_os_string()).collect();
        let default = if infos.len() == 1 {
            let n = infos[0].display_name().to_string();
            let is_dir = model::is_dir(&infos[0]);
            ops::split_ext(&n, is_dir).0.to_owned()
        } else {
            "Archive".to_owned()
        };
        let taken = self.model.names();
        let weak = Rc::downgrade(self);
        ask_compress(
            self.window.upcast_ref(),
            &default,
            taken,
            move |name, format| {
                if let Some(this) = weak.upgrade() {
                    this.run_compress(dir_path.clone(), names.clone(), name, format);
                }
            },
        );
    }

    fn run_compress(
        self: &Rc<Self>,
        dir: PathBuf,
        names: Vec<OsString>,
        name: String,
        format: Format,
    ) {
        if self.ops.running.borrow().is_some() {
            self.show_info("Another operation is still running");
            return;
        }
        let location = gio::File::for_path(&dir);
        let label = format!("Compressing into “{name}{}”", format.ext());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(this) = weak.upgrade() else { return };
            let result = this
                .run_operation(&label, move |ctl| {
                    // Count items first, for a real progress bar.
                    let paths: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
                    let never = AtomicBool::new(false);
                    let count = props::tree_size(&paths, &never, |_| {});
                    let entries = count.items + names.len() as u64;
                    archive::compress(&dir, &names, &name, format, entries, &ctl)
                        .map(|made| vec![dir.join(made)])
                })
                .await;
            this.finish_archive_op(&location, result, "compress");
        });
    }

    pub(super) fn extract_selected(self: &Rc<Self>) {
        if self.ops.running.borrow().is_some() {
            self.show_info("Another operation is still running");
            return;
        }
        let selected = self.selected();
        if !Self::selection_is_archives(&selected.infos) {
            return;
        }
        let Some(paths) = selected
            .files
            .iter()
            .map(|f| f.path())
            .collect::<Option<Vec<PathBuf>>>()
        else {
            return;
        };
        let location = self.location.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut made: Vec<PathBuf> = Vec::new();
            let mut failure: Option<Option<String>> = None;
            'archives: for path in paths {
                let file = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let label = format!("Extracting “{file}”");
                let mut password: Option<String> = None;
                loop {
                    let Some(this) = weak.upgrade() else { return };
                    // The password dialog leaves time to start something else.
                    if this.ops.running.borrow().is_some() {
                        failure = Some(Some("Another operation is still running".to_owned()));
                        break 'archives;
                    }
                    let (p, pw) = (path.clone(), password.clone());
                    let result = this
                        .run_operation(&label, move |ctl| archive::extract(&p, pw.as_deref(), &ctl))
                        .await;
                    match result {
                        None => return,
                        Some(Ok(name)) => {
                            made.push(path.parent().map(|d| d.join(&name)).unwrap_or_default());
                            break;
                        }
                        Some(Err(ExtractError::Cancelled)) => {
                            failure = Some(None);
                            break 'archives;
                        }
                        Some(Err(ExtractError::Failed(e))) => {
                            failure = Some(Some(format!("“{file}”: {e}")));
                            break 'archives;
                        }
                        Some(Err(ExtractError::Password { wrong })) => {
                            let parent = this.window.clone();
                            drop(this);
                            match dialogs::ask_password(parent.upcast_ref(), &file, wrong).await {
                                Some(pw) => password = Some(pw),
                                None => {
                                    failure = Some(None);
                                    break 'archives;
                                }
                            }
                        }
                    }
                }
            }
            let Some(this) = weak.upgrade() else { return };
            if !made.is_empty() {
                this.finish_archive_op(&location, Some(Ok(made)), "extract");
            }
            if let Some(f) = failure {
                this.finish_archive_op(&location, Some(Err(f)), "extract");
            }
        });
    }

    fn finish_archive_op(
        self: &Rc<Self>,
        location: &gio::File,
        result: Option<Result<Vec<PathBuf>, Option<String>>>,
        what: &str,
    ) {
        match result {
            None => {}
            Some(Ok(made)) => {
                crate::undo::record(crate::undo::Op::Made(
                    made.iter()
                        .map(|p| gio::File::for_path(p).uri().to_string())
                        .collect(),
                ));
                let here = location.path();
                let names: Vec<OsString> = made
                    .iter()
                    .filter(|p| p.parent() == here.as_deref())
                    .filter_map(|p| p.file_name().map(|n| n.to_owned()))
                    .collect();
                if self.location.borrow().equal(location) && !self.model.is_searching() {
                    self.add_and_select(names, false);
                }
                self.show_info(if what == "compress" {
                    "Archive created"
                } else {
                    "Extracted"
                });
            }
            Some(Err(None)) => self.show_info("Cancelled"),
            Some(Err(Some(e))) => dialogs::show_errors(
                self.window.upcast_ref(),
                if what == "compress" {
                    "Could not create the archive"
                } else {
                    "Could not extract"
                },
                &[e],
            ),
        }
    }
}

/// Asks for the archive name and format; calls `done` on Create.
fn ask_compress(
    parent: &gtk::Window,
    default: &str,
    taken: HashSet<OsString>,
    done: impl Fn(String, Format) + 'static,
) {
    let dialog = dialogs::dialog_window(parent, "Compress");
    let root = dialogs::padded_box();
    let heading = gtk::Label::new(Some("Create Archive"));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    root.append(&heading);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let entry = gtk::Entry::builder().text(default).hexpand(true).build();
    let labels: Vec<&str> = Format::ALL.iter().map(|f| f.label()).collect();
    let formats = gtk::DropDown::from_strings(&labels);
    row.append(&entry);
    row.append(&formats);
    root.append(&row);
    let error = gtk::Label::new(None);
    error.set_xalign(0.0);
    error.add_css_class("error");
    root.append(&error);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let create = gtk::Button::with_label("Create");
    create.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&create);
    root.append(&buttons);
    dialog.set_child(Some(&root));

    let format = {
        let formats = formats.clone();
        move || {
            Format::ALL
                .get(formats.selected() as usize)
                .copied()
                .unwrap_or(Format::Zip)
        }
    };
    // Validation: the archive name (with its extension) must be usable;
    // if taken, " (2)" is added, so only report bad names.
    let validate = {
        let (entry, error, create, format) =
            (entry.clone(), error.clone(), create.clone(), format.clone());
        Rc::new(move || {
            let full = format!("{}{}", entry.text().trim(), format().ext());
            let result = if entry.text().trim().is_empty() {
                Err(ops::NameError::Empty)
            } else {
                ops::validate_name(&full, None, |_| false)
            };
            match result {
                Ok(_) => {
                    let note = if taken.contains(&OsString::from(&full)) {
                        format!("“{full}” exists; a number will be added")
                    } else {
                        String::new()
                    };
                    error.remove_css_class("error");
                    error.add_css_class("dim-label");
                    error.set_text(&note);
                    create.set_sensitive(true);
                }
                Err(e) => {
                    error.remove_css_class("dim-label");
                    error.add_css_class("error");
                    error.set_text(&e.to_string());
                    create.set_sensitive(false);
                }
            }
        })
    };
    validate();
    let v = validate.clone();
    entry.connect_changed(move |_| v());
    let v = validate.clone();
    formats.connect_selected_notify(move |_| v());

    let d = dialog.clone();
    cancel.connect_clicked(move |_| d.close());
    let (d, e) = (dialog.clone(), entry.clone());
    create.connect_clicked(move |_| {
        d.close();
        done(e.text().trim().to_owned(), format());
    });
    let c = create.clone();
    entry.connect_activate(move |_| {
        if c.is_sensitive() {
            c.emit_clicked();
        }
    });
    dialog.present();
    entry.grab_focus();
}
