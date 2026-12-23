//! The file view: a `ColumnView` list (Name with icon, Size, Modified) or
//! a `GridView` of big icons, sharing one selection model. Only the visible
//! one has the model, so the other costs nothing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::model;
use crate::clipboard::Clip;
use crate::peek::{Peek, Peeks};
use crate::theme::Icons;
use crate::thumbs::Thumbs;

/// List icons smaller than this show the type icon, not a thumbnail.
const LIST_THUMB_MIN: i32 = 32;

/// How the folder is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    List,
    Grid,
}

impl ViewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Grid => "grid",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "list" => Some(ViewMode::List),
            "grid" => Some(ViewMode::Grid),
            _ => None,
        }
    }
}

/// Zoom levels: icon size (and font scale / cell width) per step.
const LIST_ICON: [i32; 5] = [20, 26, 34, 48, 64];
const LIST_FONT: [f32; 5] = [1.0, 1.1, 1.2, 1.35, 1.5];
const GRID_ICON: [i32; 5] = [56, 76, 100, 136, 192];
const GRID_WIDTH: [i32; 5] = [100, 118, 142, 176, 232];
pub const MAX_ZOOM: u8 = 4;
pub const DEFAULT_LIST_ZOOM: u8 = 0;
pub const DEFAULT_GRID_ZOOM: u8 = 1;
/// Until the grid knows its width.
const START_COLUMNS: u32 = 12;
const GRID_CELL: &str = "zyft-grid-cell";

#[derive(Clone)]
pub struct FileList {
    pub column_view: gtk::ColumnView,
    pub grid_view: gtk::GridView,
    /// Holds both views; the one to add controllers and popovers to.
    pub widget: gtk::Stack,
    list_scroll: gtk::ScrolledWindow,
    grid_scroll: gtk::ScrolledWindow,
    mode: Rc<Cell<ViewMode>>,
    selection: Rc<RefCell<Option<gtk::SelectionModel>>>,
    list_zoom: Rc<Cell<u8>>,
    grid_zoom: Rc<Cell<u8>>,
    /// Set when the user scrolls or uses the keyboard in the list since the
    /// current folder started loading.
    user_moved: Rc<Cell<bool>>,
    hub: RowRefreshHub,
    drag_files: DragFiles,
    /// Name cell (list) or icon cell (grid) widget -> its list item, to
    /// find the row under the keyboard cursor (GTK has no public getter).
    name_cells: NameCells,
    /// The tree model behind the selection, for the Name cells' expanders.
    tree: Tree,
}

type NameCells = Rc<RefCell<HashMap<gtk::Widget, glib::WeakRef<gtk::ListItem>>>>;
type Tree = Rc<RefCell<Option<gtk::TreeListModel>>>;
/// Files to drag when a drag starts on the item at a position.
type DragFiles = Rc<RefCell<Option<Box<dyn Fn(u32) -> Vec<gio::File>>>>>;

impl FileList {
    /// Builds the view without a model; call `set_model` once the
    /// `FileModel` (which needs `column_view.sorter()`) exists.
    pub fn new(mode: ViewMode, list_zoom: u8, grid_zoom: u8) -> Self {
        let list_zoom = Rc::new(Cell::new(list_zoom.min(MAX_ZOOM)));
        let grid_zoom = Rc::new(Cell::new(grid_zoom.min(MAX_ZOOM)));
        let column_view = gtk::ColumnView::builder()
            .show_column_separators(false)
            .show_row_separators(false)
            .reorderable(false)
            .build();
        column_view.add_css_class("data-table");
        column_view.add_css_class("zyft-files");
        let hub = RowRefreshHub::new();
        let name_cells: NameCells = Rc::default();
        let tree: Tree = Rc::default();
        // Weak: the hub's cells hold the thumbnails (through their bind), so a strong hub here would keep both alive forever.
        let announce = {
            let shown = Rc::downgrade(&hub.shown);
            move |info: &gio::FileInfo| {
                if let Some(shown) = shown.upgrade() {
                    RowRefreshHub { shown }.announce(info);
                }
            }
        };
        let looks = Looks {
            thumbs: Thumbs::new(announce.clone()),
            peeks: Peeks::new(announce),
        };
        let drag_files: DragFiles = Rc::default();

        let name_col = gtk::ColumnViewColumn::builder()
            .title("Name")
            .factory(&name_factory(&hub, &name_cells, &list_zoom, &looks, &tree))
            .sorter(&model::name_sorter())
            .expand(true)
            .resizable(true)
            .build();
        let size_col = gtk::ColumnViewColumn::builder()
            .title("Size")
            .factory(&label_factory(&hub, 1.0, |info, _| size_text(info)))
            .sorter(&model::size_sorter())
            .fixed_width(90)
            .resizable(true)
            .build();
        let modified_col = gtk::ColumnViewColumn::builder()
            .title("Modified")
            .factory(&label_factory(&hub, 0.0, |info, now| {
                match (info.modification_date_time(), now) {
                    (Some(mtime), Some(now)) => {
                        model::format_modified(&mtime.to_local().unwrap_or(mtime), now)
                    }
                    _ => String::new(),
                }
            }))
            .sorter(&model::modified_sorter())
            .fixed_width(120)
            .resizable(true)
            .build();

        // Only while searching: the folder each result is in.
        let location_col = gtk::ColumnViewColumn::builder()
            .title("Location")
            .factory(&label_factory(&hub, 0.0, |info, _| {
                info.attribute_string(crate::search::LOCATION_ATTR)
                    .map(|l| {
                        if l.is_empty() {
                            ".".to_owned()
                        } else {
                            l.to_string()
                        }
                    })
                    .unwrap_or_default()
            }))
            .fixed_width(200)
            .resizable(true)
            .visible(false)
            .build();

        column_view.append_column(&name_col);
        column_view.append_column(&location_col);
        column_view.append_column(&size_col);
        column_view.append_column(&modified_col);
        // Optional columns (☰ > Visible Columns), hidden by default.
        for (key, title, width) in OPTIONAL_COLUMNS {
            let column = gtk::ColumnViewColumn::builder()
                .title(*title)
                .factory(&label_factory(&hub, 0.0, optional_text(key)))
                .sorter(&model::column_sorter(key))
                .fixed_width(*width)
                .resizable(true)
                .visible(false)
                .build();
            column_view.append_column(&column);
        }
        column_view.sort_by_column(Some(&name_col), gtk::SortType::Ascending);

        // Scrolls sideways when the columns are wider than the window
        // (narrow tiles, big zoom) instead of forcing the window wider.
        let list_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&column_view)
            .build();

