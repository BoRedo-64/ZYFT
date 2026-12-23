//! ZYFT: a fast, lightweight GTK4 file manager.
//!
//! App setup: single instance (`dev.zyft.Zyft`), `--daemon` resident mode,
//! command line handling and global keybindings.

mod anim;
mod art;
mod clipboard;
mod config;
mod dialogs;
mod history;
mod open_with;
mod peek;
mod places;
mod properties;
mod recent;
mod search;
mod sidebar;
mod stats;
mod theme;
mod thumbs;
mod undo;
mod view;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use gtk::prelude::*;
use gtk::{gio, glib};
use tracing_subscriber::EnvFilter;

pub const APP_ID: &str = "dev.zyft.Zyft";

const USAGE: &str = "\
Usage: zyft [--daemon] [PATH...]

  PATH           Folder(s) or URI(s) to open, one window each (default:
                 start_dir from the config, or $HOME). A file opens its
                 folder with the file selected.
  --daemon       Start a hidden resident instance so later windows open instantly
  -V, --version  Show the version
  -h, --help     Show this help
";

/// Taken as the very first thing in `main`, used for the cold `startup_ms`.
static PROCESS_START: OnceLock<Instant> = OnceLock::new();
/// Set once the daemon hold is taken, so a second `--daemon` is a no-op.
static DAEMON_HELD: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// `start_dir` from the config, read once at startup.
    static START_DIR: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

