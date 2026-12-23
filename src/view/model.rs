//! File list model: `ListStore` (filled by a `DirectoryList`) → hidden
//! filter → sort → selection.
//!
//! Items are the `gio::FileInfo` objects produced by `gtk::DirectoryList`
//! (each one carries its `gio::File` in the `standard::file` attribute).
//! Listing, filtering and sorting are all incremental, so a folder with
//! 50,000 entries never blocks the main loop.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

/// Only what the view needs. No `standard::content-type`, which can sniff
/// file contents; `standard::icon` and `standard::fast-content-type` use the
/// fast, name-based guess.
const LIST_ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,\
standard::icon,standard::symbolic-icon,standard::fast-content-type,standard::size,standard::is-hidden,\
standard::is-backup,standard::target-uri,time::modified,time::access,time::created,\
owner::user,owner::group,unix::mode";

/// Attributes to list `dir` with. ZYFT's own icons need no icon from GIO,
/// which would make two objects for every file; only places that are not
/// folders on this computer (Trash, network) tell their icon that way.
pub fn list_attributes(dir: &gio::File) -> String {
    if crate::theme::icons() == crate::theme::Icons::Prism && dir.is_native() {
        LIST_ATTRIBUTES.replace("standard::icon,standard::symbolic-icon,", "")
    } else {
        LIST_ATTRIBUTES.to_owned()
    }
}

/// Leaves out hidden files. GTK finds the n-th item that passes a filter by
/// counting through a bitmap, for every row it adds, which was a third of
/// the time to open a very big folder. So the filter is only put in place
/// once there is a hidden file to leave out; most folders have none.
#[derive(Clone)]
struct HiddenFilter {
    filtered: gtk::FilterListModel,
    /// Always in use for the contents of expanded folders.
    filter: gtk::CustomFilter,
    show: Rc<Cell<bool>>,
}

impl HiddenFilter {
    /// Call before adding `infos` to the filtered items.
    fn expect(&self, infos: &[gio::FileInfo]) {
        if !self.show.get() && self.filtered.filter().is_none() && infos.iter().any(is_hidden) {
            self.filtered.set_filter(Some(&self.filter));
        }
    }

    /// Call when there are no items left.
    fn reset(&self) {
        self.filtered.set_filter(None::<&gtk::Filter>);
    }

    fn set_show(&self, show: bool) {
        if self.show.replace(show) == show {
            return;
        }
        if show {
            self.reset();
            self.filter.changed(gtk::FilterChange::LessStrict);
        } else {
            self.filter.changed(gtk::FilterChange::MoreStrict);
            self.filtered.set_filter(Some(&self.filter));
        }
    }

    fn shows(&self, info: &gio::FileInfo) -> bool {
        self.show.get() || !is_hidden(info)
    }
}

pub struct FileModel {
    /// Lists the folder (async, in batches). Its items are copied into
    /// `store`; it is not monitored, live changes are applied to `store`.
    pub loader: gtk::DirectoryList,
    store: gio::ListStore,
    /// Search results, shown instead of `store` while searching.
    results: gio::ListStore,
    searching: Rc<Cell<bool>>,
    pub filtered: gtk::FilterListModel,
    hidden: HiddenFilter,
    /// The folder's items (or search results), filtered and sorted.
    pub sort_model: gtk::SortListModel,
    /// What the views show, in view order: `sort_model`, with the contents
    /// of folders expanded in the list view under them. Positions here are
    /// the selection's positions.
    pub sorted: gtk::TreeListModel,
    /// Folders can be expanded (list view, not searching).
    expandable: Rc<Cell<bool>>,
    pub selection: gtk::MultiSelection,
    /// Name -> item in `store`, so a change finds its item in O(1).
    index: Rc<RefCell<HashMap<PathBuf, gio::FileInfo>>>,
    /// While true, `loader` changes are mirrored into `store`.
    mirroring: Rc<Cell<bool>>,
}