        let grid_view = gtk::GridView::builder()
            .factory(&grid_factory(&hub, &name_cells, &grid_zoom, &looks))
            .max_columns(START_COLUMNS)
            .enable_rubberband(true)
            .build();
        // Drag a box to select several items (from empty space only, see
        // the press handler below).
        column_view.set_enable_rubberband(true);
        // Drag an item, from anywhere on its row or tile, to move it.
        add_drag_source(column_view.upcast_ref(), &name_cells, &drag_files);
        add_drag_source(grid_view.upcast_ref(), &name_cells, &drag_files);
        let grid_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(&grid_view)
            .build();
        let grid_zoom_now = grid_zoom.clone();
        let grid_weak = grid_view.downgrade();
        grid_scroll
            .hadjustment()
            .connect_page_size_notify(move |adj| {
                // Not from inside the size change itself.
                let (width, zoom, grid) = (adj.page_size(), grid_zoom_now.get(), grid_weak.clone());
                glib::idle_add_local_once(move || {
                    if let Some(grid) = grid.upgrade() {
                        fit_columns(&grid, width, zoom);
                    }
                });
            });

        let widget = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::None)
            .hexpand(true)
            .vexpand(true)
            .build();
        widget.add_named(&list_scroll, Some(ViewMode::List.as_str()));
        widget.add_named(&grid_scroll, Some(ViewMode::Grid.as_str()));
        widget.set_visible_child_name(mode.as_str());

        // Any wheel/touchpad scroll, scrollbar click or key press in the view
        // counts as the user taking over the scroll position.
        let user_moved = Rc::new(Cell::new(false));
        for scroll in [&list_scroll, &grid_scroll] {
            let scroll_ctl =
                gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
            scroll_ctl.set_propagation_phase(gtk::PropagationPhase::Capture);
            let moved = user_moved.clone();
            scroll_ctl.connect_scroll(move |_, _, _| {
                moved.set(true);
                glib::Propagation::Proceed
            });
            scroll.add_controller(scroll_ctl);

            let bar_click = gtk::GestureClick::new();
            bar_click.set_propagation_phase(gtk::PropagationPhase::Capture);
            let moved = user_moved.clone();
            bar_click.connect_pressed(move |_, _, _, _| moved.set(true));
            scroll.vscrollbar().add_controller(bar_click);
        }

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let moved = user_moved.clone();
        keys.connect_key_pressed(move |_, _, _, _| {
            moved.set(true);
            glib::Propagation::Proceed
        });
        widget.add_controller(keys);

        // Box selection, like Nautilus: items inside the box light up (and
        // go dark again when the box leaves them) while dragging. GTK marks
        // them :active during the drag and selects them on release; the
        // theme does not draw that state, so `ensure_rubberband_css` does.
        // A plain click on empty space clears the selection first, so a new
        // box does not show the old selection meanwhile.
        //
        // The box only starts on empty space: a drag that starts on an item
        // drags the item. GTK would start both at once (the item's drag
        // source does not claim the pointer), so the box is switched on or
        // off at each press, before the view sees the press.
        let press = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_PRIMARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let selection: Rc<RefCell<Option<gtk::SelectionModel>>> = Rc::default();
        // Weak: the gesture belongs to the stack.
        let (stack, sel) = (widget.downgrade(), selection.clone());
        let (list, grid) = (column_view.downgrade(), grid_view.downgrade());
        press.connect_pressed(move |gesture, _, x, y| {
            let Some(stack) = stack.upgrade() else { return };
            ensure_rubberband_css();
            let empty = on_empty_space(&stack, x, y);
            if let Some(list) = list.upgrade() {
                list.set_enable_rubberband(empty);
            }
            if let Some(grid) = grid.upgrade() {
                grid.set_enable_rubberband(empty);
            }
            let state = gesture.current_event_state();
            let modifiers =
                gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::SHIFT_MASK;
            if !state.intersects(modifiers) && empty {
                if let Some(model) = sel.borrow().as_ref() {
                    model.unselect_all();
                }
            }
        });
        widget.add_controller(press);

        let this = Self {
            column_view,
            grid_view,
            widget,
            list_scroll,
            grid_scroll,
            mode: Rc::new(Cell::new(mode)),
            selection,
            list_zoom,
            grid_zoom,
            user_moved,
            hub,
            drag_files,
            name_cells,
            tree,
        };
        this.apply_list_font();
        this
    }

    pub fn mode(&self) -> ViewMode {
        self.mode.get()
    }

    /// Shows the folder as a list or as icons. The selection is kept.
    pub fn set_mode(&self, mode: ViewMode) {
        if self.mode.replace(mode) == mode {
            return;
        }
        let model = self.selection.borrow().clone();
        match mode {
            ViewMode::List => {
                self.grid_view.set_model(None::<&gtk::SelectionModel>);
                self.column_view.set_model(model.as_ref());
            }
            ViewMode::Grid => {
                self.column_view.set_model(None::<&gtk::SelectionModel>);
                self.grid_view.set_model(model.as_ref());
            }
        }
        self.widget.set_visible_child_name(mode.as_str());
    }

    /// The visible view widget.
    pub fn active(&self) -> gtk::Widget {
        match self.mode.get() {
            ViewMode::List => self.column_view.clone().upcast(),
            ViewMode::Grid => self.grid_view.clone().upcast(),
        }
    }

    /// `files(pos)` gives the files to drag when a drag starts on the item
    /// at `pos` (it may change the selection first).
    pub fn set_drag_files(&self, files: impl Fn(u32) -> Vec<gio::File> + 'static) {
        self.drag_files.replace(Some(Box::new(files)));
    }

    /// Adds a controller made by `make` to each view (list and grid), for
    /// keys the views would otherwise handle before their container.
    pub fn add_view_controller<C: IsA<gtk::EventController>>(&self, make: impl Fn() -> C) {
        self.column_view.add_controller(make());
        self.grid_view.add_controller(make());
    }

    pub fn grab_focus(&self) -> bool {
        self.active().grab_focus()
    }

    /// True if `widget` is the view or inside it.
    pub fn contains(&self, widget: &gtk::Widget) -> bool {
        widget == self.widget.upcast_ref::<gtk::Widget>() || widget.is_ancestor(&self.widget)
    }

    pub fn scroll_to(&self, pos: u32, flags: gtk::ListScrollFlags) {
        match self.mode.get() {
            ViewMode::List => self.column_view.scroll_to(pos, None, flags, None),
            ViewMode::Grid => self.grid_view.scroll_to(pos, flags, None),
        }
    }

    /// Double click or Enter on an item, in either view.
    pub fn connect_activate(&self, f: impl Fn(u32) + 'static) {
        let f = Rc::new(f);
        let g = f.clone();
        self.column_view.connect_activate(move |_, pos| g(pos));
        self.grid_view.connect_activate(move |_, pos| f(pos));
    }

    /// Shows the Location column (search results).
    /// Shows or hides an optional column (`OPTIONAL_COLUMNS` key).
    pub fn set_column_visible(&self, key: &str, visible: bool) {
        let Some(title) = OPTIONAL_COLUMNS
            .iter()
            .find(|(k, _, _)| *k == key)
            .map(|(_, t, _)| *t)
        else {
            return;
        };
        let columns = self.column_view.columns();
        if let Some(column) = (0..columns.n_items())
            .filter_map(|i| columns.item(i).and_downcast::<gtk::ColumnViewColumn>())
            .find(|c| c.title().as_deref() == Some(title))
        {
            column.set_visible(visible);
        }
    }

    pub fn set_location_column(&self, visible: bool) {
        if let Some(column) = self
            .column_view
            .columns()
            .item(1)
            .and_downcast::<gtk::ColumnViewColumn>()
        {
            column.set_visible(visible);
        }
    }

    /// Zoom level of the current view, 0..=MAX_ZOOM.
    pub fn zoom(&self) -> u8 {
        match self.mode.get() {
            ViewMode::List => self.list_zoom.get(),
            ViewMode::Grid => self.grid_zoom.get(),
        }
    }

    /// Sets the current view's zoom level. Returns the level now in use.
    pub fn set_zoom(&self, level: u8) -> u8 {
        let level = level.min(MAX_ZOOM);
        match self.mode.get() {
            ViewMode::List => {
                self.list_zoom.set(level);
                self.apply_list_font();
            }
            ViewMode::Grid => {
                self.grid_zoom.set(level);
                let width = self.grid_scroll.hadjustment().page_size();
                fit_columns(&self.grid_view, width, level);
            }
        }
        let items: Vec<gtk::ListItem> = self
            .name_cells
            .borrow()
            .iter()
            .filter_map(|(widget, item)| {
                size_cell(widget, &self.list_zoom, &self.grid_zoom);
                item.upgrade()
            })
            .collect();
        // Redraw: thumbnails appear or change size class.
        for item in items {
            if let Some(info) = file_info(&item) {
                self.hub.announce(&info);
            }
        }
        level
    }

    /// The list's text grows with its zoom level (CSS class per level; the
    /// style sheet is loaded the first time it is needed).
    fn apply_list_font(&self) {
        let level = usize::from(self.list_zoom.get());
        // Size and Modified columns widen with the text.
        let columns = self.column_view.columns();
        for (i, base) in [(2u32, 90.0f32), (3, 120.0)] {
            if let Some(column) = columns.item(i).and_downcast::<gtk::ColumnViewColumn>() {
                column.set_fixed_width((base * LIST_FONT[level]).round() as i32);
            }
        }
        for i in 1..LIST_FONT.len() {
            self.column_view.remove_css_class(&format!("zyft-zoom-{i}"));
        }
        if level > 0 {
            ensure_zoom_css();
            self.column_view
                .add_css_class(&format!("zyft-zoom-{level}"));
        }
    }

    pub fn set_model(&self, model: &impl IsA<gtk::SelectionModel>) {
        let model = model.clone().upcast::<gtk::SelectionModel>();
        self.tree.replace(
            model
                .downcast_ref::<gtk::MultiSelection>()
                .and_then(|m| m.model())
                .and_downcast::<gtk::TreeListModel>(),
        );
        match self.mode.get() {
            ViewMode::List => self.column_view.set_model(Some(&model)),
            ViewMode::Grid => self.grid_view.set_model(Some(&model)),
        }
        self.selection.replace(Some(model));
    }

    /// The tab is closing: unparents the popovers and lets go of the
    /// models, so the views and the models (whose signal handlers hold the
    /// views) can be freed.
    pub fn detach(&self) {
        // Popovers (context menus, rename) must be unparented before the
        // view is disposed: GtkStack's dispose only removes its pages and
        // would loop forever on them. `destroy` comes too late for that.
        let mut child = self.widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if widget.is::<gtk::Popover>() {
                widget.unparent();
            }
        }
        self.column_view.set_model(None::<&gtk::SelectionModel>);
        self.grid_view.set_model(None::<&gtk::SelectionModel>);
        self.selection.take();
        self.tree.take();
        self.drag_files.take();
    }

    /// Call when a new folder starts loading.
    pub fn begin_load(&self) {
        self.user_moved.set(false);
        self.list_scroll.vadjustment().set_value(0.0);
        self.grid_scroll.vadjustment().set_value(0.0);
    }

    /// Redraws the visible row (all columns) showing `info`, after its
    /// attributes were updated in place.
    pub fn refresh_row(&self, info: &gio::FileInfo) {
        self.hub.announce(info);
    }

    /// Redraws every visible row (e.g. the files on the clipboard changed).
    pub fn refresh_all(&self) {
        self.hub.announce_all();
    }

    /// If the list is sorted by a column other than Name (whose order an
    /// in-place size or date change can break), re-sorts it.
    pub fn resort_if_needed(&self) {
        let Some(sorter) = self
            .column_view
            .sorter()
            .and_downcast::<gtk::ColumnViewSorter>()
        else {
            return;
        };
        if let Some(column) = sorter.primary_sort_column() {
            if column.title().as_deref() != Some("Name") {
                if let Some(column_sorter) = column.sorter() {
                    column_sorter.changed(gtk::SorterChange::Different);
                }
            }
        }
    }

    /// Position of the row that has keyboard focus, if `focus` (the
    /// window's focus widget) is a row or cell of this list bound to an
    /// item. `None` also when the focused row is a leftover whose item was
    /// removed: GTK keeps focus on it, but Enter and arrows do nothing.
    pub fn cursor_position(&self, focus: Option<gtk::Widget>) -> Option<u32> {
        self.position_for_widget(&focus?)
    }

    /// Position of the row (list) or tile (grid) containing `widget` (any
    /// widget inside it, e.g. from `pick`, or the row itself), if it is
    /// bound to an item. `None` for the view itself (empty space).
    pub fn position_for_widget(&self, widget: &gtk::Widget) -> Option<u32> {
        if !widget.is_ancestor(&self.widget) {
            return None;
        }
        let row = item_of(widget, self.widget.upcast_ref())?;
        let (_, item) = name_cell(&row, &self.name_cells)?;
        item.item()?;
        let pos = item.position();
        (pos != gtk::INVALID_LIST_POSITION).then_some(pos)
    }

    /// Bounds of the visible row (list) or cell (grid) at `pos`, relative
    /// to `widget`.
    pub fn row_bounds(&self, pos: u32) -> Option<gtk::graphene::Rect> {
        let cells = self.name_cells.borrow();
        let cell = cells.iter().find_map(|(widget, weak)| {
            let item = weak.upgrade()?;
            (item.item().is_some() && item.position() == pos).then(|| widget.clone())
        })?;
        let b = cell.compute_bounds(&self.widget)?;
        if self.mode.get() == ViewMode::Grid {
            return Some(b);
        }
        // The row is the cell's grandparent or higher; use the cell's
        // height and the view's full width.
        Some(gtk::graphene::Rect::new(
            0.0,
            b.y(),
            self.widget.width() as f32,
            b.height(),
        ))
    }

    /// Shared flag: true once the user scrolled or used the keyboard in the
    /// list since the current folder started loading.
    pub fn user_moved_flag(&self) -> Rc<Cell<bool>> {
        self.user_moved.clone()
    }
}

