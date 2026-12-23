//! Quick preview (Space, like Nautilus' previewer): a window showing the
//! selected item: images, text files, a large thumbnail for videos, PDFs
//! and documents (from the system thumbnailers), or a folder's item count.
//! Arrow keys move through the folder, Return opens the file, Space or
//! Escape closes. Everything is loaded off the main thread.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use super::ZyftWindow;
use crate::open_with;
use crate::view::model;

/// Text files: show at most this much.
const TEXT_MAX: usize = 512 * 1024;
/// Images larger than this are not loaded (a thumbnail is shown).
const IMAGE_MAX: u64 = 150 * 1024 * 1024;

pub(super) struct Preview {
    window: gtk::Window,
    body: gtk::Box,
    info: gtk::Label,
    current: RefCell<Option<gio::File>>,
    generation: Cell<u64>,
}

impl Preview {
    pub(super) fn close(&self) {
        self.window.close();
    }
}

impl ZyftWindow {
    pub(super) fn install_preview(self: &Rc<Self>) {
        // Follow the selection while open.
        let weak = Rc::downgrade(self);
        self.model
            .selection
            .connect_selection_changed(move |_, _, _| {
                let Some(this) = weak.upgrade() else { return };
                if this.preview.borrow().is_none() {
                    return;
                }
                let weak = Rc::downgrade(&this);
                glib::idle_add_local_once(move || {
                    if let Some(this) = weak.upgrade() {
                        this.update_preview();
                    }
                });
            });
    }

    pub(super) fn toggle_preview(self: &Rc<Self>) {
        if let Some(p) = self.preview.take() {
            p.window.close();
            return;
        }
        if self.selected_infos().is_empty() {
            return;
        }
        let preview = build(self);
        self.preview.replace(Some(preview));
        self.update_preview();
        if let Some(p) = self.preview.borrow().as_ref() {
            p.window.present();
        }
    }

    fn close_preview(self: &Rc<Self>) {
        if let Some(p) = self.preview.take() {
            p.window.close();
        }
        self.window.present();
        self.focus_list();
    }

    /// Previous (-1) or next (+1) item in the view.
    fn preview_step(self: &Rc<Self>, step: i64) {
        let n = i64::from(self.model.sorted.n_items());
        if n == 0 {
            return;
        }
        let selection = self.model.selection.selection();
        let at = if selection.size() > 0 {
            i64::from(selection.minimum())
        } else {
            -1
        };
        let next = (at + step).clamp(0, n - 1);
        if let Ok(pos) = u32::try_from(next) {
            self.list.scroll_to(
                pos,
                gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
            );
            self.model.selection.select_item(pos, true);
        }
    }

    fn update_preview(self: &Rc<Self>) {
        let Some(info) = self.selected_infos().into_iter().next() else {
            return;
        };
        let file = model::file_of(&info, &self.location.borrow());
        let preview = self.preview.borrow();
        let Some(p) = preview.as_ref() else { return };
        if p.current.borrow().as_ref().is_some_and(|f| f.equal(&file)) {
            return;
        }
        p.current.replace(Some(file.clone()));
        let generation = p.generation.get() + 1;
        p.generation.set(generation);
        p.window.set_title(Some(&info.display_name()));
        p.info.set_text(&describe(&info));
        while let Some(child) = p.body.first_child() {
            p.body.remove(&child);
        }
        let spinner = gtk::Spinner::new();
        spinner.set_spinning(true);
        spinner.set_size_request(32, 32);
        centered(&p.body, &spinner);

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let content = load(&info, &file).await;
            let Some(this) = weak.upgrade() else { return };
            let preview = this.preview.borrow();
            let Some(p) = preview.as_ref() else { return };
            if p.generation.get() != generation {
                return; // moved on
            }
            while let Some(child) = p.body.first_child() {
                p.body.remove(&child);
            }
            p.body.append(&content);
        });
    }
}

