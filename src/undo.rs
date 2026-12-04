//! App-wide undo/redo history (like Nautilus: Ctrl+Z undoes the last
//! operation, whichever window did it). The operations are applied by
//! `window::undo`; this module holds the history and tells every tab when
//! it changes (to update the Undo/Redo actions).

use std::cell::RefCell;
use std::path::PathBuf;

use gtk::gio;
use gtk::prelude::*;
use zyft::ops::undo::History;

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
    /// Archives created or extracted (URIs); undo trashes them, no redo.
    Made(Vec<String>),
}

impl Op {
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
            Op::Trashed(v) => format!("trashing of {}", n(v.len(), "item")),
            Op::Made(_) => "archive operation".to_owned(),
        }
    }
}

thread_local! {
    static HISTORY: RefCell<History<Op>> = RefCell::default();
    static HUB: gio::SimpleAction = gio::SimpleAction::new("undo-changed", None);
}

/// Records a finished operation.
pub fn record(op: Op) {
    let empty = match &op {
        Op::Renamed { pairs, .. } => pairs.is_empty(),
        Op::Moved(v) | Op::Copied(v) => v.is_empty(),
        Op::Trashed(v) => v.is_empty(),
        Op::Made(v) => v.is_empty(),
        Op::NewFolder(_) => false,
    };
    if !empty {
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
    HISTORY.with(|h| h.borrow_mut().retain(|op| !matches!(op, Op::Trashed(_))));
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
