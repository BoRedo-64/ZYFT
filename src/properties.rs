//! Properties, shown in the side panel (Ctrl+I / Alt+Return): name, type, size (folders are
//! counted in a worker thread, live), location, link target, dates, free
//! space, and for one item owned by the user, editable permissions.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use crate::dialogs;
use zyft::ops::props::{self, TreeSize, Who};

const ATTRS: &str = "standard::*,time::modified,time::access,time::created,\
unix::mode,unix::uid,owner::user,owner::group,id::filesystem";

/// Properties of `files` (one or more), as a column of cards for the side
/// panel. A folder's size is counted in the background until `cancel` is
/// set.
pub fn build(files: Vec<gio::File>, cancel: Arc<AtomicBool>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header = gtk::Box::new(gtk::Orientation::Vertical, 6);
    header.add_css_class("zyft-stats-card");
    header.add_css_class("zyft-props-header");
    let icon = gtk::Image::new();
    icon.set_pixel_size(64);
    icon.add_css_class("zyft-props-icon");
    let title = gtk::Label::builder()
        .justify(gtk::Justification::Center)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .selectable(true)
        .focusable(false)
        .max_width_chars(24)
        .build();
    title.add_css_class("zyft-props-name");
    let kind = gtk::Label::builder()
        .justify(gtk::Justification::Center)
        .wrap(true)
        .max_width_chars(28)
        .build();
    kind.add_css_class("zyft-stats-sub");
    header.append(&icon);
    header.append(&title);
    header.append(&kind);
    root.append(&header);

    let rows = Rows {
        root: root.clone(),
        grid: RefCell::new(None),
        next: Cell::new(0),
    };
    let weak = root.downgrade();
    glib::spawn_future_local(async move {
        let mut infos = Vec::new();
        for f in &files {
            match f
                .query_info_future(
                    ATTRS,
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    glib::Priority::DEFAULT,
                )
                .await
            {
                Ok(i) => infos.push(i),
                Err(e) => {
                    rows.heading("ERROR");
                    rows.add_full(&value_label(&format!(
                        "{}: {}",
                        f.parse_name(),
                        e.message()
                    )));
                }
            }
        }
        if weak.upgrade().is_none() || infos.is_empty() || cancel.load(Ordering::Relaxed) {
            return;
        }
        fill(&rows, &title, &kind, &icon, &files, &infos, cancel).await;
    });
    root
}

fn value_label(text: &str) -> gtk::Label {
    let v = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .selectable(true)
        .focusable(false)
        .max_width_chars(22)
        .hexpand(true)
        .build();
    v.add_css_class("zyft-props-value");
    v
}

/// Key / value rows, in cards under headings.
struct Rows {
    root: gtk::Box,
    grid: RefCell<Option<gtk::Grid>>,
    next: Cell<i32>,
}

impl Rows {
    fn grid(&self) -> gtk::Grid {
        if self.grid.borrow().is_none() {
            self.heading("DETAILS");
        }
        self.grid.borrow().clone().expect("grid made above")
    }

    fn add_widget(&self, key: &str, value: &impl IsA<gtk::Widget>) {
        let grid = self.grid();
        let k = gtk::Label::new(Some(key));
        k.set_xalign(0.0);
        k.set_yalign(0.0);
        k.add_css_class("zyft-props-key");
        let row = self.next.get();
        grid.attach(&k, 0, row, 1, 1);
        grid.attach(value, 1, row, 1, 1);
        self.next.set(row + 1);
    }

    /// A widget across both columns.
    fn add_full(&self, value: &impl IsA<gtk::Widget>) {
        let grid = self.grid();
        let row = self.next.get();
        grid.attach(value, 0, row, 2, 1);
        self.next.set(row + 1);
    }

    fn add(&self, key: &str, value: &str) -> gtk::Label {
        let v = value_label(value);
        self.add_widget(key, &v);
        v
    }

    /// Starts a new card under `text`.
    fn heading(&self, text: &str) {
        let l = gtk::Label::new(Some(text));
        l.set_xalign(0.0);
        l.add_css_class("zyft-stats-heading");
        self.root.append(&l);
        let grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(14)
            .build();
        grid.add_css_class("zyft-stats-card");
        self.root.append(&grid);
        self.grid.replace(Some(grid));
        self.next.set(0);
    }
}