/// Lets the grid use as many columns as fit in `width`, and not more: GTK
/// keeps 30 rows of `max_columns` tiles alive, however few are on screen,
/// so a generous maximum means thousands of tiles made and filled for
/// nothing.
fn fit_columns(grid: &gtk::GridView, width: f64, zoom: u8) {
    if width < 1.0 {
        return;
    }
    // A tile is at least this wide, so more can never fit.
    let tile = GRID_WIDTH[usize::from(zoom.min(MAX_ZOOM))];
    let columns = (width as i32 / tile + 1).max(1) as u32;
    if grid.max_columns() != columns {
        grid.set_max_columns(columns);
    }
}

fn size_text(info: &gio::FileInfo) -> String {
    if model::is_dir(info) {
        String::new()
    } else {
        glib::format_size(u64::try_from(info.size()).unwrap_or(0)).to_string()
    }
}

fn file_info(item: &gtk::ListItem) -> Option<gio::FileInfo> {
    item.item().and_downcast::<gio::FileInfo>()
}

/// Draws an item into a cell.
type Bind = Rc<dyn Fn(&gtk::ListItem, &gio::FileInfo)>;
/// The cells showing each item (one per column).
type Shown = HashMap<gio::FileInfo, Vec<(gtk::ListItem, Bind)>>;

