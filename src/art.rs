//! ZYFT's own icons ("Prism"): flat shapes drawn here in the theme's
//! colors, not pictures from an icon theme. One color per icon, on a tint
//! of the background; no shadows, shine or outlines.
//!
//! - A folder has a sheet of what is really in it sticking out (a photo as
//!   a photo, the rest in their kind's color). Under the pointer, or when
//!   something is dragged onto it, it opens and shows up to three.
//! - A code or text file shows the shape of its first lines.
//! - Music is a record in its sleeve (the album cover, if it has one), a
//!   video a frame with a play sign, an archive a zipped box, an ISO a disc.
//!
//! Still parts are painted once with cairo into textures shared by every
//! icon that looks the same; moving parts are only those textures shifted
//! by the GPU, so scrolling and hovering stay cheap. Below `SMALL` pixels
//! (list rows) a simpler flat drawing is used, since details would blur.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::f64::consts::{PI, TAU};
use std::rc::Rc;

use gtk::cairo::{self, Context};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk};

use crate::peek::{Line, Peek, Token};
use crate::theme::{Kind, Rgb};

/// Everything is drawn on a square of this many units.
const UNIT: f64 = 96.0;
/// Icons smaller than this get the flat drawing.
const SMALL: i32 = 40;
/// Memory for shared textures; the oldest go first.
const CACHE_BYTES: usize = 48 * 1024 * 1024;
const OPEN_MS: u32 = 260;

// ---------------------------------------------------------------------------
// What to draw.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Shape {
    Folder,
    Text,
    Code,
    Sheet,
    Font,
    Photo,
    Film,
    Record,
    Package,
    Disc,
    App,
    #[default]
    Blank,
}

impl Shape {
    pub fn of(kind: Kind, ext: &str) -> Shape {
        match ext {
            _ if kind == Kind::Folder => return Shape::Folder,
            "csv" | "tsv" | "ods" | "xls" | "xlsx" => return Shape::Sheet,
            "ttf" | "otf" | "woff" | "woff2" | "ttc" => return Shape::Font,
            "iso" | "img" => return Shape::Disc,
            _ => {}
        }
        match kind {
            Kind::Folder => Shape::Folder,
            Kind::Image => Shape::Photo,
            Kind::Video => Shape::Film,
            Kind::Audio => Shape::Record,
            Kind::Archive => Shape::Package,
            Kind::Code => Shape::Code,
            Kind::Document => Shape::Text,
            Kind::Program => Shape::App,
            Kind::Other => Shape::Blank,
        }
    }

    /// Whether the file's first lines are drawn on it.
    pub fn has_lines(self) -> bool {
        matches!(self, Shape::Text | Shape::Code | Shape::Blank)
    }
}

/// The extension in lower case ("" without one; not for `.bashrc`).
pub fn extension(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

/// The extension as printed on an icon: short and plain, or nothing.
fn tag_text(ext: &str) -> String {
    let fits = (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric());
    if fits {
        ext.to_uppercase()
    } else {
        String::new()
    }
}

fn hash(text: &str) -> u64 {
    // FNV-1a: the same name always gets the same drawing.
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Layer {
    FolderBack,
    FolderFront,
    Git,
    /// A whole still object, without the text on it.
    Object {
        shape: Shape,
        kind: Kind,
        tag: String,
    },
    /// The text on a page: `id` is the file's, 0 the stand-in.
    Lines {
        shape: Shape,
        kind: Kind,
        id: u64,
    },
    Vinyl(Kind),
    Sleeve(Kind, u64),
    Slider(Kind),
    Small(Shape, Kind),
}

#[derive(Default)]
struct Cache {
    textures: HashMap<(Layer, i32), gdk::Texture>,
    order: VecDeque<(Layer, i32)>,
    bytes: usize,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
    static LIVE: RefCell<Vec<glib::WeakRef<Art>>> = const { RefCell::new(Vec::new()) };
    static EMBLEMS: RefCell<HashMap<String, Option<gtk::IconPaintable>>> = RefCell::default();
}

/// The theme changed: every icon is drawn again in the new colors.
pub fn recolor() {
    CACHE.with(|c| c.take());
    EMBLEMS.with(|e| e.borrow_mut().clear());
    let live: Vec<Art> = LIVE.with(|l| l.borrow().iter().filter_map(|w| w.upgrade()).collect());
    for art in live {
        art.invalidate_contents();
    }
}

/// `layer` as a square texture of `px` device pixels.
fn texture(layer: Layer, px: i32, lines: &[Line]) -> Option<gdk::Texture> {
    let key = (layer, px);
    if let Some(t) = CACHE.with(|c| c.borrow().textures.get(&key).cloned()) {
        return Some(t);
    }
    let colors = crate::theme::colors()?;
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, px, px).ok()?;
    {
        let cr = Context::new(&surface).ok()?;
        cr.scale(f64::from(px) / UNIT, f64::from(px) / UNIT);
        Painter {
            cr: &cr,
            c: &colors,
        }
        .layer(&key.0, lines);
    }
    let stride = usize::try_from(surface.stride()).ok()?;
    let bytes = glib::Bytes::from(&*surface.data().ok()?);
    let size = bytes.len();
    // Cairo's ARGB32 is a native-endian word.
    let format = if cfg!(target_endian = "little") {
        gdk::MemoryFormat::B8g8r8a8Premultiplied
    } else {
        gdk::MemoryFormat::A8r8g8b8Premultiplied
    };
    let texture: gdk::Texture = gdk::MemoryTexture::new(px, px, format, &bytes, stride).upcast();
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.bytes += size;
        c.order.push_back(key.clone());
        c.textures.insert(key, texture.clone());
        while c.bytes > CACHE_BYTES {
            let Some(old) = c.order.pop_front() else {
                break;
            };
            c.textures.remove(&old);
            c.bytes -= usize::try_from(old.1 * old.1 * 4).unwrap_or(0).min(c.bytes);
        }
    });
    Some(texture)
}

