//! `~/.config/zyft/config.toml`.
//!
//! Only a tiny TOML subset is needed (`key = value` lines with booleans and
//! strings), so it is parsed by hand instead of adding a TOML crate. Saving
//! rewrites only the changed key's line and keeps everything else (comments,
//! unknown keys) as the user wrote it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use gtk::{gio, glib};

use crate::view::list::{ViewMode, DEFAULT_GRID_ZOOM, DEFAULT_LIST_ZOOM, MAX_ZOOM};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub show_hidden: bool,
    /// Sidebar collapsed to its icons (the arrow above Trash).
    pub sidebar_collapsed: bool,
    /// Built-in places removed from the sidebar: `sidebar_hidden = "music,videos"`.
    pub sidebar_hidden: Vec<String>,
    /// Folder for windows opened without a PATH. `~` is expanded.
    pub start_dir: Option<PathBuf>,
    /// `view = "list"` or `"grid"`.
    pub view: ViewMode,
    /// `density = "compact"` packs list rows tighter; the default is
    /// comfortable.
    pub compact: bool,
    /// Zoom levels 0..=4 of each view.
    pub list_zoom: Option<u8>,
    pub grid_zoom: Option<u8>,
    /// Optional list columns shown: `columns = "type,owner"`.
    pub columns: Option<Vec<String>>,
    /// Look: `theme = "omarchy" | "system"`, `glass`, `icons = "prism" | "line" | "color"`.
    pub look: crate::theme::Settings,
}

/// View settings new windows start with: the config's, then whatever was
/// last chosen in any window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPrefs {
    pub mode: ViewMode,
    pub list_zoom: u8,
    pub grid_zoom: u8,
}

thread_local! {
    static VIEW_PREFS: Cell<ViewPrefs> = const {
        Cell::new(ViewPrefs {
            mode: ViewMode::List,
            list_zoom: DEFAULT_LIST_ZOOM,
            grid_zoom: DEFAULT_GRID_ZOOM,
        })
    };
}

thread_local! {
    static COLUMNS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Optional list columns new views show.
pub fn columns() -> Vec<String> {
    COLUMNS.with(|c| c.borrow().clone())
}

pub fn set_columns(columns: Vec<String>) {
    COLUMNS.with(|c| *c.borrow_mut() = columns);
}

/// Saves the shown optional columns (and uses them for new views).
pub fn save_columns(columns: Vec<String>, on_error: impl Fn(String) + 'static) {
    let value = format!("\"{}\"", columns.join(","));
    set_columns(columns);
    schedule_save("columns", value, on_error);
}

pub fn view_prefs() -> ViewPrefs {
    VIEW_PREFS.with(Cell::get)
}

pub fn set_view_prefs(prefs: ViewPrefs) {
    VIEW_PREFS.with(|p| p.set(prefs));
}

impl Config {
    pub fn view_prefs(&self) -> ViewPrefs {
        ViewPrefs {
            mode: self.view,
            list_zoom: self.list_zoom.unwrap_or(DEFAULT_LIST_ZOOM),
            grid_zoom: self.grid_zoom.unwrap_or(DEFAULT_GRID_ZOOM),
        }
    }
}

/// Expands a leading `~` to `home`.
fn expand_home(text: &str, home: &std::path::Path) -> PathBuf {
    if text == "~" {
        home.to_path_buf()
    } else if let Some(rest) = text.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(text)
    }
}

pub fn path() -> PathBuf {
    glib::user_config_dir().join("zyft").join("config.toml")
}

