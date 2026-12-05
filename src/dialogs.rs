//! Small modal dialogs: name conflicts and error lists. Plus a tiny
//! one-shot channel to await a dialog's answer.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use zyft::ops::Resolution;

struct Shared<T> {
    value: Option<T>,
    waker: Option<Waker>,
    closed: bool,
}

pub struct Sender<T>(Rc<RefCell<Shared<T>>>);
pub struct Receiver<T>(Rc<RefCell<Shared<T>>>);

/// Single-threaded one-shot channel. The receiver yields `None` if the
/// sender is dropped without sending (e.g. the dialog was closed).
pub fn oneshot<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Rc::new(RefCell::new(Shared {
        value: None,
        waker: None,
        closed: false,
    }));
    (Sender(shared.clone()), Receiver(shared))
}

impl<T> Sender<T> {
    pub fn send(self, value: T) {
        self.0.borrow_mut().value = Some(value);
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        let mut s = self.0.borrow_mut();
        s.closed = true;
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }
}

impl<T> Future for Receiver<T> {
    type Output = Option<T>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let mut s = self.0.borrow_mut();
        if let Some(v) = s.value.take() {
            return Poll::Ready(Some(v));
        }
        if s.closed {
            return Poll::Ready(None);
        }
        s.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

pub fn dialog_window(parent: &gtk::Window, title: &str) -> gtk::Window {
    let dialog = gtk::Window::builder()
        .title(title)
        .modal(true)
        .transient_for(parent)
        .resizable(false)
        .default_width(420)
        .build();
    if let Some(app) = parent.application() {
        dialog.set_application(Some(&app));
    }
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
    dialog
}

pub fn padded_box() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_margin_top(16);
    b.set_margin_bottom(16);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b
}

/// Asks what to do about `name` existing in `dest_name`. `remaining` is
/// the number of further conflicts (offers "apply to all" if > 0).
/// Returns `None` if the whole paste is cancelled.
pub async fn ask_conflict(
    parent: &gtk::Window,
    name: &str,
    dest_name: &str,
    is_dir: bool,
    remaining: usize,
    existing: &gio::File,
    incoming: &gio::File,
) -> Option<(Resolution, bool)> {
    let dialog = dialog_window(parent, "Name Conflict");
    let root = padded_box();

    let kind = if is_dir { "A folder" } else { "A file" };
    let title = gtk::Label::new(Some(&format!(
        "{kind} named “{name}” already exists in “{dest_name}”"
    )));
    title.set_wrap(true);
    title.set_xalign(0.0);
    title.add_css_class("heading");
    let hint = gtk::Label::new(Some(
        "Replace moves the existing item to the Trash. Keep Both gives the new item a numbered name.",
    ));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    root.append(&title);
    root.append(&hint);
    // The two items side by side, filled in after the dialog shows.
    let cards = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    cards.set_homogeneous(true);
    cards.append(&comparison_card("Existing", existing));
    cards.append(&comparison_card("Replace with", incoming));
    root.append(&cards);

    let apply_all = gtk::CheckButton::with_label(&format!(
        "Apply to the other {remaining} conflict{}",
        if remaining == 1 { "" } else { "s" }
    ));
    apply_all.set_visible(remaining > 0);
    root.append(&apply_all);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let skip = gtk::Button::with_label("Skip");
    let keep = gtk::Button::with_label("Keep Both");
    let replace = gtk::Button::with_label("Replace");
    replace.add_css_class("destructive-action");
    keep.add_css_class("suggested-action");
    for b in [&cancel, &skip, &keep, &replace] {
        buttons.append(b);
    }
    root.append(&buttons);
    dialog.set_child(Some(&root));

    let (tx, rx) = oneshot::<(Resolution, bool)>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    for (button, resolution) in [
        (&skip, Resolution::Skip),
        (&keep, Resolution::KeepBoth),
        (&replace, Resolution::Replace),
    ] {
        let (tx, dialog, apply_all) = (tx.clone(), dialog.clone(), apply_all.clone());
        button.connect_clicked(move |_| {
            if let Some(tx) = tx.borrow_mut().take() {
                tx.send((resolution, apply_all.is_active()));
            }
            dialog.close();
        });
    }
    let d = dialog.clone();
    cancel.connect_clicked(move |_| d.close());
    // Closing the window any other way drops the sender: cancel.
    dialog.connect_close_request(move |_| {
        tx.borrow_mut().take();
        glib::Propagation::Proceed
    });

    dialog.present();
    keep.grab_focus();
    rx.await
}