/// Lets rows redraw when their item's attributes change in place.
/// `FileInfo` has no change signal, so this knows which cells show which
/// item, and a change redraws those cells only.
#[derive(Clone, Default)]
struct RowRefreshHub {
    shown: Rc<RefCell<Shown>>,
}

impl RowRefreshHub {
    fn new() -> Self {
        Self::default()
    }

    fn add(&self, info: gio::FileInfo, cell: gtk::ListItem, bind: Bind) {
        self.shown
            .borrow_mut()
            .entry(info)
            .or_default()
            .push((cell, bind));
    }

    fn remove(&self, info: &gio::FileInfo, cell: &gtk::ListItem) {
        let mut shown = self.shown.borrow_mut();
        if let Some(cells) = shown.get_mut(info) {
            cells.retain(|(c, _)| c != cell);
            if cells.is_empty() {
                shown.remove(info);
            }
        }
    }

    fn announce(&self, info: &gio::FileInfo) {
        let cells = self.shown.borrow().get(info).cloned();
        for (cell, bind) in cells.into_iter().flatten() {
            bind(&cell, info);
        }
    }

    fn announce_all(&self) {
        let infos: Vec<gio::FileInfo> = self.shown.borrow().keys().cloned().collect();
        for info in infos {
            self.announce(&info);
        }
    }
}

