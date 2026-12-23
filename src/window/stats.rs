//! The Disk Stats panel (Ctrl+Shift+D, or the pie chart button next to
//! Search): slides in from the right with
//!
//! - this drive: a ring of how full it is, with used, free and total;
//! - this folder: its total size and file count, a bar of what kinds of
//!   files take the space, and its biggest items (click one to go to it);
//! - every drive, each with a bar (click one to open it).
//!
//! Nothing runs while it is closed. The folder is added up on another
//! thread, shown as it goes, and stopped when the folder changes or the
//! panel closes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::{composition, ZyftWindow};
use crate::stats::{self as core, Child, Mount, Scan};
use crate::theme::Kind;

/// At or above this fraction a drive counts as nearly full (red).
const NEARLY_FULL: f64 = 0.9;
/// Width of the kind bar, in pixels.
const KIND_BAR_WIDTH: f64 = 300.0;
const FS_ATTRS: &str = "filesystem::size,filesystem::free,filesystem::used,filesystem::type";

thread_local! {
    /// Whether the panel is open: new tabs open it the same way.
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// What the side panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Closed,
    Stats,
    Properties,
}

const PAGE_STATS: &str = "stats";
/// Width of the side panel's pages, in pixels.
const PANEL_WIDTH: i32 = 360;
const PAGE_PROPS: &str = "properties";

pub(super) struct StatsPanel {
    mode: Cell<Side>,
    /// `win.stats`, whose state follows the Stats page.
    action: RefCell<Option<gio::SimpleAction>>,
    stack: gtk::Stack,
    props_host: gtk::Box,
    props_close: gtk::Button,
    /// What the Properties page shows.
    props_files: RefCell<Vec<gio::File>>,
    props_cancel: RefCell<Option<Arc<AtomicBool>>>,
    props_pending: Cell<bool>,
    pub(super) revealer: gtk::Revealer,
    pub(super) button: gtk::ToggleButton,
    ring: gtk::DrawingArea,
    /// The fraction the ring shows right now (animated).
    ring_shown: Rc<Cell<f64>>,
    ring_slot: crate::anim::Slot,
    ring_pct: gtk::Label,
    drive_name: gtk::Label,
    drive_detail: gtk::Label,
    drive_used: gtk::Label,
    drive_free: gtk::Label,
    drive_total: gtk::Label,
    folder_heading: gtk::Label,
    folder_card: gtk::Box,
    folder_name: gtk::Label,
    folder_total: gtk::Label,
    folder_counts: gtk::Label,
    spinner: gtk::Spinner,
    kind_bar: gtk::Box,
    kind_list: gtk::Box,
    top_heading: gtk::Label,
    top_list: gtk::ListBox,
    top_items: RefCell<Vec<Child>>,
    folder_note: gtk::Label,
    drives_list: gtk::ListBox,
    drive_points: RefCell<Vec<PathBuf>>,
    refresh: gtk::Button,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    /// Bumped on every refresh, so stale results are dropped.
    generation: Cell<u64>,
    drive_pending: Cell<bool>,
}

fn label(class: &str) -> gtk::Label {
    let l = gtk::Label::builder().xalign(0.0).build();
    if !class.is_empty() {
        l.add_css_class(class);
    }
    l
}

fn heading(text: &str) -> gtk::Label {
    let l = label("zyft-stats-heading");
    l.set_text(text);
    l
}

fn bar(fraction: f64) -> gtk::ProgressBar {
    let b = gtk::ProgressBar::builder()
        .fraction(fraction.clamp(0.0, 1.0))
        .valign(gtk::Align::Center)
        .build();
    b.add_css_class("zyft-stats-bar");
    if fraction >= NEARLY_FULL {
        b.add_css_class("danger");
    }
    b
}

fn dot(class: &str) -> gtk::Box {
    let d = gtk::Box::builder().valign(gtk::Align::Center).build();
    d.add_css_class("zyft-stats-dot");
    d.add_css_class(class);
    d
}

/// "Used  300 GB" with a colored dot.
fn stat_row(name: &str, class: &str) -> (gtk::Box, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&dot(class));
    let n = label("zyft-stats-sub");
    n.set_text(name);
    n.set_hexpand(true);
    row.append(&n);
    let value = label("zyft-stats-value");
    value.set_xalign(1.0);
    row.append(&value);
    (row, value)
}