async fn fill(
    rows: &Rows,
    title: &gtk::Label,
    kind_label: &gtk::Label,
    icon: &gtk::Image,
    files: &[gio::File],
    infos: &[gio::FileInfo],
    cancel: Arc<AtomicBool>,
) {
    let single = (infos.len() == 1).then(|| &infos[0]);
    let is_dir = |i: &gio::FileInfo| i.file_type() == gio::FileType::Directory;

    match single {
        Some(info) => {
            title.set_text(&info.display_name());
            if crate::theme::icons() == crate::theme::Icons::Prism {
                // By its real kind: these infos carry no quick guess.
                let ct = info.content_type().unwrap_or_default();
                let kind = crate::theme::Kind::of(&ct, is_dir(info));
                crate::art::show_kind(icon, &info.display_name(), kind);
            } else if let Some(gicon) = info.icon() {
                icon.set_from_gicon(&gicon);
            }
            let ct = info.content_type().map(|s| s.to_string());
            let kind = match (&ct, info.file_type()) {
                (_, gio::FileType::SymbolicLink) => "Link".to_owned(),
                (Some(ct), _) => {
                    kind_label.set_tooltip_text(Some(ct));
                    gio::content_type_get_description(ct).to_string()
                }
                (None, _) => "Unknown".to_owned(),
            };
            kind_label.set_text(&kind);
        }
        None => {
            title.set_text(&format!("{} items", infos.len()));
            icon.set_icon_name(Some("edit-copy-symbolic"));
            let dirs = infos.iter().filter(|i| is_dir(i)).count();
            kind_label.set_text(&format!(
                "{dirs} folder{}, {} other item{}",
                plural(dirs),
                infos.len() - dirs,
                plural(infos.len() - dirs)
            ));
        }
    }

    // Size: plain files at once; anything with a folder is counted.
    let paths: Option<Vec<PathBuf>> = files.iter().map(|f| f.path()).collect();
    let any_dir = infos.iter().any(is_dir);
    let label = if any_dir { "Contents" } else { "Size" };
    let size = rows.add(label, "");
    match (any_dir, paths) {
        (false, _) => {
            let bytes: u64 = infos
                .iter()
                .map(|i| u64::try_from(i.size()).unwrap_or(0))
                .sum();
            size.set_text(&format_bytes(bytes));
        }
        (true, Some(paths)) => count_in_background(&size, paths, cancel),
        (true, None) => size.set_text("Unknown"),
    }

    if let Some(info) = single {
        let file = &files[0];
        if info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SYMLINK_TARGET) {
            if let Some(target) = info.symlink_target() {
                rows.add("Link target", &target.to_string_lossy());
            }
        }
        let parent = file
            .parent()
            .map(|p| p.parse_name().to_string())
            .unwrap_or_else(|| "–".to_owned());
        rows.add("Location", &parent);
        for (key, attr) in [
            ("Modified", "time::modified"),
            ("Accessed", "time::access"),
            ("Created", "time::created"),
        ] {
            if info.has_attribute(attr) {
                rows.add(key, &format_time(info.attribute_uint64(attr)));
            }
        }
    } else if let Some(parent) = files[0].parent() {
        if files
            .iter()
            .all(|f| f.parent().is_some_and(|p| p.equal(&parent)))
        {
            rows.add("Location", &parent.parse_name());
        }
    }

    // Free space on the filesystem.
    let fs_of = if single.is_some_and(is_dir) {
        files[0].clone()
    } else {
        files[0].parent().unwrap_or_else(|| files[0].clone())
    };
    if let Ok(fsinfo) = fs_of
        .query_filesystem_info_future("filesystem::free,filesystem::size", glib::Priority::DEFAULT)
        .await
    {
        let free = fsinfo.attribute_uint64("filesystem::free");
        let total = fsinfo.attribute_uint64("filesystem::size");
        if total > 0 {
            rows.add(
                "Free space",
                &format!(
                    "{} free of {}",
                    glib::format_size(free),
                    glib::format_size(total)
                ),
            );
        }
    }

    if let Some(info) = single {
        permissions(rows, &files[0], info);
    }
}

fn count_in_background(label: &gtk::Label, paths: Vec<PathBuf>, cancel: Arc<AtomicBool>) {
    label.set_text("Counting…");
    let (tx, rx) = mpsc::channel::<(TreeSize, bool)>();
    std::thread::spawn(move || {
        let progress = tx.clone();
        let total = props::tree_size(&paths, &cancel, |t| {
            let _ = progress.send((*t, false));
        });
        let _ = tx.send((total, true));
    });
    let weak = label.downgrade();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(label) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let mut latest = None;
        let mut gone = false;
        loop {
            match rx.try_recv() {
                Ok(m) => latest = Some(m),
                Err(mpsc::TryRecvError::Empty) => break,
                // Show what came before the thread ended (a small folder
                // is counted before the first look).
                Err(mpsc::TryRecvError::Disconnected) => {
                    gone = true;
                    break;
                }
            }
        }
        if gone && latest.is_none() {
            return glib::ControlFlow::Break;
        }
        if let Some((t, done)) = latest {
            let mut text = format!(
                "{} item{}, totalling {}",
                t.items,
                plural_u64(t.items),
                format_bytes(t.bytes)
            );
            if !done {
                text.push_str(" (counting…)");
            } else if t.unreadable > 0 {
                text.push_str(&format!(
                    "\n{} folder{} could not be read",
                    t.unreadable,
                    plural_u64(t.unreadable)
                ));
            }
            label.set_text(&text);
            if done {
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });
}