/// A factory whose rows are drawn by `bind` on bind and again whenever the
/// hub announces a change to the bound item.
fn live_factory(
    hub: &RowRefreshHub,
    setup: impl Fn(&gtk::ListItem) + 'static,
    bind: impl Fn(&gtk::ListItem, &gio::FileInfo) + 'static,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let bind: Bind = Rc::new(bind);
    // What each cell of this factory shows.
    let bound: Rc<RefCell<HashMap<gtk::ListItem, gio::FileInfo>>> = Rc::default();

    factory.connect_setup(move |_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
            setup(item);
        }
    });

    let forget = {
        let (hub, bound) = (hub.clone(), bound.clone());
        move |item: &gtk::ListItem| {
            let info = bound.borrow_mut().remove(item);
            if let Some(info) = info {
                hub.remove(&info, item);
            }
        }
    };
    let (forget_old, hub) = (forget.clone(), hub.clone());
    factory.connect_bind(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        forget_old(item);
        if let Some(info) = file_info(item) {
            bound.borrow_mut().insert(item.clone(), info.clone());
            hub.add(info.clone(), item.clone(), bind.clone());
            bind(item, &info);
        }
    });
    let forget_unbound = forget.clone();
    factory.connect_unbind(move |_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
            forget_unbound(item);
        }
    });
    factory.connect_teardown(move |_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
            forget(item);
        }
    });
    factory
}

fn name_factory(
    hub: &RowRefreshHub,
    cells: &NameCells,
    zoom: &Rc<Cell<u8>>,
    looks: &Looks,
    tree: &Tree,
) -> gtk::SignalListItemFactory {
    let register = cells.clone();
    // Per cell: the tree row it shows and its "expanded" handler.
    let expand_handlers: Rc<
        RefCell<HashMap<gtk::ListItem, (gtk::TreeListRow, glib::SignalHandlerId)>>,
    > = Rc::default();
    // Points a cell's expander at the tree row for its current position.
    // Needed on bind and whenever the position changes: GTK keeps a cell
    // for the same item when rows move (sorting), without a new bind, and
    // tree rows belong to positions.
    let attach = {
        let (tree, handlers) = (tree.clone(), expand_handlers.clone());
        Rc::new(move |item: &gtk::ListItem| {
            let Some(expander) = item.child().and_downcast::<gtk::TreeExpander>() else {
                return;
            };
            let tree_row = (item.position() != gtk::INVALID_LIST_POSITION)
                .then(|| tree.borrow().as_ref().and_then(|t| t.row(item.position())))
                .flatten();
            let mut handlers = handlers.borrow_mut();
            if handlers.get(item).map(|(r, _)| r) == tree_row.as_ref() {
                return;
            }
            if let Some((old, id)) = handlers.remove(item) {
                old.disconnect(id);
            }
            if let Some(r) = &tree_row {
                let id = r.connect_expanded_notify(|r| {
                    if r.is_expanded() {
                        model::FileModel::load_children(r);
                    }
                });
                handlers.insert(item.clone(), (r.clone(), id));
            }
            expander.set_list_row(tree_row.as_ref());
        })
    };
    let on_move = attach.clone();
    let (bind_zoom, looks) = (zoom.clone(), looks.clone());
    let zoom = zoom.clone();
    let factory = live_factory(
        hub,
        move |item| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let icon = gtk::Image::new();
            icon.set_pixel_size(LIST_ICON[usize::from(zoom.get())]);
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::Middle)
                .width_chars(12)
                .build();
            row.append(&icon);
            row.append(&label);
            row.append(&clip_badge());
            let star = gtk::Image::from_icon_name("starred-symbolic");
            star.add_css_class("dim-label");
            star.set_visible(false);
            row.append(&star);
            // Folders get an arrow to show their contents in place.
            let expander = gtk::TreeExpander::new();
            expander.set_indent_for_icon(true);
            expander.set_child(Some(&row));
            item.set_child(Some(&expander));
            let on_move = on_move.clone();
            item.connect_position_notify(move |item| on_move(item));
            register
                .borrow_mut()
                .insert(expander.upcast(), item.downgrade());
        },
        move |item, info| {
            attach(item);
            let Some(row) = item
                .child()
                .and_downcast::<gtk::TreeExpander>()
                .and_then(|e| e.child())
            else {
                return;
            };
            if let Some(icon) = row.first_child().and_downcast::<gtk::Image>() {
                let px = LIST_ICON[usize::from(bind_zoom.get())];
                set_icon(&icon, info, &looks, px, px >= LIST_THUMB_MIN);
            }
            let clip = clip_state(info);
            let label = row.first_child().and_then(|i| i.next_sibling());
            if let Some(label) = label.as_ref().and_then(|l| l.downcast_ref::<gtk::Label>()) {
                label.set_text(&info.display_name());
            }
            for widget in [row.first_child(), label.clone()].into_iter().flatten() {
                widget.set_opacity(clip_opacity(clip));
            }
            if let Some(badge) = label.and_then(|l| l.next_sibling()) {
                show_clip_badge(&badge, clip);
            }
            if let Some(star) = row.last_child().and_downcast::<gtk::Image>() {
                let starred = crate::places::any_starred()
                    && model::item_file(info).is_some_and(|f| crate::places::is_starred(&f.uri()));
                star.set_visible(starred);
            }
        },
    );
    let cells = cells.clone();
    factory.connect_teardown(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        if let Some(child) = item.child() {
            cells.borrow_mut().remove(&child);
        }
        if let Some((row, id)) = expand_handlers.borrow_mut().remove(item) {
            row.disconnect(id);
        }
    });
    factory
}