// ---------------------------------------------------------------------------
// The paintable.

#[derive(Default)]
struct Spec {
    /// What it stands for: a new one starts closed.
    id: String,
    kind: Option<Kind>,
    shape: Shape,
    tag: String,
    seed: u64,
    thumb: Option<gdk::Texture>,
    peek: Option<Rc<Peek>>,
    emblem: Option<gtk::IconPaintable>,
}

mod imp {
    use super::*;
    use std::cell::Cell;

    pub struct Art {
        pub(super) spec: RefCell<Spec>,
        /// 0 at rest, 1 under the pointer.
        pub(super) open: Cell<f64>,
        /// Device pixels per pixel.
        pub(super) scale: Cell<i32>,
        pub(super) slot: crate::anim::Slot,
    }

    impl Default for Art {
        fn default() -> Self {
            Self {
                spec: RefCell::default(),
                open: Cell::new(0.0),
                scale: Cell::new(1),
                slot: crate::anim::Slot::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Art {
        const NAME: &'static str = "ZyftArt";
        type Type = super::Art;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for Art {}

    impl PaintableImpl for Art {
        fn intrinsic_aspect_ratio(&self) -> f64 {
            1.0
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            let Some(s) = snapshot.downcast_ref::<gtk::Snapshot>() else {
                return;
            };
            let side = width.min(height);
            if side < 1.0 {
                return;
            }
            let px = (side * f64::from(self.scale.get())).ceil() as i32;
            s.save();
            s.translate(&point((width - side) / 2.0, (height - side) / 2.0));
            s.scale((side / UNIT) as f32, (side / UNIT) as f32);
            let small = side < f64::from(SMALL);
            Scene { s, px }.draw(&self.spec.borrow(), self.open.get(), small);
            s.restore();
        }
    }
}

glib::wrapper! {
    pub struct Art(ObjectSubclass<imp::Art>) @implements gdk::Paintable;
}

impl Art {
    fn new() -> Self {
        let art: Self = glib::Object::new();
        LIVE.with(|l| {
            let mut live = l.borrow_mut();
            if live.len() >= 256 && live.len().is_power_of_two() {
                live.retain(|w| w.upgrade().is_some());
            }
            live.push(art.downgrade());
        });
        art
    }

    fn set(&self, spec: Spec, scale: i32) {
        let imp = self.imp();
        if imp.spec.borrow().id != spec.id {
            imp.slot.stop();
            imp.open.set(0.0);
        }
        imp.scale.set(scale.max(1));
        imp.spec.replace(spec);
        self.invalidate_contents();
    }

    /// Opens (or closes) from wherever it is now.
    fn open(&self, widget: &gtk::Image, open: bool) {
        let from = self.imp().open.get();
        let to = f64::from(u8::from(open));
        if (from - to).abs() < f64::EPSILON {
            self.imp().slot.stop();
            return;
        }
        let weak = self.downgrade();
        self.imp().slot.run(widget, OPEN_MS, move |t| {
            if let Some(art) = weak.upgrade() {
                art.imp().open.set(from + (to - from) * t);
                art.invalidate_contents();
            }
        });
    }
}

fn art_of(image: &gtk::Image) -> Option<Art> {
    image.paintable().and_downcast::<Art>()
}

/// Shows ZYFT's drawing of `info` in `image`, with its thumbnail and a peek
/// at its contents when they are known.
pub fn show(
    image: &gtk::Image,
    info: &gio::FileInfo,
    thumb: Option<gdk::Texture>,
    peek: Option<Rc<Peek>>,
) {
    let name = info.display_name();
    let mut kind = Kind::of_info(info);
    // A bare name says nothing, but being allowed to run does.
    if kind == Kind::Other
        && extension(&name).is_empty()
        && info.file_type() == gio::FileType::Regular
        && info.attribute_uint32(gio::FILE_ATTRIBUTE_UNIX_MODE) & 0o111 != 0
    {
        kind = Kind::Program;
    }
    let id =
        crate::view::model::item_file(info).map_or_else(|| name.to_string(), |f| f.uri().into());
    let emblem = (kind == Kind::Folder)
        .then(|| emblem(info, image.scale_factor()))
        .flatten();
    show_spec(image, spec(id, &name, kind, thumb, peek, emblem));
}

/// The same for something known only by name and kind.
pub fn show_kind(image: &gtk::Image, name: &str, kind: Kind) {
    show_spec(image, spec(name.to_owned(), name, kind, None, None, None));
}

fn spec(
    id: String,
    name: &str,
    kind: Kind,
    thumb: Option<gdk::Texture>,
    peek: Option<Rc<Peek>>,
    emblem: Option<gtk::IconPaintable>,
) -> Spec {
    let ext = extension(name);
    Spec {
        seed: hash(name),
        shape: Shape::of(kind, &ext),
        tag: tag_text(&ext),
        id,
        kind: Some(kind),
        thumb,
        peek,
        emblem,
    }
}

fn show_spec(image: &gtk::Image, spec: Spec) {
    let art = art_of(image).unwrap_or_else(|| {
        let art = Art::new();
        image.set_paintable(Some(&art));
        art
    });
    art.set(spec, image.scale_factor());
}

/// An empty folder standing open, for "This folder is empty".
pub fn show_empty_folder(image: &gtk::Image) {
    show_kind(image, "", Kind::Folder);
    if let Some(art) = art_of(image) {
        art.imp().open.set(1.0);
        art.invalidate_contents();
    }
}

/// Opens or closes the icon in `image` (pointer over it).
pub fn set_open(image: &gtk::Image, open: bool) {
    if let Some(art) = art_of(image) {
        art.open(image, open);
    }
}

/// The same for the icon somewhere inside `widget` (a row or tile that
/// something is dragged over).
pub fn set_open_in(widget: &gtk::Widget, open: bool) {
    if let Some(image) = widget.downcast_ref::<gtk::Image>() {
        set_open(image, open);
        return;
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        set_open_in(&c, open);
        child = c.next_sibling();
    }
}

/// The user's Projects folder: known to GLib since 2.90, but not yet to the
/// bindings.
fn projects_dir() -> Option<std::path::PathBuf> {
    use glib::translate::from_glib_none;
    const G_USER_DIRECTORY_PROJECTS: glib::ffi::GUserDirectory = 8;
    if glib::check_version(2, 90, 0).is_some() {
        return None;
    }
    // SAFETY: the value is valid from GLib 2.90 on, checked above; the
    // string returned (or null) stays GLib's and is copied here.
    unsafe { from_glib_none(glib::ffi::g_get_user_special_dir(G_USER_DIRECTORY_PROJECTS)) }
}

/// The symbolic icon of the home folder and the user's folders (Documents,
/// Music...), the same names GIO gives them.
fn special_folder(path: &std::path::Path) -> Option<&'static str> {
    use glib::UserDirectory as D;
    thread_local! {
        static FOLDERS: Vec<(std::path::PathBuf, &'static str)> = {
            let special = [
                (D::Desktop, "user-desktop-symbolic"),
                (D::Documents, "folder-documents-symbolic"),
                (D::Downloads, "folder-download-symbolic"),
                (D::Music, "folder-music-symbolic"),
                (D::Pictures, "folder-pictures-symbolic"),
                (D::PublicShare, "folder-publicshare-symbolic"),
                (D::Templates, "folder-templates-symbolic"),
                (D::Videos, "folder-videos-symbolic"),
            ];
            let projects = projects_dir().map(|dir| (dir, "folder-projects-symbolic"));
            // Home first: a folder set to the home folder itself is home.
            std::iter::once((glib::home_dir(), "user-home-symbolic"))
                .chain(
                    special
                        .into_iter()
                        .filter_map(|(d, icon)| Some((glib::user_special_dir(d)?, icon))),
                )
                .chain(projects)
                .collect()
        };
    }
    FOLDERS.with(|f| f.iter().find(|(p, _)| p == path).map(|(_, icon)| *icon))
}

/// The sign on a special folder (Documents, Music, Home...): the icon
/// theme's symbolic icon for it. Plain folders have none.
fn emblem(info: &gio::FileInfo, scale: i32) -> Option<gtk::IconPaintable> {
    let mut name = match info
        .attribute_object("standard::symbolic-icon")
        .and_downcast::<gio::ThemedIcon>()
    {
        Some(icon) => icon.names().first()?.to_string(),
        // Listed without icons: only the user's own folders have a sign.
        None => special_folder(&crate::view::model::item_file(info)?.path()?)?.to_owned(),
    };
    if name == "user-desktop-symbolic" {
        // Often drawn as a folder: no use on a folder.
        name = "computer-symbolic".to_owned();
    }
    if matches!(
        name.as_str(),
        "folder-symbolic" | "inode-directory-symbolic" | "folder"
    ) {
        return None;
    }
    if let Some(known) = EMBLEMS.with(|e| e.borrow().get(&name).cloned()) {
        return known;
    }
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    let found = theme.has_icon(&name).then(|| {
        theme.lookup_icon(
            &name,
            &[],
            32,
            scale,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::FORCE_SYMBOLIC,
        )
    });
    EMBLEMS.with(|e| e.borrow_mut().insert(name, found.clone()));
    found
}

// ---------------------------------------------------------------------------
// Putting the layers together (GPU side).

fn point(x: f64, y: f64) -> graphene::Point {
    graphene::Point::new(x as f32, y as f32)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> graphene::Rect {
    graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
}

fn rgba(c: Rgb, a: f64) -> gdk::RGBA {
    gdk::RGBA::new(c[0] as f32, c[1] as f32, c[2] as f32, a as f32)
}

struct Scene<'a> {
    s: &'a gtk::Snapshot,
    px: i32,
}

impl Scene<'_> {
    fn layer(&self, layer: Layer) {
        self.layer_with(layer, &[]);
    }

    fn layer_with(&self, layer: Layer, lines: &[Line]) {
        if let Some(t) = texture(layer, self.px, lines) {
            self.s.append_texture(&t, &rect(0.0, 0.0, UNIT, UNIT));
        }
    }

    /// `texture` filling the rounded box, cropped to its shape.
    fn cover(&self, t: &gdk::Texture, x: f64, y: f64, w: f64, h: f64, r: f64) {
        let bounds = rect(x, y, w, h);
        let (tw, th) = (f64::from(t.width().max(1)), f64::from(t.height().max(1)));
        let k = (w / tw).max(h / th);
        let (iw, ih) = (tw * k, th * k);
        self.s
            .push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, r as f32));
        // Not `append_scaled_texture`: inside a scaled drawing GTK does that
        // through an extra image, for every picture in every frame.
        self.s
            .append_texture(t, &rect(x + (w - iw) / 2.0, y + (h - ih) / 2.0, iw, ih));
        self.s.pop();
    }