/// Owner, group and access levels; editable for the user's own local files.
fn permissions(rows: &Rows, file: &gio::File, info: &gio::FileInfo) {
    if !info.has_attribute("unix::mode") || info.file_type() == gio::FileType::SymbolicLink {
        return;
    }
    rows.heading("PERMISSIONS");
    let mode = Rc::new(Cell::new(info.attribute_uint32("unix::mode")));
    let is_dir = info.file_type() == gio::FileType::Directory;
    let owner = info.attribute_string("owner::user").map(|s| s.to_string());
    let group = info.attribute_string("owner::group").map(|s| s.to_string());
    rows.add("Owner", owner.as_deref().unwrap_or("–"));
    rows.add("Group", group.as_deref().unwrap_or("–"));
    let mine = file.path().is_some()
        && zyft::ops::trash::uid().is_some_and(|u| u == info.attribute_uint32("unix::uid"));

    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("error");
    let bits = gtk::Label::new(Some(&props::mode_string(mode.get())));
    bits.add_css_class("monospace");
    bits.add_css_class("dim-label");
    bits.set_xalign(0.0);

    let levels: &[&str] = if is_dir {
        &props::DIR_LEVELS
    } else {
        &props::FILE_LEVELS
    };
    let apply = {
        let (file, mode, status, bits) = (file.clone(), mode.clone(), status.clone(), bits.clone());
        Rc::new(move |new: u32| {
            let old = mode.get();
            if new == old {
                return;
            }
            mode.set(new);
            bits.set_text(&props::mode_string(new));
            let (file, mode, status, bits) =
                (file.clone(), mode.clone(), status.clone(), bits.clone());
            glib::spawn_future_local(async move {
                let set = gio::FileInfo::new();
                set.set_attribute_uint32("unix::mode", new);
                if let Err(e) = file
                    .set_attributes_future(
                        &set,
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        glib::Priority::DEFAULT,
                    )
                    .await
                {
                    status.set_text(&format!("Could not change permissions: {}", e.message()));
                    mode.set(old);
                    bits.set_text(&props::mode_string(old));
                } else {
                    status.set_text("");
                }
            });
        })
    };

    for (key, who) in [
        ("Owner access", Who::Owner),
        ("Group access", Who::Group),
        ("Others access", Who::Others),
    ] {
        let current = props::access_level(mode.get(), who, is_dir);
        let mut names: Vec<&str> = levels.to_vec();
        if current.is_none() {
            names.push("Custom");
        }
        let dropdown = gtk::DropDown::from_strings(&names);
        dropdown.set_hexpand(true);
        let custom = u32::try_from(levels.len()).unwrap_or(0);
        dropdown.set_selected(
            current
                .and_then(|c| u32::try_from(c).ok())
                .unwrap_or(custom),
        );
        dropdown.set_sensitive(mine);
        let (apply, mode) = (apply.clone(), mode.clone());
        dropdown.connect_selected_notify(move |d| {
            let level = d.selected() as usize;
            if level < levels.len() {
                apply(props::with_access_level(mode.get(), who, is_dir, level));
            }
        });
        rows.add_widget(key, &dropdown);
    }
    if !is_dir {
        let exec = gtk::CheckButton::with_label("Allow running as a program");
        exec.set_active(props::is_executable(mode.get()));
        exec.set_sensitive(mine);
        let (apply, mode) = (apply.clone(), mode.clone());
        exec.connect_toggled(move |c| apply(props::with_executable(mode.get(), c.is_active())));
        rows.add_full(&exec);
    }
    rows.add_widget("Mode", &bits);
    if is_dir && mine {
        if let Some(path) = file.path() {
            let text = gtk::Label::builder()
                .label("Change Permissions for Enclosed Files…")
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build();
            let button = gtk::Button::builder().child(&text).build();
            button.set_margin_top(4);
            let mode = mode.clone();
            button.connect_clicked(move |b| {
                if let Some(parent) = b.root().and_downcast::<gtk::Window>() {
                    ask_enclosed(&parent, path.clone(), mode.get());
                }
            });
            rows.add_full(&button);
        }
    }
    if !mine {
        let note = value_label("Only the owner can change permissions.");
        note.add_css_class("zyft-stats-note");
        rows.add_full(&note);
    }
    rows.add_full(&status);
}

