//! What the Recent view shows: the files on the desktop's recently-used
//! list (apps add a file there when they open or save it), and the files
//! that recently appeared or changed in the usual folders. Browsers,
//! screenshot and screen recording tools mostly leave that list alone, so
//! without the second part a fresh download would not show up.
//!
//! Collected in a worker thread, as plain data (`gio::FileInfo` cannot
//! cross threads).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

use crate::search::Hit;

/// Files in the usual folders count as recent for this long after they
/// were added or changed (GTK keeps its own list as long by default).
pub const MAX_AGE_SECS: u64 = 30 * 86_400;

/// At most this many items, the newest.
pub const MAX_ITEMS: usize = 1000;

/// Downloads still in progress (Chromium, Firefox, others): renamed once
/// they are complete.
const PARTIAL_SUFFIXES: [&str; 5] = [
    ".crdownload",
    ".part",
    ".partial",
    ".download",
    ".opdownload",
];

const ATTRS: &str = "standard::name,standard::display-name,standard::type,\
standard::fast-content-type,standard::size,standard::is-hidden,standard::is-backup,\
time::modified,time::changed";

/// A recent file, and when it was last used, added or changed (Unix
/// seconds): the newest first.
pub struct Item {
    pub hit: Hit,
    pub when: u64,
}

/// The desktop's recently-used list.
pub fn used_list() -> PathBuf {
    glib::user_data_dir().join("recently-used.xbel")
}

/// The folders to look in, each with how deep: 1 is its own files only,
/// 2 also the files of its subfolders (screenshots often go one level
/// down). Home is looked at on top only, and so is a user folder set to
/// home itself (Omarchy does that for Desktop, Music and Videos).
pub fn folders(home: &Path) -> Vec<(PathBuf, u32)> {
    use glib::UserDirectory as U;
    let mut out = vec![(home.to_path_buf(), 1)];
    let special = [
        U::Downloads,
        U::Desktop,
        U::Documents,
        U::Pictures,
        U::Videos,
        U::Music,
    ]
    .into_iter()
    .filter_map(glib::user_special_dir);
    // Omarchy's screenshot and screen recording folders, when set.
    let omarchy = ["OMARCHY_SCREENSHOT_DIR", "OMARCHY_SCREENRECORD_DIR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    for path in special.chain(omarchy) {
        if path != home && !out.iter().any(|(p, _)| *p == path) {
            out.push((path, 2));
        }
    }
    out
}

/// Everything Recent shows, newest first: the files on the recently-used
/// list at `used` that still exist, and the files in `folders` added or
/// changed within `MAX_AGE_SECS` of `now`.
pub fn collect(folders: &[(PathBuf, u32)], used: &Path, home: &Path, now: u64) -> Vec<Item> {
    let mut found: HashMap<String, Item> = HashMap::new();
    let mut keep = |item: Item| {
        let uri = item.hit.uri.clone();
        match found.get_mut(&uri) {
            Some(old) => old.when = old.when.max(item.when),
            None => {
                found.insert(uri, item);
            }
        }
    };
    for (uri, used_at) in used_files(used) {
        let file = gio::File::for_uri(&uri);
        let Ok(info) = file.query_info(
            ATTRS,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        ) else {
            continue; // gone
        };
        if let Some(mut item) = item_of(&file, &info, home) {
            item.when = item.when.max(used_at);
            keep(item);
        }
    }
    let oldest = now.saturating_sub(MAX_AGE_SECS);
    for (dir, depth) in folders {
        scan(&gio::File::for_path(dir), *depth, oldest, home, &mut keep);
    }
    let mut items: Vec<Item> = found.into_values().collect();
    items.sort_by(|a, b| {
        b.when
            .cmp(&a.when)
            .then_with(|| a.hit.display_name.cmp(&b.hit.display_name))
    });
    items.truncate(MAX_ITEMS);
    items
}

/// Local files on the recently-used list, with when they were last used.
fn used_files(path: &Path) -> Vec<(String, u64)> {
    let mut list = glib::BookmarkFile::new();
    if let Err(err) = list.load_from_file(path) {
        if !err.matches(glib::FileError::Noent) {
            tracing::debug!(path = %path.display(), "cannot read recent files: {err}");
        }
        return Vec::new();
    }
    list.uris()
        .into_iter()
        .filter(|uri| uri.starts_with("file://"))
        .map(|uri| {
            let when = [
                list.modified_date_time(&uri),
                list.visited_date_time(&uri),
                list.added_date_time(&uri),
            ]
            .into_iter()
            .filter_map(|t| t.ok().map(|t| t.to_unix()))
            .max()
            .unwrap_or(0);
            (uri.to_string(), u64::try_from(when).unwrap_or(0))
        })
        .collect()
}

/// Adds the files in `dir` (and `depth - 1` levels of subfolders) added or
/// changed since `oldest`. Hidden files and folders, backups and partial
/// downloads are left out; symlinked folders are not followed.
fn scan(dir: &gio::File, depth: u32, oldest: u64, home: &Path, keep: &mut impl FnMut(Item)) {
    if depth == 0 {
        return;
    }
    let Ok(children) = dir.enumerate_children(
        ATTRS,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    ) else {
        return; // missing or unreadable: skip quietly
    };
    while let Ok(Some(info)) = children.next_file(gio::Cancellable::NONE) {
        if info.is_hidden() || info.is_backup() || is_partial(&info.display_name()) {
            continue;
        }
        let file = dir.child(info.name());
        if info.file_type() == gio::FileType::Directory {
            scan(&file, depth - 1, oldest, home, keep);
            continue;
        }
        if let Some(item) = item_of(&file, &info, home) {
            if item.when >= oldest {
                keep(item);
            }
        }
    }
}