/// One small synchronous read, at startup. A missing file means defaults
/// (nothing is created); problems are logged and the defaults kept.
pub fn load() -> Config {
    let path = path();
    match std::fs::read(&path) {
        Ok(bytes) => {
            // A stray invalid byte should not throw away every setting: read
            // what can be read. (Saving refuses to touch such a file.)
            let text = String::from_utf8_lossy(&bytes);
            if matches!(text, std::borrow::Cow::Owned(_)) {
                tracing::warn!(path = %path.display(), "config is not valid UTF-8; reading it anyway");
            }
            let (config, warnings) = parse(&text);
            for w in warnings {
                tracing::warn!(path = %path.display(), "config: {w}");
            }
            config
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(err) => {
            tracing::warn!(path = %path.display(), "cannot read config, using defaults: {err}");
            Config::default()
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Value {
    Bool(bool),
    Str(String),
    Other(String),
}

/// Splits a `key = value` line. Ignores blank lines, comments and table
/// headers. Returns `None` for anything else.
fn split_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

fn parse_value(raw: &str) -> Value {
    if let Some(rest) = raw.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return Value::Str(rest[..end].to_owned());
        }
    }
    let bare = raw.split('#').next().unwrap_or("").trim();
    match bare {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        other => Value::Other(other.to_owned()),
    }
}

/// Parses the config text. Unknown keys are ignored (they may belong to a
/// newer version); keys inside `[tables]` are ignored. Returns warnings for
/// values of the wrong type.
pub fn parse(text: &str) -> (Config, Vec<String>) {
    parse_with_home(text, &glib::home_dir())
}

fn parse_with_home(text: &str, home: &std::path::Path) -> (Config, Vec<String>) {
    let mut config = Config::default();
    let mut warnings = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim_start().starts_with('[') {
            break; // only top-level keys are ours
        }
        let Some((key, raw)) = split_line(line) else {
            continue;
        };
        match key {
            "show_hidden" => match parse_value(raw) {
                Value::Bool(b) => config.show_hidden = b,
                _ => warnings.push(format!(
                    "line {}: show_hidden must be true or false, got {raw}",
                    n + 1
                )),
            },
            "sidebar_collapsed" => match parse_value(raw) {
                Value::Bool(b) => config.sidebar_collapsed = b,
                _ => warnings.push(format!(
                    "line {}: sidebar_collapsed must be true or false, got {raw}",
                    n + 1
                )),
            },
            "sidebar_hidden" => match parse_value(raw) {
                Value::Str(s) => {
                    config.sidebar_hidden.clear();
                    for key in s.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                        if crate::sidebar::PLACES.iter().any(|(k, _)| *k == key) {
                            config.sidebar_hidden.push(key.to_owned());
                        } else {
                            warnings.push(format!("line {}: unknown sidebar place {key}", n + 1));
                        }
                    }
                }
                _ => warnings.push(format!(
                    "line {}: sidebar_hidden must be a quoted list like \"music,videos\", got {raw}",
                    n + 1
                )),
            },
            "start_dir" => match parse_value(raw) {
                Value::Str(s) if !s.is_empty() => {
                    let path = expand_home(&s, home);
                    if path.is_absolute() {
                        config.start_dir = Some(path);
                    } else {
                        warnings.push(format!(
                            "line {}: start_dir must be an absolute path or start with ~",
                            n + 1
                        ));
                    }
                }
                _ => warnings.push(format!(
                    "line {}: start_dir must be a quoted path, got {raw}",
                    n + 1
                )),
            },
            "view" => match parse_value(raw) {
                Value::Str(s) if ViewMode::parse(&s).is_some() => {
                    config.view = ViewMode::parse(&s).unwrap_or_default();
                }
                _ => warnings.push(format!(
                    "line {}: view must be \"list\" or \"grid\", got {raw}",
                    n + 1
                )),
            },
            "density" => match parse_value(raw) {
                Value::Str(s) if s == "compact" || s == "comfortable" => {
                    config.compact = s == "compact";
                }
                _ => warnings.push(format!(
                    "line {}: density must be \"compact\" or \"comfortable\", got {raw}",
                    n + 1
                )),
            },
            "columns" => match parse_value(raw) {
                Value::Str(s) => {
                    let mut cols = Vec::new();
                    for c in s.split(',').map(str::trim).filter(|c| !c.is_empty()) {
                        if crate::view::list::OPTIONAL_COLUMNS
                            .iter()
                            .any(|(k, _, _)| *k == c)
                        {
                            cols.push(c.to_owned());
                        } else {
                            warnings.push(format!("line {}: unknown column {c}", n + 1));
                        }
                    }
                    config.columns = Some(cols);
                }
                _ => warnings.push(format!(
                    "line {}: columns must be a quoted list like \"type,owner\", got {raw}",
                    n + 1
                )),
            },
            "theme" => match parse_value(raw) {
                Value::Str(s) if s == "omarchy" || s == "system" => {
                    config.look.omarchy = s == "omarchy";
                }
                _ => warnings.push(format!(
                    "line {}: theme must be \"omarchy\" or \"system\", got {raw}",
                    n + 1
                )),
            },
            "glass" => match parse_value(raw) {
                Value::Bool(b) => config.look.glass = b,
                _ => warnings.push(format!(
                    "line {}: glass must be true or false, got {raw}",
                    n + 1
                )),
            },
            "icons" => match parse_value(raw) {
                Value::Str(s) if crate::theme::Icons::parse(&s).is_some() => {
                    config.look.icons = crate::theme::Icons::parse(&s).unwrap_or_default();
                }
                _ => warnings.push(format!(
                    "line {}: icons must be \"prism\", \"line\" or \"color\", got {raw}",
                    n + 1
                )),
            },
            "list_zoom" | "grid_zoom" => {
                let level = match parse_value(raw) {
                    Value::Other(v) => v.parse::<u8>().ok().filter(|l| *l <= MAX_ZOOM),
                    _ => None,
                };
                match level {
                    Some(l) if key == "list_zoom" => config.list_zoom = Some(l),
                    Some(l) => config.grid_zoom = Some(l),
                    None => warnings.push(format!(
                        "line {}: {key} must be a number from 0 to {MAX_ZOOM}, got {raw}",
                        n + 1
                    )),
                }
            }
            _ => {}
        }
    }
    (config, warnings)
}

