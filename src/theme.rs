//! "Prism", ZYFT's look on Omarchy: the colors come from the current
//! Omarchy theme (`~/.local/state/omarchy/current/theme/colors.toml`) and
//! follow theme changes live, without a restart.
//!
//! - Glass: the main window follows Omarchy's window transparency (Opaque,
//!   Transparent or Glassy, live), with a faint glow of the theme's accent
//!   in the corner.
//! - The palette becomes a map of the folder: line icons colored by kind
//!   (folders in the accent, images magenta, video red, audio green,
//!   archives orange, code cyan, documents yellow, programs bright green).
//! - Pills: the selection, the active place and the current path segment
//!   are soft accent pills; everything else stays out of the way.
//!
//! `theme = "system"` in the config turns all of it off (plain GTK theme);
//! `glass = false` keeps the window opaque whatever Omarchy's mode; `icons = "color"` keeps the
//! icon theme's full-color icons.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// Kind of item, for its icon color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Archive,
    Code,
    Document,
    Program,
    Other,
}

impl Kind {
    /// All kinds, in the order the composition bar shows them.
    pub const ALL: [Kind; 9] = [
        Kind::Folder,
        Kind::Document,
        Kind::Code,
        Kind::Image,
        Kind::Video,
        Kind::Audio,
        Kind::Archive,
        Kind::Program,
        Kind::Other,
    ];

    /// The kind of a listed item.
    pub fn of_info(info: &gio::FileInfo) -> Kind {
        let ct = info
            .attribute_string("standard::fast-content-type")
            .unwrap_or_default();
        Kind::of(&ct, info.file_type() == gio::FileType::Directory)
    }

    /// Plural name, for counts.
    pub fn plural(self, n: usize) -> &'static str {
        let one = n == 1;
        match self {
            Kind::Folder => {
                if one {
                    "folder"
                } else {
                    "folders"
                }
            }
            Kind::Image => {
                if one {
                    "image"
                } else {
                    "images"
                }
            }
            Kind::Video => {
                if one {
                    "video"
                } else {
                    "videos"
                }
            }
            Kind::Audio => {
                if one {
                    "audio file"
                } else {
                    "audio files"
                }
            }
            Kind::Archive => {
                if one {
                    "archive"
                } else {
                    "archives"
                }
            }
            Kind::Code => {
                if one {
                    "code file"
                } else {
                    "code files"
                }
            }
            Kind::Document => {
                if one {
                    "document"
                } else {
                    "documents"
                }
            }
            Kind::Program => {
                if one {
                    "program"
                } else {
                    "programs"
                }
            }
            Kind::Other => {
                if one {
                    "other file"
                } else {
                    "other files"
                }
            }
        }
    }

    pub fn of(content_type: &str, is_dir: bool) -> Kind {
        if is_dir {
            return Kind::Folder;
        }
        let ct = content_type;
        let (top, sub) = ct.split_once('/').unwrap_or((ct, ""));
        match top {
            "inode" if sub == "directory" => return Kind::Folder,
            "image" => return Kind::Image,
            "video" => return Kind::Video,
            "audio" => return Kind::Audio,
            _ => {}
        }
        const ARCHIVES: &[&str] = &[
            "application/zip",
            "application/gzip",
            "application/zstd",
            "application/x-tar",
            "application/x-xz",
            "application/x-bzip",
            "application/x-bzip2",
            "application/x-7z-compressed",
            "application/vnd.rar",
            "application/x-rar",
            "application/x-rar-compressed",
            "application/x-cd-image",
            "application/x-iso9660-image",
            "application/vnd.debian.binary-package",
            "application/x-rpm",
            "application/java-archive",
        ];
        if ARCHIVES.contains(&ct) || sub.contains("compressed") || sub.ends_with("-tar") {
            return Kind::Archive;
        }
        const PROGRAMS: &[&str] = &[
            "application/x-executable",
            "application/x-pie-executable",
            "application/x-sharedlib",
            "application/x-desktop",
            "application/vnd.appimage",
            "application/x-ms-dos-executable",
        ];
        if PROGRAMS.contains(&ct) {
            return Kind::Program;
        }
        let document = ct == "application/pdf"
            || ct == "application/rtf"
            || ct == "application/epub+zip"
            || ct == "application/msword"
            || ct == "text/plain"
            || ct == "text/markdown"
            || ct.starts_with("application/vnd.oasis.opendocument")
            || ct.starts_with("application/vnd.openxmlformats-officedocument")
            || ct.starts_with("application/vnd.ms-");
        if document {
            return Kind::Document;
        }
        let code = top == "text"
            || sub.starts_with("x-")
                && (sub.ends_with("script") || sub.contains("source") || sub.ends_with("src"))
            || matches!(
                ct,
                "application/json"
                    | "application/xml"
                    | "application/javascript"
                    | "application/toml"
                    | "application/yaml"
                    | "application/x-yaml"
                    | "application/sql"
            );
        if code {
            return Kind::Code;
        }
        Kind::Other
    }

    /// One line icon per kind, so every item is drawn in the same style
    /// (many specific types have no line icon in the icon theme). None for
    /// folders, which keep theirs (Documents, Music, ...).
    pub fn icon_name(self) -> Option<&'static str> {
        Some(match self {
            Kind::Folder => return None,
            Kind::Image => "image-x-generic-symbolic",
            Kind::Video => "video-x-generic-symbolic",
            Kind::Audio => "audio-x-generic-symbolic",
            Kind::Archive => "package-x-generic-symbolic",
            Kind::Code => "utilities-terminal-symbolic",
            Kind::Document => "x-office-document-symbolic",
            Kind::Program => "application-x-executable-symbolic",
            Kind::Other => "text-x-generic-symbolic",
        })
    }

    /// CSS class of icons of this kind.
    pub fn css_class(self) -> &'static str {
        match self {
            Kind::Folder => "zy-k-folder",
            Kind::Image => "zy-k-image",
            Kind::Video => "zy-k-video",
            Kind::Audio => "zy-k-audio",
            Kind::Archive => "zy-k-archive",
            Kind::Code => "zy-k-code",
            Kind::Document => "zy-k-doc",
            Kind::Program => "zy-k-exec",
            Kind::Other => "zy-k-file",
        }
    }
}