impl FileModel {
    /// `column_sorter` is the `ColumnView`'s sorter (header clicks). Folders
    /// always come first, whatever the column and direction.
    pub fn new(column_sorter: Option<gtk::Sorter>, show_hidden: bool) -> Self {
        let show_hidden = Rc::new(Cell::new(show_hidden));
        let loader = gtk::DirectoryList::new(Some(LIST_ATTRIBUTES), None::<&gio::File>);
        // GTK's own monitoring applies every event as a separate model update,
        // which froze the UI for seconds on a 50,000 file burst. The window
        // batches monitor events instead (see `view::changes`).
        loader.set_monitored(false);
        let store = gio::ListStore::new::<gio::FileInfo>();

        let show = show_hidden.clone();
        let filter = gtk::CustomFilter::new(move |obj| {
            show.get()
                || obj
                    .downcast_ref::<gio::FileInfo>()
                    .is_some_and(|i| !is_hidden(i))
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), None::<gtk::Filter>);
        filtered.set_incremental(true);
        let hidden = HiddenFilter {
            filtered: filtered.clone(),
            filter: filter.clone(),
            show: show_hidden,
        };

        let sorter = gtk::MultiSorter::new();
        sorter.append(folders_first_sorter());
        if let Some(column_sorter) = column_sorter {
            sorter.append(column_sorter);
        }
        let sort_model = gtk::SortListModel::new(Some(filtered.clone()), Some(sorter.clone()));
        sort_model.set_incremental(true);

        // Expanding a folder makes an empty child listing; it starts
        // reading only when the row is really expanded (`load_children`),
        // since GTK also asks for it just to know a row is expandable.
        let expandable = Rc::new(Cell::new(true));
        let searching = Rc::new(Cell::new(false));
        let (can, child_filter, in_search) =
            (expandable.clone(), filter.clone(), searching.clone());
        let sorted = gtk::TreeListModel::new(sort_model.clone(), true, false, move |obj| {
            let info = obj.downcast_ref::<gio::FileInfo>()?;
            if !can.get() || in_search.get() || !is_dir(info) {
                return None;
            }
            let file = item_file(info)?;
            file.path()?;
            let list = gtk::DirectoryList::new(Some(&list_attributes(&file)), None::<&gio::File>);
            let filtered = gtk::FilterListModel::new(Some(list), Some(child_filter.clone()));
            let sorted = gtk::SortListModel::new(Some(filtered), Some(sorter.clone()));
            Some(sorted.upcast())
        });

        let selection = gtk::MultiSelection::new(Some(sorted.clone()));

        let index: Rc<RefCell<HashMap<PathBuf, gio::FileInfo>>> = Rc::default();
        let mirroring = Rc::new(Cell::new(false));
        {
            let (store, index, mirroring) = (store.clone(), index.clone(), mirroring.clone());
            let hidden = hidden.clone();
            loader.connect_items_changed(move |loader, pos, removed, added| {
                if !mirroring.get() {
                    return;
                }
                let mut index = index.borrow_mut();
                for i in pos..pos + removed {
                    if let Some(old) = store.item(i).and_downcast::<gio::FileInfo>() {
                        index.remove(&old.name());
                    }
                }
                let new: Vec<gio::FileInfo> = (pos..pos + added)
                    .filter_map(|i| loader.item(i).and_downcast::<gio::FileInfo>())
                    .collect();
                hidden.expect(&new);
                store.splice(pos, removed.min(store.n_items().saturating_sub(pos)), &new);
                for info in new {
                    index.insert(info.name(), info);
                }
            });
        }

        Self {
            loader,
            store,
            results: gio::ListStore::new::<gio::FileInfo>(),
            searching,
            filtered,
            hidden,
            sort_model,
            sorted,
            expandable,
            selection,
            index,
            mirroring,
        }
    }

    /// Allows expanding folders (list view) or not (icon view, search);
    /// turning it off collapses everything.
    pub fn set_expandable(&self, on: bool) {
        if self.expandable.replace(on) && !on {
            self.collapse_all();
        }
    }

    /// Collapses every expanded folder (top-level rows collapse their
    /// children with them).
    pub fn collapse_all(&self) {
        let mut i = 0;
        while i < self.sorted.n_items() {
            if let Some(row) = self.sorted.row(i) {
                if row.depth() == 0 && row.is_expanded() {
                    row.set_expanded(false);
                }
            }
            i += 1;
        }
    }

