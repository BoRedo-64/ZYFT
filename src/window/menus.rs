//! Right-click menus: the everyday actions first, with icons, and the rest
//! under "More".
//!
//! `gtk::PopoverMenu` hides the icon of any item that has a label, so the
//! rows are our own widgets placed into the menu model's `custom`
//! placeholders (`PopoverMenu::add_child`). Submenus ("More", "New
//! Document", "Scripts") stay native, so the menu keeps its sliding
//! submenus and keyboard navigation.
//!
//! Rows run their action on the window like menu items do, but only after
//! the menu has closed, so an action that opens its own popover (Rename)
//! gets the focus. Before each popup the rows follow their action:
//! greyed out while it is disabled, or hidden when the row is optional
//! (Open With… only for a file, Extract Here only for archives...).

use std::cell::Cell;

use gtk::prelude::*;
use gtk::{gio, glib};

/// One menu entry: icon, label and the `win.` action it runs.
pub(super) struct Row {
    icon: &'static str,
    label: &'static str,
    action: &'static str,
    /// Hidden (rather than greyed out) while the action is disabled.
    optional: bool,
    /// Red on hover: it removes something.
    danger: bool,
}

const fn row(icon: &'static str, label: &'static str, action: &'static str) -> Row {
    Row {
        icon,
        label,
        action,
        optional: false,
        danger: false,
    }
}

/// A row that only shows while its action applies.
const fn opt(icon: &'static str, label: &'static str, action: &'static str) -> Row {
    Row {
        optional: true,
        ..row(icon, label, action)
    }
}

const fn danger(row: Row) -> Row {
    Row {
        danger: true,
        ..row
    }
}

/// What goes into one `custom` placeholder of a menu model.
pub(super) enum Block {
    /// Icon-only buttons in a row, for the actions used all the time.
    Strip(&'static [Row]),
    /// Groups of rows, separated by lines. A group whose rows are all
    /// hidden disappears with its line.
    Groups(&'static [&'static [Row]]),
}

/// A menu: its placeholders, in model order.
pub(super) type Layout = &'static [(&'static str, Block)];

/// Right click on files or folders.
pub(super) const ITEM: Layout = &[
    (
        "item-strip",
        Block::Strip(&[
            row("edit-cut-symbolic", "Cut", "cut"),
            row("edit-copy-symbolic", "Copy", "copy"),
            row("document-edit-symbolic", "Rename", "rename"),
            danger(row("user-trash-symbolic", "Move to Trash", "trash")),
        ]),
    ),
    (
        "item-main",
        Block::Groups(&[
            &[
                opt("tab-new-symbolic", "Open in New Tab", "open-in-new-tab"),
                opt("view-app-grid-symbolic", "Open With…", "open-with"),
                opt(
                    "find-location-symbolic",
                    "Open Item Location",
                    "open-item-location",
                ),
            ],
            &[
                opt("starred-symbolic", "Star", "star"),
                opt("non-starred-symbolic", "Unstar", "unstar"),
                opt("package-x-generic-symbolic", "Compress…", "compress"),
                opt("folder-download-symbolic", "Extract Here", "extract-here"),
                row("edit-paste-symbolic", "Copy Path", "copy-path"),
            ],
            &[row(
                "document-properties-symbolic",
                "Properties",
                "properties",
            )],
        ]),
    ),
    (
        "item-more",
        Block::Groups(&[
            &[
                opt(
                    "window-new-symbolic",
                    "Open in New Window",
                    "open-in-new-window",
                ),
                opt(
                    "dialog-password-symbolic",
                    "Open as Administrator",
                    "open-as-admin",
                ),
            ],
            &[
                row("edit-copy-symbolic", "Copy to…", "copy-to"),
                row("go-jump-symbolic", "Move to…", "move-to"),
                opt(
                    "view-paged-symbolic",
                    "Copy to Other Pane",
                    "copy-to-other-pane",
                ),
                opt(
                    "go-jump-symbolic",
                    "Move to Other Pane",
                    "move-to-other-pane",
                ),
            ],
            &[
                row("insert-link-symbolic", "Make Link", "make-link"),
                opt(
                    "user-bookmarks-symbolic",
                    "Add to Bookmarks",
                    "bookmark-selected",
                ),
                opt(
                    "preferences-desktop-wallpaper-symbolic",
                    "Set as Wallpaper",
                    "set-wallpaper",
                ),
                opt("media-optical-symbolic", "Mount Disk Image", "mount-image"),
            ],
            &[
                row("edit-paste-symbolic", "Paste Here", "paste"),
                row("folder-new-symbolic", "New Folder", "new-folder"),
                row(
                    "utilities-terminal-symbolic",
                    "Open Terminal Here",
                    "open-terminal",
                ),
            ],
        ]),
    ),
];

