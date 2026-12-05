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

/// Modified within: the search bar's time filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum When {
    #[default]
    Any,
    Day,
    Week,
    Month,
    Year,
}

impl When {
    pub const ALL: [(When, &'static str); 5] = [
        (When::Any, "Any time"),
        (When::Day, "Last 24 hours"),
        (When::Week, "Last 7 days"),
        (When::Month, "Last 30 days"),
        (When::Year, "Last year"),
    ];

    fn max_age_secs(self) -> Option<u64> {
        let day = 86_400;
        match self {
            When::Any => None,
            When::Day => Some(day),
            When::Week => Some(7 * day),
            When::Month => Some(30 * day),
            When::Year => Some(365 * day),
        }
    }

    /// True if `mtime` (Unix seconds) is recent enough at `now`.
    pub fn matches(self, mtime: u64, now: u64) -> bool {
        self.max_age_secs()
            .is_none_or(|age| mtime >= now.saturating_sub(age))
    }
}

/// The search bar's type filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Any,
    Folder,
    Document,
    Image,
    Audio,
    Video,
    Archive,
    Text,
}

impl Kind {
    pub const ALL: [(Kind, &'static str); 8] = [
        (Kind::Any, "Any type"),
        (Kind::Folder, "Folders"),
        (Kind::Document, "Documents"),
        (Kind::Image, "Images"),
        (Kind::Audio, "Music"),
        (Kind::Video, "Videos"),
        (Kind::Archive, "Archives"),
        (Kind::Text, "Text files"),
    ];

    pub fn matches(self, content_type: Option<&str>, is_dir: bool) -> bool {
        let ct = content_type.unwrap_or("");
        match self {
            Kind::Any => true,
            Kind::Folder => is_dir,
            _ if is_dir => false,
            Kind::Document => {
                ct == "application/pdf"
                    || ct == "application/rtf"
                    || ct == "application/epub+zip"
                    || ct == "application/msword"
                    || ct.starts_with("application/vnd.oasis.opendocument")
                    || ct.starts_with("application/vnd.openxmlformats-officedocument")
                    || ct.starts_with("application/vnd.ms-")
            }
            Kind::Image => ct.starts_with("image/"),
            Kind::Audio => ct.starts_with("audio/"),
            Kind::Video => ct.starts_with("video/"),
            Kind::Archive => zyft::ops::archive::is_archive(ct),
            Kind::Text => is_text(ct),
        }
    }
}

/// Text formats whose contents can be searched as they are.
fn is_text(ct: &str) -> bool {
    ct.starts_with("text/")
        || matches!(
            ct,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-shellscript"
                | "application/toml"
                | "application/x-yaml"
                | "application/sql"
                | "application/x-desktop"
                | "application/x-subrip"
        )
}

/// Files bigger than this are not searched inside.
const MAX_CONTENT_BYTES: u64 = 8 * 1024 * 1024;

/// True if the text file at `path` contains every term (case and accents
/// ignored). Binary or unreadable files never match.
fn contents_match(path: &std::path::Path, terms: &[String]) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_CONTENT_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.contains(&0)
    {
        return false;
    }
    model::matches_terms(&String::from_utf8_lossy(&bytes), terms)
}

/// Search options besides the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Filters {
    pub when: When,
    pub kind: Kind,
    /// Also match text files whose contents have all the words.
    pub contents: bool,
}

impl Filters {
    pub fn is_default(&self) -> bool {
        self.when == When::Any && self.kind == Kind::Any
    }
}

/// Starts searching under `root`. Cancel with the returned cancellable.
/// With no terms, every item passing `filters` matches.
pub fn start(
    root: gio::File,
    terms: Vec<String>,
    filters: Filters,
    show_hidden: bool,
) -> (gio::Cancellable, mpsc::Receiver<Msg>) {
    let cancel = gio::Cancellable::new();
    let (tx, rx) = mpsc::channel();
    let c = cancel.clone();
    std::thread::spawn(move || walk(&root, &terms, filters, show_hidden, &c, &tx));
    (cancel, rx)
}

fn walk(
    root: &gio::File,
    terms: &[String],
    filters: Filters,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    tx: &mpsc::Sender<Msg>,
) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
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
            let content_type = info
                .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
                .map(|s| s.to_string());
            let is_dir = file_type == gio::FileType::Directory;
            if !filters.kind.matches(content_type.as_deref(), is_dir)
                || !filters.when.matches(
                    info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
                    now,
                )
            {
                continue;
            }
            let name_ok = terms.is_empty() || model::matches_terms(&display_name, terms);
            let found = name_ok
                || (filters.contents
                    && file_type == gio::FileType::Regular
                    && content_type.as_deref().is_some_and(is_text)
                    && u64::try_from(info.size()).unwrap_or(u64::MAX) <= MAX_CONTENT_BYTES
                    && dir
                        .child(&name)
                        .path()
                        .is_some_and(|p| contents_match(&p, terms)));
            if !found {
                continue;
            }
            batch.push(Hit {
                uri: dir.child(&name).uri().to_string(),
                name,
                display_name,
                file_type,
                content_type,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_filter() {
        let now = 1_000_000_000;
        assert!(When::Any.matches(0, now));
        assert!(When::Day.matches(now - 3600, now));
        assert!(!When::Day.matches(now - 2 * 86_400, now));
        assert!(When::Week.matches(now - 6 * 86_400, now));
        assert!(!When::Month.matches(now - 31 * 86_400, now));
    }

    #[test]
    fn type_filter() {
        assert!(Kind::Folder.matches(None, true));
        assert!(!Kind::Image.matches(Some("inode/directory"), true));
        assert!(Kind::Image.matches(Some("image/png"), false));
        assert!(Kind::Document.matches(Some("application/pdf"), false));
        assert!(Kind::Document.matches(
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
            false
        ));
        assert!(Kind::Archive.matches(Some("application/zip"), false));
        assert!(Kind::Text.matches(Some("application/json"), false));
        assert!(!Kind::Text.matches(Some("image/png"), false));
        assert!(Kind::Any.matches(None, false));
    }

    #[test]
    fn content_search() {
        let tmp = tempfile::TempDir::new().unwrap();
        let text = tmp.path().join("notes.txt");
        std::fs::write(&text, "The Café opens at NINE\nsecond line").unwrap();
        let bin = tmp.path().join("blob.txt");
        std::fs::write(&bin, b"cafe\0nine").unwrap();
        let terms = model::search_terms("cafe nine");
        assert!(contents_match(&text, &terms));
        assert!(!contents_match(&text, &model::search_terms("cafe ten")));
        assert!(!contents_match(&bin, &terms), "binary files never match");
    }
}