fn kind_title(kind: Kind) -> String {
    let p = kind.plural(2);
    let mut c = p.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

impl StatsPanel {
    pub(super) fn new() -> Self {
        ensure_css();
        ensure_icon();
        let open = OPEN.with(Cell::get);
        let button = gtk::ToggleButton::builder()
            .icon_name(PIE_ICON)
            .tooltip_text("Disk Stats (Ctrl+Shift+D)")
            .action_name("win.stats")
            .build();

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("zyft-stats");

        // Title row.
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = label("zyft-stats-title");
        title.set_text("Disk Stats");
        title.set_hexpand(true);
        top.append(&title);
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.set_tooltip_text(Some("Count again"));
        refresh.add_css_class("flat");
        refresh.add_css_class("circular");
        top.append(&refresh);
        panel.append(&top);

        // This drive: ring + numbers.
        panel.append(&heading("THIS DRIVE"));
        let drive_card = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        drive_card.add_css_class("zyft-stats-card");
        let ring = gtk::DrawingArea::builder()
            .content_width(108)
            .content_height(108)
            .build();
        ring.add_css_class("zyft-stats-ring");
        let ring_shown = Rc::new(Cell::new(0.0));
        {
            let shown = ring_shown.clone();
            ring.set_draw_func(move |area, cr, w, h| draw_ring(area, cr, w, h, shown.get()));
        }
        let ring_pct = label("zyft-stats-pct");
        ring_pct.set_xalign(0.5);
        ring_pct.set_text("–");
        let ring_sub = label("zyft-stats-sub");
        ring_sub.set_xalign(0.5);
        ring_sub.set_text("used");
        let center = gtk::Box::new(gtk::Orientation::Vertical, 0);
        center.set_halign(gtk::Align::Center);
        center.set_valign(gtk::Align::Center);
        center.append(&ring_pct);
        center.append(&ring_sub);
        let ring_overlay = gtk::Overlay::builder()
            .child(&ring)
            .valign(gtk::Align::Center)
            .build();
        ring_overlay.add_overlay(&center);
        drive_card.append(&ring_overlay);
        let numbers = gtk::Box::new(gtk::Orientation::Vertical, 4);
        numbers.set_hexpand(true);
        numbers.set_valign(gtk::Align::Center);
        let drive_name = label("zyft-stats-name");
        drive_name.set_ellipsize(pango::EllipsizeMode::End);
        let drive_detail = label("zyft-stats-sub");
        drive_detail.set_ellipsize(pango::EllipsizeMode::Middle);
        drive_detail.set_margin_bottom(8);
        numbers.append(&drive_name);
        numbers.append(&drive_detail);
        let (used_row, drive_used) = stat_row("Used", "used");
        let (free_row, drive_free) = stat_row("Free", "free");
        let (total_row, drive_total) = stat_row("Total", "total");
        numbers.append(&used_row);
        numbers.append(&free_row);
        numbers.append(&total_row);
        drive_card.append(&numbers);
        panel.append(&drive_card);

        // This folder.
        let folder_heading = heading("THIS FOLDER");
        panel.append(&folder_heading);
        let folder_card = gtk::Box::new(gtk::Orientation::Vertical, 2);
        folder_card.add_css_class("zyft-stats-card");
        let folder_name = label("zyft-stats-sub");
        folder_name.set_ellipsize(pango::EllipsizeMode::Middle);
        folder_card.append(&folder_name);
        let total_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let folder_total = label("zyft-stats-big");
        folder_total.set_hexpand(true);
        total_row.append(&folder_total);
        let spinner = gtk::Spinner::new();
        spinner.set_valign(gtk::Align::Center);
        total_row.append(&spinner);
        folder_card.append(&total_row);
        let folder_counts = label("zyft-stats-sub");
        folder_card.append(&folder_counts);
        let kind_bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        kind_bar.add_css_class("zyft-stats-kindbar");
        kind_bar.set_margin_top(12);
        folder_card.append(&kind_bar);
        let kind_list = gtk::Box::new(gtk::Orientation::Vertical, 3);
        kind_list.set_margin_top(10);
        folder_card.append(&kind_list);
        let top_heading = label("zyft-stats-subheading");
        top_heading.set_text("Biggest items");
        top_heading.set_margin_top(12);
        folder_card.append(&top_heading);
        let top_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(true)
            .build();
        top_list.add_css_class("zyft-stats-list");
        folder_card.append(&top_list);
        let folder_note = label("zyft-stats-note");
        folder_note.set_wrap(true);
        folder_note.set_margin_top(6);
        folder_card.append(&folder_note);
        panel.append(&folder_card);

        // All drives.
        panel.append(&heading("DRIVES"));
        let drives_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(true)
            .build();
        drives_list.add_css_class("zyft-stats-list");
        panel.append(&drives_list);

        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&panel)
            .build();
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        frame.add_css_class("zyft-stats-panel");
        frame.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        // The Properties page: the same look, filled by `properties.rs`.
        let props_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        props_page.add_css_class("zyft-stats");
        let props_top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let props_title = label("zyft-stats-title");
        props_title.set_text("Properties");
        props_title.set_hexpand(true);
        props_top.append(&props_title);
        let props_close = gtk::Button::from_icon_name("window-close-symbolic");
        props_close.set_tooltip_text(Some("Close (Ctrl+I)"));
        props_close.add_css_class("flat");
        props_close.add_css_class("circular");
        props_top.append(&props_close);
        props_page.append(&props_top);
        let props_host = gtk::Box::new(gtk::Orientation::Vertical, 0);
        props_host.set_margin_top(10);
        props_page.append(&props_host);
        let props_scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&props_page)
            .build();

        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(150)
            .build();
        // One width for every page and item, wide enough for the widest
        // (a folder's permission menus), so the panel never changes size.
        stack.set_size_request(PANEL_WIDTH, -1);
        stack.add_named(&scrolled, Some(PAGE_STATS));
        stack.add_named(&props_scrolled, Some(PAGE_PROPS));
        frame.append(&stack);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideLeft)
            .transition_duration(200)
            .reveal_child(open)
            // Labels inside expand; the panel itself keeps its width.
            .hexpand(false)
            .child(&frame)
            .build();

        StatsPanel {
            mode: Cell::new(if open { Side::Stats } else { Side::Closed }),
            action: RefCell::default(),
            stack,
            props_host,
            props_close,
            props_files: RefCell::default(),
            props_cancel: RefCell::default(),
            props_pending: Cell::new(false),
            revealer,
            button,
            ring,
            ring_shown,
            ring_slot: crate::anim::Slot::default(),
            ring_pct,
            drive_name,
            drive_detail,
            drive_used,
            drive_free,
            drive_total,
            folder_heading,
            folder_card,
            folder_name,
            folder_total,
            folder_counts,
            spinner,
            kind_bar,
            kind_list,
            top_heading,
            top_list,
            top_items: RefCell::default(),
            folder_note,
            drives_list,
            drive_points: RefCell::default(),
            refresh,
            cancel: RefCell::default(),
            generation: Cell::new(0),
            drive_pending: Cell::new(false),
        }
    }

    /// Stops the folder count, if one is running.
    pub(super) fn cancel_scan(&self) {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// Stops the Properties page's folder count, if one is running.
    fn cancel_props(&self) {
        if let Some(c) = self.props_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// The Stats page is showing (so its numbers are kept up to date).
    fn is_open(&self) -> bool {
        self.mode.get() == Side::Stats
    }

    /// Moves the ring to `fraction` (animated) and colors it.
    fn set_ring(&self, fraction: f64) {
        let to = fraction.clamp(0.0, 1.0);
        let from = self.ring_shown.get();
        for w in [
            self.ring.upcast_ref::<gtk::Widget>(),
            self.ring_pct.upcast_ref(),
        ] {
            if to >= NEARLY_FULL {
                w.add_css_class("danger");
            } else {
                w.remove_css_class("danger");
            }
        }
        let shown = self.ring_shown.clone();
        let ring = self.ring.downgrade();
        let pct = self.ring_pct.downgrade();
        self.ring_slot.run(&self.ring, 650, move |t| {
            let v = from + (to - from) * t;
            shown.set(v);
            if let Some(r) = ring.upgrade() {
                r.queue_draw();
            }
            if let Some(p) = pct.upgrade() {
                p.set_text(&format!("{:.0}%", v * 100.0));
            }
        });
    }

    fn clear_drive(&self, why: &str) {
        self.set_ring(0.0);
        self.ring_pct.set_text("–");
        self.drive_name.set_text("No drive info");
        self.drive_detail.set_text(why);
        for l in [&self.drive_used, &self.drive_free, &self.drive_total] {
            l.set_text("–");
        }
    }

    fn show_scan(&self, scan: &Scan) {
        self.folder_total.set_text(&size(scan.bytes));
        self.folder_counts.set_text(&format!(
            "{} {} · {} {}",
            core::group(scan.files),
            if scan.files == 1 { "file" } else { "files" },
            core::group(scan.dirs),
            if scan.dirs == 1 { "folder" } else { "folders" },
        ));
        self.spinner.set_spinning(!scan.done);
        self.spinner.set_visible(!scan.done);

        // Kinds by bytes: the bar and its legend.
        let mut kinds: Vec<(Kind, u64)> = Kind::ALL
            .iter()
            .zip(scan.by_kind)
            .filter(|(_, b)| *b > 0)
            .map(|(k, b)| (*k, b))
            .collect();
        kinds.sort_by_key(|k| std::cmp::Reverse(k.1));
        while let Some(c) = self.kind_bar.first_child() {
            self.kind_bar.remove(&c);
        }
        while let Some(c) = self.kind_list.first_child() {
            self.kind_list.remove(&c);
        }
        // Visible before filling: children added to a hidden box keep
        // its old (empty) size.
        self.kind_bar.set_visible(!kinds.is_empty());
        let counts: Vec<(Kind, usize)> = kinds
            .iter()
            .map(|(k, b)| (*k, usize::try_from(*b).unwrap_or(usize::MAX)))
            .collect();
        for ((kind, bytes), width) in kinds
            .iter()
            .zip(composition::widths(&counts, KIND_BAR_WIDTH))
        {
            let seg = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            seg.add_css_class("zyft-stats-seg");
            seg.add_css_class(kind.css_class());
            seg.set_width_request(width);
            seg.set_tooltip_text(Some(&format!("{}: {}", kind_title(*kind), size(*bytes))));
            self.kind_bar.append(&seg);
        }
        for (kind, bytes) in &kinds {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.append(&dot(kind.css_class()));
            let name = label("");
            name.set_text(&kind_title(*kind));
            name.set_hexpand(true);
            row.append(&name);
            let pct = label("zyft-stats-sub");
            let share = if scan.bytes > 0 {
                *bytes as f64 / scan.bytes as f64 * 100.0
            } else {
                0.0
            };
            pct.set_text(&if share < 1.0 {
                "<1%".to_owned()
            } else {
                format!("{share:.0}%")
            });
            row.append(&pct);
            let value = label("zyft-stats-value");
            value.set_text(&size(*bytes));
            value.set_width_chars(9);
            value.set_xalign(1.0);
            row.append(&value);
            self.kind_list.append(&row);
        }

        // Biggest items.
        self.top_list.remove_all();
        let biggest = scan.top.first().map_or(0, |c| c.bytes).max(1);
        for child in &scan.top {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let kind = if child.is_dir {
                Kind::Folder
            } else {
                let (ct, _) = gio::content_type_guess(Some(&*child.name.to_string_lossy()), None);
                Kind::of(&ct, false)
            };
            let icon = if crate::theme::icons() == crate::theme::Icons::Prism {
                let icon = gtk::Image::builder().pixel_size(20).build();
                crate::art::show_kind(&icon, &child.name.to_string_lossy(), kind);
                icon
            } else {
                let name = kind.icon_name().unwrap_or("folder-symbolic");
                let icon = gtk::Image::from_icon_name(name);
                icon.add_css_class(kind.css_class());
                icon
            };
            row.append(&icon);
            let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
            col.set_hexpand(true);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = label("");
            name.set_text(&child.name.to_string_lossy());
            name.set_ellipsize(pango::EllipsizeMode::Middle);
            name.set_hexpand(true);
            line.append(&name);
            let value = label("zyft-stats-value");
            value.set_text(&size(child.bytes));
            line.append(&value);
            col.append(&line);
            let b = bar(child.bytes as f64 / biggest as f64);
            b.remove_css_class("danger");
            b.add_css_class("thin");
            col.append(&b);
            row.append(&col);
            row.set_tooltip_text(Some(if child.is_dir {
                "Open this folder"
            } else {
                "Show in the list"
            }));
            self.top_list.append(&row);
        }
        self.top_items.replace(scan.top.clone());
        self.top_heading.set_visible(!scan.top.is_empty());
        self.top_list.set_visible(!scan.top.is_empty());

        let mut note = Vec::new();
        if scan.done {
            note.push(format!("Counted in {:.1} s", scan.elapsed.as_secs_f64()));
        } else {
            note.push("Counting…".to_owned());
        }
        if scan.unreadable > 0 {
            note.push(format!(
                "{} {} could not be read",
                core::group(scan.unreadable),
                if scan.unreadable == 1 {
                    "folder"
                } else {
                    "folders"
                }
            ));
        }
        self.folder_note.set_text(&note.join(" · "));
    }
}

impl Drop for StatsPanel {
    fn drop(&mut self) {
        self.cancel_scan();
        self.cancel_props();
    }
}

/// The ring: a faint full circle, and an arc for the used part, from the
/// top, clockwise, in the widget's CSS color.
fn draw_ring(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32, value: f64) {
    use std::f64::consts::PI;
    let color = area.color();
    let (r, g, b) = (
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
    );
    let side = f64::from(w.min(h));
    let line = 11.0;
    let radius = side / 2.0 - line / 2.0 - 1.0;
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    cr.set_line_width(line);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_source_rgba(r, g, b, 0.14);
    cr.arc(cx, cy, radius, 0.0, 2.0 * PI);
    let _ = cr.stroke();
    if value > 0.001 {
        let start = -PI / 2.0;
        // A soft glow under the arc, then the arc.
        cr.set_line_width(line + 6.0);
        cr.set_source_rgba(r, g, b, 0.12);
        cr.arc(cx, cy, radius, start, start + 2.0 * PI * value);
        let _ = cr.stroke();
        cr.set_line_width(line);
        cr.set_source_rgba(r, g, b, 1.0);
        cr.arc(cx, cy, radius, start, start + 2.0 * PI * value);
        let _ = cr.stroke();
    }
}

impl ZyftWindow {
    pub(super) fn install_stats(self: &Rc<Self>) {
        let open = OPEN.with(Cell::get);
        let action = gio::SimpleAction::new_stateful("stats", None, &open.to_variant());
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            let to = if this.stats.mode.get() == Side::Stats {
                Side::Closed
            } else {
                Side::Stats
            };
            this.set_side(to);
        });
        self.add_action(&action);
        self.stats.action.replace(Some(action));

        let weak = Rc::downgrade(self);
        self.stats.props_close.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_side(Side::Closed);
            }
        });

        // The Properties page follows the selection.
        let weak = Rc::downgrade(self);
        self.model
            .selection
            .connect_selection_changed(move |_, _, _| {
                let Some(this) = weak.upgrade() else { return };
                this.schedule_properties_follow();
            });

        let weak = Rc::downgrade(self);
        self.stats.refresh.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_stats();
            }
        });

        let weak = Rc::downgrade(self);
        self.stats.top_list.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            let Ok(i) = usize::try_from(row.index()) else {
                return;
            };
            let Some(child) = this.stats.top_items.borrow().get(i).cloned() else {
                return;
            };
            let folder = this.location.borrow().clone();
            if child.is_dir {
                this.navigate_to(folder.child(&child.name));
            } else {
                this.reveal_child_named(&child.name);
            }
        });

        let weak = Rc::downgrade(self);
        self.stats.drives_list.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            let Ok(i) = usize::try_from(row.index()) else {
                return;
            };
            let point = this.stats.drive_points.borrow().get(i).cloned();
            if let Some(point) = point {
                this.navigate_to(gio::File::for_path(point));
            }
        });

        // Files copied in or deleted change the drive's numbers: update
        // them (not the folder count) at most once a second.
        let weak = Rc::downgrade(self);
        self.model
            .sort_model
            .connect_items_changed(move |_, _, _, _| {
                let Some(this) = weak.upgrade() else { return };
                if !this.stats.is_open() || this.stats.drive_pending.replace(true) {
                    return;
                }
                let weak = Rc::downgrade(&this);
                glib::timeout_add_local_once(Duration::from_secs(1), move || {
                    if let Some(this) = weak.upgrade() {
                        this.stats.drive_pending.set(false);
                        if this.stats.is_open() {
                            this.refresh_drive();
                        }
                    }
                });
            });
    }

    /// Switches the side panel to `to` (sliding it in or out).
    pub(super) fn set_side(self: &Rc<Self>, to: Side) {
        let s = &self.stats;
        let from = s.mode.replace(to);
        if from == to {
            return;
        }
        if from == Side::Stats {
            s.cancel_scan();
        }
        if from == Side::Properties {
            s.cancel_props();
            s.props_files.borrow_mut().clear();
        }
        if let Some(action) = s.action.borrow().as_ref() {
            action.set_state(&(to == Side::Stats).to_variant());
        }
        if to != Side::Properties {
            OPEN.with(|o| o.set(to == Side::Stats));
        }
        match to {
            Side::Stats => s.stack.set_visible_child_name(PAGE_STATS),
            Side::Properties => s.stack.set_visible_child_name(PAGE_PROPS),
            Side::Closed => {}
        }
        s.revealer.set_reveal_child(to != Side::Closed);
        match to {
            Side::Stats => self.refresh_stats(),
            Side::Closed => self.focus_list(),
            Side::Properties => {}
        }
    }

    /// Ctrl+I: shows `files` in the Properties panel, or closes it when it
    /// already shows them.
    pub(super) fn toggle_properties(self: &Rc<Self>, files: Vec<gio::File>) {
        let s = &self.stats;
        if s.mode.get() == Side::Properties && same_files(&s.props_files.borrow(), &files) {
            self.set_side(Side::Closed);
            return;
        }
        self.set_side(Side::Properties);
        self.fill_properties(files);
    }

    fn fill_properties(self: &Rc<Self>, files: Vec<gio::File>) {
        let s = &self.stats;
        s.cancel_props();
        while let Some(c) = s.props_host.first_child() {
            s.props_host.remove(&c);
        }
        if files.is_empty() {
            let empty = label("zyft-stats-sub");
            empty.set_text("Select an item to see its properties.");
            empty.set_wrap(true);
            s.props_host.append(&empty);
        } else {
            let cancel = Arc::new(AtomicBool::new(false));
            s.props_cancel.replace(Some(cancel.clone()));
            let body = crate::properties::build(files.clone(), cancel);
            s.props_host.append(&body);
            crate::anim::Slot::default().fade_in(&body, 0.0, 140);
        }
        s.props_files.replace(files);
    }

    /// While the Properties panel is open: show what is selected now (or
    /// the folder), once the selection settles.
    pub(super) fn schedule_properties_follow(self: &Rc<Self>) {
        let s = &self.stats;
        if s.mode.get() != Side::Properties || s.props_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(120), move || {
            let Some(this) = weak.upgrade() else { return };
            this.stats.props_pending.set(false);
            if this.stats.mode.get() != Side::Properties {
                return;
            }
            let files = this.properties_targets();
            if !same_files(&this.stats.props_files.borrow(), &files) {
                this.fill_properties(files);
            }
        });
    }

    /// Scrolls to and selects the item `name` of the folder.
    fn reveal_child_named(self: &Rc<Self>, name: &std::ffi::OsStr) {
        let view = &self.model.sorted;
        let pos = (0..view.n_items()).find(|&i| {
            view.row(i).is_none_or(|r| r.depth() == 0)
                && view
                    .item(i)
                    .and_downcast::<gio::FileInfo>()
                    .is_some_and(|info| info.name().as_os_str() == name)
        });
        if let Some(pos) = pos {
            self.list.scroll_to(
                pos,
                gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
            );
        }
    }

    /// Counts everything again for the current folder (when open).
    pub(super) fn refresh_stats(self: &Rc<Self>) {
        self.schedule_properties_follow();
        let s = &self.stats;
        if !s.is_open() {
            return;
        }
        s.generation.set(s.generation.get().wrapping_add(1));
        s.cancel_scan();
        self.refresh_drive();
        self.refresh_folder();
        self.refresh_drives();
    }

    /// The drive the current folder is on (or, for places that are not
    /// on one, like Recent, the home folder's).
    fn refresh_drive(self: &Rc<Self>) {
        let location = self.location.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let home = gio::File::for_path(glib::home_dir());
            let mut found = None;
            for target in [location.clone(), home] {
                if let Ok(info) = target
                    .query_filesystem_info_future(FS_ATTRS, glib::Priority::DEFAULT)
                    .await
                {
                    if info.attribute_uint64("filesystem::size") > 0 {
                        found = Some((target, info));
                        break;
                    }
                }
            }
            let Some(this) = weak.upgrade() else { return };
            if !this.location.borrow().equal(&location) {
                return;
            }
            let s = &this.stats;
            let Some((target, info)) = found else {
                s.clear_drive("Not available here");
                return;
            };
            let total = info.attribute_uint64("filesystem::size");
            let free = info.attribute_uint64("filesystem::free").min(total);
            let used = if info.has_attribute("filesystem::used") {
                info.attribute_uint64("filesystem::used").min(total)
            } else {
                total - free
            };
            let fs_type = info
                .attribute_string("filesystem::type")
                .map(|t| t.to_string())
                .unwrap_or_default();
            let (name, point) = match target.path() {
                Some(path) if target.is_native() => {
                    let all = core::mounts();
                    match core::mount_of(&path, &all) {
                        Some(m) => (
                            core::drive_name(m, &core::labels()),
                            m.mount_point.display().to_string(),
                        ),
                        None => ("Drive".to_owned(), String::new()),
                    }
                }
                _ => {
                    let scheme = target
                        .uri_scheme()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let host = glib::Uri::parse(&target.uri(), glib::UriFlags::NONE)
                        .ok()
                        .and_then(|u| u.host())
                        .map(|h| h.to_string());
                    (host.unwrap_or_else(|| scheme.clone()), scheme)
                }
            };
            s.drive_name.set_text(&name);
            let detail: Vec<&str> = [fs_type.as_str(), point.as_str()]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect();
            s.drive_detail.set_text(&detail.join(" · "));
            s.drive_used.set_text(&size(used));
            s.drive_free.set_text(&size(free));
            s.drive_total.set_text(&size(total));
            // `used + free` can be less than the size (reserved blocks):
            // show what is used of what can be used.
            let fraction = used as f64 / (used + free).max(1) as f64;
            s.set_ring(fraction);
        });
    }

    /// Starts counting the current folder (local folders only).
    fn refresh_folder(self: &Rc<Self>) {
        let s = &self.stats;
        let location = self.location.borrow().clone();
        let path = location
            .path()
            .filter(|_| location.is_native() && location.uri() != crate::sidebar::STARRED_URI);
        let Some(path) = path else {
            s.folder_heading.set_visible(false);
            s.folder_card.set_visible(false);
            return;
        };
        s.folder_heading.set_visible(true);
        s.folder_card.set_visible(true);
        s.folder_name.set_text(&super::title_for(&location));
        s.show_scan(&Scan::default());
        s.spinner.set_visible(true);
        s.spinner.set_spinning(true);

        let cancel = Arc::new(AtomicBool::new(false));
        s.cancel.replace(Some(cancel.clone()));
        let (tx, rx) = mpsc::channel::<Scan>();
        std::thread::spawn(move || {
            core::scan(&path, &cancel, |scan| {
                let _ = tx.send(scan.clone());
            });
        });
        let generation = s.generation.get();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(150), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.stats.generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            let mut latest = None;
            let mut finished = false;
            loop {
                match rx.try_recv() {
                    Ok(scan) => latest = Some(scan),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
            if let Some(scan) = latest {
                this.stats.show_scan(&scan);
                if scan.done {
                    this.stats.cancel.take();
                    return glib::ControlFlow::Break;
                }
            }
            if finished {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// Every drive, with how full it is; the current one marked.
    fn refresh_drives(self: &Rc<Self>) {
        let all = core::mounts();
        let drives = core::drives(&all);
        let labels = core::labels();
        let location = self.location.borrow().clone();
        let current = location
            .path()
            .and_then(|p| core::mount_of(&p, &all).map(|m| m.source.clone()));
        let generation = self.stats.generation.get();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut rows: Vec<(Mount, u64, u64)> = Vec::new();
            for m in drives {
                let file = gio::File::for_path(&m.mount_point);
                let Ok(info) = file
                    .query_filesystem_info_future(FS_ATTRS, glib::Priority::DEFAULT)
                    .await
                else {
                    continue;
                };
                let total = info.attribute_uint64("filesystem::size");
                if total == 0 {
                    continue;
                }
                let free = info.attribute_uint64("filesystem::free").min(total);
                rows.push((m, total, free));
            }
            let Some(this) = weak.upgrade() else { return };
            let s = &this.stats;
            if s.generation.get() != generation {
                return;
            }
            s.drives_list.remove_all();
            let mut points = Vec::new();
            for (m, total, free) in rows {
                s.drives_list.append(&drive_row(
                    &m,
                    total,
                    free,
                    &labels,
                    current.as_ref() == Some(&m.source),
                ));
                points.push(m.mount_point);
            }
            s.drive_points.replace(points);
        });
    }
}

fn same_files(a: &[gio::File], b: &[gio::File]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.equal(y))
}

