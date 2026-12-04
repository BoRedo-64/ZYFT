//! Opening files: with the default app, or with an app picked from a small
//! "Open With" dialog. `gtk::AppChooserDialog` is deprecated since GTK 4.10
//! and `gtk::FileLauncher`'s "always ask" needs a portal app chooser, so the
//! dialog is our own: recommended apps, then other apps for the file type.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// Reports a user-visible error (shown in the window's status bar).
pub type ErrorSink = Rc<dyn Fn(String)>;

fn launch_context(widget: &impl IsA<gtk::Widget>) -> gdk::AppLaunchContext {
    widget.display().app_launch_context()
}

/// Opens `file` with its default app (async). If no app is registered for
/// its type, opens the chooser instead.
pub fn open_default(parent: &gtk::Window, file: gio::File, on_error: ErrorSink) {
    let ctx = launch_context(parent);
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let uri = file.uri();
        match gio::AppInfo::launch_default_for_uri_future(&uri, Some(&ctx)).await {
            Ok(()) => tracing::info!(uri = %uri, "opened with default app"),
            Err(err) if err.matches(gio::IOErrorEnum::NotSupported) => {
                tracing::info!(uri = %uri, "no default app, asking");
                show_chooser(&parent, file, on_error);
            }
            Err(err) => on_error(format!(
                "Cannot open {}: {}",
                file.parse_name(),
                err.message()
            )),
        }
    });
}

/// App ids for a content type, gathered off the main thread: the first
/// lookup reads every installed `.desktop` file.
#[derive(Debug, Default)]
struct AppIds {
    recommended: Vec<String>,
    other: Vec<String>,
}

fn app_ids_for(content_type: &str) -> AppIds {
    let ids = |apps: Vec<gio::AppInfo>| -> Vec<String> {
        apps.iter()
            .filter(|a| a.should_show())
            .filter_map(|a| a.id().map(|id| id.to_string()))
            .collect()
    };
    let recommended = ids(gio::AppInfo::recommended_for_type(content_type));
    let mut other: Vec<String> = ids(gio::AppInfo::all_for_type(content_type))
        .into_iter()
        .filter(|id| !recommended.contains(id))
        .collect();
    if recommended.is_empty() && other.is_empty() {
        // Unknown type: offer every app.
        other = ids(gio::AppInfo::all());
    }
    AppIds { recommended, other }
}

/// Shows the "Open With" dialog for `file`.
pub fn show_chooser(parent: &gtk::Window, file: gio::File, on_error: ErrorSink) {
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let content_type = match file
            .query_info_future(
                gio::FILE_ATTRIBUTE_STANDARD_CONTENT_TYPE,
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .await
        {
            Ok(info) => info
                .content_type()
                .map(|t| t.to_string())
                .unwrap_or_else(|| "application/octet-stream".to_owned()),
            Err(err) => {
                on_error(format!(
                    "Cannot open {}: {}",
                    file.parse_name(),
                    err.message()
                ));
                return;
            }
        };

        tracing::debug!(content_type = %content_type, "open with: listing apps");
        let ct = content_type.clone();
        let ids = match gio::spawn_blocking(move || app_ids_for(&ct)).await {
            Ok(ids) => ids,
            Err(_) => {
                on_error("Could not list applications".to_owned());
                return;
            }
        };

        tracing::debug!(?ids, "open with: app ids");
        // The desktop file cache is warm now, so this is memory only.
        let all = gio::AppInfo::all();
        let find = |id: &String| all.iter().find(|a| a.id().as_deref() == Some(id)).cloned();
        let recommended: Vec<gio::AppInfo> = ids.recommended.iter().filter_map(find).collect();
        let mut other: Vec<gio::AppInfo> = ids.other.iter().filter_map(find).collect();
        other.sort_by_key(|a| a.display_name().to_lowercase());

        build_dialog(&parent, file, content_type, recommended, other, on_error);
    });
}

fn app_row(app: &gio::AppInfo) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.set_margin_top(4);
    content.set_margin_bottom(4);
    let icon = match app.icon() {
        Some(icon) => gtk::Image::from_gicon(&icon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    icon.set_pixel_size(24);
    content.append(&icon);
    let label = gtk::Label::new(Some(&app.display_name()));
    label.set_xalign(0.0);
    content.append(&label);
    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&content));
    row
}

fn section_header(text: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("dim-label");
    label.set_margin_top(8);
    label.set_margin_bottom(2);
    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&label));
    row.set_selectable(false);
    row.set_activatable(false);
    row
}