    /// Starts reading an expanded folder's contents (once).
    pub fn load_children(row: &gtk::TreeListRow) {
        let Some(info) = row.item().and_downcast::<gio::FileInfo>() else {
            return;
        };
        let list = row
            .children()
            .and_downcast::<gtk::SortListModel>()
            .and_then(|s| s.model())
            .and_downcast::<gtk::FilterListModel>()
            .and_then(|f| f.model())
            .and_downcast::<gtk::DirectoryList>();
        if let (Some(list), Some(file)) = (list, item_file(&info)) {
            if list.file().is_none() {
                list.set_file(Some(&file));
            }
        }
    }

    /// Starts listing `dir` from scratch (also when it is the same folder).
    pub fn load(&self, dir: &gio::File) {
        self.mirroring.set(false);
        self.loader.set_file(None::<&gio::File>);
        self.store.remove_all();
        self.index.borrow_mut().clear();
        if self.results.n_items() == 0 {
            self.hidden.reset();
        }
        self.mirroring.set(true);
        self.loader.set_attributes(Some(&list_attributes(dir)));
        self.loader.set_file(Some(dir));
    }

    /// Shows an empty result list instead of the folder (the folder keeps
    /// loading and updating underneath).
    pub fn begin_search(&self) {
        self.collapse_all();
        self.results.remove_all();
        if !self.searching.replace(true) {
            self.filtered.set_model(Some(&self.results));
        }
    }

    /// Back to the folder's items.
    pub fn end_search(&self) {
        if self.searching.replace(false) {
            self.filtered.set_model(Some(&self.store));
        }
        self.results.remove_all();
    }

    pub fn is_searching(&self) -> bool {
        self.searching.get()
    }

    pub fn add_results(&self, infos: &[gio::FileInfo]) {
        self.hidden.expect(infos);
        self.results.splice(self.results.n_items(), 0, infos);
    }

    /// Drops results for files that were moved away (e.g. to the trash).
    pub fn remove_results(&self, uris: &HashSet<String>) {
        let mut i = self.results.n_items();
        while i > 0 {
            i -= 1;
            let gone = self
                .results
                .item(i)
                .and_downcast::<gio::FileInfo>()
                .and_then(|info| info.attribute_object("standard::file"))
                .and_downcast::<gio::File>()
                .is_some_and(|f| uris.contains(f.uri().as_str()));
            if gone {
                self.results.remove(i);
            }
        }
    }

    pub fn show_hidden(&self) -> bool {
        self.hidden.show.get()
    }

    /// Shows or hides hidden and backup files (re-filters incrementally).
    pub fn set_show_hidden(&self, show: bool) {
        self.hidden.set_show(show);
    }

    /// True while a folder is expanded in place (and has items in it).
    pub fn has_expanded(&self) -> bool {
        self.sorted.n_items() != self.sort_model.n_items()
    }

