//! Cut/copy state and the system clipboard.
//!
//! Files are offered as `text/uri-list` (via `gdk::FileList`), as
//! `x-special/gnome-copied-files` (which also carries "cut" vs "copy" and is
//! understood by Nautilus, Thunar, Nemo...) and as plain text paths.
//!
//! Files cut or copied to the clipboard (here, or in another file manager)
//! are known by URI so the views can mark them: faded, with scissors or a
//! copy sign.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// How a file is on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clip {
    /// A paste copies it.
    Copied,
    /// A paste moves it.
    Cut,
}

thread_local! {
    /// What we last put on the clipboard (uris, cut). Valid while the
    /// clipboard is still ours (`Clipboard::is_local`).
    static INTERNAL: RefCell<Option<(Vec<String>, bool)>> = const { RefCell::new(None) };
    /// URIs of the files on the clipboard, and whether they were cut.
    static CLIPPED: RefCell<(HashSet<String>, bool)> = RefCell::default();
    /// Told when `CLIPPED` changes; dropped when they return false.
    static LISTENERS: RefCell<Vec<Box<dyn Fn() -> bool>>> = RefCell::default();
    /// The clipboard whose changes `CLIPPED` follows.
    static WATCHED: RefCell<Option<gdk::Clipboard>> = const { RefCell::new(None) };
    /// Bumped on each clipboard change: an older read is dropped.
    static READS: Cell<u64> = const { Cell::new(0) };
}

pub fn set_files(clipboard: &gdk::Clipboard, files: &[gio::File], cut: bool) {
    let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let text = files
        .iter()
        .map(|f| f.parse_name().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    // Before taking the clipboard: its change handler reads this.
    INTERNAL.with(|i| i.replace(Some((uris.clone(), cut))));
    let provider = gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(files).to_value()),
        gdk::ContentProvider::for_bytes(GNOME_FILES, &glib::Bytes::from_owned(gnome.into_bytes())),
        gdk::ContentProvider::for_bytes(
            "text/plain;charset=utf-8",
            &glib::Bytes::from_owned(text.into_bytes()),
        ),
    ]);
    if let Err(err) = clipboard.set_content(Some(&provider)) {
        tracing::warn!("cannot set clipboard: {err}");
        INTERNAL.with(|i| i.replace(None));
    }
    sync_marks(clipboard);
}

pub fn set_text(clipboard: &gdk::Clipboard, text: &str) {
    INTERNAL.with(|i| i.replace(None));
    clipboard.set_text(text);
    sync_marks(clipboard);
}

/// After a cut-and-paste the files have moved; drop the stale entry.
pub fn clear_after_cut(clipboard: &gdk::Clipboard) {
    INTERNAL.with(|i| i.replace(None));
    if clipboard.is_local() {
        if let Err(err) = clipboard.set_content(None::<&gdk::ContentProvider>) {
            tracing::debug!("cannot clear clipboard: {err}");
        }
    }
    sync_marks(clipboard);
}

/// After copied files were pasted: they stay on the clipboard (they can be
/// pasted again) but are no longer drawn as on it.
pub fn unmark_pasted(files: &[gio::File]) {
    let pasted: HashSet<String> = files.iter().map(|f| f.uri().to_string()).collect();
    let left = CLIPPED.with(|c| {
        let (uris, cut) = &*c.borrow();
        if *cut || uris.is_disjoint(&pasted) {
            return None;
        }
        Some((uris.difference(&pasted).cloned().collect(), false))
    });
    if let Some(left) = left {
        set_marks(left);
    }
}

/// True if any file is on the clipboard.
pub fn has_files() -> bool {
    CLIPPED.with(|c| !c.borrow().0.is_empty())
}

/// Whether the file at `uri` is on the clipboard, cut or copied.
pub fn clip_of(uri: &str) -> Option<Clip> {
    CLIPPED.with(|c| {
        let (uris, cut) = &*c.borrow();
        uris.contains(uri)
            .then_some(if *cut { Clip::Cut } else { Clip::Copied })
    })
}

/// Calls `listener` whenever the files on the clipboard change, for as
/// long as it returns true.
pub fn connect_files_changed(clipboard: &gdk::Clipboard, listener: impl Fn() -> bool + 'static) {
    let first = WATCHED.with(|w| {
        let mut w = w.borrow_mut();
        let first = w.is_none();
        if first {
            clipboard.connect_changed(sync_marks);
            *w = Some(clipboard.clone());
        }
        first
    });
    LISTENERS.with(|l| l.borrow_mut().push(Box::new(listener)));
    if first {
        sync_marks(clipboard);
    }
}