/// The ` # comment` after a value on a `key = value` line, with the spacing
/// before it, if any.
fn trailing_comment(line: &str) -> Option<&str> {
    let (_, value) = line.split_once('=')?;
    let search_from = match value.trim_start().strip_prefix('"') {
        // Skip over a quoted string, which may itself contain '#'.
        Some(rest) => {
            let open = value.len() - rest.len();
            open + rest.find('"')? + 1
        }
        None => 0,
    };
    let hash = search_from + value[search_from..].find('#')?;
    let start = value[..hash].trim_end().len();
    Some(&value[start..])
}

/// Returns `text` with `key = value` set: the first top-level line for `key`
/// is replaced, or the line is added after the other top-level keys.
pub fn set_value(text: &str, key: &str, value: &str) -> String {
    let new_line = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let first_table = lines
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .unwrap_or(lines.len());
    if let Some(i) = lines[..first_table]
        .iter()
        .position(|l| split_line(l).is_some_and(|(k, _)| k == key))
    {
        lines[i] = match trailing_comment(&lines[i]) {
            Some(comment) => format!("{new_line}{comment}"),
            None => new_line,
        };
    } else {
        lines.insert(first_table, new_line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Blocking: updates keys in the config file, atomically (temp file, then
/// rename; a symlinked config stays a symlink). Creates `~/.config/zyft/`
/// if needed.
fn write_keys(values: &BTreeMap<&'static str, String>) -> std::io::Result<()> {
    let path = path();
    let mut text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    for (key, value) in values {
        text = set_value(&text, key, value);
    }
    zyft::ops::files::write_atomic(&path, text.as_bytes())
}

thread_local! {
    static PENDING: RefCell<BTreeMap<&'static str, String>> = const { RefCell::new(BTreeMap::new()) };
    static SAVE_SCHEDULED: Cell<bool> = const { Cell::new(false) };
}

/// Saves `key = value` shortly: rapid changes cause one write. The write
/// runs in a worker thread; `on_error` gets a user-visible message.
pub fn schedule_save(key: &'static str, value: String, on_error: impl Fn(String) + 'static) {
    PENDING.with(|p| p.borrow_mut().insert(key, value));
    if SAVE_SCHEDULED.with(|s| s.replace(true)) {
        return;
    }
    glib::timeout_add_local_once(Duration::from_millis(300), move || {
        SAVE_SCHEDULED.with(|s| s.set(false));
        let values = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || write_keys(&values).map(|()| values)).await;
            match result {
                Ok(Ok(values)) => tracing::debug!(?values, "config saved"),
                Ok(Err(err)) => on_error(format!(
                    "Could not save settings to {}: {err}",
                    path().display()
                )),
                Err(_) => on_error("Could not save settings".to_owned()),
            }
        });
    });
}

/// Saves `show_hidden` from the app-wide `show-hidden` action state.
pub fn schedule_save_show_hidden(app: &gtk::Application, on_error: impl Fn(String) + 'static) {
    schedule_save("show_hidden", show_hidden_state(app).to_string(), on_error);
}

/// Saves the view settings.
pub fn save_view_prefs(prefs: ViewPrefs, on_error: impl Fn(String) + Clone + 'static) {
    set_view_prefs(prefs);
    schedule_save(
        "view",
        format!("\"{}\"", prefs.mode.as_str()),
        on_error.clone(),
    );
    schedule_save("list_zoom", prefs.list_zoom.to_string(), on_error.clone());
    schedule_save("grid_zoom", prefs.grid_zoom.to_string(), on_error);
}

/// Current state of the app-wide `show-hidden` action.
pub fn show_hidden_state(app: &gtk::Application) -> bool {
    use gtk::prelude::*;
    app.action_state("show-hidden")
        .and_then(|v| v.get::<bool>())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_missing_keys_are_defaults() {
        assert_eq!(parse("").0, Config::default());
        assert_eq!(parse("# just a comment\n\n").0, Config::default());
        assert_eq!(parse("future_key = 3\n").0, Config::default());
    }

    #[test]
    fn parses_start_dir() {
        let home = std::path::Path::new("/home/u");
        let p = |t: &str| parse_with_home(t, home);
        assert_eq!(
            p("start_dir = \"~/Downloads\"").0.start_dir,
            Some("/home/u/Downloads".into())
        );
        assert_eq!(p("start_dir = \"~\"").0.start_dir, Some("/home/u".into()));
        assert_eq!(
            p("start_dir = \"/tmp\" # x").0.start_dir,
            Some("/tmp".into())
        );
        let (c, w) = p("start_dir = \"relative\"");
        assert_eq!((c.start_dir, w.len()), (None, 1));
        let (c, w) = p("start_dir = 3");
        assert_eq!((c.start_dir, w.len()), (None, 1));
    }

    #[test]
    fn parses_view_settings() {
        let (c, w) = parse("view = \"grid\"\nlist_zoom = 2\ngrid_zoom = 4 # big\n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            (c.view, c.list_zoom, c.grid_zoom),
            (ViewMode::Grid, Some(2), Some(4))
        );
        let (c, w) = parse("view = \"tiles\"\ngrid_zoom = 9\nlist_zoom = \"1\"\n");
        assert_eq!(w.len(), 3);
        assert_eq!(
            (c.view, c.list_zoom, c.grid_zoom),
            (ViewMode::List, None, None)
        );
    }

    #[test]
    fn parses_density() {
        assert!(parse("density = \"compact\"").0.compact);
        assert!(!parse("density = \"comfortable\"").0.compact);
        let (c, w) = parse("density = \"tight\"");
        assert_eq!((c.compact, w.len()), (false, 1));
    }

    #[test]
    fn parses_sidebar_hidden() {
        let (c, w) = parse("sidebar_hidden = \"music, videos,bogus\"\n");
        assert_eq!(
            c.sidebar_hidden,
            vec!["music".to_owned(), "videos".to_owned()]
        );
        assert_eq!(w.len(), 1);
        assert!(parse("").0.sidebar_hidden.is_empty());
    }

    #[test]
    fn parses_columns() {
        let (c, w) = parse("columns = \"type, permissions,bogus\"\n");
        assert_eq!(
            c.columns,
            Some(vec!["type".to_owned(), "permissions".to_owned()])
        );
        assert_eq!(w.len(), 1);
        assert_eq!(parse("").0.columns, None);
    }

    #[test]
    fn parses_look() {
        let (c, w) = parse("theme = \"system\"\nglass = false\nicons = \"color\"\n");
        assert!(w.is_empty());
        assert!(!c.look.omarchy && !c.look.glass && c.look.icons == crate::theme::Icons::Color);
        let d = parse("").0.look;
        assert!(d.omarchy && d.glass && d.icons == crate::theme::Icons::Prism);
        assert_eq!(parse("theme = \"neon\"").1.len(), 1);
    }

    #[test]
    fn parses_show_hidden() {
        assert!(parse("show_hidden = true").0.show_hidden);
        assert!(parse("sidebar_collapsed = true").0.sidebar_collapsed);
        assert!(!parse("sidebar_collapsed = false").0.sidebar_collapsed);
        assert_eq!(parse("sidebar_collapsed = 1").1.len(), 1);
        assert!(
            parse("  show_hidden=true   # trailing comment")
                .0
                .show_hidden
        );
        assert!(!parse("show_hidden = false\n").0.show_hidden);
    }

    #[test]
    fn wrong_type_warns_and_keeps_default() {
        let (config, warnings) = parse("show_hidden = \"yes\"\n");
        assert!(!config.show_hidden);
        assert_eq!(warnings.len(), 1);
        let (_, warnings) = parse("show_hidden = 1\n");
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn keys_inside_tables_are_ignored() {
        let (config, _) = parse("[other]\nshow_hidden = true\n");
        assert!(!config.show_hidden);
    }

    #[test]
    fn set_value_replaces_in_place_and_keeps_the_rest() {
        let text = "# my settings\nshow_hidden = false   # was off\nsort = \"name\"\n";
        assert_eq!(
            set_value(text, "show_hidden", "true"),
            "# my settings\nshow_hidden = true   # was off\nsort = \"name\"\n"
        );
        // A '#' inside a quoted value is not a comment.
        assert_eq!(
            set_value("start_dir = \"~/a#b\" # note\n", "start_dir", "\"/x\""),
            "start_dir = \"/x\" # note\n"
        );
        assert_eq!(
            set_value("start_dir = \"~/a#b\"\n", "start_dir", "\"/x\""),
            "start_dir = \"/x\"\n"
        );
    }

    #[test]
    fn set_value_appends_before_tables() {
        assert_eq!(set_value("", "show_hidden", "true"), "show_hidden = true\n");
        assert_eq!(
            set_value("sort = \"name\"\n[extra]\nx = 1\n", "show_hidden", "true"),
            "sort = \"name\"\nshow_hidden = true\n[extra]\nx = 1\n"
        );
        // A key with the same name inside a table is not ours.
        assert_eq!(
            set_value("[t]\nshow_hidden = false\n", "show_hidden", "true"),
            "show_hidden = true\n[t]\nshow_hidden = false\n"
        );
    }

    #[test]
    fn round_trip() {
        let text = set_value("", "show_hidden", "true");
        assert!(parse(&text).0.show_hidden);
        let text = set_value(&text, "show_hidden", "false");
        assert!(!parse(&text).0.show_hidden);
        assert_eq!(text, "show_hidden = false\n");
    }
}