    /// Runs `f` on every item of the folder (or search result) that is not
    /// left out, in no particular order. Much cheaper than going through
    /// the sorted list.
    pub fn for_each(&self, mut f: impl FnMut(&gio::FileInfo)) {
        let all = if self.searching.get() {
            &self.results
        } else {
            &self.store
        };
        for info in all.iter::<gio::FileInfo>().flatten() {
            if self.hidden.shows(&info) {
                f(&info);
            }
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loader.is_loading()
    }

    /// Applies fresh attributes for a file that changed on disk to its
    /// existing item (same object, so selection and position are kept).
    /// Returns the updated item, or `None` if the file is not listed.
    pub fn update_info(&self, fresh: &gio::FileInfo, file: &gio::File) -> Option<gio::FileInfo> {
        let existing = self.index.borrow().get(&fresh.name()).cloned()?;
        fresh.copy_into(&existing);
        // `copy_into` clears the destination first, including the file object.
        existing.set_attribute_object("standard::file", file);
        Some(existing)
    }

    /// True if an item with this name is listed (hidden ones included).
    pub fn contains(&self, name: &std::ffi::OsStr) -> bool {
        self.index.borrow().contains_key(Path::new(name))
    }

    /// Names of all listed items, hidden ones included.
    pub fn names(&self) -> HashSet<OsString> {
        self.index
            .borrow()
            .keys()
            .map(|p| p.clone().into_os_string())
            .collect()
    }

    /// Adds new items in one model update. Callers update existing names
    /// with `update_info` first; duplicates here are skipped.
    pub fn append(&self, infos: Vec<gio::FileInfo>) {
        let mut index = self.index.borrow_mut();
        let new: Vec<gio::FileInfo> = infos
            .into_iter()
            .filter(|info| !index.contains_key(&info.name()))
            .collect();
        if new.is_empty() {
            return;
        }
        for info in &new {
            index.insert(info.name(), info.clone());
        }
        drop(index);
        self.hidden.expect(&new);
        self.store.splice(self.store.n_items(), 0, &new);
    }

    /// Removes the items with these names, in one pass over the store.
    pub fn remove_names(&self, names: &HashSet<OsString>) {
        {
            let index = self.index.borrow();
            if !names.iter().any(|n| index.contains_key(Path::new(n))) {
                return;
            }
        }
        let mut positions = Vec::new();
        for i in 0..self.store.n_items() {
            if let Some(info) = self.store.item(i).and_downcast::<gio::FileInfo>() {
                if names.contains(info.name().as_os_str()) {
                    positions.push(i);
                }
            }
        }
        let mut index = self.index.borrow_mut();
        // Back to front so earlier positions stay valid; adjacent positions
        // are removed as one range.
        let mut i = positions.len();
        while i > 0 {
            let end = positions[i - 1];
            let mut start = end;
            i -= 1;
            while i > 0 && positions[i - 1] + 1 == start {
                start -= 1;
                i -= 1;
            }
            for p in start..=end {
                if let Some(info) = self.store.item(p).and_downcast::<gio::FileInfo>() {
                    index.remove(&info.name());
                }
            }
            self.store
                .splice(start, end - start + 1, &[] as &[gio::FileInfo]);
        }
    }
}

pub fn is_dir(info: &gio::FileInfo) -> bool {
    info.file_type() == gio::FileType::Directory
}

/// Network shares, servers and drives shown in network:/// and similar:
/// opening one goes to its target (mounting it first if needed).
pub fn is_place(info: &gio::FileInfo) -> bool {
    matches!(
        info.file_type(),
        gio::FileType::Shortcut | gio::FileType::Mountable
    ) && info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI)
}

/// The `gio::File` for a listed item. `DirectoryList` stores it in the
/// `standard::file` attribute; fall back to `dir/name`.
pub fn file_of(info: &gio::FileInfo, dir: &gio::File) -> gio::File {
    let file = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()
        .unwrap_or_else(|| dir.child(info.name()));
    // Recent items and network places stand for their target.
    if file.has_uri_scheme("recent") || is_place(info) {
        if let Some(target) = info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI) {
            return gio::File::for_uri(&target);
        }
    }
    file
}

/// The file an item stands for, if the item carries it (listings and
/// search results do): for Recent items, the real file.
pub fn item_file(info: &gio::FileInfo) -> Option<gio::File> {
    let file = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()?;
    if file.has_uri_scheme("recent") {
        let target = info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI)?;
        return Some(gio::File::for_uri(&target));
    }
    Some(file)
}

impl FileModel {
    /// Stops listing and shows nothing (for views that are not folders).
    pub fn clear(&self) {
        self.mirroring.set(false);
        self.loader.set_file(None::<&gio::File>);
        self.store.remove_all();
        self.index.borrow_mut().clear();
        if self.results.n_items() == 0 {
            self.hidden.reset();
        }
    }

    /// Shows `infos` as the items of a view that is not a folder (Recent).
    /// Its items can share a name, so they are told apart by their file.
    pub fn set_view_items(&self, infos: &[gio::FileInfo]) {
        self.clear();
        self.hidden.expect(infos);
        self.store.splice(0, 0, infos);
    }

    /// The items of a view set with `set_view_items`.
    pub fn view_items(&self) -> Vec<gio::FileInfo> {
        (0..self.store.n_items())
            .filter_map(|i| self.store.item(i).and_downcast::<gio::FileInfo>())
            .collect()
    }