fn is_partial(name: &str) -> bool {
    let name = name.to_lowercase();
    PARTIAL_SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// The item for a file, dated by its last change: the later of its
/// modification and status change times, since downloads, extracted and
/// copied files can keep an old modification time.
fn item_of(file: &gio::File, info: &gio::FileInfo, home: &Path) -> Option<Item> {
    let path = file.path()?;
    let mtime = info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED);
    let ctime = info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_CHANGED);
    Some(Item {
        hit: Hit {
            uri: file.uri().to_string(),
            name: info.name(),
            display_name: info.display_name().to_string(),
            file_type: info.file_type(),
            content_type: info
                .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
                .map(|s| s.to_string()),
            size: info.size(),
            mtime,
            hidden: info.is_hidden(),
            backup: info.is_backup(),
            location: path
                .parent()
                .map(|p| folder_label(p, home))
                .unwrap_or_default(),
        },
        when: mtime.max(ctime),
    })
}

/// A folder as the Location column shows it: "~/Downloads", "/mnt/x".
pub fn folder_label(dir: &Path, home: &Path) -> String {
    match dir.strip_prefix(home) {
        Ok(rel) if rel.as_os_str().is_empty() => "~".to_owned(),
        Ok(rel) => format!("~/{}", rel.display()),
        Err(_) => dir.display().to_string(),
    }
}

/// Unix time now, in seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(items: &[Item]) -> Vec<String> {
        items.iter().map(|i| i.hit.display_name.clone()).collect()
    }

    #[test]
    fn finds_new_files_and_used_ones() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path();
        let downloads = home.join("Downloads");
        fs::create_dir_all(downloads.join("sub/deeper")).unwrap();
        fs::create_dir_all(downloads.join(".hidden")).unwrap();
        fs::create_dir_all(home.join("elsewhere")).unwrap();
        for f in [
            "Downloads/new.pdf",
            "Downloads/sub/one-down.png",
            "Downloads/sub/deeper/too-deep.png",
            "Downloads/.hidden/secret.txt",
            "Downloads/.dotfile",
            "Downloads/backup.txt~",
            "Downloads/movie.mkv.crdownload",
            "Downloads/song.mp3.part",
            "elsewhere/opened.odt",
            "elsewhere/not-recent.txt",
            "top.txt",
        ] {
            fs::write(home.join(f), "x").unwrap();
        }
        // The recently-used list: one file that exists, used in the
        // future so it sorts first; one that is gone; one not local.
        let opened = gio::File::for_path(home.join("elsewhere/opened.odt"));
        let gone = gio::File::for_path(home.join("gone.txt"));
        let mut list = glib::BookmarkFile::new();
        let later = glib::DateTime::from_unix_utc(i64::try_from(now()).unwrap() + 1000).unwrap();
        for uri in [
            opened.uri().to_string(),
            gone.uri().to_string(),
            "https://example.com/x".to_owned(),
        ] {
            list.set_mime_type(&uri, "text/plain");
            list.add_application(&uri, Some("test"), Some("test"));
            list.set_modified_date_time(&uri, &later);
        }
        let data = tempfile::TempDir::new().unwrap();
        let used = data.path().join("recently-used.xbel");
        list.to_file(&used).unwrap();

        let folders = vec![(home.to_path_buf(), 1), (downloads.clone(), 2)];
        let items = collect(&folders, &used, home, now());
        let mut found = names(&items);
        assert_eq!(found[0], "opened.odt", "newest first");
        assert_eq!(items[0].hit.location, "~/elsewhere");
        found.sort();
        assert_eq!(found, ["new.pdf", "one-down.png", "opened.odt", "top.txt"]);
        let png = items.iter().find(|i| i.hit.display_name == "one-down.png");
        assert_eq!(png.unwrap().hit.location, "~/Downloads/sub");

        // A month and more later the folders have nothing recent; the
        // recently-used list still counts.
        let much_later = now() + MAX_AGE_SECS + 86_400;
        let items = collect(&folders, &used, home, much_later);
        assert_eq!(names(&items), ["opened.odt"]);

        // No list at all: just the folders.
        let items = collect(&folders, &data.path().join("missing.xbel"), home, now());
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn same_file_from_both_sources_once() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path();
        fs::write(home.join("a.txt"), "x").unwrap();
        let uri = gio::File::for_path(home.join("a.txt")).uri().to_string();
        let mut list = glib::BookmarkFile::new();
        list.set_mime_type(&uri, "text/plain");
        list.add_application(&uri, Some("test"), Some("test"));
        let data = tempfile::TempDir::new().unwrap();
        let used = data.path().join("recently-used.xbel");
        list.to_file(&used).unwrap();
        let items = collect(&[(home.to_path_buf(), 1)], &used, home, now());
        assert_eq!(names(&items), ["a.txt"]);
    }

    #[test]
    fn home_folders_looked_at_on_top_only() {
        let home = Path::new("/home/someone");
        let found = folders(home);
        assert_eq!(found[0], (home.to_path_buf(), 1));
        assert!(found[1..].iter().all(|(p, d)| p != home && *d == 2));
    }

    #[test]
    fn labels_and_partials() {
        let home = Path::new("/home/someone");
        assert_eq!(folder_label(home, home), "~");
        assert_eq!(folder_label(&home.join("Downloads"), home), "~/Downloads");
        assert_eq!(folder_label(Path::new("/mnt/x"), home), "/mnt/x");
        assert!(is_partial("Unconfirmed 123.CRDOWNLOAD"));
        assert!(is_partial("film.mkv.part"));
        assert!(!is_partial("party.txt"));
    }
}