/// How files and folders are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Icons {
    /// ZYFT's own drawings (`art`), the default.
    #[default]
    Prism,
    /// Line icons colored by kind.
    Line,
    /// The icon theme's full-color icons.
    Color,
}

impl Icons {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "prism" => Some(Icons::Prism),
            "line" => Some(Icons::Line),
            "color" => Some(Icons::Color),
            _ => None,
        }
    }
}

/// Red, green, blue from 0 to 1.
pub type Rgb = [f64; 3];

/// The palette as numbers, for drawing.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    kinds: [Rgb; Kind::ALL.len()],
    bg: Rgb,
}

impl Colors {
    pub fn kind(&self, kind: Kind) -> Rgb {
        let i = Kind::ALL.iter().position(|k| *k == kind).unwrap_or(0);
        self.kinds[i]
    }

    pub fn bg(&self) -> Rgb {
        self.bg
    }

    fn of(p: &Palette) -> Self {
        let get = |name: &str, fb: &[&str]| rgb(&p.get(name, fb));
        let (fg, bg) = (get("foreground", &[]), get("background", &[]));
        Colors {
            kinds: Kind::ALL.map(|k| match k {
                Kind::Folder => get("accent", &[]),
                Kind::Image => get("magenta", &["accent"]),
                Kind::Video => get("red", &["accent"]),
                Kind::Audio => get("green", &["accent"]),
                Kind::Archive => get("orange", &["yellow", "accent"]),
                Kind::Code => get("cyan", &["blue", "accent"]),
                Kind::Document => get("yellow", &["accent"]),
                Kind::Program => get("bright_green", &["green", "accent"]),
                Kind::Other => std::array::from_fn(|i| (fg[i] + bg[i]) / 2.0),
            }),
            bg,
        }
    }
}

/// `#rrggbb` as numbers.
fn rgb(hex: &str) -> Rgb {
    let h = hex.trim_start_matches('#');
    std::array::from_fn(|i| {
        h.get(2 * i..2 * i + 2)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .map_or(0.0, |v| f64::from(v) / 255.0)
    })
}

/// Theme settings from the ZYFT config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Use the Omarchy palette (`theme = "omarchy"`, the default).
    pub omarchy: bool,
    /// See-through window (`glass`, default true).
    pub glass: bool,
    /// How items are drawn (`icons`).
    pub icons: Icons,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            omarchy: true,
            glass: true,
            icons: Icons::Prism,
        }
    }
}

/// The theme's colors (`#rrggbb` values by name) and light/dark mode
/// (GTK's own color scheme is set by Omarchy itself).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Palette {
    colors: HashMap<String, String>,
    pub dark: bool,
}