    /// Brings a view's items up to date with `fresh`: drops the ones gone,
    /// adds the new ones and updates the changed ones in place (same
    /// object, so selection and position are kept). Returns the items
    /// updated in place, to redraw.
    pub fn sync_view_items(&self, fresh: Vec<gio::FileInfo>) -> Vec<gio::FileInfo> {
        let uri = |i: &gio::FileInfo| item_file(i).map(|f| f.uri().to_string());
        let stamp = |i: &gio::FileInfo| {
            (
                i.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
                i.attribute_uint64(RECENCY_ATTR),
                i.size(),
            )
        };
        let mut fresh_by_uri: HashMap<String, gio::FileInfo> = HashMap::new();
        let mut order = Vec::new();
        for info in fresh {
            if let Some(u) = uri(&info) {
                if fresh_by_uri.insert(u.clone(), info).is_none() {
                    order.push(u);
                }
            }
        }
        let mut updated = Vec::new();
        let mut i = self.store.n_items();
        while i > 0 {
            i -= 1;
            let Some(existing) = self.store.item(i).and_downcast::<gio::FileInfo>() else {
                continue;
            };
            match uri(&existing).and_then(|u| fresh_by_uri.remove(&u)) {
                Some(new) => {
                    if stamp(&new) != stamp(&existing) {
                        let file = existing.attribute_object("standard::file");
                        new.copy_into(&existing);
                        if let Some(file) = file {
                            existing.set_attribute_object("standard::file", &file);
                        }
                        updated.push(existing);
                    }
                }
                None => self.store.remove(i),
            }
        }
        let added: Vec<gio::FileInfo> = order
            .into_iter()
            .filter_map(|u| fresh_by_uri.remove(&u))
            .collect();
        self.hidden.expect(&added);
        self.store.splice(self.store.n_items(), 0, &added);
        updated
    }
}

pub fn is_hidden(info: &gio::FileInfo) -> bool {
    info.is_hidden() || info.is_backup()
}

fn info(obj: &glib::Object) -> Option<&gio::FileInfo> {
    obj.downcast_ref::<gio::FileInfo>()
}

fn folders_first_sorter() -> gtk::CustomSorter {
    gtk::CustomSorter::new(|a, b| match (info(a), info(b)) {
        (Some(a), Some(b)) => is_dir(b).cmp(&is_dir(a)).into(),
        _ => gtk::Ordering::Equal,
    })
}

fn by_name(a: &gio::FileInfo, b: &gio::FileInfo) -> Ordering {
    with_display_name(a, |a| with_display_name(b, |b| natural_cmp(a, b)))
}

/// Runs `f` on the item's display name without copying it: sorting a big
/// folder reads names over a million times.
fn with_display_name<T>(info: &gio::FileInfo, f: impl FnOnce(&str) -> T) -> T {
    use glib::translate::ToGlibPtr;
    // SAFETY: the string belongs to `info`, which outlives the call and is
    // not changed by `f` (it only gets the text); GIO returns valid UTF-8
    // here, and anything else is replaced below instead of trusted.
    let name = unsafe {
        let ptr = gio::ffi::g_file_info_get_display_name(info.to_glib_none().0);
        if ptr.is_null() {
            return f("");
        }
        std::ffi::CStr::from_ptr(ptr)
    };
    f(&name.to_string_lossy())
}

pub fn name_sorter() -> gtk::CustomSorter {
    gtk::CustomSorter::new(|a, b| match (info(a), info(b)) {
        (Some(a), Some(b)) => by_name(a, b).into(),
        _ => gtk::Ordering::Equal,
    })
}

/// Files by size; folders have no meaningful size, so they sort by name.
pub fn size_sorter() -> gtk::CustomSorter {
    gtk::CustomSorter::new(|a, b| match (info(a), info(b)) {
        (Some(a), Some(b)) => {
            let size = |i: &gio::FileInfo| if is_dir(i) { 0 } else { i.size() };
            size(a).cmp(&size(b)).then_with(|| by_name(a, b)).into()
        }
        _ => gtk::Ordering::Equal,
    })
}

/// When a Recent item was last used, added or changed (Unix seconds).
pub const RECENCY_ATTR: &str = "zyft::recency";

/// By modification time; Recent items by when they were last used, added
/// or changed, which is what "newest first" means there.
pub fn modified_sorter() -> gtk::CustomSorter {
    gtk::CustomSorter::new(|a, b| match (info(a), info(b)) {
        (Some(a), Some(b)) => {
            let time = |i: &gio::FileInfo| {
                if i.has_attribute(RECENCY_ATTR) {
                    i.attribute_uint64(RECENCY_ATTR)
                } else {
                    i.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED)
                }
            };
            time(a).cmp(&time(b)).then_with(|| by_name(a, b)).into()
        }
        _ => gtk::Ordering::Equal,
    })
}