fn drive_row(
    m: &Mount,
    total: u64,
    free: u64,
    labels: &HashMap<PathBuf, String>,
    current: bool,
) -> gtk::ListBoxRow {
    let icon_name = if m.mount_point == std::path::Path::new("/") {
        "drive-harddisk-system-symbolic"
    } else if m.mount_point.starts_with("/run/media") || m.mount_point.starts_with("/media") {
        "drive-harddisk-usb-symbolic"
    } else {
        "drive-harddisk-symbolic"
    };
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(20);
    icon.add_css_class("zyft-stats-drive-icon");
    row.append(&icon);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    col.set_hexpand(true);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = label("zyft-stats-name");
    name.set_text(&core::drive_name(m, labels));
    name.set_ellipsize(pango::EllipsizeMode::End);
    line.append(&name);
    let point = label("zyft-stats-sub");
    point.set_text(&m.mount_point.display().to_string());
    point.set_ellipsize(pango::EllipsizeMode::Middle);
    point.set_hexpand(true);
    line.append(&point);
    col.append(&line);
    let fraction = (total - free) as f64 / total as f64;
    col.append(&bar(fraction));
    let numbers = label("zyft-stats-sub");
    numbers.set_text(&format!("{} free of {}", size(free), size(total)));
    col.append(&numbers);
    row.append(&col);
    let list_row = gtk::ListBoxRow::builder().child(&row).build();
    list_row.set_tooltip_text(Some(&format!("Open {}", m.mount_point.display())));
    if current {
        list_row.add_css_class("zyft-stats-current");
    }
    list_row
}

