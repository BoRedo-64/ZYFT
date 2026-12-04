//! Small modal dialogs: name conflicts and error lists. Plus a tiny
//! one-shot channel to await a dialog's answer.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use gtk::prelude::*;
use gtk::{gdk, glib};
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
