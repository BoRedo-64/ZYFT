//! The Recent view (`recent:///`), see `crate::recent`: collected in a
//! worker thread, sorted newest first, and kept up to date while shown by
//! watching the recently-used list and the folders it looks in.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::ZyftWindow;
use crate::search;
use crate::view::model;

/// Changes are gathered this long before Recent is collected again.
const RELOAD_DELAY: Duration = Duration::from_millis(700);

#[derive(Default)]
pub(super) struct RecentState {
    /// Recent is the location shown.
    shown: Cell<bool>,
    /// Watch the recently-used list and the folders while Recent is shown.
    monitors: RefCell<Vec<gio::FileMonitor>>,
    /// Bumped by each collection and on leaving: a result that comes back
    /// after a newer one started is dropped.
    generation: Cell<u64>,
    reload_scheduled: Cell<bool>,
    /// The sort in use before Recent switched to newest first, put back on
    /// leaving.
    sort_before: RefCell<Option<(String, gtk::SortType)>>,
}

/// True for `recent:///` itself.
pub(super) fn is_recent_root(location: &gio::File) -> bool {
    location.has_uri_scheme("recent") && location.parent().is_none()
}

impl ZyftWindow {
    /// Shows Recent from scratch (also on F5).
    pub(super) fn load_recent(self: &Rc<Self>) {
        if let Some(old) = self.monitor.take() {
            old.cancel();
        }
        self.batch.take();
        self.model.clear();
        self.recent.shown.set(true);
        self.empty.pending.set(true);
        self.list.set_location_column(true);
        if self.recent.sort_before.borrow().is_none() {
            self.recent.sort_before.replace(Some(self.sort_state()));
            self.sort_by("modified", gtk::SortType::Descending);
        }
        if self.refocus_list.get() {
            self.list.grab_focus();
        }
        self.watch_recent();
        self.collect_recent(false);
    }

    /// Going anywhere else: if Recent was shown, stops watching, hides the
    /// Location column and puts the sort back.
    pub(super) fn leave_recent(&self) {
        if !self.recent.shown.replace(false) {
            return;
        }
        self.list.set_location_column(false);
        for monitor in self.recent.monitors.take() {
            monitor.cancel();
        }
        self.recent.generation.set(self.recent.generation.get() + 1);
        if let Some((key, order)) = self.recent.sort_before.take() {
            self.sort_by(&key, order);
        }
    }

    /// Collects Recent in a worker thread, then shows it (`update`: brings
    /// the items shown up to date instead, keeping selection and scroll).
    fn collect_recent(self: &Rc<Self>, update: bool) {
        let generation = self.recent.generation.get() + 1;
        self.recent.generation.set(generation);
        let home = self.home.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let started = std::time::Instant::now();
            let collected = gio::spawn_blocking(move || {
                let folders = crate::recent::folders(&home);
                let used = crate::recent::used_list();
                crate::recent::collect(&folders, &used, &home, crate::recent::now())
            })
            .await;
            let Some(this) = weak.upgrade() else { return };
            if this.recent.generation.get() != generation
                || !is_recent_root(&this.location.borrow())
            {
                return;
            }
            let items = collected.unwrap_or_default();
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                n = items.len(),
                update,
                "recent collected"
            );
            let infos: Vec<gio::FileInfo> = items
                .into_iter()
                .map(|item| {
                    let info = search::to_info(item.hit);
                    info.set_attribute_uint64(model::RECENCY_ATTR, item.when);
                    info
                })
                .collect();
            if update {
                let updated = this.model.sync_view_items(infos);
                for info in &updated {
                    this.list.refresh_row(info);
                }
                if !updated.is_empty() {
                    this.list.resort_if_needed();
                }
            } else {
                this.model.set_view_items(&infos);
            }
            this.empty.pending.set(false);
            this.schedule_empty_update();
            this.update_item_actions();
        });
    }

    /// Collects Recent again shortly (changes come in bursts).
    pub(super) fn schedule_recent_reload(self: &Rc<Self>) {
        if !is_recent_root(&self.location.borrow()) || self.recent.reload_scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(RELOAD_DELAY, move || {
            let Some(this) = weak.upgrade() else { return };
            this.recent.reload_scheduled.set(false);
            if is_recent_root(&this.location.borrow()) {
                this.collect_recent(true);
            }
        });
    }

    /// Watches the recently-used list and the top of each folder Recent
    /// looks in (a new download, screenshot or saved file shows up).
    fn watch_recent(self: &Rc<Self>) {
        for monitor in self.recent.monitors.take() {
            monitor.cancel();
        }
        let mut monitors = Vec::new();
        let used = gio::File::for_path(crate::recent::used_list());
        match used.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            Ok(monitor) => {
                let weak = Rc::downgrade(self);
                monitor.connect_changed(move |_, _, _, event| {
                    if let Some(this) = weak.upgrade() {
                        if event != gio::FileMonitorEvent::Changed {
                            this.schedule_recent_reload();
                        }
                    }
                });
                monitors.push(monitor);
            }
            Err(err) => tracing::debug!("cannot watch recent files: {}", err.message()),
        }
        for (dir, _) in crate::recent::folders(&self.home) {
            let Ok(monitor) = gio::File::for_path(&dir)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            else {
                continue; // missing folder
            };
            let weak = Rc::downgrade(self);
            monitor.connect_changed(move |_, file, other, event| {
                let Some(this) = weak.upgrade() else { return };
                // Writes in progress end with a changes-done hint.
                if matches!(
                    event,
                    gio::FileMonitorEvent::Changed | gio::FileMonitorEvent::AttributeChanged
                ) {
                    return;
                }
                // Dot files change all the time (shell history...).
                let shown = |f: &gio::File| {
                    f.basename()
                        .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
                };
                if shown(file) || other.is_some_and(shown) {
                    this.schedule_recent_reload();
                }
            });
            monitors.push(monitor);
        }
        self.recent.monitors.replace(monitors);
    }

    /// Searching in Recent looks through its items (by name; filters
    /// apply).
    pub(super) fn search_recent(self: &Rc<Self>, terms: &[String], filters: search::Filters) {
        let now = crate::recent::now();
        let hits: Vec<gio::FileInfo> = self
            .model
            .view_items()
            .into_iter()
            .filter(|info| {
                let content_type =
                    info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE);
                (terms.is_empty() || model::matches_terms(&info.display_name(), terms))
                    && filters
                        .kind
                        .matches(content_type.as_deref(), model::is_dir(info))
                    && filters.when.matches(
                        info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
                        now,
                    )
            })
            .collect();
        let text = match hits.len() {
            0 => "No results".to_owned(),
            1 => "1 result".to_owned(),
            n => format!("{n} results"),
        };
        self.model.add_results(&hits);
        self.schedule_empty_update();
        self.show_info(&text);
    }
}