impl Palette {
    /// Parses Omarchy's `colors.toml`: `name = "#rrggbb"` lines and
    /// `mode = "dark"`. None without at least background, foreground and
    /// accent.
    pub fn parse(text: &str) -> Option<Palette> {
        let mut colors = HashMap::new();
        let mut dark = true;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            let value = match value.strip_prefix('"').or_else(|| value.strip_prefix('\'')) {
                Some(rest) => rest.split(['"', '\'']).next().unwrap_or(""),
                None => value.split_whitespace().next().unwrap_or(""),
            };
            if key == "mode" {
                dark = value != "light";
            } else if is_hex_color(value)
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                colors.insert(key.to_owned(), value.to_ascii_lowercase());
            }
        }
        ["background", "foreground", "accent"]
            .iter()
            .all(|k| colors.contains_key(*k))
            .then_some(Palette { colors, dark })
    }

    /// A color by name, else the first of `fallbacks` that exists.
    fn get(&self, name: &str, fallbacks: &[&str]) -> String {
        std::iter::once(name)
            .chain(fallbacks.iter().copied())
            .find_map(|k| self.colors.get(k))
            .cloned()
            .unwrap_or_else(|| self.colors["foreground"].clone())
    }
}

/// `hex` with the same hue, made vivid for the background tint: muted
/// palettes (a rose grey, a lavender) become coral, violet. Greys stay grey.
fn vivid(hex: &str, dark: bool) -> String {
    let h = hex.trim_start_matches('#');
    let ch = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0;
    if h.len() < 6 {
        return hex.to_string();
    }
    let (r, g, b) = (ch(0), ch(2), ch(4));
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    if s < 0.06 {
        return format!("#{}", &h[..6]);
    }
    let hue = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    let s = s.max(0.62);
    let l = if dark {
        l.clamp(0.52, 0.64)
    } else {
        l.clamp(0.45, 0.58)
    };
    // HSL back to RGB.
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((hue / 60.0).rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match (hue / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", to(r), to(g), to(b))
}

fn is_hex_color(v: &str) -> bool {
    let hex = v.strip_prefix('#').unwrap_or("");
    matches!(hex.len(), 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// Omarchy's window transparency (`omarchy-hyprland-window-transparency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transparency {
    /// Every window solid.
    Opaque,
    /// The default: file managers such as Nautilus barely see-through.
    Transparent,
    /// Hyprland fades every window itself (and blurs behind it).
    Glassy,
}

impl Transparency {
    /// The mode from the toggle files Omarchy keeps in `toggles_dir`.
    fn read(toggles_dir: &std::path::Path) -> Self {
        if toggles_dir.join("window-opaque.lua").exists() {
            Transparency::Opaque
        } else if toggles_dir.join("window-glassy.lua").exists() {
            Transparency::Glassy
        } else {
            Transparency::Transparent
        }
    }
}

/// The stylesheet for `palette`. `glass` is Omarchy's window transparency,
/// or None for an opaque window (`glass = false`).
pub fn css(p: &Palette, glass: Option<Transparency>) -> String {
    let c = |name: &str, fb: &[&str]| p.get(name, fb);
    let colors = [
        ("zy_bg", c("background", &[])),
        ("zy_bg_dark", c("dark_background", &["background"])),
        (
            "zy_bg_darker",
            c("darker_background", &["dark_background", "background"]),
        ),
        (
            "zy_bg_light",
            c("lighter_background", &["selection", "background"]),
        ),
        ("zy_fg", c("foreground", &[])),
        ("zy_accent", c("accent", &[])),
        ("zy_red", c("red", &["accent"])),
        ("zy_green", c("green", &["accent"])),
        ("zy_yellow", c("yellow", &["accent"])),
        ("zy_orange", c("orange", &["yellow", "accent"])),
        ("zy_blue", c("blue", &["accent"])),
        ("zy_magenta", c("magenta", &["accent"])),
        ("zy_cyan", c("cyan", &["blue", "accent"])),
        ("zy_bright_green", c("bright_green", &["green", "accent"])),
    ];
    let mut out = String::with_capacity(8192);
    for (name, value) in &colors {
        out.push_str(&format!("@define-color {name} {value};\n"));
    }
    // Secondary text is mixed from the theme's own foreground and
    // background rather than taken from its "muted" color, which some
    // themes make too dark to read: this way it always has contrast.
    // The window's color: the theme background tinted with its accent made
    // vivid, so near-black and muted themes get some color.
    let tint = vivid(&c("accent", &[]), p.dark);
    out.push_str(&format!(
        "@define-color zy_tint {tint};\n@define-color zy_base mix(@zy_bg, @zy_tint, {});\n",
        if p.dark { 0.12 } else { 0.08 }
    ));
    out.push_str(
        "@define-color zy_fg_dim mix(@zy_fg, @zy_bg, 0.22);\n\
         @define-color zy_muted mix(@zy_fg, @zy_bg, 0.42);\n",
    );
    // GTK's own named colors, so stock widgets (entries, dialogs, menus,
    // checkboxes) follow the palette too.
    out.push_str(
        "@define-color accent_color @zy_accent;
@define-color accent_bg_color @zy_accent;
@define-color accent_fg_color @zy_bg;
@define-color window_bg_color @zy_bg;
@define-color window_fg_color @zy_fg;
@define-color view_bg_color @zy_bg;
@define-color view_fg_color @zy_fg;
@define-color headerbar_bg_color @zy_bg;
@define-color headerbar_fg_color @zy_fg;
@define-color popover_bg_color @zy_bg_dark;
@define-color popover_fg_color @zy_fg;
@define-color dialog_bg_color @zy_bg;
@define-color dialog_fg_color @zy_fg;
@define-color card_bg_color alpha(@zy_fg, 0.04);
@define-color sidebar_bg_color @zy_bg;
@define-color theme_bg_color @zy_bg;
@define-color theme_fg_color @zy_fg;
@define-color theme_base_color @zy_bg;
@define-color theme_text_color @zy_fg;
@define-color theme_selected_bg_color alpha(@zy_accent, 0.35);
@define-color theme_selected_fg_color @zy_fg;
@define-color borders alpha(@zy_fg, 0.08);
",
    );
    // Transparent matches the opacity Omarchy gives Nautilus and Folio
    // (focused, then unfocused). Under Glassy, Hyprland already fades the
    // whole window like every other one, so the background stays solid.
    let (window_bg, backdrop_bg) = match glass {
        Some(Transparency::Transparent) => ("alpha(@zy_base, 0.985)", "alpha(@zy_base, 0.96)"),
        _ => ("@zy_base", "@zy_base"),
    };
    out.push_str(&format!(
        "window {{ background-color: @zy_bg; color: @zy_fg; }}
window.zyft:backdrop {{ background-color: {backdrop_bg}; }}
window.zyft {{
  background-color: {window_bg};
  transition: background-color 500ms ease, color 500ms ease;
}}
"
    ));
    out.push_str(STATIC_CSS);
    out
}

/// Rules that only use the `@zy_*` colors.
const STATIC_CSS: &str = r#"
/* Header: no bar, the path floats in the glass. */
window.zyft headerbar {
  background: transparent; box-shadow: none; border: none;
  color: @zy_fg; min-height: 46px;
}
/* Header buttons: small, round and see-through, kept off the window's
   top edge; only hover and the active view show a soft circle / pill. */
window.zyft headerbar button {
  min-width: 34px; min-height: 34px; padding: 0; margin: 0;
  border-radius: 999px; border: none; box-shadow: none;
  background: transparent; color: @zy_fg_dim;
  transition: background-color 150ms ease, color 150ms ease;
}
window.zyft headerbar .linked { background: transparent; }
window.zyft headerbar .linked > button { border-radius: 999px; margin-right: 2px; }
window.zyft headerbar button:hover { background: alpha(@zy_fg, 0.09); color: @zy_fg; }
window.zyft headerbar button:disabled { color: alpha(@zy_fg, 0.25); background: transparent; }
window.zyft headerbar button:checked { background: alpha(@zy_accent, 0.22); color: @zy_fg; }
window.zyft headerbar .zyft-crumbs button { margin: 8px 0; min-width: 0; min-height: 28px; padding: 0 10px; }
.zyft-crumbs button {
  border-radius: 999px; padding: 2px 10px; min-height: 26px;
  color: @zy_fg_dim; transition: all 160ms ease;
}
.zyft-crumbs button:hover { background: alpha(@zy_fg, 0.07); color: @zy_fg; }
.zyft-crumbs button.zyft-crumb-current {
  background: alpha(@zy_accent, 0.20); color: @zy_fg;
  box-shadow: inset 0 0 0 1px alpha(@zy_accent, 0.35);
}
.zyft-crumbs .zyft-crumb-current image { color: @zy_accent; }
.zyft-crumbs .zyft-crumb-sep { color: alpha(@zy_muted, 0.45); margin: 0 1px; }

/* Everything inside the window is see-through. */
window.zyft scrolledwindow, window.zyft viewport, window.zyft columnview,
window.zyft listview, window.zyft gridview, window.zyft stack,
window.zyft notebook, window.zyft notebook > stack,
window.zyft searchbar > revealer > box { background: transparent; }
/* GTK 4.16+ Adwaita colors views through its own CSS variables, which
   @define-color does not reach: with a light system setting, names in a
   dark theme came out black. */
window.zyft .view, window.zyft columnview, window.zyft listview,
window.zyft gridview { color: @zy_fg; }
/* A hairline in the middle of the (wider) paned handle. */
window.zyft paned > separator {
  background: none;
  background-image: linear-gradient(alpha(@zy_fg, 0.07), alpha(@zy_fg, 0.07));
  background-size: 1px 100%; background-repeat: no-repeat; background-position: center;
}
/* Beside the sidebar the hairline is the handle's left edge, so the row
   tints reach it and collapsed icons sit centered. */
window.zyft paned.zyft-sidebar-paned > separator { background-position: left; }
window.zyft separator { background: alpha(@zy_fg, 0.06); }

/* Sidebar: quiet rows; hovered and current ones are tinted across its full
   width, up to the divider. The space left of an icon is the same as the
   one between it and its name (16px, in sidebar.rs). */
.navigation-sidebar { background: transparent; padding: 4px 0; }
.navigation-sidebar > row {
  border-radius: 0; margin: 1px 0; padding: 6px 16px;
  color: @zy_fg_dim; transition: background-color 160ms ease, color 160ms ease;
}
.navigation-sidebar > row:hover { background: alpha(@zy_fg, 0.06); color: @zy_fg; }
.navigation-sidebar > row:selected {
  background: alpha(@zy_accent, 0.20); color: @zy_fg;
}
.navigation-sidebar > row:selected image { color: @zy_accent; }
/* Collapsed, the sidebar shows only icons: no backgrounds, the current
   place is its icon in the accent, a hovered one a darker shade of it.
   The Collapse row is a place row in its own list. */
.zyft-sidebar-toggle { padding: 0; }
.zyft-sidebar.collapsed .navigation-sidebar > row { margin: 1px 6px; padding: 7px 0; }
.zyft-sidebar.collapsed .navigation-sidebar > row:hover,
.zyft-sidebar.collapsed .navigation-sidebar > row:selected {
  background: none; box-shadow: none;
}
.zyft-sidebar.collapsed .navigation-sidebar > row:hover:not(:selected) image {
  color: mix(@zy_accent, @zy_bg, 0.35);
}

/* File list. */
window.zyft columnview > header { padding: 0 8px; }
window.zyft columnview > header > button {
  background: transparent; border: none; box-shadow: none;
  color: @zy_muted; font-size: 0.78em; font-weight: 700; letter-spacing: 0.08em;
  padding: 8px 8px 6px;
}
window.zyft columnview > header > button:hover { color: @zy_fg; }
window.zyft columnview > header > button sort-indicator { color: @zy_accent; }
window.zyft columnview > listview { padding: 0 8px 8px; }
window.zyft columnview > listview > row {
  border-radius: 9px; border: none; background: transparent;
  transition: background-color 120ms ease;
}
window.zyft columnview > listview > row:hover { background: alpha(@zy_fg, 0.05); }
window.zyft columnview > listview > row:selected {
  background: alpha(@zy_accent, 0.24);
  color: @zy_fg;
}
window.zyft columnview > listview > row:selected:focus-within {
  background: alpha(@zy_accent, 0.30);
}
window.zyft columnview > listview > row > cell { border: none; }
window.zyft columnview > listview > row.zyft-drop-row,
window.zyft gridview > child.zyft-drop-row {
  background: alpha(@zy_accent, 0.22); box-shadow: inset 0 0 0 2px @zy_accent;
}
.zyft-drop-hint { background: @zy_accent; color: @zy_bg; }
.zyft-empty-icon { color: @zy_accent; opacity: 0.45; }
.zyft-empty-icon.zyft-empty-art { opacity: 0.9; }

/* Disk Stats panel. */
.zyft-stats-panel > separator { background: alpha(@zy_fg, 0.06); }
.zyft-stats-title { color: @zy_fg; }
.zyft-stats-heading, .zyft-stats-subheading { color: @zy_muted; opacity: 1; }
.zyft-stats-sub, .zyft-stats-note { color: @zy_muted; opacity: 1; }
.zyft-stats-card { background: alpha(@zy_fg, 0.035); box-shadow: inset 0 0 0 1px alpha(@zy_fg, 0.05); }
.zyft-stats-ring, .zyft-stats-dot.used { color: @zy_accent; }
.zyft-stats-ring.danger, .zyft-stats-pct.danger { color: @zy_red; }
.zyft-stats-dot.free { color: alpha(@zy_fg, 0.2); }
.zyft-stats-dot.total { color: @zy_fg_dim; }
progressbar.zyft-stats-bar > trough { background: alpha(@zy_fg, 0.08); border: none; }
progressbar.zyft-stats-bar > trough > progress { background: @zy_accent; border: none; }
progressbar.zyft-stats-bar.danger > trough > progress { background: @zy_red; }
list.zyft-stats-list > row { transition: background-color 160ms ease; }
list.zyft-stats-list > row:hover { background: alpha(@zy_fg, 0.06); }
.zyft-stats-current { background: alpha(@zy_accent, 0.08); box-shadow: inset 0 0 0 1px alpha(@zy_accent, 0.35); }
.zyft-stats-current .zyft-stats-drive-icon { color: @zy_accent; }
.zyft-props-key { color: @zy_muted; opacity: 1; }
.zyft-props-name { color: @zy_fg; }
.zyft-empty-title { color: @zy_fg; opacity: 0.85; }
.zyft-empty-hint { color: @zy_muted; opacity: 1; }
.zyft-meta { color: @zy_muted; font-feature-settings: "tnum"; }
.zyft-meta.dim-label, .zyft-crumb-sep.dim-label { opacity: 1; }
row:selected .zyft-meta { color: @zy_fg_dim; }
treeexpander expander { color: alpha(@zy_muted, 0.8); }
treeexpander expander:hover { color: @zy_accent; }

/* Icon view: soft tiles. */
window.zyft gridview { padding: 8px; }
window.zyft gridview > child {
  border-radius: 16px; padding: 6px; background: transparent;
  transition: background-color 140ms ease;
}
window.zyft gridview > child:hover {
  background: alpha(@zy_fg, 0.05);
}
window.zyft gridview > child:selected {
  background: alpha(@zy_accent, 0.24); color: @zy_fg;
}

rubberband {
  background: alpha(@zy_accent, 0.14);
  border: 1px solid alpha(@zy_accent, 0.7); border-radius: 6px;
}

/* The palette as a map: icon color by kind. */
.zy-k-folder  { color: @zy_accent; }
.zy-k-image   { color: @zy_magenta; }
.zy-k-video   { color: @zy_red; }
.zy-k-audio   { color: @zy_green; }
.zy-k-archive { color: @zy_orange; }
.zy-k-code    { color: @zy_cyan; }
.zy-k-doc     { color: @zy_yellow; }
.zy-k-exec    { color: @zy_bright_green; }
.zy-k-file    { color: @zy_muted; }

/* Status bar: small and monospaced, like a terminal's. */
.zyft-status { color: @zy_muted; font-family: monospace; font-size: 0.84em; }
.zyft-status label.error { color: @zy_red; }
.zyft-status-sep { background: alpha(@zy_fg, 0.06); }

/* Composition bar: the folder's makeup in palette colors. */
.zy-composition { margin: 0 6px; }
.zy-seg {
  background-color: currentColor; min-height: 5px; border-radius: 999px;
  opacity: 0.85; transition: opacity 150ms ease, min-height 150ms ease;
}
.zy-seg:hover { opacity: 1; min-height: 9px; }

/* Tabs. */
window.zyft notebook > header { background: transparent; border: none; box-shadow: none; }
window.zyft notebook > header tab { border-radius: 10px; margin: 4px 2px; color: @zy_fg_dim; }
window.zyft notebook > header tab:checked {
  background: alpha(@zy_accent, 0.18); color: @zy_fg;
  box-shadow: inset 0 -2px 0 @zy_accent;
}

/* Controls. */
scrollbar { background: transparent; border: none; }
scrollbar slider { background: alpha(@zy_fg, 0.22); border-radius: 999px; min-width: 4px; min-height: 4px; }
scrollbar slider:hover, scrollbar slider:active { background: @zy_accent; }
progressbar > trough { background: alpha(@zy_fg, 0.10); border-radius: 999px; min-height: 4px; }
progressbar > trough > progress { background: @zy_accent; border-radius: 999px; }
popover > contents {
  background: @zy_bg_dark; color: @zy_fg; border-radius: 14px;
  border: 1px solid alpha(@zy_accent, 0.22);
}
popover > arrow { background: @zy_bg_dark; border: 1px solid alpha(@zy_accent, 0.22); }
popover modelbutton { border-radius: 8px; }
popover modelbutton:hover, popover modelbutton:selected { background: alpha(@zy_accent, 0.22); }
popover modelbutton accelerator { color: @zy_muted; }
popover.zyft-menu button.zyft-menu-row:hover, popover.zyft-menu button.zyft-menu-tool:hover,
popover.zyft-menu button.zyft-menu-row:focus-visible, popover.zyft-menu button.zyft-menu-tool:focus-visible {
  background: alpha(@zy_accent, 0.22); outline: none;
}
popover.zyft-menu button.zyft-menu-row:hover image, popover.zyft-menu button.zyft-menu-tool:hover image { color: @zy_accent; opacity: 1; }
popover.zyft-menu button.zyft-menu-danger:hover image { color: @zy_red; }
popover.zyft-menu .zyft-menu-accel { color: @zy_muted; opacity: 1; }
entry { border-radius: 10px; }
entry:focus-within { outline: 2px solid alpha(@zy_accent, 0.6); outline-offset: -2px; }
selection, text selection { background: alpha(@zy_accent, 0.40); color: @zy_fg; }
button.suggested-action { background: @zy_accent; color: @zy_bg; }
button.suggested-action:hover { background: alpha(@zy_accent, 0.85); }
button.destructive-action { background: @zy_red; color: @zy_bg; }
check:checked, radio:checked, switch:checked { background-color: @zy_accent; color: @zy_bg; }
tooltip > box, tooltip { background: @zy_bg_darker; color: @zy_fg; border-radius: 8px; }
"#;

thread_local! {
    static SETTINGS: Cell<Settings> = Cell::new(Settings::default());
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
    static COLORS: Cell<Option<Colors>> = const { Cell::new(None) };
    static PENDING: Cell<bool> = const { Cell::new(false) };
    static PALETTE: RefCell<Option<Palette>> = const { RefCell::new(None) };
    static TRANSPARENCY: Cell<Transparency> = const { Cell::new(Transparency::Transparent) };
    static TOGGLES_MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
}

/// True while the Omarchy palette is applied.
pub fn active() -> bool {
    ACTIVE.with(Cell::get)
}

/// How items are drawn now: without a palette, by the icon theme.
pub fn icons() -> Icons {
    if active() {
        SETTINGS.with(Cell::get).icons
    } else {
        Icons::Color
    }
}

/// The current palette, while the Omarchy look is on.
pub fn colors() -> Option<Colors> {
    COLORS.with(Cell::get)
}

/// Omarchy's "current" folder (the theme is `theme/` inside it).
fn current_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"));
    state.join("omarchy/current")
}

/// Where Omarchy keeps the Hyprland toggles, window transparency among them.
fn toggles_dir() -> PathBuf {
    current_dir()
        .parent()
        .map(|omarchy| omarchy.join("toggles/hypr"))
        .unwrap_or_default()
}

fn colors_paths() -> [PathBuf; 2] {
    [
        current_dir().join("theme/colors.toml"),
        // Older Omarchy kept the current theme under ~/.config.
        glib::home_dir().join(".config/omarchy/current/theme/colors.toml"),
    ]
}

/// Applies the theme at startup: one small file read (the palette), so the
/// first frame already has the right colors. Watching for theme changes
/// starts after the first frame.
pub fn install(settings: Settings) {
    SETTINGS.with(|s| s.set(settings));
    if !settings.omarchy {
        return;
    }
    TRANSPARENCY.with(|t| t.set(Transparency::read(&toggles_dir())));
    let palette = colors_paths()
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| Palette::parse(&t));
    match palette {
        Some(p) => apply(&p),
        None => tracing::info!("no Omarchy theme colors found; using the GTK theme"),
    }
    glib::idle_add_local_once(watch);
}

fn apply(palette: &Palette) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let glass = SETTINGS
        .with(Cell::get)
        .glass
        .then(|| TRANSPARENCY.with(Cell::get));
    let css = css(palette, glass);
    PALETTE.with(|p| p.replace(Some(palette.clone())));
    COLORS.with(|c| c.set(Some(Colors::of(palette))));
    PROVIDER.with(|cell| {
        let mut cell = cell.borrow_mut();
        let provider = cell.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            provider.connect_parsing_error(|_, section, error| {
                tracing::warn!("theme css {}: {}", section, error.message());
            });
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            provider
        });
        provider.load_from_string(&css);
    });
    ACTIVE.with(|a| a.set(true));
    crate::art::recolor();
}

