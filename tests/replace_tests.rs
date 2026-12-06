//! Replace moves the existing item to the trash, and reports it so undo can
//! bring it back. Its own test binary (one test) so the trash can be pointed
//! at a temporary folder before GLib reads `XDG_DATA_HOME`; it never touches
//! the real trash.

use std::ffi::OsString;
use std::fs;

use gtk::gio;
use gtk::gio::prelude::*;
use tempfile::TempDir;
use zyft::ops::exec::{self, Control, Item, Mode};

#[test]
fn replace_reports_the_trashed_original() {
    let tmp = TempDir::new().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir(&data).unwrap();
    // Must happen before anything asks GLib for the user folders.
    std::env::set_var("XDG_DATA_HOME", &data);
    std::env::set_var("HOME", tmp.path());
    assert_eq!(
        gtk::glib::user_data_dir(),
        data,
        "refusing to run: the trash would not be the temporary one"
    );

    let src = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(src.join("a.txt"), "new").unwrap();
    fs::write(dest.join("a.txt"), "old").unwrap();

    for mode in [Mode::Copy, Mode::Move] {
        if mode == Mode::Move {
            // The copy round left "new" in place; put an "old" back.
            fs::write(dest.join("a.txt"), "old").unwrap();
        }
        let item = Item {
            src_uri: gio::File::for_path(src.join("a.txt")).uri().to_string(),
            dest_dir_uri: gio::File::for_path(&dest).uri().to_string(),
            dest_name: OsString::from("a.txt"),
            replace: true,
        };
        let report = exec::run(mode, &[item], &Control::new());
        assert!(report.errors.is_empty(), "{mode:?}: {:?}", report.errors);
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "new");
        assert_eq!(report.replaced, vec![dest.join("a.txt")], "{mode:?}");
    }

    // Both originals are in the temporary trash, nothing was overwritten.
    let trashed: Vec<String> = fs::read_dir(data.join("Trash/files"))
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert_eq!(trashed, ["old", "old"]);

    // Without Replace nothing is reported.
    fs::write(src.join("b.txt"), "b").unwrap();
    let item = Item {
        src_uri: gio::File::for_path(src.join("b.txt")).uri().to_string(),
        dest_dir_uri: gio::File::for_path(&dest).uri().to_string(),
        dest_name: OsString::from("b.txt"),
        replace: true,
    };
    let report = exec::run(Mode::Copy, &[item], &Control::new());
    assert!(report.replaced.is_empty());
}
