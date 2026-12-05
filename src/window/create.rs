//! Creating files: New Document (empty, or a copy of a template from the
//! templates folder) and Make Link. Both never overwrite (a free name is
//! picked, and creation itself fails rather than replace), and both are
//! undoable (undo moves the new item to the trash).

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use zyft::ops;

use super::ZyftWindow;
use crate::undo::{NewKind, Op};

/// The templates folder: XDG_TEMPLATES_DIR, or `~/Templates` when it is
/// unset or set to the home folder itself (which means "none" in XDG).
pub(super) fn templates_dir() -> PathBuf {
    let home = glib::home_dir();
    match glib::user_special_dir(glib::UserDirectory::Templates) {
        Some(dir) if dir != home => dir,
        _ => home.join("Templates"),
    }
}

/// Templates to offer: (label, file) for files, and (folder label, its
/// files) one level deep. Hidden entries are skipped. Blocking.
fn read_templates(dir: &std::path::Path) -> Vec<(String, Vec<(String, PathBuf)>)> {
    let list = |dir: &std::path::Path| -> Vec<(String, PathBuf, bool)> {
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut v: Vec<(String, PathBuf, bool)> = read
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    return None;
                }
                // Follow links here: a template may be a link to a file.
                let is_dir = std::fs::metadata(e.path()).ok()?.is_dir();
                Some((name, e.path(), is_dir))
            })
            .collect();
        v.sort_by(|a, b| crate::view::model::natural_cmp(&a.0, &b.0));
        v
    };
    let label = |name: &str| ops::split_ext(name, false).0.to_owned();
    let mut top = Vec::new();
    let mut files = Vec::new();
    for (name, path, is_dir) in list(dir) {
        if is_dir {
            let inner: Vec<(String, PathBuf)> = list(&path)
                .into_iter()
                .filter(|(_, _, d)| !d)
                .map(|(n, p, _)| (label(&n), p))
                .collect();
            if !inner.is_empty() {
                top.push((name, inner));
            }
        } else {
            files.push((label(&name), path));
        }
    }
    // Loose files first, as one unnamed group.
    top.insert(0, (String::new(), files));
    top
}

/// Makes `dest` as `kind` describes. Fails if `dest` exists.
pub(super) async fn make_new(dest: &gio::File, kind: &NewKind) -> Result<(), glib::Error> {
    match kind {
        NewKind::Empty => dest
            .create_future(gio::FileCreateFlags::NONE, glib::Priority::DEFAULT)
            .await
            .map(|_| ()),
        NewKind::Template(uri) => {
            let (copy, _progress) = gio::File::for_uri(uri).copy_future(
                dest,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
                glib::Priority::DEFAULT,
            );
            copy.await
        }
        NewKind::Link(target) => {
            // No async variant in this GIO binding: a worker thread.
            let (dest, target) = (dest.clone(), target.clone());
            gio::spawn_blocking(move || dest.make_symbolic_link(&target, gio::Cancellable::NONE))
                .await
                .unwrap_or_else(|_| {
                    Err(glib::Error::new(
                        gio::IOErrorEnum::Failed,
                        "link worker failed",
                    ))
                })
        }
    }
}

impl ZyftWindow {
    pub(super) fn install_create_actions(self: &Rc<Self>) {
        // win.new-document("") = empty document, else a template's URI.
        let action = gio::SimpleAction::new("new-document", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, arg| {
            let (Some(this), Some(arg)) = (weak.upgrade(), arg.and_then(|a| a.get::<String>()))
            else {
                return;
            };
            if arg.is_empty() {
                this.create_new(vec![(OsString::from("New Document"), NewKind::Empty)], true);
            } else {
                let file = gio::File::for_uri(&arg);
                let name = file
                    .basename()
                    .map(PathBuf::into_os_string)
                    .unwrap_or_default();
                this.create_new(vec![(name, NewKind::Template(arg))], true);
            }
        });
        self.add_action(&action);
    }

