//! Undo/redo history (pure): a new operation clears the redo list; undoing
//! moves an entry to redo, redoing moves it back. At most `MAX` entries.

pub const MAX: usize = 50;

#[derive(Debug)]
pub struct History<T> {
    undo: Vec<T>,
    redo: Vec<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}

impl<T> History<T> {
    /// Records a new operation (the redo list is dropped).
    pub fn push(&mut self, entry: T) {
        self.redo.clear();
        self.undo.push(entry);
        if self.undo.len() > MAX {
            self.undo.remove(0);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn peek_undo(&self) -> Option<&T> {
        self.undo.last()
    }

    pub fn peek_redo(&self) -> Option<&T> {
        self.redo.last()
    }

    /// Takes the entry to undo. Give it back with `undone` if it worked,
    /// or drop it if it failed (the state it describes is gone).
    pub fn take_undo(&mut self) -> Option<T> {
        self.undo.pop()
    }

    pub fn take_redo(&mut self) -> Option<T> {
        self.redo.pop()
    }

    /// An undone entry becomes redoable.
    pub fn undone(&mut self, entry: T) {
        self.redo.push(entry);
    }

    /// A redone entry becomes undoable again (the redo list is kept).
    pub fn redone(&mut self, entry: T) {
        self.undo.push(entry);
        if self.undo.len() > MAX {
            self.undo.remove(0);
        }
    }

    /// Drops entries that can no longer apply (e.g. trash emptied).
    pub fn retain(&mut self, keep: impl Fn(&T) -> bool) {
        self.undo.retain(&keep);
        self.redo.retain(&keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_cycle() {
        let mut h = History::default();
        h.push(1);
        h.push(2);
        let e = h.take_undo().unwrap();
        assert_eq!(e, 2);
        h.undone(e);
        assert!(h.can_redo());
        let e = h.take_redo().unwrap();
        h.redone(e);
        assert_eq!(h.peek_undo(), Some(&2));
        // a new operation drops redo
        let e = h.take_undo().unwrap();
        h.undone(e);
        h.push(3);
        assert!(!h.can_redo());
        // failed undo: entry dropped
        assert_eq!(h.take_undo(), Some(3));
        assert_eq!(h.peek_undo(), Some(&1));
        h.retain(|&x| x != 1);
        assert!(!h.can_undo());
    }

    #[test]
    fn capped() {
        let mut h = History::default();
        for i in 0..(MAX + 10) {
            h.push(i);
        }
        let mut n = 0;
        while h.take_undo().is_some() {
            n += 1;
        }
        assert_eq!(n, MAX);
    }
}