/// Right click on empty space in a folder.
pub(super) const BACKGROUND: Layout = &[
    (
        "bg-paste",
        Block::Groups(&[&[row("edit-paste-symbolic", "Paste", "paste")]]),
    ),
    (
        "bg-new",
        Block::Groups(&[&[row("folder-new-symbolic", "New Folder", "new-folder")]]),
    ),
    (
        "bg-here",
        Block::Groups(&[&[
            row(
                "utilities-terminal-symbolic",
                "Open Terminal Here",
                "open-terminal",
            ),
            row("edit-paste-symbolic", "Copy Path", "copy-path"),
            opt(
                "dialog-password-symbolic",
                "Open as Administrator",
                "open-as-admin",
            ),
        ]]),
    ),
    (
        "bg-folder",
        Block::Groups(&[&[
            row(
                "user-bookmarks-symbolic",
                "Bookmark This Folder",
                "bookmark",
            ),
            row("document-properties-symbolic", "Properties", "properties"),
        ]]),
    ),
];

/// Right click on items in the Trash.
pub(super) const TRASH_ITEM: Layout = &[(
    "trash-item",
    Block::Groups(&[
        &[
            row("edit-undo-symbolic", "Restore", "restore"),
            danger(row(
                "edit-delete-symbolic",
                "Delete Permanently…",
                "delete-permanently",
            )),
        ],
        &[danger(row(
            "user-trash-symbolic",
            "Empty Trash…",
            "empty-trash",
        ))],
    ]),
)];

/// Right click on empty space in the Trash.
pub(super) const TRASH: Layout = &[(
    "trash",
    Block::Groups(&[&[danger(row(
        "user-trash-symbolic",
        "Empty Trash…",
        "empty-trash",
    ))]]),
)];

/// A placeholder item for `PopoverMenu::add_child`.
fn custom(id: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(None, None);
    item.set_attribute_value("custom", Some(&id.to_variant()));
    item
}

fn section(items: &[gio::MenuItem]) -> gio::Menu {
    let m = gio::Menu::new();
    for item in items {
        m.append_item(item);
    }
    m
}

/// The model of `ITEM`: the strip, the main rows, then More (its rows and
/// the Scripts submenu, when there are scripts).
pub(super) fn item_model(scripts: &gio::Menu) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append_section(None, &section(&[custom("item-strip")]));
    menu.append_section(None, &section(&[custom("item-main")]));
    let more = gio::Menu::new();
    more.append_section(None, &section(&[custom("item-more")]));
    more.append_section(None, scripts);
    let more_section = gio::Menu::new();
    more_section.append_submenu(Some("More"), &more);
    menu.append_section(None, &more_section);
    menu
}

/// The model of `BACKGROUND`, with the New Document and Scripts submenus.
pub(super) fn background_model(templates: &gio::Menu, scripts: &gio::Menu) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append_section(None, &section(&[custom("bg-paste")]));
    let create = section(&[custom("bg-new")]);
    create.append_submenu(Some("New Document"), templates);
    menu.append_section(None, &create);
    menu.append_section(None, &section(&[custom("bg-here")]));
    menu.append_section(None, scripts);
    menu.append_section(None, &section(&[custom("bg-folder")]));
    menu
}