fn build_dialog(
    parent: &gtk::Window,
    file: gio::File,
    content_type: String,
    recommended: Vec<gio::AppInfo>,
    other: Vec<gio::AppInfo>,
    on_error: ErrorSink,
) {
    let name = file
        .basename()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.parse_name().to_string());
    let type_desc = gio::content_type_get_description(&content_type);

    let dialog = gtk::Window::builder()
        .title("Open With")
        .modal(true)
        .transient_for(parent)
        .default_width(380)
        .default_height(480)
        .build();
    // Same app id (Wayland class) as the main windows, for window rules.
    if let Some(app) = parent.application() {
        dialog.set_application(Some(&app));
    }

    let heading = gtk::Label::new(Some(&format!("Open “{name}” ({type_desc}) with:")));
    heading.set_xalign(0.0);
    heading.set_wrap(true);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    // Row index -> app, for rows that are apps (headers map to None).
    let mut row_apps: Vec<Option<gio::AppInfo>> = Vec::new();
    for (title, apps) in [
        ("Recommended", &recommended),
        ("Other Applications", &other),
    ] {
        if apps.is_empty() {
            continue;
        }
        list.append(&section_header(title));
        row_apps.push(None);
        for app in apps {
            list.append(&app_row(app));
            row_apps.push(Some(app.clone()));
        }
    }
    let row_apps = Rc::new(row_apps);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    scroll.add_css_class("frame");

    let always = gtk::CheckButton::with_label(&format!("Always use for {type_desc}"));
    // A default for the generic binary type would apply to every file GIO
    // cannot identify; do not offer that.
    always.set_visible(!gio::content_type_is_unknown(&content_type));

    let cancel = gtk::Button::with_label("Cancel");
    let open = gtk::Button::with_label("Open");
    open.add_css_class("suggested-action");
    open.set_sensitive(false);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&cancel);
    buttons.append(&open);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    for m in [
        gtk::Widget::set_margin_top,
        gtk::Widget::set_margin_bottom,
        gtk::Widget::set_margin_start,
        gtk::Widget::set_margin_end,
    ] {
        m(root.upcast_ref(), 12);
    }
    root.append(&heading);
    root.append(&scroll);
    root.append(&always);
    root.append(&buttons);
    dialog.set_child(Some(&root));

    // Preselect the first app (usually the current default).
    if let Some(first) = row_apps
        .iter()
        .position(Option::is_some)
        .and_then(|i| list.row_at_index(i32::try_from(i).ok()?))
    {
        list.select_row(Some(&first));
        open.set_sensitive(true);
    }

    let selected_app = {
        let (list, row_apps) = (list.clone(), row_apps.clone());
        move || -> Option<gio::AppInfo> {
            let index = usize::try_from(list.selected_row()?.index()).ok()?;
            row_apps.get(index).cloned().flatten()
        }
    };

    let open_btn = open.clone();
    let sel = selected_app.clone();
    list.connect_row_selected(move |_, _| open_btn.set_sensitive(sel().is_some()));

    let launch = {
        let dialog = dialog.clone();
        let always = always.clone();
        move || {
            let Some(app) = selected_app() else { return };
            if always.is_active() {
                set_default_app(&app, &content_type, on_error.clone());
            }
            launch_with(&dialog, &app, &file, on_error.clone());
            dialog.close();
        }
    };
    let l = launch.clone();
    open.connect_clicked(move |_| l());
    let l = launch.clone();
    list.connect_row_activated(move |_, _| l());
    let d = dialog.clone();
    cancel.connect_clicked(move |_| d.close());

    let keys = gtk::EventControllerKey::new();
    let d = dialog.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            d.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    dialog.add_controller(keys);

    dialog.present();
    list.grab_focus();
}

fn launch_with(widget: &gtk::Window, app: &gio::AppInfo, file: &gio::File, on_error: ErrorSink) {
    let ctx = launch_context(widget);
    let (app, file) = (app.clone(), file.clone());
    glib::spawn_future_local(async move {
        let uri = file.uri();
        match app.launch_uris_future(&[uri.as_str()], Some(&ctx)).await {
            Ok(()) => tracing::info!(app = %app.display_name(), uri = %uri, "opened with"),
            Err(err) => on_error(format!(
                "{} could not open {}: {}",
                app.display_name(),
                file.parse_name(),
                err.message()
            )),
        }
    });
}

/// Writes the default to `~/.config/mimeapps.list`, in a worker thread.
fn set_default_app(app: &gio::AppInfo, content_type: &str, on_error: ErrorSink) {
    let Some(id) = app.id().map(|id| id.to_string()) else {
        return;
    };
    let content_type = content_type.to_owned();
    glib::spawn_future_local(async move {
        let ct = content_type.clone();
        let app_id = id.clone();
        let result = gio::spawn_blocking(move || -> Result<(), String> {
            let app = gio::AppInfo::all()
                .into_iter()
                .find(|a| a.id().as_deref() == Some(app_id.as_str()))
                .ok_or_else(|| format!("{app_id} is no longer installed"))?;
            app.set_as_default_for_type(&ct)
                .map_err(|e| e.message().to_owned())
        })
        .await;
        match result {
            Ok(Ok(())) => {
                tracing::info!(app = %id, content_type = %content_type, "set default app")
            }
            Ok(Err(msg)) => on_error(format!("Could not set default app: {msg}")),
            Err(_) => on_error("Could not set default app".to_owned()),
        }
    });
}
