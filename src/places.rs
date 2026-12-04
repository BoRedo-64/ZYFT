//! App-wide sidebar data shared by every window and tab:
//! - bookmarks: `~/.config/gtk-3.0/bookmarks`, the GTK bookmarks file also
//!   used by Nautilus and file choosers;
//! - starred files: `~/.local/share/zyft/starred` (one URI per line);
//! - drives and mounts: `gio::VolumeMonitor`, created after the first
//!   window is drawn (it talks to the volume monitor daemons).
//!
//! Changes are announced through `changed()`, a hub every sidebar listens to.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gio, glib};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub uri: String,
    /// Custom name, if any.
    pub label: Option<String>,
}

#[derive(Default)]
struct State {
    bookmarks: Vec<Bookmark>,
    bookmarks_loaded: bool,
    bookmarks_monitor: Option<gio::FileMonitor>,
    starred: Vec<String>,
    starred_set: HashSet<String>,
    starred_loaded: bool,
    volumes: Option<gio::VolumeMonitor>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static HUB: gio::SimpleAction = gio::SimpleAction::new("places-changed", None);
    static LOADING: Cell<bool> = const { Cell::new(false) };
}

/// Fires when bookmarks, starred files or mounts change.
pub fn connect_changed(f: impl Fn() + 'static) -> glib::SignalHandlerId {
    HUB.with(|h| h.connect_activate(move |_, _| f()))
}

pub fn disconnect(id: glib::SignalHandlerId) {
    HUB.with(|h| h.disconnect(id));
}

fn changed() {
    HUB.with(|h| h.activate(None));
}

fn bookmarks_file() -> gio::File {
    gio::File::for_path(glib::user_config_dir().join("gtk-3.0").join("bookmarks"))
}

fn starred_file() -> PathBuf {
    glib::user_data_dir().join("zyft").join("starred")
}

/// Loads bookmarks and starred files (async, once) and starts watching
/// drives. Call after the first frame.
pub fn load() {
    if LOADING.with(|l| l.replace(true)) {
        return;
    }
    glib::spawn_future_local(async {
        let file = bookmarks_file();
        let text = match file.load_contents_future().await {
            Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => String::new(),
        };
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.bookmarks = parse_bookmarks(&text);
            s.bookmarks_loaded = true;
        });
        watch_bookmarks(&file);
        let starred = gio::File::for_path(starred_file());
        let text = match starred.load_contents_future().await {
            Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => String::new(),
        };
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.starred = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            s.starred_set = s.starred.iter().cloned().collect();
            s.starred_loaded = true;
        });
        changed();
    });
    // Volume monitor: after this idle, so the first window is never held up.
    glib::idle_add_local_once(|| {
        let monitor = gio::VolumeMonitor::get();
        for signal in [
            "mount-added",
            "mount-removed",
            "mount-changed",
            "volume-added",
            "volume-removed",
            "volume-changed",
        ] {
            monitor.connect_local(signal, false, |_| {
                changed();
                None
            });
        }
        STATE.with(|s| s.borrow_mut().volumes = Some(monitor));
        changed();
    });
}

fn watch_bookmarks(file: &gio::File) {
    match file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
        Ok(monitor) => {
            monitor.connect_changed(|_, _, _, event| {
                if matches!(
                    event,
                    gio::FileMonitorEvent::ChangesDoneHint
                        | gio::FileMonitorEvent::Created
                        | gio::FileMonitorEvent::Deleted
                ) {
                    reload_bookmarks();
                }
            });
            STATE.with(|s| s.borrow_mut().bookmarks_monitor = Some(monitor));
        }
        Err(e) => tracing::debug!("cannot watch bookmarks: {e}"),
    }
}

fn reload_bookmarks() {
    glib::spawn_future_local(async {
        let text = match bookmarks_file().load_contents_future().await {
            Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => String::new(),
        };
        let new = parse_bookmarks(&text);
        let differs = STATE.with(|s| {
            let mut s = s.borrow_mut();
            let differs = s.bookmarks != new;
            s.bookmarks = new;
            differs
        });
        if differs {
            changed();
        }
    });
}

pub fn bookmarks() -> Vec<Bookmark> {
    STATE.with(|s| s.borrow().bookmarks.clone())
}

pub fn is_bookmarked(uri: &str) -> bool {
    STATE.with(|s| s.borrow().bookmarks.iter().any(|b| b.uri == uri))
}

/// Adds (at the end) or removes a bookmark and saves the file.
pub fn set_bookmarked(file: &gio::File, on: bool, on_error: impl Fn(String) + 'static) {
    let uri = file.uri().to_string();
    let saved = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.bookmarks_loaded {
            return None;
        }
        let before = s.bookmarks.len();
        s.bookmarks.retain(|b| b.uri != uri);
        if on {
            s.bookmarks.push(Bookmark {
                uri: uri.clone(),
                label: None,
            });
        }
        (on || s.bookmarks.len() != before).then(|| serialize_bookmarks(&s.bookmarks))
    });
    let Some(text) = saved else { return };
    changed();
    save_bookmarks(text, on_error);
}

/// Moves the bookmark `uri` to position `to` among the bookmarks (it takes
/// that bookmark's place) and saves the file.
pub fn move_bookmark(uri: &str, to: usize, on_error: impl Fn(String) + 'static) {
    let saved = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let from = s.bookmarks.iter().position(|b| b.uri == uri)?;
        move_item(&mut s.bookmarks, from, to).then(|| serialize_bookmarks(&s.bookmarks))
    });
    let Some(text) = saved else { return };
    changed();
    save_bookmarks(text, on_error);
}