/// The model of a layout made only of placeholders (the Trash menus).
pub(super) fn plain_model(layout: Layout) -> gio::Menu {
    let menu = gio::Menu::new();
    for (id, _) in layout {
        menu.append_section(None, &section(&[custom(id)]));
    }
    menu
}

/// Puts the widgets of `layout` into `popover`, whose model was made for it.
///
/// Each button carries its action as its widget name (and the class
/// `zyft-menu-optional` when it hides while disabled), so `refresh` needs
/// no state of its own.
pub(super) fn attach(popover: &gtk::PopoverMenu, layout: Layout) {
    ensure_css();
    popover.add_css_class("zyft-menu");
    // A quick fade in on each popup.
    let fade = crate::anim::Slot::default();
    popover.connect_map(move |popover| {
        if let Some(child) = popover.child() {
            fade.fade_in(&child, 0.0, 110);
        }
    });
    for (id, block) in layout {
        let widget: gtk::Widget = match block {
            Block::Strip(rows) => {
                let strip = gtk::Box::new(gtk::Orientation::Horizontal, 2);
                strip.set_homogeneous(true);
                strip.add_css_class("zyft-menu-strip");
                for r in rows.iter() {
                    let button = gtk::Button::from_icon_name(r.icon);
                    button.add_css_class("zyft-menu-tool");
                    button.set_tooltip_text(Some(r.label));
                    button.update_property(&[gtk::accessible::Property::Label(r.label)]);
                    setup(&button, popover, r);
                    strip.append(&button);
                }
                strip.upcast()
            }
            Block::Groups(list) => {
                let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
                for (i, rows) in list.iter().enumerate() {
                    if i > 0 {
                        column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
                    }
                    let group = gtk::Box::new(gtk::Orientation::Vertical, 0);
                    group.add_css_class("zyft-menu-group");
                    for r in rows.iter() {
                        let button = menu_row(r);
                        setup(&button, popover, r);
                        group.append(&button);
                    }
                    column.append(&group);
                }
                column.upcast()
            }
        };
        if !popover.add_child(&widget, id) {
            tracing::warn!("menu placeholder {id} not found");
        }
    }
}

/// Makes the rows of `popover` follow their actions on the window: greyed
/// out while disabled, or hidden when optional; then hides the lines
/// around groups left empty. Call it right before `popup`, after the
/// actions were updated for the selection, so the menu opens at its size.
pub(super) fn refresh(popover: &gtk::PopoverMenu) {
    let Some(window) = popover.root().and_downcast::<gtk::ApplicationWindow>() else {
        return;
    };
    let shortcuts = if popover.has_css_class("zyft-menu-ready") {
        None
    } else {
        popover.add_css_class("zyft-menu-ready");
        window.application()
    };
    let mut columns = Vec::new();
    for_each_descendant(popover.upcast_ref(), &mut |w| {
        if let Some(button) = w.downcast_ref::<gtk::Button>() {
            let action = button.widget_name();
            if button.has_css_class("zyft-menu-row") || button.has_css_class("zyft-menu-tool") {
                let on = window.is_action_enabled(&action);
                button.set_sensitive(on);
                button.set_visible(on || !button.has_css_class("zyft-menu-optional"));
                if let Some(app) = &shortcuts {
                    set_shortcut(button, &action, app);
                }
            }
        } else if w.has_css_class("zyft-menu-group") {
            if let Some(column) = w.parent() {
                if !columns.contains(&column) {
                    columns.push(column);
                }
            }
        }
    });
    // Lines only between groups that show something.
    for column in columns {
        let mut above = false;
        let mut line: Option<gtk::Widget> = None;
        let mut child = column.first_child();
        while let Some(c) = child {
            if c.is::<gtk::Separator>() {
                line = Some(c.clone());
            } else {
                let shown = has_visible_child(&c);
                c.set_visible(shown);
                if let Some(l) = line.take() {
                    l.set_visible(shown && above);
                }
                above |= shown;
            }
            child = c.next_sibling();
        }
    }
}

