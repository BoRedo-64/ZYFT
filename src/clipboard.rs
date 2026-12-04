//! Cut/copy state and the system clipboard.
//!
//! Files are offered as `text/uri-list` (via `gdk::FileList`), as
//! `x-special/gnome-copied-files` (which also carries "cut" vs "copy" and is
//! understood by Nautilus, Thunar, Nemo...) and as plain text paths.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const GNOME_FILES: &str = "x-special/gnome-copied-files";

thread_local! {
    /// What we last put on the clipboard (uris, cut). Valid while the
    /// clipboard is still ours (`Clipboard::is_local`).
    static INTERNAL: RefCell<Option<(Vec<String>, bool)>> = const { RefCell::new(None) };
}

pub fn set_files(clipboard: &gdk::Clipboard, files: &[gio::File], cut: bool) {
    let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let text = files
        .iter()
        .map(|f| f.parse_name().to_string())
        .collect::<Vec<_>>()
        .join("\n");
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
    }
    INTERNAL.with(|i| i.replace(Some((uris, cut))));
}

pub fn set_text(clipboard: &gdk::Clipboard, text: &str) {
    clipboard.set_text(text);
    INTERNAL.with(|i| i.replace(None));
}

/// After a cut-and-paste the files have moved; drop the stale entry.
pub fn clear_after_cut(clipboard: &gdk::Clipboard) {
    if clipboard.is_local() {
        if let Err(err) = clipboard.set_content(None::<&gdk::ContentProvider>) {
            tracing::debug!("cannot clear clipboard: {err}");
        }
    }
    INTERNAL.with(|i| i.replace(None));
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