fn main() -> glib::ExitCode {
    PROCESS_START.get_or_init(Instant::now);

    // Validate options locally so errors and help print in the caller's terminal,
    // before anything is forwarded to a running instance.
    for arg in std::env::args_os().skip(1) {
        if arg == "--" {
            break; // everything after is a path
        }
        match arg.to_str() {
            Some("--daemon") => {}
            Some("-h" | "--help") => {
                print!("{USAGE}");
                return glib::ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("zyft {}", env!("CARGO_PKG_VERSION"));
                return glib::ExitCode::SUCCESS;
            }
            Some(opt) if opt.starts_with('-') && opt.len() > 1 => {
                eprint!("zyft: unknown option '{opt}'\n\n{USAGE}");
                return glib::ExitCode::FAILURE;
            }
            _ => {}
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    app.connect_startup(|app| {
        // One small read; a missing file means defaults.
        let config = config::load();
        let show_hidden =
            gio::SimpleAction::new_stateful("show-hidden", None, &config.show_hidden.to_variant());
        app.add_action(&show_hidden);
        // List row spacing (☰ > Compact / Comfortable), the same everywhere.
        let density = gio::SimpleAction::new_stateful(
            "density",
            Some(glib::VariantTy::STRING),
            &if config.compact {
                "compact"
            } else {
                "comfortable"
            }
            .to_variant(),
        );
        view::list::set_density(config.compact);
        density.connect_activate(|action, value| {
            let Some(value) = value.and_then(|v| v.get::<String>()) else {
                return;
            };
            if action.state().and_then(|s| s.get::<String>()).as_deref() == Some(&value) {
                return;
            }
            action.set_state(&value.to_variant());
            view::list::set_density(value == "compact");
            config::schedule_save("density", format!("\"{value}\""), |msg| {
                tracing::warn!("{msg}");
            });
        });
        app.add_action(&density);
        config::set_view_prefs(config.view_prefs());
        config::set_columns(config.columns.clone().unwrap_or_default());
        sidebar::set_collapsed(config.sidebar_collapsed);
        sidebar::set_hidden(config.sidebar_hidden.clone());
        theme::install(config.look);
        // The logo (installed by `make install` into the hicolor theme).
        gtk::Window::set_default_icon_name(APP_ID);
        START_DIR.with(|d| d.replace(config.start_dir));
        app.set_accels_for_action("win.toggle-hidden", &["<Control>h"]);

        app.set_accels_for_action("win.edit-location", &["<Control>l"]);
        app.set_accels_for_action("win.back", &["<Alt>Left", "Back"]);
        app.set_accels_for_action("win.forward", &["<Alt>Right", "Forward"]);
        // Backspace for "up" lives on the file list only (see window.rs).
        app.set_accels_for_action("win.up", &["<Alt>Up"]);
        app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);

        // File operations. In a text field (search, path, rename) its own
        // editing keys win: see `text_fields_first` in window/tabs.rs.
        app.set_accels_for_action("win.copy", &["<Control>c"]);
        app.set_accels_for_action("win.cut", &["<Control>x"]);
        app.set_accels_for_action("win.paste", &["<Control>v"]);
        app.set_accels_for_action("win.rename", &["F2"]);
        app.set_accels_for_action("win.trash", &["Delete", "KP_Delete"]);
        app.set_accels_for_action("win.undo", &["<Control>z"]);
        app.set_accels_for_action("win.redo", &["<Control><Shift>z", "<Control>y"]);
        app.set_accels_for_action("win.new-folder", &["<Control><Shift>n"]);
        app.set_accels_for_action("win.copy-path", &["<Control><Shift>c"]);

        // View: list or icons, zoom.
        app.set_accels_for_action("win.search", &["<Control>f"]);
        app.set_accels_for_action("win.stats", &["<Control><Shift>d"]);
        app.set_accels_for_action("win.bookmark", &["<Control>d"]);
        app.set_accels_for_action("win.properties", &["<Control>i", "<Alt>Return"]);

        // Tabs and windows.
        app.set_accels_for_action("win.new-tab", &["<Control>t"]);
        app.set_accels_for_action("win.close-tab", &["<Control>w"]);
        app.set_accels_for_action("win.next-tab", &["<Control>Page_Down", "<Control>Tab"]);
        app.set_accels_for_action(
            "win.previous-tab",
            &["<Control>Page_Up", "<Control><Shift>ISO_Left_Tab"],
        );
        app.set_accels_for_action("win.new-window", &["<Control>n"]);
        app.set_accels_for_action("win.split-view", &["F3"]);
        app.set_accels_for_action("win.select-pattern", &["<Control>s"]);
        for n in 1..=9 {
            app.set_accels_for_action(&format!("win.goto-tab({n})"), &[&format!("<Alt>{n}")]);
        }
        app.set_accels_for_action("win.view-mode::list", &["<Control>1"]);
        app.set_accels_for_action("win.view-mode::grid", &["<Control>2"]);
        app.set_accels_for_action(
            "win.zoom-in",
            &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
        );
        app.set_accels_for_action("win.zoom-out", &["<Control>minus", "<Control>KP_Subtract"]);
        app.set_accels_for_action("win.zoom-reset", &["<Control>0", "<Control>KP_0"]);
    });
    app.connect_command_line(on_command_line);

    app.run()
}

/// Runs in the primary instance, for its own command line and for every
/// command line forwarded over D-Bus by later `zyft` invocations.
fn on_command_line(app: &gtk::Application, cmd: &gio::ApplicationCommandLine) -> glib::ExitCode {
    let received = Instant::now();
    let mut daemon = false;
    let mut targets: Vec<gio::File> = Vec::new();
    let mut only_paths = false;

    for arg in cmd.arguments().iter().skip(1) {
        if !only_paths && arg == "--" {
            only_paths = true;
        } else if !only_paths && arg.to_str() == Some("--daemon") {
            daemon = true;
        } else {
            // Options were validated in `main`. Paths are resolved against
            // the caller's working directory, also when forwarded.
            targets.push(cmd.create_file_for_arg(arg));
        }
    }

    if daemon {
        if !DAEMON_HELD.swap(true, Ordering::SeqCst) {
            // Keep the process alive forever, even with no windows open.
            std::mem::forget(app.hold());
            tracing::info!("daemon mode: holding application");
        }
        return glib::ExitCode::SUCCESS;
    }

    if targets.is_empty() {
        targets.push(gio::File::for_path(default_dir()));
    }
    let (start, kind) = if cmd.is_remote() {
        (received, window::StartKind::Warm)
    } else {
        (
            PROCESS_START.get().copied().unwrap_or(received),
            window::StartKind::Cold,
        )
    };
    for location in targets {
        // A local file (not a folder): open its folder with it selected.
        let is_file = location.is_native()
            && !matches!(
                location.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE),
                gio::FileType::Directory | gio::FileType::Unknown
            );
        if is_file {
            window::ZyftWindow::open_selecting(app, &location, start, kind);
        } else {
            window::ZyftWindow::open(app, location, start, kind);
        }
    }
    glib::ExitCode::SUCCESS
}

/// Folder for a window opened without a PATH: `start_dir` from the config
/// if it is a folder, else `$HOME`.
fn default_dir() -> std::path::PathBuf {
    let home = glib::home_dir();
    match START_DIR.with(|d| d.borrow().clone()) {
        Some(dir) if dir.is_dir() => dir,
        Some(dir) => {
            tracing::warn!(
                start_dir = %dir.display(),
                "start_dir is not a folder; opening the home folder"
            );
            home
        }
        None => home,
    }
}