/// Grid cell: a big icon above the name (up to two lines).
fn grid_factory(
    hub: &RowRefreshHub,
    cells: &NameCells,
    zoom: &Rc<Cell<u8>>,
    looks: &Looks,
) -> gtk::SignalListItemFactory {
    let register = cells.clone();
    let (bind_zoom, looks) = (zoom.clone(), looks.clone());
    let zoom = zoom.clone();
    let factory = live_factory(
        hub,
        move |item| {
            let cell = gtk::Box::new(gtk::Orientation::Vertical, super::tile::SPACING);
            cell.set_layout_manager(Some(super::tile::TileLayout::new()));
            cell.add_css_class(GRID_CELL);
            cell.set_margin_top(6);
            cell.set_margin_bottom(6);
            let icon = gtk::Image::new();
            let label = gtk::Label::builder()
                .justify(gtk::Justification::Center)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .max_width_chars(1)
                .has_tooltip(true)
                .build();
            // The full name; made only when asked for.
            label.connect_query_tooltip(|label, _, _, _, tooltip| {
                tooltip.set_text(Some(&label.text()));
                true
            });
            // The icon, with scissors or a copy sign in its corner while
            // on the clipboard.
            let icon_box = gtk::Overlay::new();
            icon_box.set_child(Some(&icon));
            let badge = clip_badge();
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::End);
            icon_box.add_overlay(&badge);
            cell.append(&icon_box);
            cell.append(&label);
            let level = usize::from(zoom.get());
            icon.set_pixel_size(GRID_ICON[level]);
            cell.set_width_request(GRID_WIDTH[level]);
            item.set_child(Some(&cell));
            // Folders open and records spin under the pointer.
            let hover = gtk::EventControllerMotion::new();
            let (on, off) = (icon.downgrade(), icon.downgrade());
            hover.connect_enter(move |_, _, _| {
                if let Some(icon) = on.upgrade() {
                    crate::art::set_open(&icon, true);
                }
            });
            hover.connect_leave(move |_| {
                if let Some(icon) = off.upgrade() {
                    crate::art::set_open(&icon, false);
                }
            });
            cell.add_controller(hover);
            register
                .borrow_mut()
                .insert(cell.upcast(), item.downgrade());
        },
        move |item, info| {
            let Some(cell) = item.child() else { return };
            let clip = clip_state(info);
            if let Some(icon) = cell_icon(&cell) {
                let px = GRID_ICON[usize::from(bind_zoom.get())];
                set_icon(&icon, info, &looks, px, true);
                icon.set_opacity(clip_opacity(clip));
            }
            if let Some(badge) = cell
                .first_child()
                .and_downcast::<gtk::Overlay>()
                .and_then(|o| o.last_child())
            {
                show_clip_badge(&badge, clip);
            }
            if let Some(label) = cell.last_child().and_downcast::<gtk::Label>() {
                let name = info.display_name();
                label.set_text(&name);
                label.set_opacity(clip_opacity(clip));
            }
        },
    );
    let cells = cells.clone();
    factory.connect_teardown(move |_, obj| {
        if let Some(child) = obj.downcast_ref::<gtk::ListItem>().and_then(|i| i.child()) {
            cells.borrow_mut().remove(&child);
        }
    });
    factory
}

/// Dragging an item, from anywhere on its row (any column) or tile, drags
/// the selected files (to folders, the sidebar, other tabs, windows and
/// apps). One source on the whole `view`; a drag from empty space is left
/// to the selection box.
fn add_drag_source(view: &gtk::Widget, cells: &NameCells, drag: &DragFiles) {
    let source = gtk::DragSource::new();
    source.set_actions(gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE);
    // What the drag icon shows: the dragged item's icon and name.
    let icon: Rc<RefCell<Option<gtk::Widget>>> = Rc::default();
    let (cells, drag, picked) = (cells.clone(), drag.clone(), icon.clone());
    source.connect_prepare(move |source, x, y| {
        let Hit::Item(row) = hit(&source.widget()?, x, y) else {
            return None;
        };
        let (cell, item) = name_cell(&row, &cells)?;
        item.item()?;
        let pos = item.position();
        if pos == gtk::INVALID_LIST_POSITION {
            return None;
        }
        let files = drag.borrow().as_ref().map(|f| f(pos))?;
        if files.is_empty() {
            return None;
        }
        // List: the icon and name, without the expander arrow.
        let shown = cell
            .downcast_ref::<gtk::TreeExpander>()
            .and_then(gtk::TreeExpander::child)
            .unwrap_or(cell);
        picked.replace(Some(shown));
        Some(gtk::gdk::ContentProvider::for_value(
            &gtk::gdk::FileList::from_array(&files).to_value(),
        ))
    });
    source.connect_drag_begin(move |source, _| {
        if let Some(widget) = icon.take() {
            let paintable = gtk::WidgetPaintable::new(Some(&widget));
            source.set_icon(Some(&paintable), 0, 0);
        }
    });
    view.add_controller(source);
}

/// The Name cell (list) or icon cell (grid) of an item's row or tile, with
/// its list item.
fn name_cell(row: &gtk::Widget, cells: &NameCells) -> Option<(gtk::Widget, gtk::ListItem)> {
    let cells = cells.borrow();
    let mut child = row.first_child();
    while let Some(c) = child {
        // Grid: the tile's child. List: the child of one of the row's cells.
        for w in [Some(c.clone()), c.first_child()].into_iter().flatten() {
            if let Some(item) = cells.get(&w).and_then(glib::WeakRef::upgrade) {
                return Some((w, item));
            }
        }
        child = c.next_sibling();
    }
    None
}