    fn fill(&self, x: f64, y: f64, w: f64, h: f64, r: f64, color: &gdk::RGBA) {
        let bounds = rect(x, y, w, h);
        if r > 0.0 {
            self.s
                .push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, r as f32));
            self.s.append_color(color, &bounds);
            self.s.pop();
        } else {
            self.s.append_color(color, &bounds);
        }
    }

    /// Runs `draw` turned and scaled around a point.
    fn about(&self, x: f64, y: f64, degrees: f64, sx: f64, sy: f64, draw: impl FnOnce()) {
        self.s.save();
        self.s.translate(&point(x, y));
        self.s.rotate(degrees as f32);
        self.s.scale(sx as f32, sy as f32);
        self.s.translate(&point(-x, -y));
        draw();
        self.s.restore();
    }

    fn draw(&self, spec: &Spec, open: f64, small: bool) {
        let Some(c) = crate::theme::colors() else {
            return;
        };
        let kind = spec.kind.unwrap_or(Kind::Other);
        if small && spec.thumb.is_none() {
            self.layer(Layer::Small(spec.shape, kind));
            return;
        }
        if spec.shape == Shape::Folder {
            self.folder(spec, open, &c);
            return;
        }
        if spec.shape == Shape::Record {
            self.record(spec, kind, open);
            return;
        }
        // Everything else rises a little.
        let k = 1.0 + 0.04 * open;
        self.s.save();
        self.s.translate(&point(0.0, -2.0 * open));
        self.about(48.0, 48.0, 0.0, k, k, || match &spec.thumb {
            Some(t) if spec.shape == Shape::Film => self.film(t, kind, open, &c),
            Some(t) => self.picture(t, spec, small),
            None => {
                let lines = spec
                    .peek
                    .as_ref()
                    .filter(|p| spec.shape.has_lines() && !p.lines.is_empty());
                let object = Layer::Object {
                    shape: spec.shape,
                    kind,
                    tag: spec.tag.clone(),
                };
                let turn = if spec.shape == Shape::Disc {
                    open * 150.0
                } else {
                    0.0
                };
                self.about(48.0, 48.0, turn, 1.0, 1.0, || self.layer(object));
                if spec.shape.has_lines() {
                    let id = lines.map_or(0, |p| hash(&spec.id).wrapping_add(p.id) | 1);
                    let layer = Layer::Lines {
                        shape: spec.shape,
                        kind,
                        id,
                    };
                    self.layer_with(layer, lines.map_or(&[], |p| &p.lines));
                }
                match spec.shape {
                    Shape::Package => {
                        self.s.save();
                        self.s.translate(&point(0.0, 24.0 * open));
                        self.layer(Layer::Slider(kind));
                        self.s.restore();
                    }
                    Shape::Film => self.play(48.0, 48.0, kind, open, &c),
                    _ => {}
                }
            }
        });
        self.s.restore();
    }

    /// Back, contents, then the front, which tips towards you.
    fn folder(&self, spec: &Spec, open: f64, c: &crate::theme::Colors) {
        self.layer(Layer::FolderBack);
        if let Some(peek) = &spec.peek {
            // Closed, only the front sheet shows and hides the others.
            // (how far it rises, how far it turns), back to front.
            const MOVES: [(f64, f64); 3] = [(13.0, -9.0), (9.0, 8.0), (4.0, -1.0)];
            let n = peek.sheets.len().min(3);
            let (x, w, h) = (15.0, 66.0, 48.0);
            // The hidden ones are not drawn at all: most folders are closed.
            let hidden = if open > 0.0 { 0 } else { n.saturating_sub(1) };
            let sheets = peek.sheets.iter().zip(&MOVES[3 - n..]).skip(hidden);
            for (sheet, (rise, turn)) in sheets {
                let y = 27.0 - rise * open;
                self.about(48.0, y + h, turn * open, 1.0, 1.0, || match &sheet.thumb {
                    Some(t) => self.cover(t, x, y, w, h, 5.0),
                    None => {
                        let color = c.kind(sheet.kind);
                        // Light enough to stand out from the folder.
                        let paper = rgba(mix(color, [1.0; 3], 0.72), 1.0);
                        self.fill(x, y, w, h, 5.0, &paper);
                        self.fill(x + 7.0, y + 6.0, 24.0, 3.5, 1.75, &rgba(color, 1.0));
                    }
                });
            }
        }
        self.about(48.0, 82.0, 0.0, 1.0, 1.0 - 0.2 * open, || {
            self.layer(Layer::FolderFront);
            if let Some(icon) = &spec.emblem {
                let ink = rgba(folder_ink(c), 1.0);
                self.s.save();
                self.s.translate(&point(37.0, 48.5));
                icon.snapshot_symbolic(self.s, 22.0, 22.0, &[ink; 4]);
                self.s.restore();
            } else if spec.peek.as_ref().is_some_and(|p| p.git) {
                self.layer(Layer::Git);
            }
        });
    }

    /// The record slides out of its sleeve and turns.
    fn record(&self, spec: &Spec, kind: Kind, open: f64) {
        self.s.save();
        self.s.translate(&point(9.0 * open, 0.0));
        self.about(56.0, 48.0, 220.0 * open, 1.0, 1.0, || {
            self.layer(Layer::Vinyl(kind));
        });
        self.s.restore();
        self.s.save();
        self.s.translate(&point(-4.0 * open, 0.0));
        match &spec.thumb {
            Some(t) => {
                self.cover(t, 6.0, 17.0, 62.0, 62.0, 8.0);
            }
            None => self.layer(Layer::Sleeve(kind, spec.seed)),
        }
        self.s.restore();
    }

    /// A picture (or a document's first page) with round corners.
    fn picture(&self, t: &gdk::Texture, spec: &Spec, small: bool) {
        let page = spec.shape != Shape::Photo;
        let (max_w, max_h, r): (f64, f64, f64) = match (page, small) {
            (_, true) => (92.0, 88.0, 10.0),
            (true, _) => (74.0, 80.0, 7.0),
            (false, _) => (88.0, 80.0, 9.0),
        };
        let (tw, th) = (f64::from(t.width().max(1)), f64::from(t.height().max(1)));
        let k = (max_w / tw).min(max_h / th);
        let (w, h) = (tw * k, th * k);
        let r = r.min(w.min(h) / 4.0);
        self.cover(t, (UNIT - w) / 2.0, (UNIT - h) / 2.0, w, h, r);
    }

    /// A video frame with a play sign.
    fn film(&self, t: &gdk::Texture, kind: Kind, open: f64, c: &crate::theme::Colors) {
        let aspect = f64::from(t.width().max(1)) / f64::from(t.height().max(1));
        let (w, h) = if aspect > 1.1 {
            (88.0, (88.0 / aspect).max(40.0))
        } else {
            ((80.0 * aspect).max(40.0), 80.0)
        };
        self.cover(t, (UNIT - w) / 2.0, (UNIT - h) / 2.0, w, h, 9.0);
        self.play(48.0, 48.0, kind, open, c);
    }

    fn play(&self, x: f64, y: f64, kind: Kind, open: f64, c: &crate::theme::Colors) {
        let r = 11.0 + 3.0 * open;
        let color = c.kind(kind);
        self.fill(x - r, y - r, 2.0 * r, 2.0 * r, r, &rgba(color, 1.0));
        let path = gsk::PathBuilder::new();
        let k = r / 11.0;
        path.move_to((x - 3.2 * k) as f32, (y - 5.2 * k) as f32);
        path.line_to((x + 5.6 * k) as f32, y as f32);
        path.line_to((x - 3.2 * k) as f32, (y + 5.2 * k) as f32);
        path.close();
        self.s.append_fill(
            &path.to_path(),
            gsk::FillRule::Winding,
            &rgba(ink_on(color), 1.0),
        );
    }
}