/// A sorter on a key of each item, then by name.
fn key_sorter<K: Ord>(key: impl Fn(&gio::FileInfo) -> K + 'static) -> gtk::CustomSorter {
    gtk::CustomSorter::new(move |a, b| match (info(a), info(b)) {
        (Some(a), Some(b)) => key(a).cmp(&key(b)).then_with(|| by_name(a, b)).into(),
        _ => gtk::Ordering::Equal,
    })
}

/// "Folder", or the content type's description ("PNG image").
pub fn type_text(info: &gio::FileInfo) -> String {
    if is_dir(info) {
        return "Folder".to_owned();
    }
    info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .or_else(|| info.content_type())
        .map(|ct| gio::content_type_get_description(&ct).to_string())
        .unwrap_or_default()
}

/// Sorters for the optional list columns, by column key.
pub fn column_sorter(key: &str) -> gtk::CustomSorter {
    let string = |attr: &'static str| {
        key_sorter(move |i| {
            i.attribute_string(attr)
                .map(|s| s.to_lowercase())
                .unwrap_or_default()
        })
    };
    match key {
        // Folders first among types too ("Folder" would sort mid-list).
        "type" => key_sorter(|i| (!is_dir(i), type_text(i).to_lowercase())),
        "owner" => string(gio::FILE_ATTRIBUTE_OWNER_USER),
        "group" => string(gio::FILE_ATTRIBUTE_OWNER_GROUP),
        "permissions" => key_sorter(|i| i.attribute_uint32(gio::FILE_ATTRIBUTE_UNIX_MODE) & 0o7777),
        "accessed" => key_sorter(|i| i.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_ACCESS)),
        "created" => key_sorter(|i| i.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_CREATED)),
        _ => name_sorter(),
    }
}

// ---------------------------------------------------------------------------
// Pure helpers.

/// Case-insensitive natural order: "file2" < "File10". Digit runs compare by
/// value. Names equal under these rules fall back to a plain byte compare so
/// the order is total and stable.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_cmp_ci(a, b).then_with(|| a.cmp(b))
}

fn natural_cmp_ci(mut a: &str, mut b: &str) -> Ordering {
    loop {
        let (ca, cb) = match (a.chars().next(), b.chars().next()) {
            (Some(ca), Some(cb)) => (ca, cb),
            // Shorter name (a prefix of the other) first.
            _ => return b.is_empty().cmp(&a.is_empty()),
        };
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let la = a.bytes().take_while(u8::is_ascii_digit).count();
            let lb = b.bytes().take_while(u8::is_ascii_digit).count();
            let (da, ra) = a.split_at(la);
            let (db, rb) = b.split_at(lb);
            let (ta, tb) = (da.trim_start_matches('0'), db.trim_start_matches('0'));
            // Longer number (without leading zeros) is bigger; same length
            // compares digit by digit. No overflow for huge numbers.
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if ord != Ordering::Equal {
                return ord;
            }
            a = ra;
            b = rb;
        } else {
            let ord = ca
                .to_lowercase()
                .map(fold_accent)
                .cmp(cb.to_lowercase().map(fold_accent));
            if ord != Ordering::Equal {
                return ord;
            }
            a = &a[ca.len_utf8()..];
            b = &b[cb.len_utf8()..];
        }
    }
}

/// Search words: lowercase, accents folded, split on whitespace.
pub fn search_terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(fold).collect()
}

/// True if every search word appears in `name` (case and accents ignored).
pub fn matches_terms(name: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let name = fold(name);
    terms.iter().all(|t| name.contains(t.as_str()))
}

fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(fold_accent)
        .collect()
}

/// Folds common Latin accents to the base letter so "émile" sorts with "e".
/// Input is already lowercase. Not full Unicode collation, but no locale
/// lookups or allocations in the comparator.
fn fold_accent(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì'..='ï' | 'ī' | 'į' | 'ı' => 'i',
        'ł' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'ś' | 'š' | 'ş' => 's',
        'ť' | 'ţ' => 't',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => c,
    }
}

