//! App-wide undo/redo history (like Nautilus: Ctrl+Z undoes the last
//! operation, whichever window did it). The operations are applied by
//! `window::undo`; this module holds the history and tells every tab when
//! it changes (to update the Undo/Redo actions).

use std::cell::RefCell;
use std::path::PathBuf;

use gtk::gio;
use gtk::prelude::*;
use zyft::ops::undo::History;

/// What a new file was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewKind {
    Empty,
    /// A copy of this template (URI).
    Template(String),
    /// A symlink to this path.
    Link(PathBuf),
}

/// One undoable operation, described by URIs/paths so it can be replayed.
#[derive(Debug, Clone)]
pub enum Op {
    /// Renames in one folder: (old name, new name).
    Renamed {
        dir: String,
        pairs: Vec<(String, String)>,
    },
    /// (from URI, to URI).
    Moved(Vec<(String, String)>),
    /// (source URI, copy URI).
    Copied(Vec<(String, String)>),
    NewFolder(String),
    /// Original paths of items moved to the trash.
    Trashed(Vec<PathBuf>),
    /// Original paths of items restored from the trash (Restore).
    Restored(Vec<PathBuf>),
    /// A new file (New Document, Make Link): undo trashes it, redo makes
    /// it again.
    NewFile {
        uri: String,
        kind: NewKind,
    },
    /// Archives created or extracted (URIs); undo trashes them, no redo.
    Made(Vec<String>),
    /// Steps done in this order as one operation (e.g. Replace: the existing
    /// items were trashed, then the new ones copied). Undo runs them
    /// backwards, redo forwards.
    Group(Vec<Op>),
}

impl Op {
    /// True if the operation changed nothing (not worth recording).
    fn is_empty(&self) -> bool {
        match self {
            Op::Renamed { pairs, .. } => pairs.is_empty(),
            Op::Moved(v) | Op::Copied(v) => v.is_empty(),
            Op::Trashed(v) | Op::Restored(v) => v.is_empty(),
            Op::Made(v) => v.is_empty(),
            Op::NewFolder(_) | Op::NewFile { .. } => false,
            Op::Group(ops) => ops.iter().all(Op::is_empty),
        }
    }

    /// True if undoing needs items that are in the trash.
    fn needs_trash(&self) -> bool {
        match self {
            Op::Trashed(_) => true,
            Op::Group(ops) => ops.iter().any(Op::needs_trash),
            _ => false,
        }
    }

    /// The operation to record after a copy or move: with items that Replace
    /// moved to the trash, a group that undoes both.
    pub fn with_replaced(self, replaced: Vec<PathBuf>) -> Op {
        if replaced.is_empty() {
            self
        } else {
            Op::Group(vec![Op::Trashed(replaced), self])
        }
    }

    pub fn describe(&self) -> String {
        let n = |k: usize, what: &str| {
            if k == 1 {
                format!("1 {what}")
            } else {
                format!("{k} {what}s")
            }
        };
        match self {
            Op::Renamed { pairs, .. } if pairs.len() == 1 => {
                format!("rename of “{}”", pairs[0].0)
            }
            Op::Renamed { pairs, .. } => format!("rename of {}", n(pairs.len(), "item")),
            Op::Moved(v) => format!("move of {}", n(v.len(), "item")),
            Op::Copied(v) => format!("copy of {}", n(v.len(), "item")),
            Op::NewFolder(_) => "new folder".to_owned(),
            Op::NewFile {
                kind: NewKind::Link(_),
                ..
            } => "new link".to_owned(),
            Op::NewFile { .. } => "new document".to_owned(),
            Op::Trashed(v) => format!("trashing of {}", n(v.len(), "item")),
            Op::Restored(v) => format!("restore of {}", n(v.len(), "item")),
            Op::Made(_) => "archive operation".to_owned(),
            Op::Group(ops) => ops.last().map(Op::describe).unwrap_or_default(),
        }
    }
}

thread_local! {
    static HISTORY: RefCell<History<Op>> = RefCell::default();
    static HUB: gio::SimpleAction = gio::SimpleAction::new("undo-changed", None);
}

/// Records a finished operation.
pub fn record(op: Op) {
    if !op.is_empty() {
        HISTORY.with(|h| h.borrow_mut().push(op));
        changed();
    }
}

pub fn take(undo: bool) -> Option<Op> {
    let op = HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        if undo {
            h.take_undo()
        } else {
            h.take_redo()
        }
    });
    changed();
    op
}

/// Puts an applied entry on the other list.
pub fn applied(op: Op, was_undo: bool) {
    HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        if was_undo {
            h.undone(op);
        } else {
            h.redone(op);
        }
    });
    changed();
}

pub fn can(undo: bool) -> bool {
    HISTORY.with(|h| {
        let h = h.borrow();
        if undo {
            h.can_undo()
        } else {
            h.can_redo()
        }
    })
}

/// The trash was emptied: trashed items cannot come back.
pub fn forget_trashed() {
    HISTORY.with(|h| h.borrow_mut().retain(|op| !op.needs_trash()));
    changed();
}

pub fn connect_changed(f: impl Fn() + 'static) -> gtk::glib::SignalHandlerId {
    HUB.with(|h| h.connect_activate(move |_, _| f()))
}

pub fn disconnect(id: gtk::glib::SignalHandlerId) {
    HUB.with(|h| h.disconnect(id));
}

fn changed() {
    HUB.with(|h| h.activate(None));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_groups_the_trashed_originals_first() {
        let copy = Op::Copied(vec![("file:///a/x".into(), "file:///b/x".into())]);
        assert!(matches!(
            copy.clone().with_replaced(Vec::new()),
            Op::Copied(_)
        ));
        let op = copy.with_replaced(vec![PathBuf::from("/b/x")]);
        let Op::Group(steps) = &op else {
            panic!("expected a group, got {op:?}");
        };
        // Done in this order: trash the original, then copy. Undo runs it
        // backwards, so the copy goes away before the original comes back.
        assert!(matches!(steps.as_slice(), [Op::Trashed(_), Op::Copied(_)]));
        assert_eq!(op.describe(), "copy of 1 item");
        assert!(op.needs_trash());
        assert!(!op.is_empty());
        assert!(Op::Group(vec![Op::Copied(Vec::new())]).is_empty());
    }

    #[test]
    fn emptying_the_trash_forgets_groups_that_need_it() {
        record(Op::NewFolder("file:///a/new".into()));
        record(
            Op::Moved(vec![("file:///a/m".into(), "file:///b/m".into())])
                .with_replaced(vec![PathBuf::from("/b/m")]),
        );
        forget_trashed();
        assert!(matches!(take(true), Some(Op::NewFolder(_))));
        assert!(take(true).is_none());
    }
}