// ---------------------------------------------------------------------------
// Painting one layer (cairo side).

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn luminance(c: Rgb) -> f64 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

/// Near-black or white, whichever reads on `c`.
fn ink_on(c: Rgb) -> Rgb {
    if luminance(c) > 0.52 {
        [0.08, 0.08, 0.11]
    } else {
        [1.0; 3]
    }
}

/// Signs on a folder's front.
fn folder_ink(c: &crate::theme::Colors) -> Rgb {
    mix(c.kind(Kind::Folder), [0.0; 3], 0.45)
}

struct Painter<'a> {
    cr: &'a Context,
    c: &'a crate::theme::Colors,
}

impl Painter<'_> {
    fn round(&self, x: f64, y: f64, w: f64, h: f64, r: f64) {
        let cr = self.cr;
        cr.new_path();
        cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
        cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
        cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
        cr.arc(x + r, y + r, r, PI, 1.5 * PI);
        cr.close_path();
    }

    fn color(&self, c: Rgb, a: f64) {
        self.cr.set_source_rgba(c[0], c[1], c[2], a);
    }

    fn fill(&self) {
        let _ = self.cr.fill();
    }

    fn stroke(&self, width: f64) {
        self.cr.set_line_width(width);
        let _ = self.cr.stroke();
    }

    /// The background with a little of `color`: what an icon's color is
    /// drawn on.
    fn tint(&self, color: Rgb) -> Rgb {
        mix(self.c.bg(), color, 0.3)
    }

    fn layer(&self, layer: &Layer, lines: &[Line]) {
        match layer {
            Layer::FolderBack => self.folder_back(),
            Layer::FolderFront => self.folder_front(),
            Layer::Git => self.git(),
            Layer::Object {
                shape, kind, tag, ..
            } => self.object(*shape, self.c.kind(*kind), tag),
            Layer::Lines { shape, kind, .. } => {
                self.page_lines(*shape, self.c.kind(*kind), lines);
            }
            Layer::Vinyl(kind) => self.vinyl(self.c.kind(*kind)),
            Layer::Sleeve(kind, seed) => self.sleeve(self.c.kind(*kind), *seed),
            Layer::Slider(kind) => self.slider(self.c.kind(*kind)),
            Layer::Small(shape, kind) => self.small(*shape, self.c.kind(*kind)),
        }
    }

    fn folder_back(&self) {
        let cr = self.cr;
        cr.new_path();
        cr.arc(16.0, 23.0, 8.0, PI, 1.5 * PI);
        cr.line_to(34.0, 15.0);
        cr.curve_to(40.0, 15.0, 41.0, 22.0, 47.0, 22.0);
        cr.arc(80.0, 30.0, 8.0, -PI / 2.0, 0.0);
        cr.arc(80.0, 73.0, 8.0, 0.0, PI / 2.0);
        cr.arc(16.0, 73.0, 8.0, PI / 2.0, PI);
        cr.close_path();
        self.color(mix(self.c.kind(Kind::Folder), [0.0; 3], 0.35), 1.0);
        self.fill();
    }

    fn folder_front(&self) {
        self.round(8.0, 37.0, 80.0, 45.0, 8.0);
        self.color(self.c.kind(Kind::Folder), 1.0);
        self.fill();
    }

    /// A branch, for folders that are git repositories.
    fn git(&self) {
        self.color(folder_ink(self.c), 1.0);
        self.cr.set_line_cap(cairo::LineCap::Round);
        self.cr.move_to(42.0, 53.0);
        self.cr.line_to(42.0, 66.0);
        self.stroke(2.6);
        self.cr.move_to(54.0, 56.0);
        self.cr.curve_to(54.0, 62.0, 42.0, 59.0, 42.0, 65.0);
        self.stroke(2.6);
        for (x, y) in [(42.0, 51.0), (42.0, 68.0), (54.0, 53.0)] {
            self.cr.arc(x, y, 3.8, 0.0, TAU);
            self.fill();
        }
    }

    fn page_path(&self) {
        let cr = self.cr;
        let (x, y, w, h, r, f) = (18.0, 7.0, 60.0, 81.0, 7.0, 17.0);
        cr.new_path();
        cr.move_to(x + w - f, y);
        cr.line_to(x + w, y + f);
        cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
        cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
        cr.arc(x + r, y + r, r, PI, 1.5 * PI);
        cr.close_path();
    }

    /// A sheet of paper with a folded corner.
    fn page(&self, color: Rgb) {
        let cr = self.cr;
        self.page_path();
        self.color(self.tint(color), 1.0);
        self.fill();
        cr.move_to(61.0, 7.0);
        cr.line_to(78.0, 24.0);
        cr.line_to(66.0, 24.0);
        cr.curve_to(62.5, 24.0, 61.0, 22.5, 61.0, 19.0);
        cr.close_path();
        self.color(color, 1.0);
        self.fill();
    }

    /// The extension, printed at the bottom of a page.
    fn tag(&self, color: Rgb, text: &str) {
        if text.is_empty() {
            return;
        }
        let cr = self.cr;
        cr.select_font_face(
            "sans-serif",
            cairo::FontSlant::Normal,
            cairo::FontWeight::Bold,
        );
        cr.set_font_size(if text.len() > 4 { 12.0 } else { 14.5 });
        cr.move_to(26.0, 80.0);
        self.color(color, 1.0);
        let _ = cr.show_text(text);
        cr.new_path();
    }

    /// The file's own first lines as strokes, or some made-up ones.
    fn lines(&self, lines: &[Line], colors: &dyn Fn(Token) -> Rgb) {
        const COLUMN: f64 = 1.7;
        let _ = self.cr.save();
        for (i, line) in lines
            .iter()
            .filter(|l| !l.tokens.is_empty())
            .take(6)
            .enumerate()
        {
            let y = 19.0 + 7.4 * i as f64;
            let right = if y < 29.0 { 55.0 } else { 70.0 };
            let mut x = 26.0 + f64::from(line.indent) * COLUMN;
            for (len, token) in &line.tokens {
                let w = (f64::from(*len) * COLUMN).min(right - x);
                if w <= 0.5 {
                    break;
                }
                self.round(x, y, w, 3.4, 1.7_f64.min(w / 2.0));
                self.color(colors(*token), 1.0);
                self.fill();
                x += (f64::from(*len) + 1.0) * COLUMN;
            }
        }
        let _ = self.cr.restore();
    }

    fn page_lines(&self, shape: Shape, color: Rgb, lines: &[Line]) {
        let stand_in = match shape {
            Shape::Code => crate::peek::sample_code(),
            Shape::Text => crate::peek::sample_text(),
            _ => Vec::new(),
        };
        let lines = if lines.is_empty() { &stand_in } else { lines };
        // One color: what matters in full, the rest fainter.
        let page = self.tint(color);
        self.lines(lines, &|t| match t {
            Token::Keyword | Token::Text | Token::Call => color,
            Token::Plain | Token::Number => mix(page, color, 0.55),
            Token::Comment => mix(page, color, 0.35),
        });
    }

    fn object(&self, shape: Shape, color: Rgb, tag: &str) {
        let cr = self.cr;
        let tint = self.tint(color);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        match shape {
            Shape::Sheet => {
                self.page(color);
                for (row, y) in [31.0, 43.0, 55.0].into_iter().enumerate() {
                    for x in [26.0, 49.5] {
                        self.round(x, y, 20.5, 9.0, 2.0);
                        self.color(mix(tint, color, if row == 0 { 1.0 } else { 0.45 }), 1.0);
                        self.fill();
                    }
                }
                self.tag(color, tag);
            }
            Shape::Font => {
                self.page(color);
                cr.select_font_face(
                    "sans-serif",
                    cairo::FontSlant::Normal,
                    cairo::FontWeight::Bold,
                );
                cr.set_font_size(32.0);
                let w = cr.text_extents("Aa").map_or(40.0, |e| e.x_advance());
                cr.move_to(48.0 - w / 2.0, 56.0);
                self.color(color, 1.0);
                let _ = cr.show_text("Aa");
                cr.new_path();
                self.tag(color, tag);
            }
            Shape::Photo => {
                self.round(8.0, 16.0, 80.0, 64.0, 10.0);
                self.color(tint, 1.0);
                let _ = cr.fill_preserve();
                let _ = cr.save();
                cr.clip();
                cr.arc(65.0, 34.0, 7.0, 0.0, TAU);
                self.color(color, 1.0);
                self.fill();
                for (points, strength) in [
                    ([(36.0, 84.0), (66.0, 50.0), (98.0, 84.0)], 0.5),
                    ([(-6.0, 84.0), (32.0, 40.0), (70.0, 84.0)], 1.0),
                ] {
                    cr.move_to(points[0].0, points[0].1);
                    for (x, y) in &points[1..] {
                        cr.line_to(*x, *y);
                    }
                    cr.close_path();
                    self.color(mix(tint, color, strength), 1.0);
                    self.fill();
                }
                let _ = cr.restore();
            }
            Shape::Film => {
                self.round(6.0, 20.0, 84.0, 56.0, 10.0);
                self.color(tint, 1.0);
                self.fill();
            }
            Shape::Package => {
                self.round(14.0, 12.0, 68.0, 72.0, 11.0);
                self.color(tint, 1.0);
                self.fill();
                for i in 0..9 {
                    let x = if i % 2 == 0 { 42.0 } else { 48.0 };
                    self.round(x, 16.0 + 7.4 * f64::from(i), 6.0, 4.4, 1.2);
                    self.color(mix(tint, color, 0.55), 1.0);
                    self.fill();
                }
            }
            Shape::Disc => {
                cr.arc(48.0, 48.0, 38.0, 0.0, TAU);
                self.color(tint, 1.0);
                self.fill();
                self.color(mix(tint, color, 0.7), 1.0);
                for start in [-2.7, 0.44] {
                    cr.arc(48.0, 48.0, 27.0, start, start + 1.4);
                    self.stroke(5.0);
                }
                cr.arc(48.0, 48.0, 13.0, 0.0, TAU);
                self.color(color, 1.0);
                self.fill();
                cr.arc(48.0, 48.0, 5.0, 0.0, TAU);
                self.color(tint, 1.0);
                self.fill();
            }
            Shape::App => {
                self.round(12.0, 12.0, 72.0, 72.0, 16.0);
                self.color(tint, 1.0);
                self.fill();
                cr.move_to(32.0, 36.0);
                cr.line_to(44.0, 48.0);
                cr.line_to(32.0, 60.0);
                cr.move_to(51.0, 60.0);
                cr.line_to(65.0, 60.0);
                self.color(color, 1.0);
                self.stroke(6.0);
            }
            _ => {
                self.page(color);
                self.tag(color, tag);
            }
        }
    }

    fn slider(&self, color: Rgb) {
        self.round(41.0, 18.0, 14.0, 24.0, 4.5);
        self.color(color, 1.0);
        self.fill();
        self.round(45.5, 32.0, 5.0, 5.5, 2.0);
        self.color(self.tint(color), 1.0);
        self.fill();
    }

    fn vinyl(&self, color: Rgb) {
        let cr = self.cr;
        let tint = self.tint(color);
        cr.arc(56.0, 48.0, 28.0, 0.0, TAU);
        self.color(tint, 1.0);
        self.fill();
        cr.set_line_cap(cairo::LineCap::Round);
        self.color(mix(tint, color, 0.55), 1.0);
        for start in [-0.6, 2.54] {
            cr.arc(56.0, 48.0, 20.0, start, start + 1.2);
            self.stroke(3.0);
        }
        cr.arc(56.0, 48.0, 9.0, 0.0, TAU);
        self.color(color, 1.0);
        self.fill();
        cr.arc(56.0, 48.0, 2.5, 0.0, TAU);
        self.color(tint, 1.0);
        self.fill();
    }

    /// A sleeve for a file without a cover: a few bars made from its name.
    fn sleeve(&self, color: Rgb, seed: u64) {
        self.round(6.0, 17.0, 62.0, 62.0, 9.0);
        self.color(color, 1.0);
        self.fill();
        let mut state = seed | 1;
        for i in 0..5 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let noise = (state % 1000) as f64 / 1000.0;
            // Loud in the middle, quiet at both ends.
            let swell = ((f64::from(i) + 1.0) / 6.0 * PI).sin();
            let h = 6.0 + 26.0 * swell * (0.45 + 0.55 * noise);
            self.round(18.0 + 8.4 * f64::from(i), 48.0 - h / 2.0, 4.4, h, 2.2);
            self.color(self.tint(color), 1.0);
            self.fill();
        }
    }

    // -- list rows ----------------------------------------------------------

    /// Flat, solid and simple: read at 16 to 32 pixels.
    fn small(&self, shape: Shape, color: Rgb) {
        let cr = self.cr;
        let ink = ink_on(color);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        match shape {
            Shape::Folder => {
                self.round(6.0, 12.0, 42.0, 40.0, 9.0);
                self.color(mix(color, [0.0; 3], 0.36), 1.0);
                self.fill();
                self.round(6.0, 21.0, 84.0, 40.0, 9.0);
                self.color(mix(color, [0.0; 3], 0.36), 1.0);
                self.fill();
                self.round(6.0, 33.0, 84.0, 51.0, 10.0);
                self.color(color, 1.0);
                let _ = cr.fill_preserve();
                cr.new_path();
            }
            Shape::Photo | Shape::Film | Shape::Package | Shape::App => {
                self.round(7.0, 9.0, 82.0, 78.0, 18.0);
                self.color(color, 1.0);
                let _ = cr.fill_preserve();
                let _ = cr.save();
                cr.clip();
                self.color(ink, 0.9);
                match shape {
                    Shape::Photo => {
                        cr.arc(64.0, 34.0, 9.0, 0.0, TAU);
                        self.fill();
                        cr.move_to(7.0, 80.0);
                        cr.line_to(35.0, 44.0);
                        cr.line_to(54.0, 66.0);
                        cr.line_to(66.0, 54.0);
                        cr.line_to(92.0, 80.0);
                        cr.line_to(92.0, 90.0);
                        cr.line_to(7.0, 90.0);
                        cr.close_path();
                        self.fill();
                    }
                    Shape::Film => {
                        cr.move_to(38.0, 30.0);
                        cr.line_to(66.0, 48.0);
                        cr.line_to(38.0, 66.0);
                        cr.close_path();
                        let _ = cr.fill_preserve();
                        self.stroke(6.0);
                    }
                    Shape::Package => {
                        for (i, y) in [9.0, 21.0, 33.0, 45.0].into_iter().enumerate() {
                            let x = if i % 2 == 0 { 37.0 } else { 48.0 };
                            self.round(x, y, 11.0, 9.0, 1.5);
                            self.fill();
                        }
                        self.round(38.0, 57.0, 20.0, 18.0, 5.0);
                        self.fill();
                    }
                    _ => {
                        cr.move_to(28.0, 33.0);
                        cr.line_to(43.0, 48.0);
                        cr.line_to(28.0, 63.0);
                        cr.move_to(52.0, 64.0);
                        cr.line_to(69.0, 64.0);
                        self.stroke(9.0);
                    }
                }
                let _ = cr.restore();
                cr.new_path();
            }
            Shape::Record | Shape::Disc => {
                cr.arc(48.0, 48.0, 41.0, 0.0, TAU);
                self.color(color, 1.0);
                let _ = cr.fill_preserve();
                cr.new_path();
                self.color(ink, 0.45);
                cr.arc(48.0, 48.0, 28.0, -2.6, -1.0);
                self.stroke(6.0);
                cr.arc(48.0, 48.0, 28.0, 0.54, 2.14);
                self.stroke(6.0);
                self.color(ink, 0.92);
                cr.arc(48.0, 48.0, 13.0, 0.0, TAU);
                self.fill();
            }
            Shape::Text | Shape::Code | Shape::Sheet | Shape::Font | Shape::Blank => {
                let (x, y, w, h, r, f) = (14.0, 6.0, 68.0, 84.0, 11.0, 25.0);
                cr.new_path();
                cr.move_to(x + w - f, y);
                cr.line_to(x + w, y + f);
                cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
                cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
                cr.arc(x + r, y + r, r, PI, 1.5 * PI);
                cr.close_path();
                self.color(color, 1.0);
                let _ = cr.fill_preserve();
                cr.new_path();
                cr.move_to(x + w - f, y);
                cr.line_to(x + w, y + f);
                cr.line_to(x + w - f, y + f);
                cr.close_path();
                self.color(mix(color, [0.0; 3], 0.4), 1.0);
                self.fill();
                self.color(ink, 0.88);
                match shape {
                    Shape::Code => {
                        cr.move_to(38.0, 45.0);
                        cr.line_to(27.0, 58.0);
                        cr.line_to(38.0, 71.0);
                        cr.move_to(58.0, 45.0);
                        cr.line_to(69.0, 58.0);
                        cr.line_to(58.0, 71.0);
                        self.stroke(8.0);
                    }
                    Shape::Text => {
                        for (y, end) in [(44.0, 68.0), (58.0, 68.0), (72.0, 52.0)] {
                            cr.move_to(29.0, y);
                            cr.line_to(end, y);
                            self.stroke(7.0);
                        }
                    }
                    Shape::Sheet => {
                        for y in [40.0, 58.0] {
                            for x in [27.0, 50.0] {
                                self.round(x, y, 18.0, 13.0, 2.0);
                                self.fill();
                            }
                        }
                    }
                    Shape::Font => {
                        cr.move_to(31.0, 74.0);
                        cr.line_to(48.0, 38.0);
                        cr.line_to(65.0, 74.0);
                        cr.move_to(38.0, 63.0);
                        cr.line_to(58.0, 63.0);
                        self.stroke(7.5);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_and_tags() {
        assert_eq!(extension("photo.JPG"), "jpg");
        assert_eq!(extension("a.tar.xz"), "xz");
        assert_eq!(extension(".bashrc"), "");
        assert_eq!(extension("Makefile"), "");
        assert_eq!(tag_text("rs"), "RS");
        assert_eq!(tag_text("averylongone"), "");
        assert_eq!(tag_text("é"), "");
    }

    #[test]
    fn shapes() {
        assert_eq!(Shape::of(Kind::Folder, "iso"), Shape::Folder);
        assert_eq!(Shape::of(Kind::Code, "csv"), Shape::Sheet);
        assert_eq!(Shape::of(Kind::Code, "rs"), Shape::Code);
        assert_eq!(Shape::of(Kind::Other, "iso"), Shape::Disc);
        assert_eq!(Shape::of(Kind::Other, "ttf"), Shape::Font);
        assert_eq!(Shape::of(Kind::Other, ""), Shape::Blank);
    }

    #[test]
    fn ink_reads_on_any_color() {
        assert_eq!(ink_on([1.0, 0.95, 0.6]), [0.08, 0.08, 0.11]);
        assert_eq!(ink_on([0.1, 0.1, 0.4]), [1.0; 3]);
    }
}