/// Gives the bookmark `uri` a custom name; an empty or blank one brings
/// back the folder's own name. Line breaks become spaces (one per line).
pub fn rename_bookmark(uri: &str, label: &str, on_error: impl Fn(String) + 'static) {
    let label = clean_label(label);
    let saved = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let b = s.bookmarks.iter_mut().find(|b| b.uri == uri)?;
        if b.label == label {
            return None;
        }
        b.label = label;
        Some(serialize_bookmarks(&s.bookmarks))
    });
    let Some(text) = saved else { return };
    changed();
    save_bookmarks(text, on_error);
}

fn save_bookmarks(text: String, on_error: impl Fn(String) + 'static) {
    glib::spawn_future_local(async move {
        let file = bookmarks_file();
        if let Some(dir) = file.parent() {
            let _ = dir.make_directory_future(glib::Priority::DEFAULT).await;
        }
        if let Err((_, e)) = file
            .replace_contents_future(text.into_bytes(), None, false, gio::FileCreateFlags::NONE)
            .await
        {
            on_error(format!("Could not save bookmarks: {}", e.message()));
        }
    });
}

pub fn is_starred(uri: &str) -> bool {
    STATE.with(|s| s.borrow().starred_set.contains(uri))
}

pub fn starred() -> Vec<String> {
    STATE.with(|s| s.borrow().starred.clone())
}

/// Stars or unstars files and saves the list.
pub fn set_starred(files: &[gio::File], on: bool, on_error: impl Fn(String) + 'static) {
    let text = STATE.with(|s| {
        let mut s = s.borrow_mut();
        for f in files {
            let uri = f.uri().to_string();
            if on {
                if s.starred_set.insert(uri.clone()) {
                    s.starred.push(uri);
                }
            } else if s.starred_set.remove(&uri) {
                s.starred.retain(|u| *u != uri);
            }
        }
        let mut text = s.starred.join("\n");
        text.push('\n');
        text
    });
    changed();
    let path = starred_file();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, &path)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            on_error("Could not save starred files".to_owned());
        }
    });
}

/// Mounted filesystems and unmounted volumes to show, once watching.
pub enum Device {
    Mount(gio::Mount),
    Volume(gio::Volume),
}

pub fn devices() -> Vec<Device> {
    let Some(monitor) = STATE.with(|s| s.borrow().volumes.clone()) else {
        return Vec::new();
    };
    let mut out: Vec<Device> = Vec::new();
    for mount in monitor.mounts() {
        if mount.is_shadowed() {
            continue;
        }
        out.push(Device::Mount(mount));
    }
    for volume in monitor.volumes() {
        if volume.get_mount().is_none() {
            out.push(Device::Volume(volume));
        }
    }
    out
}

/// Moves `v[from]` to index `to` (clamped). Returns false if nothing moved.
pub fn move_item<T>(v: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= v.len() || v.is_empty() {
        return false;
    }
    let to = to.min(v.len() - 1);
    if from == to {
        return false;
    }
    let item = v.remove(from);
    v.insert(to, item);
    true
}

/// A bookmark name as stored: trimmed, one line, None if blank.
pub fn clean_label(label: &str) -> Option<String> {
    let one_line: String = label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// `uri [label]` lines; blank and malformed lines are skipped.
pub fn parse_bookmarks(text: &str) -> Vec<Bookmark> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let (uri, label) = match line.split_once(' ') {
                Some((u, l)) if !l.trim().is_empty() => (u, Some(l.trim().to_owned())),
                Some((u, _)) => (u, None),
                None => (line, None),
            };
            uri.contains("://").then(|| Bookmark {
                uri: uri.to_owned(),
                label,
            })
        })
        .collect()
}

pub fn serialize_bookmarks(bookmarks: &[Bookmark]) -> String {
    let mut out = String::new();
    for b in bookmarks {
        out.push_str(&b.uri);
        if let Some(label) = &b.label {
            out.push(' ');
            out.push_str(label);
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmarks_round_trip() {
        let text = "file:///home/u/Projects\nfile:///home/u/a%20b My Stuff\n\ngarbage\nsftp://host/x Server \n";
        let b = parse_bookmarks(text);
        assert_eq!(b.len(), 3);
        assert_eq!(
            b[0],
            Bookmark {
                uri: "file:///home/u/Projects".into(),
                label: None
            }
        );
        assert_eq!(b[1].label.as_deref(), Some("My Stuff"));
        assert_eq!(b[2].label.as_deref(), Some("Server"));
        assert_eq!(
            serialize_bookmarks(&b),
            "file:///home/u/Projects\nfile:///home/u/a%20b My Stuff\nsftp://host/x Server\n"
        );
    }

    #[test]
    fn moving_items() {
        let mut v = vec!['a', 'b', 'c', 'd'];
        assert!(move_item(&mut v, 0, 2)); // down: takes c's place
        assert_eq!(v, ['b', 'c', 'a', 'd']);
        assert!(move_item(&mut v, 3, 0)); // up: takes b's place
        assert_eq!(v, ['d', 'b', 'c', 'a']);
        assert!(move_item(&mut v, 0, 99)); // clamped to the end
        assert_eq!(v, ['b', 'c', 'a', 'd']);
        assert!(!move_item(&mut v, 1, 1));
        assert!(!move_item(&mut v, 9, 0));
    }

    #[test]
    fn labels() {
        assert_eq!(clean_label("  Work  "), Some("Work".to_owned()));
        assert_eq!(clean_label("   "), None);
        assert_eq!(clean_label("a\nb"), Some("a b".to_owned()));
        // A renamed bookmark survives a save and reload.
        let b = vec![Bookmark {
            uri: "file:///x".into(),
            label: clean_label("My Work"),
        }];
        assert_eq!(parse_bookmarks(&serialize_bookmarks(&b)), b);
    }
}