/// The header button's icon: a pie chart with one slice pulled out.
/// Shipped in the binary (no icon theme has one) and written once to the
/// cache, where GTK finds it and recolors it like any symbolic icon.
const PIE_ICON: &str = "zyft-pie-chart-symbolic";
const PIE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">
<path fill="#2e3436" d="M7 9V3A6 6 0 1 0 13 9Z"/>
<path fill="#2e3436" d="M9 7V1A6 6 0 0 1 15 7Z"/>
</svg>
"##;

fn ensure_icon() {
    thread_local! {
        static LOADED: Cell<bool> = const { Cell::new(false) };
    }
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let dir = glib::user_cache_dir().join("zyft").join("icons");
    let file = dir.join(format!("{PIE_ICON}.svg"));
    if std::fs::read_to_string(&file).ok().as_deref() != Some(PIE_SVG) {
        let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, PIE_SVG));
        if let Err(err) = written {
            tracing::warn!("cannot write {}: {err}", file.display());
        }
    }
    gtk::IconTheme::for_display(&display).add_search_path(&dir);
}

/// Layout and fallback colors; the Omarchy look colors it in `theme.rs`.
fn ensure_css() {
    thread_local! {
        static LOADED: Cell<bool> = const { Cell::new(false) };
    }
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".zyft-stats { padding: 12px 14px 18px 14px; }
.zyft-stats-title { font-weight: 800; font-size: 1.15em; }
.zyft-stats-heading { font-size: 0.74em; font-weight: 700; letter-spacing: 0.1em;
  opacity: 0.55; margin: 16px 4px 6px 4px; }
.zyft-stats-subheading { font-size: 0.8em; font-weight: 700; opacity: 0.6; }
.zyft-stats-card { border-radius: 14px; padding: 14px; background: alpha(@theme_fg_color, 0.05); }
.zyft-stats-name { font-weight: 700; }
.zyft-props-header { padding: 18px 14px 16px 14px; }
.zyft-props-name { font-weight: 800; font-size: 1.15em; }
.zyft-props-key { font-size: 0.86em; opacity: 0.6; }
.zyft-stats-sub { font-size: 0.86em; opacity: 0.6; }
.zyft-stats-note { font-size: 0.8em; opacity: 0.45; }
.zyft-stats-value { font-feature-settings: \"tnum\"; font-weight: 600; }
.zyft-stats-big { font-size: 1.9em; font-weight: 800; font-feature-settings: \"tnum\"; }
.zyft-stats-pct { font-size: 1.55em; font-weight: 800; font-feature-settings: \"tnum\"; }
.zyft-stats-ring { color: #3584e4; }
.zyft-stats-ring.danger, .zyft-stats-pct.danger { color: #e01b24; }
.zyft-stats-dot { min-width: 8px; min-height: 8px; border-radius: 999px; background-color: currentColor; }
.zyft-stats-dot.used { color: #3584e4; }
.zyft-stats-dot.free { color: alpha(@theme_fg_color, 0.25); }
.zyft-stats-dot.total { color: alpha(@theme_fg_color, 0.6); }
.zyft-stats-kindbar { border-radius: 6px; }
.zyft-stats-seg { background-color: currentColor; min-height: 10px; border-radius: 3px; }
progressbar.zyft-stats-bar > trough { min-height: 6px; border-radius: 999px; }
progressbar.zyft-stats-bar > trough > progress { min-height: 6px; border-radius: 999px; }
progressbar.zyft-stats-bar.thin > trough,
progressbar.zyft-stats-bar.thin > trough > progress { min-height: 3px; }
progressbar.zyft-stats-bar.danger > trough > progress { background-color: #e01b24; }
list.zyft-stats-list { background: transparent; }
list.zyft-stats-list > row { border-radius: 10px; padding: 7px 8px; }
.zyft-stats-current { box-shadow: inset 0 0 0 1px alpha(#3584e4, 0.6); }
.zyft-stats .zy-k-folder { color: #3584e4; }
.zyft-stats .zy-k-image { color: #c061cb; }
.zyft-stats .zy-k-video { color: #e01b24; }
.zyft-stats .zy-k-audio { color: #2ec27e; }
.zyft-stats .zy-k-archive { color: #ff7800; }
.zyft-stats .zy-k-code { color: #33c7de; }
.zyft-stats .zy-k-doc { color: #f6d32d; }
.zyft-stats .zy-k-exec { color: #57e389; }
.zyft-stats .zy-k-file { color: #9a9996; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION - 1,
    );
}