fn for_each_descendant(widget: &gtk::Widget, f: &mut impl FnMut(&gtk::Widget)) {
    let mut child = widget.first_child();
    while let Some(c) = child {
        f(&c);
        for_each_descendant(&c, f);
        child = c.next_sibling();
    }
}

fn has_visible_child(container: &gtk::Widget) -> bool {
    let mut child = container.first_child();
    while let Some(c) = child {
        if c.get_visible() {
            return true;
        }
        child = c.next_sibling();
    }
    false
}

/// What all buttons share: flat, their action, and what `refresh` reads.
fn setup(button: &gtk::Button, popover: &gtk::PopoverMenu, r: &'static Row) {
    button.add_css_class("flat");
    button.set_widget_name(r.action);
    if r.optional {
        button.add_css_class("zyft-menu-optional");
    }
    if r.danger {
        button.add_css_class("zyft-menu-danger");
    }
    connect(button, popover, r.action);
}

/// A row: icon, label and, on the right, its shortcut (filled by
/// `refresh`).
fn menu_row(r: &Row) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.append(&gtk::Image::from_icon_name(r.icon));
    content.append(
        &gtk::Label::builder()
            .label(r.label)
            .xalign(0.0)
            .hexpand(true)
            .build(),
    );
    let accel = gtk::Label::new(None);
    accel.add_css_class("zyft-menu-accel");
    accel.set_visible(false);
    content.append(&accel);
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("zyft-menu-row");
    button
}

/// Closes the menu, then runs `action` on the window, like a menu item.
fn connect(button: &gtk::Button, popover: &gtk::PopoverMenu, action: &'static str) {
    let popover = popover.downgrade();
    button.connect_clicked(move |button| {
        let window = button.root().and_downcast::<gtk::ApplicationWindow>();
        if let Some(popover) = popover.upgrade() {
            popover.popdown();
        }
        if let Some(window) = window {
            // After the popdown has given the focus back.
            glib::idle_add_local_once(move || {
                if window.is_action_enabled(action) {
                    gio::prelude::ActionGroupExt::activate_action(&window, action, None);
                }
            });
        }
    });
}

/// Shows the first shortcut of `action`: on the right of a row, in the
/// tooltip of a strip button.
fn set_shortcut(button: &gtk::Button, action: &str, app: &gtk::Application) {
    let Some(shortcut) = app
        .accels_for_action(&format!("win.{action}"))
        .first()
        .and_then(|a| gtk::accelerator_parse(a.as_str()))
        .map(|(key, mods)| gtk::accelerator_get_label(key, mods).to_string())
    else {
        return;
    };
    if button.has_css_class("zyft-menu-tool") {
        let label = button.tooltip_text().unwrap_or_default();
        button.set_tooltip_text(Some(&format!("{label}  ({shortcut})")));
    } else if let Some(accel) = button
        .child()
        .and_then(|c| c.last_child())
        .and_downcast::<gtk::Label>()
    {
        accel.set_text(&shortcut);
        accel.set_visible(true);
    }
}

/// Layout of the rows, in any theme. Colors come from the theme: the
/// Omarchy look (`theme.rs`) tints them, at a higher priority.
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
        "popover.zyft-menu button.zyft-menu-row { \
           min-height: 30px; padding: 0 12px; border-radius: 8px; font-weight: normal; }\n\
         popover.zyft-menu button.zyft-menu-row image { opacity: 0.8; }\n\
         popover.zyft-menu .zyft-menu-accel { opacity: 0.55; margin-left: 24px; }\n\
         popover.zyft-menu .zyft-menu-strip { margin: 2px 0; }\n\
         popover.zyft-menu button.zyft-menu-tool { min-height: 34px; padding: 0 14px; border-radius: 8px; }\n\
         popover.zyft-menu modelbutton:not(.title) { padding-left: 38px; }\n\
         popover.zyft-menu button.zyft-menu-danger:hover image { color: @error_color; opacity: 1; }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION - 1,
    );
}
