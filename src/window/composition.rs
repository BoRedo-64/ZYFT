//! The composition bar in the status bar: the folder's items by kind
//! (folders, documents, code, images, ...), one segment per kind in the
//! theme's color for it, sized by count. Hover a segment for the count;
//! click it to select every item of that kind.
//!
//! Shown only with the Omarchy look (the colors come from its palette).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::ZyftWindow;
use crate::theme::Kind;

/// Width of the whole bar, in pixels.
const BAR_WIDTH: f64 = 140.0;
/// Folders bigger than this are not counted (the bar stays hidden).
const MAX_ITEMS: u32 = 200_000;

pub(super) struct Composition {
    pub(super) bar: gtk::Box,
    pending: Cell<bool>,
}

impl Composition {
    pub(super) fn new() -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bar.add_css_class("zy-composition");
        bar.set_valign(gtk::Align::Center);
        bar.set_visible(false);
        Composition {
            bar,
            pending: Cell::new(false),
        }
    }
}

/// Counts of each kind among `infos`, in display order, without zeros.
pub(super) fn count_kinds(infos: impl Iterator<Item = Kind>) -> Vec<(Kind, usize)> {
    let mut counts = [0usize; Kind::ALL.len()];
    for k in infos {
        if let Some(i) = Kind::ALL.iter().position(|a| *a == k) {
            counts[i] += 1;
        }
    }
    Kind::ALL
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| (*k, n))
        .collect()
}

/// Segment widths for `counts` summing to about `total` pixels; every kind
/// present gets at least a few pixels so it stays visible and clickable.
pub(super) fn widths(counts: &[(Kind, usize)], total: f64) -> Vec<i32> {
    const MIN: f64 = 6.0;
    let sum: usize = counts.iter().map(|(_, n)| n).sum();
    if sum == 0 {
        return Vec::new();
    }
    let gaps = 2.0 * counts.len().saturating_sub(1) as f64;
    let room = (total - gaps - MIN * counts.len() as f64).max(0.0);
    counts
        .iter()
        .map(|(_, n)| (MIN + room * (*n as f64) / (sum as f64)).round() as i32)
        .collect()
}

impl ZyftWindow {
    /// Watches the folder's items and keeps the bar up to date (debounced).
    pub(super) fn install_composition(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let schedule = move || {
            let Some(this) = weak.upgrade() else { return };
            if this.composition.pending.replace(true) {
                return;
            }
            // Big folders change often while files are copied in: count
            // them less often.
            let delay = if this.model.sort_model.n_items() > 10_000 {
                2000
            } else {
                300
            };
            let weak = Rc::downgrade(&this);
            glib::timeout_add_local_once(Duration::from_millis(delay), move || {
                if let Some(this) = weak.upgrade() {
                    this.composition.pending.set(false);
                    this.update_composition();
                }
            });
        };
        let s = schedule.clone();
        self.model
            .sort_model
            .connect_items_changed(move |_, _, _, _| s());
        self.model
            .loader
            .connect_loading_notify(move |_| schedule());
    }

    fn update_composition(self: &Rc<Self>) {
        let bar = &self.composition.bar;
        while let Some(child) = bar.first_child() {
            bar.remove(&child);
        }
        let items = &self.model.sort_model;
        let n = items.n_items();
        if !crate::theme::active() || self.model.is_loading() || n == 0 || n > MAX_ITEMS {
            bar.set_visible(false);
            return;
        }
        let started = std::time::Instant::now();
        let kinds = (0..n).filter_map(|i| {
            items
                .item(i)
                .and_downcast::<gio::FileInfo>()
                .map(|info| Kind::of_info(&info))
        });
        let counts = count_kinds(kinds);
        for ((kind, count), width) in counts.iter().zip(widths(&counts, BAR_WIDTH)) {
            let seg = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            seg.add_css_class("zy-seg");
            seg.add_css_class(kind.css_class());
            seg.set_valign(gtk::Align::Center);
            seg.set_width_request(width);
            seg.set_tooltip_text(Some(&format!(
                "{count} {} (click to select)",
                kind.plural(*count)
            )));
            seg.set_cursor_from_name(Some("pointer"));
            let click = gtk::GestureClick::new();
            let (weak, kind) = (Rc::downgrade(self), *kind);
            click.connect_released(move |_, _, _, _| {
                if let Some(this) = weak.upgrade() {
                    this.select_kind(kind);
                }
            });
            seg.add_controller(click);
            bar.append(&seg);
        }
        bar.set_visible(!counts.is_empty());
        tracing::debug!(
            items = n,
            ms = started.elapsed().as_secs_f64() * 1000.0,
            "composition counted"
        );
    }

    /// Selects every item of the folder (not of expanded subfolders) of
    /// `kind`.
    fn select_kind(self: &Rc<Self>, kind: Kind) {
        let view = &self.model.sorted;
        let positions: Vec<u32> = (0..view.n_items())
            .filter(|&i| {
                view.row(i).is_none_or(|r| r.depth() == 0)
                    && view
                        .item(i)
                        .and_downcast::<gio::FileInfo>()
                        .is_some_and(|info| Kind::of_info(&info) == kind)
            })
            .collect();
        self.select_positions(&positions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_in_display_order() {
        let c = count_kinds([Kind::Image, Kind::Folder, Kind::Image, Kind::Other].into_iter());
        assert_eq!(
            c,
            vec![(Kind::Folder, 1), (Kind::Image, 2), (Kind::Other, 1)]
        );
    }

    #[test]
    fn widths_are_proportional_with_a_minimum() {
        let w = widths(&[(Kind::Folder, 1), (Kind::Image, 999)], 140.0);
        assert_eq!(w.len(), 2);
        assert!(w[0] >= 6);
        assert!(w[1] > 100);
        assert!((w[0] + w[1] + 2 - 140).abs() <= 2);
        assert!(widths(&[], 140.0).is_empty());
    }
}