/// "Change Permissions for Enclosed Files": access levels for the files
/// and for the folders inside `dir`, preset from the folder's own mode,
/// applied in a worker thread (symlinks skipped, same filesystem only).
fn ask_enclosed(parent: &gtk::Window, dir: PathBuf, dir_mode: u32) {
    let dialog = dialogs::dialog_window(parent, "Change Permissions for Enclosed Files");
    let root = dialogs::padded_box();
    let heading = gtk::Label::new(Some("Change Permissions for Enclosed Files"));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    root.append(&heading);
    let grid = gtk::Grid::builder()
        .row_spacing(6)
        .column_spacing(12)
        .build();
    for (col, title) in [(1, "Files"), (2, "Folders")] {
        let l = gtk::Label::new(Some(title));
        l.add_css_class("dim-label");
        grid.attach(&l, col, 0, 1, 1);
    }
    let preset = props::TreeLevels::from_dir_mode(dir_mode);
    let mut file_dd = Vec::new();
    let mut dir_dd = Vec::new();
    for (row, who) in ["Owner", "Group", "Others"].into_iter().enumerate() {
        let l = gtk::Label::new(Some(who));
        l.set_xalign(1.0);
        let r = i32::try_from(row).unwrap_or(0) + 1;
        grid.attach(&l, 0, r, 1, 1);
        let f = gtk::DropDown::from_strings(&props::FILE_LEVELS);
        f.set_selected(u32::try_from(preset.files[row]).unwrap_or(0));
        let d = gtk::DropDown::from_strings(&props::DIR_LEVELS);
        d.set_selected(u32::try_from(preset.dirs[row]).unwrap_or(0));
        grid.attach(&f, 1, r, 1, 1);
        grid.attach(&d, 2, r, 1, 1);
        file_dd.push(f);
        dir_dd.push(d);
    }
    root.append(&grid);
    let note = gtk::Label::new(Some(
        "Applies to everything inside this folder. Execute permission of files is kept.",
    ));
    note.set_wrap(true);
    note.set_xalign(0.0);
    note.add_css_class("dim-label");
    root.append(&note);
    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_wrap(true);
    root.append(&status);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Close");
    let ok = gtk::Button::with_label("Change");
    ok.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&ok);
    root.append(&buttons);
    dialog.set_child(Some(&root));

    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    dialog.connect_close_request(move |_| {
        s.store(true, Ordering::Relaxed);
        glib::Propagation::Proceed
    });
    let d = dialog.clone();
    cancel.connect_clicked(move |_| d.close());
    ok.connect_clicked(move |ok| {
        let pick =
            |v: &[gtk::DropDown]| -> [usize; 3] { [0, 1, 2].map(|i| v[i].selected() as usize) };
        let levels = props::TreeLevels {
            files: pick(&file_dd),
            dirs: pick(&dir_dd),
        };
        ok.set_sensitive(false);
        status.remove_css_class("error");
        status.set_text("Changing…");
        let (dir, stop, status, ok) = (dir.clone(), stop.clone(), status.clone(), ok.clone());
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || props::apply_tree_levels(&dir, &levels, &stop)).await;
            ok.set_sensitive(true);
            match result {
                Ok(r) if r.errors.is_empty() => status.set_text(&format!(
                    "Changed {} item{}",
                    r.changed,
                    plural_u64(r.changed)
                )),
                Ok(r) => {
                    status.add_css_class("error");
                    status.set_text(&format!(
                        "Changed {} item{}; failed:\n{}",
                        r.changed,
                        plural_u64(r.changed),
                        r.errors
                            .iter()
                            .take(5)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("\n")
                    ));
                }
                Err(_) => status.set_text("Failed unexpectedly"),
            }
        });
    });
    dialog.present();
    cancel.grab_focus();
}

fn format_bytes(bytes: u64) -> String {
    let short = glib::format_size(bytes);
    if bytes < 1000 {
        short.to_string()
    } else {
        format!("{short} ({} bytes)", group_digits(bytes))
    }
}

fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn format_time(secs: u64) -> String {
    i64::try_from(secs)
        .ok()
        .and_then(|s| glib::DateTime::from_unix_local(s).ok())
        .and_then(|d| d.format("%A %e %B %Y, %H:%M:%S").ok())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|| "–".to_owned())
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn plural_u64(n: u64) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn digits_grouped() {
        assert_eq!(super::group_digits(1), "1");
        assert_eq!(super::group_digits(1234), "1,234");
        assert_eq!(super::group_digits(1234567), "1,234,567");
    }
}