    /// Fills the New Document submenu from the templates folder (read off
    /// the main thread), each time the folder menu opens.
    pub(super) fn refresh_templates_menu(&self) {
        let menu = self.ops.templates_menu.clone();
        glib::spawn_future_local(async move {
            let dir = templates_dir();
            let shown = dir.clone();
            let Ok(groups) = gio::spawn_blocking(move || read_templates(&dir)).await else {
                return;
            };
            menu.remove_all();
            let item = |label: &str, uri: &str| {
                let i = gio::MenuItem::new(Some(label), None);
                i.set_action_and_target_value(Some("win.new-document"), Some(&uri.to_variant()));
                i
            };
            let empty = gio::Menu::new();
            empty.append_item(&item("Empty Document", ""));
            menu.append_section(None, &empty);
            let mut any = false;
            let templates = gio::Menu::new();
            for (folder, files) in groups {
                if folder.is_empty() {
                    for (label, path) in files {
                        templates.append_item(&item(&label, &gio::File::for_path(path).uri()));
                        any = true;
                    }
                } else {
                    let sub = gio::Menu::new();
                    for (label, path) in files {
                        sub.append_item(&item(&label, &gio::File::for_path(path).uri()));
                    }
                    templates.append_submenu(Some(&folder), &sub);
                    any = true;
                }
            }
            if !any {
                // A hint, greyed out (no action).
                let hint = format!("Put templates in {}", shown.display());
                templates.append_item(&gio::MenuItem::new(Some(&hint), Some("win.no-op")));
            }
            menu.append_section(None, &templates);
        });
    }

    /// Make Link: a symlink to each selected item, named "Link to …", in
    /// the current folder.
    pub(super) fn make_links(self: &Rc<Self>) {
        let wanted: Vec<(OsString, NewKind)> = self
            .selected()
            .files
            .iter()
            .filter_map(|f| {
                let path = f.path()?;
                let mut name = OsString::from("Link to ");
                name.push(path.file_name()?);
                Some((name, NewKind::Link(path)))
            })
            .collect();
        self.create_new(wanted, false);
    }

    /// Creates each (wanted name, kind) in the current folder under a free
    /// name, records undo, then selects them (and renames a single one if
    /// `rename`).
    fn create_new(self: &Rc<Self>, wanted: Vec<(OsString, NewKind)>, rename: bool) {
        let dir = self.location.borrow().clone();
        if dir.path().is_none() || wanted.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut taken: HashSet<OsString> = match weak.upgrade() {
                Some(this) => this.model.names(),
                None => return,
            };
            let mut made: Vec<OsString> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            for (base, kind) in wanted {
                let mut done = false;
                for _ in 0..10 {
                    let name = ops::unique_name(&base, false, |n: &OsStr| taken.contains(n));
                    let dest = dir.child(&name);
                    match make_new(&dest, &kind).await {
                        Ok(()) => {
                            crate::undo::record(Op::NewFile {
                                uri: dest.uri().to_string(),
                                kind: kind.clone(),
                            });
                            taken.insert(name.clone());
                            made.push(name);
                            done = true;
                            break;
                        }
                        // Taken meanwhile (or not listed yet): next number.
                        Err(e) if e.matches(gio::IOErrorEnum::Exists) => {
                            taken.insert(name);
                        }
                        Err(e) => {
                            errors.push(format!("“{}”: {}", base.to_string_lossy(), e.message()));
                            done = true;
                            break;
                        }
                    }
                }
                if !done {
                    errors.push(format!("“{}”: no free name", base.to_string_lossy()));
                }
            }
            let Some(this) = weak.upgrade() else { return };
            if this.location.borrow().equal(&dir) {
                let rename = rename && made.len() == 1;
                this.add_and_select(made, rename);
            }
            if !errors.is_empty() {
                crate::dialogs::show_errors(this.window.upcast_ref(), "Could not create", &errors);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_listed_sorted_with_folders_one_level_deep() {
        let dir = tempfile::TempDir::new().unwrap();
        let tmp = dir.path();
        std::fs::create_dir_all(tmp.join("Office/deeper")).unwrap();
        std::fs::write(tmp.join("note10.txt"), "").unwrap();
        std::fs::write(tmp.join("note2.txt"), "").unwrap();
        std::fs::write(tmp.join(".hidden"), "").unwrap();
        std::fs::write(tmp.join("Office/Letter.odt"), "").unwrap();
        std::fs::write(tmp.join("Office/deeper/x.txt"), "").unwrap();
        std::fs::create_dir_all(tmp.join("Empty")).unwrap();
        let groups = read_templates(tmp);
        let labels: Vec<(String, Vec<String>)> = groups
            .into_iter()
            .map(|(f, files)| (f, files.into_iter().map(|(l, _)| l).collect()))
            .collect();
        assert_eq!(
            labels,
            vec![
                (String::new(), vec!["note2".to_owned(), "note10".to_owned()]),
                ("Office".to_owned(), vec!["Letter".to_owned()]),
            ]
        );
    }
}