/// Watches Omarchy's current-theme folder; `omarchy-theme-set` replaces
/// files there, then ZYFT reloads the palette (debounced, read async).
fn watch() {
    let dir = gio::File::for_path(current_dir());
    let monitor =
        match dir.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!("not watching the Omarchy theme: {}", e.message());
                return;
            }
        };
    monitor.connect_changed(|_, file, other, event| {
        use gio::FileMonitorEvent as E;
        if !matches!(
            event,
            E::Created
                | E::ChangesDoneHint
                | E::Deleted
                | E::MovedIn
                | E::Renamed
                | E::AttributeChanged
        ) {
            return;
        }
        let names = [Some(file.clone()), other.cloned()];
        let relevant = names.iter().flatten().any(|f| {
            f.basename()
                .is_some_and(|n| n.to_str().is_some_and(|n| n.starts_with("theme")))
        });
        if relevant && !PENDING.with(|p| p.replace(true)) {
            glib::timeout_add_local_once(Duration::from_millis(250), reload);
        }
    });
    MONITOR.with(|m| m.replace(Some(monitor)));
    watch_transparency();
}

/// Watches Omarchy's toggles: switching the window transparency adds or
/// removes a `window-*.lua` file there, and ZYFT restyles to match.
fn watch_transparency() {
    if !SETTINGS.with(Cell::get).glass {
        return;
    }
    let dir = gio::File::for_path(toggles_dir());
    let monitor =
        match dir.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!("not watching Omarchy's transparency: {}", e.message());
                return;
            }
        };
    monitor.connect_changed(|_, _, _, _| {
        let mode = Transparency::read(&toggles_dir());
        if TRANSPARENCY.with(|t| t.replace(mode)) == mode {
            return;
        }
        tracing::info!("Omarchy window transparency changed: {mode:?}");
        if let Some(palette) = PALETTE.with(|p| p.borrow().clone()) {
            apply(&palette);
        }
    });
    TOGGLES_MONITOR.with(|m| m.replace(Some(monitor)));
}