/// Where icons get what is in the files: thumbnails and peeks.
#[derive(Clone)]
struct Looks {
    thumbs: Rc<Thumbs>,
    peeks: Rc<Peeks>,
}

/// Shows ZYFT's drawing of the item; with other icon styles the thumbnail
/// if there is one, else the file type icon. `detailed`: big enough to
/// show what is in the file.
fn set_icon(icon: &gtk::Image, info: &gio::FileInfo, looks: &Looks, px: i32, detailed: bool) {
    let thumb = detailed.then(|| looks.thumbs.get(info, px)).flatten();
    let style = crate::theme::icons();
    if style == Icons::Prism {
        let peek: Option<Rc<Peek>> = (detailed && thumb.is_none())
            .then(|| looks.peeks.get(info))
            .flatten();
        // (ZYFT's drawings use no style classes; setting even none again
        // makes GTK work out the style anew.)
        if !icon.css_classes().is_empty() {
            icon.set_css_classes(&[]);
        }
        crate::art::show(icon, info, thumb, peek);
        return;
    }
    if let Some(texture) = thumb {
        icon.set_css_classes(&[]);
        icon.set_paintable(Some(&texture));
        return;
    }
    // Omarchy look: a line icon in the palette color of the item's kind.
    if style == Icons::Line {
        let symbolic = info
            .attribute_object("standard::symbolic-icon")
            .and_downcast::<gio::Icon>();
        let kind = crate::theme::Kind::of_info(info);
        icon.set_css_classes(&[kind.css_class()]);
        match (kind.icon_name(), symbolic) {
            // Folders keep their own line icon (Documents, Music, ...).
            (None, Some(symbolic)) => icon.set_from_gicon(&symbolic),
            (name, _) => icon.set_icon_name(Some(name.unwrap_or("folder-symbolic"))),
        }
        return;
    }
    icon.set_css_classes(&[]);
    icon.set_from_gicon(
        &info
            .icon()
            .unwrap_or_else(|| gio::ThemedIcon::new("text-x-generic").upcast()),
    );
}

/// Whether an item is on the clipboard, cut or copied.
fn clip_state(info: &gio::FileInfo) -> Option<Clip> {
    if !crate::clipboard::has_files() {
        return None;
    }
    model::item_file(info).and_then(|f| crate::clipboard::clip_of(&f.uri()))
}

/// Items on the clipboard are drawn faded.
fn clip_opacity(clip: Option<Clip>) -> f64 {
    if clip.is_some() {
        0.45
    } else {
        1.0
    }
}

/// The sign next to the name (list) or on the icon (grid) of an item on
/// the clipboard, hidden until it is.
fn clip_badge() -> gtk::Image {
    ensure_clip_css();
    let badge = gtk::Image::new();
    badge.add_css_class("zyft-clip-badge");
    badge.set_visible(false);
    badge
}

/// Scissors for cut, two sheets for copied, nothing otherwise.
fn show_clip_badge(badge: &gtk::Widget, clip: Option<Clip>) {
    let Some(badge) = badge.downcast_ref::<gtk::Image>() else {
        return;
    };
    let (icon, tip) = match clip {
        Some(Clip::Cut) => ("edit-cut-symbolic", "Cut: paste to move it"),
        Some(Clip::Copied) => ("edit-copy-symbolic", "Copied: paste to copy it"),
        None => {
            badge.set_visible(false);
            return;
        }
    };
    badge.set_icon_name(Some(icon));
    badge.set_tooltip_text(Some(tip));
    badge.set_visible(true);
}

