//! Network locations (sftp://, smb://, ftp://, dav://, nfs://, mtp://...):
//! when listing fails because the location is not mounted, mount it (GTK
//! asks for a password if needed) and list again. Works for the path bar
//! (Ctrl+L), bookmarks and the Network place (network:///).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::ZyftWindow;

thread_local! {
    /// URIs being mounted (or just tried), so a failure never loops.
    static TRYING: RefCell<HashSet<String>> = RefCell::default();
}

pub const NETWORK_URI: &str = "network:///";

impl ZyftWindow {
    pub(super) fn install_network(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.model.loader.connect_error_notify(move |loader| {
            let (Some(this), Some(err), Some(file)) =
                (weak.upgrade(), loader.error(), loader.file())
            else {
                return;
            };
            if err.matches(gio::IOErrorEnum::NotMounted) {
                this.mount_and_reload(file);
            }
        });
    }

    fn mount_and_reload(self: &Rc<Self>, file: gio::File) {
        let uri = file.uri().to_string();
        if !TRYING.with(|t| t.borrow_mut().insert(uri.clone())) {
            return; // already tried: the listing error stays shown
        }
        let host = file
            .uri_scheme()
            .map(|s| s.to_string())
            .and_then(|s| {
                glib::Uri::parse(&uri, glib::UriFlags::NONE)
                    .ok()
                    .and_then(|u| u.host().map(|h| format!("{h} ({s})")))
            })
            .unwrap_or_else(|| file.parse_name().to_string());
        self.notice.remove_css_class("error");
        self.notice.set_text(&format!("Connecting to {host}…"));
        let op = gtk::MountOperation::new(Some(&self.window));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = file
                .mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&op))
                .await;
            // Allow another try later (e.g. after a wrong password).
            let u = uri.clone();
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                TRYING.with(|t| t.borrow_mut().remove(&u));
            });
            let Some(this) = weak.upgrade() else { return };
            if !this.location.borrow().equal(&file) {
                return;
            }
            match result {
                Ok(()) => {
                    this.notice.set_text("");
                    this.load_location();
                }
                Err(e) if e.matches(gio::IOErrorEnum::AlreadyMounted) => this.load_location(),
                Err(e) if e.matches(gio::IOErrorEnum::FailedHandled) => {
                    this.notice.set_text("Connection cancelled");
                }
                Err(e) => this.report_error(&format!("Cannot connect to {host}: {}", e.message())),
            }
        });
    }
}