fn reload() {
    PENDING.with(|p| p.set(false));
    glib::spawn_future_local(async {
        for path in colors_paths() {
            let file = gio::File::for_path(&path);
            if let Ok((bytes, _)) = file.load_contents_future().await {
                if let Some(p) = std::str::from_utf8(&bytes).ok().and_then(Palette::parse) {
                    tracing::info!("Omarchy theme changed: recoloring");
                    apply(&p);
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"
# Generated by Aether for Omarchy v4.
mode = "dark"
accent = "#5d84b2"
background = "#121212"
foreground = "#FFFFFF"
magenta = "#b963be"
bogus = "not a color"
"##;

    #[test]
    fn parses_palette() {
        let p = Palette::parse(SAMPLE).unwrap();
        assert!(p.dark);
        assert_eq!(p.get("accent", &[]), "#5d84b2");
        assert_eq!(p.get("foreground", &[]), "#ffffff");
        assert_eq!(p.get("cyan", &["magenta"]), "#b963be");
        assert!(!p.colors.contains_key("bogus"));
        let light = Palette::parse(&SAMPLE.replace("\"dark\"", "\"light\"")).unwrap();
        assert!(!light.dark);
        assert!(Palette::parse("accent = \"#ffffff\"").is_none());
    }

    #[test]
    fn css_defines_every_color() {
        let p = Palette::parse(SAMPLE).unwrap();
        let css = css(&p, Some(Transparency::Transparent));
        for name in ["zy_bg", "zy_accent", "zy_cyan", "zy_bright_green"] {
            assert!(css.contains(&format!("@define-color {name} #")), "{name}");
        }
        assert!(css.contains("alpha(@zy_base, 0.985)"));
        assert!(css.contains("alpha(@zy_base, 0.96)"));
        for solid in [None, Some(Transparency::Opaque), Some(Transparency::Glassy)] {
            assert!(
                !super::css(&p, solid).contains("alpha(@zy_bg, 0.9"),
                "{solid:?}"
            );
        }
    }

    #[test]
    fn vivid_keeps_hue_and_greys() {
        // A muted rose becomes a saturated coral; greys stay grey.
        assert_eq!(super::vivid("#808080", true), "#808080");
        let v = super::vivid("#b59790", true);
        let (r, g, b) = (
            u8::from_str_radix(&v[1..3], 16).unwrap(),
            u8::from_str_radix(&v[3..5], 16).unwrap(),
            u8::from_str_radix(&v[5..7], 16).unwrap(),
        );
        assert!(r > g && g > b && r - b > 90, "{v}");
    }

    #[test]
    fn reads_transparency() {
        let dir = std::env::temp_dir().join(format!("zyft-toggles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Transparency::read(&dir), Transparency::Transparent);
        std::fs::write(dir.join("window-glassy.lua"), "").unwrap();
        assert_eq!(Transparency::read(&dir), Transparency::Glassy);
        std::fs::write(dir.join("window-opaque.lua"), "").unwrap();
        assert_eq!(Transparency::read(&dir), Transparency::Opaque);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            Transparency::read(&dir.join("missing")),
            Transparency::Transparent
        );
    }

    #[test]
    fn kinds() {
        assert_eq!(Kind::of("inode/directory", false), Kind::Folder);
        assert_eq!(Kind::of("", true), Kind::Folder);
        assert_eq!(Kind::of("image/png", false), Kind::Image);
        assert_eq!(Kind::of("video/mp4", false), Kind::Video);
        assert_eq!(Kind::of("audio/flac", false), Kind::Audio);
        assert_eq!(Kind::of("application/zip", false), Kind::Archive);
        assert_eq!(
            Kind::of("application/x-compressed-tar", false),
            Kind::Archive
        );
        assert_eq!(
            Kind::of("application/x-zstd-compressed-tar", false),
            Kind::Archive
        );
        assert_eq!(Kind::of("text/rust", false), Kind::Code);
        assert_eq!(Kind::of("application/x-shellscript", false), Kind::Code);
        assert_eq!(Kind::of("application/json", false), Kind::Code);
        assert_eq!(Kind::of("text/plain", false), Kind::Document);
        assert_eq!(Kind::of("application/pdf", false), Kind::Document);
        assert_eq!(Kind::of("application/x-executable", false), Kind::Program);
        assert_eq!(Kind::of("application/octet-stream", false), Kind::Other);
    }
}
