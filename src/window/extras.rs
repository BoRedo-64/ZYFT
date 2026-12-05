//! Smaller context-menu features: Copy to… / Move to… (folder picker),
//! Set as Wallpaper (Omarchy), Mount Disk Image, Scripts, Open Item
//! Location (search results, Recent, Starred) and Open as Administrator.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{PendingFocus, ZyftWindow};
use crate::view::model;

/// Omarchy's own command for the desktop background.
const WALLPAPER_CMD: &str = "omarchy-theme-bg-set";

/// Script folders: ZYFT's own, and Nautilus' for compatibility.
fn script_dirs() -> Vec<PathBuf> {
    let data = glib::user_data_dir();
    vec![
        data.join("zyft").join("scripts"),
        data.join("nautilus").join("scripts"),
    ]
}

/// Executable files in the script folders (and one level of subfolders,
/// as "Folder/Script"), sorted. Blocking.
fn read_scripts(dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, prefix: &str, depth: u8, out: &mut Vec<(String, PathBuf)>) {
        use std::os::unix::fs::PermissionsExt;
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for e in read.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = std::fs::metadata(e.path()) else {
                continue;
            };
            let label = format!("{prefix}{name}");
            if meta.is_dir() {
                if depth == 0 {
                    walk(&e.path(), &format!("{label}/"), 1, out);
                }
            } else if meta.permissions().mode() & 0o111 != 0 {
                out.push((label, e.path()));
            }
        }
    }
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for dir in dirs {
        walk(dir, "", 0, &mut out);
    }
    out.sort_by(|a, b| model::natural_cmp(&a.0, &b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

fn is_disk_image(info: &gio::FileInfo) -> bool {
    let ct = info
        .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .or_else(|| info.content_type())
        .map(|c| c.to_string())
        .unwrap_or_default();
    ct == "application/x-cd-image"
        || ct == "application/x-raw-disk-image"
        || ct == "application/vnd.efi.iso"
        || ct == "application/x-iso9660-image"
}

fn is_image_or_video(info: &gio::FileInfo) -> bool {
    info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .or_else(|| info.content_type())
        .is_some_and(|c| c.starts_with("image/") || c.starts_with("video/"))
}

impl ZyftWindow {
    pub(super) fn install_extra_actions(self: &Rc<Self>) {
        type Handler = fn(&Rc<ZyftWindow>);
        let plain: [(&str, Handler); 6] = [
            ("copy-to", |w| w.pick_destination(false)),
            ("move-to", |w| w.pick_destination(true)),
            ("set-wallpaper", Self::set_wallpaper),
            ("mount-image", Self::mount_image),
            ("open-item-location", Self::open_item_location),
            ("open-as-admin", Self::open_as_admin),
        ];
        for (name, handler) in plain {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    handler(&this);
                }
            });
            self.add_action(&action);
        }
        let run = gio::SimpleAction::new("run-script", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        run.connect_activate(move |_, arg| {
            if let (Some(this), Some(path)) = (weak.upgrade(), arg.and_then(|a| a.get::<String>()))
            {
                this.run_script(PathBuf::from(path));
            }
        });
        self.add_action(&run);
    }

    /// Enables the extra actions for the current selection.
    pub(super) fn update_extra_actions(&self, infos: &[gio::FileInfo]) {
        let location = self.location.borrow().clone();
        let dir = location.clone();
        let files: Vec<gio::File> = infos.iter().map(|i| model::file_of(i, &dir)).collect();
        let all_local = !files.is_empty() && files.iter().all(|f| f.path().is_some());
        let one = infos.len() == 1;
        let in_view = self.model.is_searching()
            || location.uri() == crate::sidebar::STARRED_URI
            || (location.has_uri_scheme("recent") && location.parent().is_none());
        let set = |name: &str, on: bool| {
            if let Some(a) = self.actions.borrow().iter().find(|a| a.name() == name) {
                a.set_enabled(on);
            }
        };
        set("copy-to", all_local);
        set("move-to", all_local);
        set(
            "set-wallpaper",
            one && all_local
                && is_image_or_video(&infos[0])
                && glib::find_program_in_path(WALLPAPER_CMD).is_some(),
        );
        set("mount-image", one && all_local && is_disk_image(&infos[0]));
        set("open-item-location", one && in_view);
        set(
            "open-as-admin",
            (location.path().is_some() && infos.is_empty())
                || (one && all_local && model::is_dir(&infos[0])),
        );
    }

    /// Copy to… / Move to…: asks for a folder, then copies/moves there.
    fn pick_destination(self: &Rc<Self>, cut: bool) {
        let files = self.selected().files;
        if files.is_empty() {
            return;
        }
        let dialog = gtk::FileDialog::builder()
            .title(if cut { "Move to" } else { "Copy to" })
            .accept_label(if cut { "Move Here" } else { "Copy Here" })
            .modal(true)
            .build();
        if let Some(path) = self.location.borrow().path() {
            dialog.set_initial_folder(Some(&gio::File::for_path(path)));
        }
        let weak = Rc::downgrade(self);
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            let Ok(dest) = dialog.select_folder_future(Some(&window)).await else {
                return; // cancelled
            };
            if let Some(this) = weak.upgrade() {
                this.drop_files(files, dest, Some(cut));
            }
        });
    }

    /// Set as Wallpaper, through Omarchy's `omarchy-theme-bg-set`.
    fn set_wallpaper(self: &Rc<Self>) {
        let Some(path) = self.selected().files.first().and_then(|f| f.path()) else {
            return;
        };
        self.run_tool(
            vec![OsString::from(WALLPAPER_CMD), path.into_os_string()],
            "Wallpaper set",
            "Could not set the wallpaper",
        );
    }

    /// Mount Disk Image: read-only, through udisks (the drive then shows
    /// in the sidebar). `gnome-disk-image-mounter` if installed, else
    /// `udisksctl loop-setup`.
    fn mount_image(self: &Rc<Self>) {
        let Some(path) = self.selected().files.first().and_then(|f| f.path()) else {
            return;
        };
        let argv: Vec<OsString> =
            if glib::find_program_in_path("gnome-disk-image-mounter").is_some() {
                vec!["gnome-disk-image-mounter".into(), path.into_os_string()]
            } else {
                vec![
                    "udisksctl".into(),
                    "loop-setup".into(),
                    "--read-only".into(),
                    "--file".into(),
                    path.into_os_string(),
                ]
            };
        self.run_tool(argv, "Disk image mounted", "Could not mount the disk image");
    }

    /// Runs a helper program without blocking; reports how it ended.
    fn run_tool(self: &Rc<Self>, argv: Vec<OsString>, done: &'static str, failed: &'static str) {
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDERR_PIPE);
        let args: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
        let child = match launcher.spawn(&args) {
            Ok(c) => c,
            Err(e) => {
                self.report_error(&format!("{failed}: {}", e.message()));
                return;
            }
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = child.communicate_utf8_future(None).await;
            let Some(this) = weak.upgrade() else { return };
            match result {
                Ok((_, err)) if child.is_successful() => {
                    let _ = err;
                    this.show_info(done);
                }
                Ok((_, err)) => {
                    let msg = err.map(|e| e.trim().to_owned()).unwrap_or_default();
                    this.report_error(&format!("{failed}: {msg}"));
                }
                Err(e) => this.report_error(&format!("{failed}: {}", e.message())),
            }
        });
    }

    /// Fills the Scripts section (read off the main thread) when a menu
    /// opens: a "Scripts" submenu, or nothing when there are no scripts.
    pub(super) fn refresh_scripts_menu(&self) {
        let section = self.ops.scripts_section.clone();
        glib::spawn_future_local(async move {
            let Ok(scripts) = gio::spawn_blocking(|| read_scripts(&script_dirs())).await else {
                return;
            };
            section.remove_all();
            if scripts.is_empty() {
                return;
            }
            let menu = gio::Menu::new();
            for (label, path) in scripts {
                let item = gio::MenuItem::new(Some(&label), None);
                item.set_action_and_target_value(
                    Some("win.run-script"),
                    Some(&path.to_string_lossy().to_variant()),
                );
                menu.append_item(&item);
            }
            section.append_submenu(Some("Scripts"), &menu);
        });
    }

    /// Runs a script like Nautilus does: selected paths as arguments, the
    /// current folder as working directory, and the NAUTILUS_SCRIPT_*
    /// variables set.
    fn run_script(self: &Rc<Self>, script: PathBuf) {
        let location = self.location.borrow().clone();
        let files = self.selected().files;
        let paths: Vec<PathBuf> = files.iter().filter_map(|f| f.path()).collect();
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        if let Some(dir) = location.path() {
            launcher.set_cwd(&dir);
        }
        let joined = |v: Vec<String>| {
            let mut s = v.join("\n");
            if !s.is_empty() {
                s.push('\n');
            }
            s
        };
        launcher.setenv(
            "NAUTILUS_SCRIPT_SELECTED_FILE_PATHS",
            joined(
                paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            ),
            true,
        );
        launcher.setenv(
            "NAUTILUS_SCRIPT_SELECTED_URIS",
            joined(files.iter().map(|f| f.uri().to_string()).collect()),
            true,
        );
        launcher.setenv("NAUTILUS_SCRIPT_CURRENT_URI", location.uri().as_str(), true);
        let mut argv: Vec<&OsStr> = vec![script.as_os_str()];
        argv.extend(paths.iter().map(|p| p.as_os_str()));
        match launcher.spawn(&argv) {
            Ok(_) => tracing::info!(script = %script.display(), n = paths.len(), "script started"),
            Err(e) => self.report_error(&format!(
                "Cannot run {}: {}",
                script
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                e.message()
            )),
        }
    }

    /// Open Item Location: the folder holding the item (search results,
    /// Recent, Starred), with the item selected.
    fn open_item_location(self: &Rc<Self>) {
        let Some(file) = self.selected().files.into_iter().next() else {
            return;
        };
        // Recent items are recent:/// URIs pointing at the real file.
        let real = self
            .selected_infos()
            .first()
            .and_then(|i| i.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI))
            .map(|u| gio::File::for_uri(&u))
            .unwrap_or(file);
        let (Some(parent), Some(name)) = (real.parent(), real.basename()) else {
            return;
        };
        self.navigate_to(parent);
        self.pending_focus
            .replace(Some(PendingFocus::Child(name.into_os_string())));
    }

    /// Open as Administrator: the selected folder (or this one) through
    /// gvfs `admin://`, which asks for the password with polkit.
    fn open_as_admin(self: &Rc<Self>) {
        let infos = self.selected_infos();
        let target = match infos.as_slice() {
            [one] if model::is_dir(one) => self.selected().files.into_iter().next(),
            _ => Some(self.location.borrow().clone()),
        };
        let Some(path) = target.and_then(|f| f.path()) else {
            return;
        };
        let uri = format!(
            "admin://{}",
            gio::File::for_path(&path)
                .uri()
                .trim_start_matches("file://")
        );
        self.navigate_to(gio::File::for_uri(&uri));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_executables_one_level_deep() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::TempDir::new().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::create_dir_all(a.join("Tools/deeper")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let exe = |p: &Path| {
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        exe(&a.join("Resize 10"));
        exe(&a.join("Resize 2"));
        exe(&a.join("Tools/Convert"));
        exe(&a.join("Tools/deeper/Too deep"));
        exe(&b.join("Resize 2")); // same label in the Nautilus folder: once
        std::fs::write(a.join("notes.txt"), "not executable").unwrap();
        exe(&a.join(".hidden"));
        let labels: Vec<String> = read_scripts(&[a, b]).into_iter().map(|(l, _)| l).collect();
        assert_eq!(labels, ["Resize 2", "Resize 10", "Tools/Convert"]);
    }
}