pub fn item_count_text(n: u32) -> String {
    if n == 1 {
        "1 item".to_owned()
    } else {
        format!("{n} items")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DateStyle {
    /// "14:32"
    Today,
    /// "3 Dec"
    ThisYear,
    /// "3 Dec 2024"
    Older,
}

/// Picks a date format from (year, day-of-year) of the file and of now.
pub fn date_style(file: (i32, i32), now: (i32, i32)) -> DateStyle {
    if file == now {
        DateStyle::Today
    } else if file.0 == now.0 {
        DateStyle::ThisYear
    } else {
        DateStyle::Older
    }
}

pub fn format_modified(modified: &glib::DateTime, now: &glib::DateTime) -> String {
    let style = date_style(
        (modified.year(), modified.day_of_year()),
        (now.year(), now.day_of_year()),
    );
    let fmt = match style {
        DateStyle::Today => "%H:%M",
        DateStyle::ThisYear => "%-d %b",
        DateStyle::Older => "%-d %b %Y",
    };
    modified
        .format(fmt)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut names: Vec<&str>) -> Vec<&str> {
        names.sort_by(|a, b| natural_cmp(a, b));
        names
    }

    #[test]
    fn natural_numbers() {
        assert_eq!(
            sorted(vec!["file10", "file2", "file1", "file20"]),
            ["file1", "file2", "file10", "file20"]
        );
    }

    #[test]
    fn natural_case_insensitive() {
        assert_eq!(sorted(vec!["b", "A", "a", "B"]), ["A", "a", "B", "b"]);
        assert_eq!(natural_cmp("File2", "file10"), Ordering::Less);
        assert_eq!(
            sorted(vec!["Élan", "zebra", "émile"]),
            ["Élan", "émile", "zebra"]
        );
    }

    #[test]
    fn natural_leading_zeros_and_huge_numbers() {
        assert_eq!(natural_cmp("a007", "a7"), Ordering::Less); // tie-break only
        assert_eq!(natural_cmp("a007", "a8"), Ordering::Less);
        assert_eq!(
            natural_cmp("x99999999999999999999999", "x100000000000000000000000"),
            Ordering::Less
        );
    }

    #[test]
    fn natural_prefixes_and_mixed() {
        assert_eq!(natural_cmp("abc", "abcd"), Ordering::Less);
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("1abc", "abc"), Ordering::Less); // '1' < 'a'
        assert_eq!(
            sorted(vec!["v1.10", "v1.9", "v1.2"]),
            ["v1.2", "v1.9", "v1.10"]
        );
    }

    #[test]
    fn item_counts() {
        assert_eq!(item_count_text(0), "0 items");
        assert_eq!(item_count_text(1), "1 item");
        assert_eq!(item_count_text(50000), "50000 items");
    }

    #[test]
    fn date_styles() {
        assert_eq!(date_style((2026, 338), (2026, 338)), DateStyle::Today);
        assert_eq!(date_style((2026, 10), (2026, 338)), DateStyle::ThisYear);
        assert_eq!(date_style((2025, 338), (2026, 338)), DateStyle::Older);
    }

    #[test]
    fn modified_formats() {
        let tz = glib::TimeZone::utc();
        let now = glib::DateTime::new(&tz, 2026, 12, 4, 15, 0, 0.0).unwrap();
        let today = glib::DateTime::new(&tz, 2026, 12, 4, 9, 5, 0.0).unwrap();
        let earlier = glib::DateTime::new(&tz, 2026, 3, 7, 9, 5, 0.0).unwrap();
        let old = glib::DateTime::new(&tz, 2024, 3, 7, 9, 5, 0.0).unwrap();
        assert_eq!(format_modified(&today, &now), "09:05");
        assert_eq!(format_modified(&earlier, &now), "7 Mar");
        assert_eq!(format_modified(&old, &now), "7 Mar 2024");
    }

    #[test]
    fn search_matching() {
        let t = search_terms("  Rapport  ÉTÉ ");
        assert_eq!(t, ["rapport", "ete"]);
        assert!(matches_terms("Rapport d'été 2024.pdf", &t));
        assert!(matches_terms("ete-RAPPORT.txt", &t));
        assert!(!matches_terms("rapport.pdf", &t));
        assert!(!matches_terms("anything", &search_terms("   ")));
    }
}
