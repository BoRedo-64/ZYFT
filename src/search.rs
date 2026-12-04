//! Recursive search by name in a worker thread. Results stream back in
//! batches over a channel; the UI polls it. Never follows symlinks, stays on
//! the starting folder's filesystem, and skips hidden folders unless hidden
//! files are shown.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::gio::prelude::*;

use crate::view::model;

/// Stop after this many results (the status bar says so).
pub const MAX_RESULTS: usize = 5000;

const ATTRS: &str = "standard::name,standard::display-name,standard::type,\
standard::fast-content-type,standard::size,standard::is-hidden,standard::is-backup,\
standard::is-symlink,time::modified,id::filesystem";

/// One match, as plain data (`gio::FileInfo` cannot cross threads).
pub struct Hit {
    pub uri: String,
    pub name: PathBuf,
    pub display_name: String,
    pub file_type: gio::FileType,
    pub content_type: Option<String>,
    pub size: i64,
    pub mtime: u64,
    pub hidden: bool,
    pub backup: bool,
    /// Folder containing the match, relative to the search root ("" = root).
    pub location: String,
}

pub enum Msg {
    Hits(Vec<Hit>),
    /// Finished (or cancelled); `truncated` if results were cut.
    Done {
        truncated: bool,
    },
}

/// Starts searching under `root`. Cancel with the returned cancellable.
pub fn start(
    root: gio::File,
    terms: Vec<String>,
    show_hidden: bool,
) -> (gio::Cancellable, mpsc::Receiver<Msg>) {
    let cancel = gio::Cancellable::new();
    let (tx, rx) = mpsc::channel();
    let c = cancel.clone();
    std::thread::spawn(move || walk(&root, &terms, show_hidden, &c, &tx));
    (cancel, rx)
}

fn walk(
    root: &gio::File,
    terms: &[String],
    show_hidden: bool,
    cancel: &gio::Cancellable,
    tx: &mpsc::Sender<Msg>,
) {
    let root_fs = root
        .query_info(
            "id::filesystem",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel),
        )
        .ok()
        .and_then(|i| i.attribute_string("id::filesystem"));
    let mut queue: VecDeque<(gio::File, String)> = VecDeque::from([(root.clone(), String::new())]);
    let (mut batch, mut sent) = (Vec::new(), 0usize);
    let mut last_send = Instant::now();
    let mut truncated = false;
    'outer: while let Some((dir, rel)) = queue.pop_front() {
        let Ok(children) = dir.enumerate_children(
            ATTRS,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel),
        ) else {
            continue; // unreadable folder: skip quietly
        };
        while let Ok(Some(info)) = children.next_file(Some(cancel)) {
            if cancel.is_cancelled() {
                break 'outer;
            }
            let hidden = info.is_hidden() || info.is_backup();
            if hidden && !show_hidden {
                continue;
            }
            let name = info.name();
            let file_type = info.file_type();
            if file_type == gio::FileType::Directory && !info.is_symlink() {
                let same_fs =
                    root_fs.is_none() || info.attribute_string("id::filesystem") == root_fs;
                if same_fs {
                    let child_rel = if rel.is_empty() {
                        info.display_name().to_string()
                    } else {
                        format!("{rel}/{}", info.display_name())
                    };
                    queue.push_back((dir.child(&name), child_rel));
                }
            }
            let display_name = info.display_name().to_string();
            if !model::matches_terms(&display_name, terms) {
                continue;
            }
            batch.push(Hit {
                uri: dir.child(&name).uri().to_string(),
                name,
                display_name,
                file_type,
                content_type: info
                    .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
                    .map(|s| s.to_string()),
                size: info.size(),
                mtime: info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
                hidden: info.is_hidden(),
                backup: info.is_backup(),
                location: rel.clone(),
            });
            if sent + batch.len() >= MAX_RESULTS {
                truncated = true;
                break 'outer;
            }
            if batch.len() >= 200 || last_send.elapsed() > Duration::from_millis(100) {
                sent += batch.len();
                if tx.send(Msg::Hits(std::mem::take(&mut batch))).is_err() {
                    return; // the UI moved on
                }
                last_send = Instant::now();
            }
        }
    }
    if !batch.is_empty() {
        let _ = tx.send(Msg::Hits(batch));
    }
    let _ = tx.send(Msg::Done { truncated });
}

/// Builds the list item for a hit (main thread).
pub fn to_info(hit: Hit) -> gio::FileInfo {
    let info = gio::FileInfo::new();
    info.set_name(&hit.name);
    info.set_display_name(&hit.display_name);
    info.set_file_type(hit.file_type);
    info.set_size(hit.size);
    info.set_attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED, hit.mtime);
    info.set_is_hidden(hit.hidden);
    info.set_attribute_boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_BACKUP, hit.backup);
    let content_type = match hit.file_type {
        gio::FileType::Directory => "inode/directory".to_owned(),
        _ => hit
            .content_type
            .unwrap_or_else(|| "application/octet-stream".to_owned()),
    };
    info.set_icon(&gio::content_type_get_icon(&content_type));
    info.set_attribute_string(
        gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE,
        &content_type,
    );
    info.set_attribute_object("standard::file", &gio::File::for_uri(&hit.uri));
    info.set_attribute_string(LOCATION_ATTR, &hit.location);
    info
}

/// Where a search result is, relative to the searched folder.
pub const LOCATION_ATTR: &str = "zyft::location";