fn ensure_clip_css() {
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
        "gridview .zyft-clip-badge { \
           background-color: alpha(@theme_bg_color, 0.9); color: @theme_fg_color; \
           border-radius: 999px; padding: 4px; margin: 2px; \
           box-shadow: 0 1px 3px alpha(black, 0.35); }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// The icon of a name cell's content (list) or of an icon cell (grid,
/// where it sits in an overlay with the clipboard badge).
fn cell_icon(content: &gtk::Widget) -> Option<gtk::Image> {
    let first = content.first_child()?;
    match first.downcast_ref::<gtk::Overlay>() {
        Some(overlay) => overlay.child().and_downcast::<gtk::Image>(),
        None => first.downcast::<gtk::Image>().ok(),
    }
}

/// Resizes an existing name cell (list) or icon cell (grid) to the zoom level.
fn size_cell(widget: &gtk::Widget, list_zoom: &Cell<u8>, grid_zoom: &Cell<u8>) {
    // List cells are an expander around the icon + name box.
    let content = widget
        .downcast_ref::<gtk::TreeExpander>()
        .and_then(|e| e.child())
        .unwrap_or_else(|| widget.clone());
    let Some(icon) = cell_icon(&content) else {
        return;
    };
    if widget.has_css_class(GRID_CELL) {
        let level = usize::from(grid_zoom.get());
        icon.set_pixel_size(GRID_ICON[level]);
        widget.set_width_request(GRID_WIDTH[level]);
    } else {
        icon.set_pixel_size(LIST_ICON[usize::from(list_zoom.get())]);
    }
}

/// Loads the list's zoom font sizes once, on first use.
/// True if (x, y) in `stack` is in a view but not on an item, header or
/// scrollbar.
fn on_empty_space(stack: &gtk::Stack, x: f64, y: f64) -> bool {
    matches!(hit(stack.upcast_ref(), x, y), Hit::Empty)
}

/// What is at a point in the view stack or in one of its views.
enum Hit {
    /// An item: its row (list) or tile (grid).
    Item(gtk::Widget),
    /// A view, but not on an item, header or scrollbar.
    Empty,
    /// A header, a scrollbar, or outside.
    Other,
}

/// What is at (x, y) in `root`: the view stack or a view.
fn hit(root: &gtk::Widget, x: f64, y: f64) -> Hit {
    let Some(mut w) = root.pick(x, y, gtk::PickFlags::DEFAULT) else {
        return Hit::Other;
    };
    loop {
        if w == *root {
            return Hit::Empty;
        }
        let name = w.css_name();
        if matches!(name.as_str(), "header" | "scrollbar") {
            return Hit::Other;
        }
        let Some(parent) = w.parent() else {
            return Hit::Other;
        };
        if is_item(&w, &parent) {
            return Hit::Item(w);
        }
        w = parent;
    }
}

/// The row (list) or tile (grid) that `widget` is or is in, below `root`.
fn item_of(widget: &gtk::Widget, root: &gtk::Widget) -> Option<gtk::Widget> {
    let mut w = widget.clone();
    while w != *root {
        let parent = w.parent()?;
        if is_item(&w, &parent) {
            return Some(w);
        }
        w = parent;
    }
    None
}

/// True if `w` (a child of `parent`) is a list row or an icon tile.
fn is_item(w: &gtk::Widget, parent: &gtk::Widget) -> bool {
    let (name, parent) = (w.css_name(), parent.css_name());
    (name == "row" && parent == "listview") || (name == "child" && parent == "gridview")
}

/// Items inside the selection box look selected while dragging.
fn ensure_rubberband_css() {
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
        "columnview > listview > row:active:not(:selected), \
         gridview > child:active:not(:selected) { \
           background-color: alpha(@theme_selected_bg_color, 0.75); \
           color: @theme_selected_fg_color; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn ensure_zoom_css() {
    thread_local! {
        static LOADED: Cell<bool> = const { Cell::new(false) };
    }
    if LOADED.with(|l| l.replace(true)) {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let css: String = LIST_FONT
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, scale)| {
            format!("columnview.zyft-zoom-{i} > listview {{ font-size: {scale}em; }}\n")
        })
        .collect();
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// Row spacing of every list, app-wide: one stylesheet swapped when the
/// density changes, so rows need no work of their own.
pub fn set_density(compact: bool) {
    thread_local! {
        static PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    // Row height comes from the row's minimum height (the theme's is
    // about 28 px) and the cells' padding: both set here.
    let (min, pad) = if compact { (0, 2) } else { (36, 4) };
    let css = format!(
        "columnview.zyft-files > listview > row {{ min-height: {min}px; }}\n\
         columnview.zyft-files > listview > row > cell {{ \
           padding-top: {pad}px; padding-bottom: {pad}px; }}"
    );
    PROVIDER.with(|p| {
        let mut p = p.borrow_mut();
        let provider = p.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            provider
        });
        provider.load_from_string(&css);
    });
}

/// Optional list columns: (key, title, width). The title lowercased is
/// the key used by `win.sort-by`.
pub const OPTIONAL_COLUMNS: &[(&str, &str, i32)] = &[
    ("type", "Type", 130),
    ("owner", "Owner", 90),
    ("group", "Group", 90),
    ("permissions", "Permissions", 110),
    ("accessed", "Accessed", 120),
    ("created", "Created", 120),
];

/// Cell text of an optional column.
fn optional_text(key: &str) -> fn(&gio::FileInfo, Option<&glib::DateTime>) -> String {
    fn time(info: &gio::FileInfo, attr: &str, now: Option<&glib::DateTime>) -> String {
        let secs = info.attribute_uint64(attr);
        match (secs, now) {
            (0, _) | (_, None) => String::new(),
            (secs, Some(now)) => i64::try_from(secs)
                .ok()
                .and_then(|s| glib::DateTime::from_unix_local(s).ok())
                .map(|t| model::format_modified(&t, now))
                .unwrap_or_default(),
        }
    }
    match key {
        "type" => |i, _| model::type_text(i),
        "owner" => |i, _| {
            i.attribute_string(gio::FILE_ATTRIBUTE_OWNER_USER)
                .map(|s| s.to_string())
                .unwrap_or_default()
        },
        "group" => |i, _| {
            i.attribute_string(gio::FILE_ATTRIBUTE_OWNER_GROUP)
                .map(|s| s.to_string())
                .unwrap_or_default()
        },
        "permissions" => |i, _| {
            if i.has_attribute(gio::FILE_ATTRIBUTE_UNIX_MODE) {
                zyft::ops::props::long_mode_string(
                    i.attribute_uint32(gio::FILE_ATTRIBUTE_UNIX_MODE),
                )
            } else {
                String::new()
            }
        },
        "accessed" => |i, now| time(i, gio::FILE_ATTRIBUTE_TIME_ACCESS, now),
        "created" => |i, now| time(i, gio::FILE_ATTRIBUTE_TIME_CREATED, now),
        _ => |_, _| String::new(),
    }
}

/// A one-label column. `text` gets the item and the current local time.
fn label_factory(
    hub: &RowRefreshHub,
    xalign: f32,
    text: impl Fn(&gio::FileInfo, Option<&glib::DateTime>) -> String + 'static,
) -> gtk::SignalListItemFactory {
    live_factory(
        hub,
        move |item| {
            let label = gtk::Label::builder()
                .xalign(xalign)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            label.add_css_class("dim-label");
            label.add_css_class("numeric");
            label.add_css_class("zyft-meta");
            item.set_child(Some(&label));
        },
        move |item, info| {
            if let Some(label) = item.child().and_downcast::<gtk::Label>() {
                let now = glib::DateTime::now_local().ok();
                label.set_text(&text(info, now.as_ref()));
                label.set_opacity(clip_opacity(clip_state(info)));
            }
        },
    )
}