fn build(tab: &Rc<ZyftWindow>) -> Preview {
    let window = gtk::Window::builder()
        .title("Preview")
        .transient_for(&tab.window)
        .default_width(760)
        .default_height(500)
        .build();
    if let Some(app) = tab.window.application() {
        window.set_application(Some(&app));
    }
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_vexpand(true);
    root.append(&body);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.set_margin_top(6);
    bar.set_margin_bottom(6);
    bar.set_margin_start(10);
    bar.set_margin_end(6);
    let info = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::Middle)
        .build();
    info.add_css_class("dim-label");
    let open = gtk::Button::with_label("Open");
    bar.append(&info);
    bar.append(&open);
    root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    root.append(&bar);
    window.set_child(Some(&root));

    let weak: Weak<ZyftWindow> = Rc::downgrade(tab);
    let open_current = move || {
        let Some(this) = weak.upgrade() else { return };
        let file = this
            .preview
            .borrow()
            .as_ref()
            .and_then(|p| p.current.borrow().clone());
        let info = this.selected_infos().into_iter().next();
        let Some(file) = file else { return };
        this.close_preview();
        if info.as_ref().is_some_and(model::is_dir) {
            this.navigate_to(file);
        } else {
            open_with::open_default(this.window.upcast_ref(), file, this.error_sink());
        }
    };
    let oc = open_current.clone();
    open.connect_clicked(move |_| oc());

    let keys = gtk::EventControllerKey::new();
    let weak = Rc::downgrade(tab);
    keys.connect_key_pressed(move |_, key, _, state| {
        let Some(this) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::Escape | gdk::Key::space => this.close_preview(),
            gdk::Key::Left | gdk::Key::Up | gdk::Key::Page_Up => this.preview_step(-1),
            gdk::Key::Right | gdk::Key::Down | gdk::Key::Page_Down => this.preview_step(1),
            gdk::Key::Return | gdk::Key::KP_Enter => open_current(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);

    let weak = Rc::downgrade(tab);
    let w = window.clone();
    window.connect_close_request(move |_| {
        if let Some(this) = weak.upgrade() {
            // Closed by the window manager: forget it.
            let ours = this
                .preview
                .borrow()
                .as_ref()
                .is_some_and(|p| p.window == w);
            if ours {
                this.preview.take();
            }
        }
        glib::Propagation::Proceed
    });

    Preview {
        window,
        body,
        info,
        current: RefCell::default(),
        generation: Cell::new(0),
    }
}

fn centered(body: &gtk::Box, child: &impl IsA<gtk::Widget>) {
    child.set_halign(gtk::Align::Center);
    child.set_valign(gtk::Align::Center);
    child.set_vexpand(true);
    body.append(child);
}

fn describe(info: &gio::FileInfo) -> String {
    let ct = info
        .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .map(|s| s.to_string())
        .unwrap_or_default();
    let kind = if model::is_dir(info) {
        "Folder".to_owned()
    } else {
        gio::content_type_get_description(&ct).to_string()
    };
    let mut parts = vec![info.display_name().to_string(), kind];
    if !model::is_dir(info) {
        parts.push(glib::format_size(u64::try_from(info.size()).unwrap_or(0)).to_string());
    }
    if let Some(d) = info
        .modification_date_time()
        .and_then(|d| d.to_local().ok())
        .and_then(|d| d.format("%e %b %Y %H:%M").ok())
    {
        parts.push(d.trim().to_owned());
    }
    parts.join("  ·  ")
}

enum Kind {
    Folder,
    Image,
    Text,
    Other,
}

fn kind_of(info: &gio::FileInfo) -> Kind {
    if model::is_dir(info) {
        return Kind::Folder;
    }
    let ct = info
        .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .map(|s| s.to_string())
        .unwrap_or_default();
    let size = u64::try_from(info.size()).unwrap_or(0);
    if ct.starts_with("image/") && size <= IMAGE_MAX {
        Kind::Image
    } else if gio::content_type_is_a(&ct, "text/plain")
        || matches!(
            ct.as_str(),
            "application/json" | "application/xml" | "application/x-desktop" | "application/toml"
        )
        || size == 0
    {
        Kind::Text
    } else {
        Kind::Other
    }
}

/// Builds the preview widget for an item (work runs in threads).
async fn load(info: &gio::FileInfo, file: &gio::File) -> gtk::Widget {
    match kind_of(info) {
        Kind::Folder => folder(file, info).await,
        Kind::Image => {
            let f = file.clone();
            let texture = gio::spawn_blocking(move || {
                let bytes = f.load_bytes(gio::Cancellable::NONE).ok()?.0;
                gdk::Texture::from_bytes(&bytes).ok()
            })
            .await
            .ok()
            .flatten();
            match texture {
                Some(t) => picture(&t),
                None => other(file, info).await,
            }
        }
        Kind::Text => {
            let f = file.clone();
            let text = gio::spawn_blocking(move || read_text(&f))
                .await
                .ok()
                .flatten();
            match text {
                Some((text, truncated)) => text_view(&text, truncated),
                None => other(file, info).await,
            }
        }
        Kind::Other => other(file, info).await,
    }
}

fn read_text(file: &gio::File) -> Option<(String, bool)> {
    use std::io::Read;
    let stream = file.read(gio::Cancellable::NONE).ok()?;
    let mut reader = stream.into_read();
    let mut buf = Vec::with_capacity(64 * 1024);
    reader
        .by_ref()
        .take(TEXT_MAX as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    let truncated = buf.len() > TEXT_MAX;
    buf.truncate(TEXT_MAX);
    // Binary content: not a text preview.
    if buf.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    Some((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

fn picture(texture: &gdk::Texture) -> gtk::Widget {
    let picture = gtk::Picture::for_paintable(texture);
    picture.set_content_fit(gtk::ContentFit::ScaleDown);
    picture.set_can_shrink(true);
    picture.set_vexpand(true);
    picture.set_hexpand(true);
    picture.set_margin_top(8);
    picture.set_margin_bottom(8);
    picture.set_margin_start(8);
    picture.set_margin_end(8);
    picture.upcast()
}

fn text_view(text: &str, truncated: bool) -> gtk::Widget {
    let buffer = gtk::TextBuffer::new(None);
    buffer.set_text(text);
    if truncated {
        let mut end = buffer.end_iter();
        buffer.insert(&mut end, "\n\n… (only the first 512 KB is shown)");
    }
    let view = gtk::TextView::builder()
        .buffer(&buffer)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(12)
        .right_margin(12)
        .top_margin(10)
        .bottom_margin(10)
        .build();
    gtk::ScrolledWindow::builder()
        .child(&view)
        .vexpand(true)
        .build()
        .upcast()
}

fn icon_with(info: &gio::FileInfo, text: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_halign(gtk::Align::Center);
    b.set_valign(gtk::Align::Center);
    b.set_vexpand(true);
    let image = if crate::theme::icons() == crate::theme::Icons::Prism {
        let image = gtk::Image::new();
        crate::art::show(&image, info, None, None);
        image
    } else {
        match info.icon() {
            Some(i) => gtk::Image::from_gicon(&i),
            None => gtk::Image::from_icon_name("text-x-generic"),
        }
    };
    image.set_pixel_size(128);
    b.append(&image);
    let label = gtk::Label::new(Some(text));
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Center);
    b.append(&label);
    b.upcast()
}

/// Large thumbnail (videos, PDFs, documents...) or the file's icon.
async fn other(file: &gio::File, info: &gio::FileInfo) -> gtk::Widget {
    let ct = info
        .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .map(|s| s.to_string())
        .unwrap_or_default();
    if let Some(path) = file.path() {
        let (uri, mime) = (file.uri().to_string(), ct.clone());
        let mtime = info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED);
        let texture =
            gio::spawn_blocking(move || crate::thumbs::large_blocking(&uri, &path, mtime, &mime))
                .await
                .ok()
                .flatten();
        if let Some(t) = texture {
            return picture(&t);
        }
    }
    icon_with(info, &info.display_name())
}

async fn folder(file: &gio::File, info: &gio::FileInfo) -> gtk::Widget {
    let mut count = 0u64;
    let mut more = false;
    if let Ok(e) = file
        .enumerate_children_future(
            "standard::name",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
        .await
    {
        loop {
            match e.next_files_future(500, glib::Priority::DEFAULT).await {
                Ok(batch) if !batch.is_empty() => {
                    count += batch.len() as u64;
                    if count >= 100_000 {
                        more = true;
                        break;
                    }
                }
                _ => break,
            }
        }
    }
    let text = format!(
        "{}\n{}{} item{}",
        info.display_name(),
        if more { "over " } else { "" },
        count,
        if count == 1 { "" } else { "s" }
    );
    icon_with(info, &text)
}