/// A column with a thumbnail (or icon), a caption, size and date of
/// `file`. Info and thumbnail load asynchronously.
fn comparison_card(caption: &str, file: &gio::File) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let image = gtk::Image::from_icon_name("text-x-generic");
    image.set_pixel_size(96);
    let title = gtk::Label::new(Some(caption));
    title.add_css_class("heading");
    let details = gtk::Label::new(None);
    details.add_css_class("dim-label");
    details.set_justify(gtk::Justification::Center);
    card.append(&image);
    card.append(&title);
    card.append(&details);
    let file = file.clone();
    glib::spawn_future_local(async move {
        let Ok(info) = file
            .query_info_future(
                "standard::type,standard::icon,standard::size,standard::content-type,time::modified",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                glib::Priority::DEFAULT,
            )
            .await
        else {
            return;
        };
        if let Some(icon) = info.icon() {
            image.set_from_gicon(&icon);
        }
        let when = info
            .modification_date_time()
            .and_then(|t| t.to_local().ok())
            .and_then(|t| t.format("%e %b %Y %H:%M").ok())
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        let is_dir = info.file_type() == gio::FileType::Directory;
        let size = if is_dir {
            "Folder".to_owned()
        } else {
            glib::format_size(u64::try_from(info.size()).unwrap_or(0)).to_string()
        };
        details.set_text(&format!("{size}\n{when}"));
        // Thumbnail for local files the thumbnailers handle.
        let (Some(path), Some(mime), false) = (file.path(), info.content_type(), is_dir) else {
            return;
        };
        let mtime = info.attribute_uint64("time::modified");
        let uri = file.uri().to_string();
        let mime = mime.to_string();
        if let Ok(Some(texture)) =
            gio::spawn_blocking(move || crate::thumbs::large_blocking(&uri, &path, mtime, &mime))
                .await
        {
            image.set_paintable(Some(&texture));
        }
    });
    card
}

/// Asks to confirm a destructive action. Cancel has the focus; returns
/// true only if `action_label` was clicked.
pub async fn confirm(parent: &gtk::Window, title: &str, body: &str, action_label: &str) -> bool {
    let dialog = dialog_window(parent, title);
    let root = padded_box();
    let heading = gtk::Label::new(Some(title));
    heading.set_wrap(true);
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    let text = gtk::Label::new(Some(body));
    text.set_wrap(true);
    text.set_xalign(0.0);
    root.append(&heading);
    root.append(&text);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let ok = gtk::Button::with_label(action_label);
    ok.add_css_class("destructive-action");
    buttons.append(&cancel);
    buttons.append(&ok);
    root.append(&buttons);
    dialog.set_child(Some(&root));

    let (tx, rx) = oneshot::<bool>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let (t, d) = (tx.clone(), dialog.clone());
    ok.connect_clicked(move |_| {
        if let Some(tx) = t.borrow_mut().take() {
            tx.send(true);
        }
        d.close();
    });
    let d = dialog.clone();
    cancel.connect_clicked(move |_| d.close());
    dialog.connect_close_request(move |_| {
        tx.borrow_mut().take();
        glib::Propagation::Proceed
    });
    dialog.present();
    cancel.grab_focus();
    rx.await.unwrap_or(false)
}

/// Shows a list of errors from one operation.
pub fn show_errors(parent: &gtk::Window, title: &str, errors: &[String]) {
    let dialog = dialog_window(parent, title);
    dialog.set_resizable(true);
    dialog.set_default_size(520, 320);
    let root = padded_box();
    let heading = gtk::Label::new(Some(title));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    root.append(&heading);
    let text = gtk::Label::new(Some(&errors.join("\n")));
    text.set_xalign(0.0);
    text.set_yalign(0.0);
    text.set_wrap(true);
    text.set_selectable(true);
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&text)
        .build();
    root.append(&scroll);
    let close = gtk::Button::with_label("Close");
    close.set_halign(gtk::Align::End);
    let d = dialog.clone();
    close.connect_clicked(move |_| d.close());
    root.append(&close);
    dialog.set_child(Some(&root));
    dialog.present();
    close.grab_focus();
    text.select_region(0, 0);
}

/// Asks for the password of an encrypted archive. `wrong` says the last
/// try failed. Returns None on Cancel.
pub async fn ask_password(parent: &gtk::Window, file: &str, wrong: bool) -> Option<String> {
    let dialog = dialog_window(parent, "Password Required");
    let root = padded_box();
    let heading = gtk::Label::new(Some(if wrong {
        "Wrong Password"
    } else {
        "Password Required"
    }));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    let body = if wrong {
        format!("The password for “{file}” is not correct. Try again:")
    } else {
        format!("“{file}” is password-protected. Enter its password:")
    };
    let text = gtk::Label::new(Some(&body));
    text.set_wrap(true);
    text.set_xalign(0.0);
    let entry = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .hexpand(true)
        .build();
    root.append(&heading);
    root.append(&text);
    root.append(&entry);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let ok = gtk::Button::with_label("Extract");
    ok.add_css_class("suggested-action");
    ok.set_sensitive(false);
    buttons.append(&cancel);
    buttons.append(&ok);
    root.append(&buttons);
    dialog.set_child(Some(&root));

    let (tx, rx) = oneshot::<String>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let o = ok.clone();
    entry.connect_changed(move |e| o.set_sensitive(!e.text().is_empty()));
    let (t, d, e) = (tx.clone(), dialog.clone(), entry.clone());
    ok.connect_clicked(move |_| {
        if let Some(tx) = t.borrow_mut().take() {
            tx.send(e.text().to_string());
        }
        d.close();
    });
    let o = ok.clone();
    entry.connect_activate(move |_| {
        if o.is_sensitive() {
            o.emit_clicked();
        }
    });
    let d = dialog.clone();
    cancel.connect_clicked(move |_| d.close());
    dialog.connect_close_request(move |_| {
        tx.borrow_mut().take();
        glib::Propagation::Proceed
    });
    dialog.present();
    entry.grab_focus();
    rx.await
}
