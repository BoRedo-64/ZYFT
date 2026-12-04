//! Coalescing of file monitor events for the current folder. Pure logic.
//!
//! Events arrive one by one (possibly tens of thousands in a burst). They are
//! collected into a `ChangeBatch` and applied together, so the list model
//! gets a few large updates instead of one update per event.

use std::collections::HashSet;
use std::ffi::OsString;

/// Pending changes, by file name (relative to the current folder).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ChangeBatch {
    /// Remove these items (applied first).
    pub deleted: HashSet<OsString>,
    /// Query and add these (or update them if already listed).
    pub created: HashSet<OsString>,
    /// Re-query these and update their existing items.
    pub changed: HashSet<OsString>,
}

impl ChangeBatch {
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.deleted.len() + self.created.len() + self.changed.len()
    }

    /// A file appeared (created or moved in).
    pub fn created(&mut self, name: OsString) {
        // The creation query reads the newest state anyway.
        self.changed.remove(&name);
        self.created.insert(name);
    }

    /// A file disappeared (deleted or moved out).
    pub fn deleted(&mut self, name: OsString) {
        // Nothing left to query. If it was created in this same batch, it was
        // never listed and the deletion is a harmless no-op.
        self.created.remove(&name);
        self.changed.remove(&name);
        self.deleted.insert(name);
    }

    /// Contents or attributes changed.
    pub fn changed(&mut self, name: OsString) {
        if !self.created.contains(&name) && !self.deleted.contains(&name) {
            self.changed.insert(name);
        }
    }

    /// A rename inside the folder.
    pub fn renamed(&mut self, from: OsString, to: OsString) {
        self.deleted(from);
        self.created(to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> OsString {
        OsString::from(s)
    }

    fn set(names: &[&str]) -> HashSet<OsString> {
        names.iter().map(|s| n(s)).collect()
    }

    #[test]
    fn create_then_change_is_one_create() {
        let mut b = ChangeBatch::default();
        b.created(n("a"));
        b.changed(n("a"));
        assert_eq!(b.created, set(&["a"]));
        assert!(b.changed.is_empty());
        assert_eq!(b.len(), 1);
    }

    #[test]
    fn change_then_create_is_one_create() {
        let mut b = ChangeBatch::default();
        b.changed(n("a"));
        b.created(n("a"));
        assert_eq!(b.created, set(&["a"]));
        assert!(b.changed.is_empty());
    }

    #[test]
    fn create_then_delete_is_delete_only() {
        let mut b = ChangeBatch::default();
        b.created(n("tmp"));
        b.changed(n("tmp"));
        b.deleted(n("tmp"));
        assert_eq!(b.deleted, set(&["tmp"]));
        assert!(b.created.is_empty());
        assert!(b.changed.is_empty());
    }

    #[test]
    fn delete_then_create_replaces() {
        // e.g. an editor saving via "write new file, rename over old".
        let mut b = ChangeBatch::default();
        b.deleted(n("doc"));
        b.created(n("doc"));
        assert_eq!(b.deleted, set(&["doc"]));
        assert_eq!(b.created, set(&["doc"]));
    }

    #[test]
    fn change_after_delete_is_ignored() {
        let mut b = ChangeBatch::default();
        b.deleted(n("a"));
        b.changed(n("a"));
        assert!(b.changed.is_empty());
    }

    #[test]
    fn rename() {
        let mut b = ChangeBatch::default();
        b.changed(n("old"));
        b.renamed(n("old"), n("new"));
        assert_eq!(b.deleted, set(&["old"]));
        assert_eq!(b.created, set(&["new"]));
        assert!(b.changed.is_empty());
    }

    #[test]
    fn burst_counts() {
        let mut b = ChangeBatch::default();
        for i in 0..1000 {
            b.created(n(&format!("f{i}")));
        }
        for i in 0..1000 {
            b.changed(n(&format!("f{i}")));
        }
        assert_eq!(b.len(), 1000);
        assert!(!b.is_empty());
        assert!(ChangeBatch::default().is_empty());
    }
}