/// Works out the files on the clipboard after a change: ours from
/// `INTERNAL`, another app's from its `x-special/gnome-copied-files` (read
/// async).
fn sync_marks(clipboard: &gdk::Clipboard) {
    let read = READS.with(|r| r.get() + 1);
    READS.with(|r| r.set(read));
    if clipboard.is_local() {
        let ours = INTERNAL.with(|i| match &*i.borrow() {
            Some((uris, cut)) => (uris.iter().cloned().collect(), *cut),
            None => Default::default(),
        });
        set_marks(ours);
        return;
    }
    if !clipboard.formats().contain_mime_type(GNOME_FILES) {
        set_marks(Default::default());
        return;
    }
    let clipboard = clipboard.clone();
    glib::spawn_future_local(async move {
        let parsed = read_bytes(&clipboard, GNOME_FILES)
            .await
            .and_then(|bytes| parse_gnome(&String::from_utf8_lossy(&bytes)));
        if READS.with(Cell::get) != read {
            return; // the clipboard changed again meanwhile
        }
        set_marks(match parsed {
            Some((uris, cut)) => (uris.into_iter().collect(), cut),
            None => Default::default(),
        });
    });
}

fn set_marks(marks: (HashSet<String>, bool)) {
    let changed = CLIPPED.with(|c| {
        let mut c = c.borrow_mut();
        if *c == marks {
            return false;
        }
        *c = marks;
        true
    });
    if !changed {
        return;
    }
    // Listeners run without the list borrowed (one may add another).
    let mut listeners = LISTENERS.with(|l| l.take());
    listeners.retain(|listener| listener());
    LISTENERS.with(|l| {
        let mut l = l.borrow_mut();
        let added = std::mem::take(&mut *l);
        *l = listeners;
        l.extend(added);
    });
}

/// "cut\nuri\nuri" -> (uris, cut)
fn parse_gnome(text: &str) -> Option<(Vec<String>, bool)> {
    let mut lines = text.lines();
    let cut = match lines.next()?.trim() {
        "cut" => true,
        "copy" => false,
        _ => return None,
    };
    let uris: Vec<String> = lines
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    (!uris.is_empty()).then_some((uris, cut))
}

async fn read_bytes(clipboard: &gdk::Clipboard, mime: &str) -> Option<Vec<u8>> {
    let (stream, _) = clipboard
        .read_future(&[mime], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let out = gio::MemoryOutputStream::new_resizable();
    out.splice_future(
        &stream,
        gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()?;
    Some(out.steal_as_bytes().to_vec())
}

/// Files on the clipboard and whether they were cut.
pub async fn read_files(clipboard: &gdk::Clipboard) -> Option<(Vec<gio::File>, bool)> {
    if clipboard.is_local() {
        if let Some((uris, cut)) = INTERNAL.with(|i| i.borrow().clone()) {
            return Some((uris.iter().map(|u| gio::File::for_uri(u)).collect(), cut));
        }
    }
    let formats = clipboard.formats();
    if formats.contain_mime_type(GNOME_FILES) {
        if let Some(bytes) = read_bytes(clipboard, GNOME_FILES).await {
            if let Some((uris, cut)) = parse_gnome(&String::from_utf8_lossy(&bytes)) {
                return Some((uris.iter().map(|u| gio::File::for_uri(u)).collect(), cut));
            }
        }
    }
    if formats.contains_type(gdk::FileList::static_type()) {
        let value = clipboard
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await
            .ok()?;
        let files = value.get::<gdk::FileList>().ok()?.files();
        if !files.is_empty() {
            return Some((files, false));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::parse_gnome;

    #[test]
    fn gnome_format() {
        assert_eq!(
            parse_gnome("cut\nfile:///a\nfile:///b\n"),
            Some((vec!["file:///a".into(), "file:///b".into()], true))
        );
        assert_eq!(
            parse_gnome("copy\nfile:///a"),
            Some((vec!["file:///a".into()], false))
        );
        assert_eq!(parse_gnome("copy\n"), None);
        assert_eq!(parse_gnome("move\nfile:///a"), None);
        assert_eq!(parse_gnome(""), None);
    }
}
