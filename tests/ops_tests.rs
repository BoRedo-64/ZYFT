//! Integration tests for `zyft::ops::exec` on temporary directories only.
//! (Replace is not tested here: it uses the real trash, outside the temp dir.)

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;

use gtk::gio;
use gtk::gio::prelude::*;
use tempfile::TempDir;
use zyft::ops::exec::{self, Control, Item, Mode};

fn uri(path: &Path) -> String {
    gio::File::for_path(path).uri().to_string()
}

fn item(src: &Path, dest_dir: &Path, name: &str) -> Item {
    Item {
        src_uri: uri(src),
        dest_dir_uri: uri(dest_dir),
        dest_name: OsString::from(name),
        replace: false,
    }
}

/// Names in `dir`, sorted, including hidden ones.
fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .expect("test dir readable")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn no_partials(dir: &Path) -> bool {
    !names(dir).iter().any(|n| n.starts_with(".zyft-partial-"))
}

fn tree(root: &Path) {
    fs::create_dir_all(root.join("sub/deeper")).expect("mkdir");
    fs::write(root.join("a.txt"), "hello").expect("write");
    fs::write(root.join("sub/b.bin"), vec![7u8; 100_000]).expect("write");
    fs::write(root.join("sub/deeper/c.txt"), "c").expect("write");
    symlink("a.txt", root.join("link-to-a")).expect("symlink");
    symlink("does-not-exist", root.join("dangling")).expect("symlink");
}

#[test]
fn copies_a_tree_without_following_links() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).expect("mkdir");

    let report = exec::run(Mode::Copy, &[item(&src, &dst, "copy")], &Control::new());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.created, vec![OsString::from("copy")]);

    let copy = dst.join("copy");
    assert_eq!(
        fs::read_to_string(copy.join("a.txt")).expect("read"),
        "hello"
    );
    assert_eq!(
        fs::read(copy.join("sub/b.bin")).expect("read").len(),
        100_000
    );
    assert_eq!(
        fs::read_to_string(copy.join("sub/deeper/c.txt")).expect("read"),
        "c"
    );
    // Links are copied as links, with the same target (dangling ones too).
    let meta = fs::symlink_metadata(copy.join("link-to-a")).expect("lstat");
    assert!(meta.file_type().is_symlink());
    assert_eq!(
        fs::read_link(copy.join("link-to-a")).expect("readlink"),
        Path::new("a.txt")
    );
    assert!(fs::symlink_metadata(copy.join("dangling"))
        .expect("lstat")
        .file_type()
        .is_symlink());
    // Source untouched, no temporary names left.
    assert_eq!(names(&src), names(&copy));
    assert!(no_partials(&dst));
}

#[test]
fn copy_to_a_new_name() {
    let tmp = TempDir::new().expect("tempdir");
    let f = tmp.path().join("a.txt");
    fs::write(&f, "x").expect("write");
    let report = exec::run(
        Mode::Copy,
        &[item(&f, tmp.path(), "a (2).txt")],
        &Control::new(),
    );
    assert!(report.errors.is_empty());
    assert_eq!(names(tmp.path()), vec!["a (2).txt", "a.txt"]);
}

#[test]
fn never_overwrites_without_replace() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    fs::create_dir_all(&src).expect("mkdir");
    fs::create_dir_all(&dst).expect("mkdir");
    fs::write(src.join("a.txt"), "new").expect("write");
    fs::write(dst.join("a.txt"), "old").expect("write");

    let report = exec::run(
        Mode::Copy,
        &[item(&src.join("a.txt"), &dst, "a.txt")],
        &Control::new(),
    );
    assert_eq!(report.errors.len(), 1);
    assert_eq!(fs::read_to_string(dst.join("a.txt")).expect("read"), "old");
    assert!(no_partials(&dst));
}

#[test]
fn cancelled_copy_leaves_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).expect("mkdir");
    let ctl = Control::new();
    ctl.cancel.cancel();

    let report = exec::run(Mode::Copy, &[item(&src, &dst, "copy")], &ctl);
    assert!(report.cancelled);
    assert!(names(&dst).is_empty(), "{:?}", names(&dst));
}

#[test]
fn move_on_same_filesystem() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).expect("mkdir");

    let report = exec::run(Mode::Move, &[item(&src, &dst, "moved")], &Control::new());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!src.exists());
    assert!(dst.join("moved/sub/deeper/c.txt").exists());
    assert!(no_partials(&dst));
}

#[test]
fn cross_filesystem_move_copies_verifies_then_removes() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).expect("mkdir");
    let ctl = Control {
        force_copy_for_move: true,
        ..Control::new()
    };

    let report = exec::run(Mode::Move, &[item(&src, &dst, "moved")], &ctl);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!src.exists());
    assert_eq!(
        fs::read(dst.join("moved/sub/b.bin")).expect("read").len(),
        100_000
    );
    assert!(fs::symlink_metadata(dst.join("moved/link-to-a"))
        .expect("lstat")
        .file_type()
        .is_symlink());
}

#[test]
fn failed_copy_keeps_the_source_and_leaves_no_partial() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).expect("mkdir");
    // An unreadable file in the middle of the tree makes the copy fail.
    let locked = src.join("sub/locked.txt");
    fs::write(&locked, "secret").expect("write");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::read(&locked).is_ok() {
        // Running as root: permissions are not enforced, nothing to test.
        return;
    }
    let ctl = Control {
        force_copy_for_move: true,
        ..Control::new()
    };

    let report = exec::run(Mode::Move, &[item(&src, &dst, "moved")], &ctl);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).expect("chmod back");
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    // Source fully intact, nothing under the final name, no partial left.
    assert!(src.join("a.txt").exists());
    assert!(src.join("sub/deeper/c.txt").exists());
    assert!(locked.exists());
    assert!(!dst.join("moved").exists());
    assert!(no_partials(&dst));
}

#[test]
fn copy_into_read_only_folder_fails_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("a.txt");
    let dst = tmp.path().join("ro");
    fs::write(&src, "x").expect("write");
    fs::create_dir(&dst).expect("mkdir");
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o555)).expect("chmod");
    let ctl = Control {
        force_copy_for_move: true,
        ..Control::new()
    };
    let report = exec::run(Mode::Move, &[item(&src, &dst, "a.txt")], &ctl);
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o755)).expect("chmod back");
    if report.errors.is_empty() {
        return; // root
    }
    assert!(src.exists());
    assert!(names(&dst).is_empty());
}

#[test]
fn refuses_to_put_a_folder_inside_itself() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    tree(&src);
    for mode in [Mode::Copy, Mode::Move] {
        let report = exec::run(
            mode,
            &[item(&src, &src.join("sub"), "src")],
            &Control::new(),
        );
        assert_eq!(report.errors.len(), 1, "{mode:?}");
        assert!(src.join("a.txt").exists());
        assert!(!src.join("sub/src").exists());
    }
}

#[test]
fn moving_onto_itself_is_a_no_op() {
    let tmp = TempDir::new().expect("tempdir");
    let f = tmp.path().join("a.txt");
    fs::write(&f, "x").expect("write");
    let report = exec::run(
        Mode::Move,
        &[item(&f, tmp.path(), "a.txt")],
        &Control::new(),
    );
    assert!(report.errors.is_empty());
    assert!(report.created.is_empty());
    assert!(f.exists());
}

#[test]
fn cancel_during_a_copy_leaves_no_partial_and_keeps_the_source() {
    let tmp = TempDir::new().expect("tempdir");
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    fs::create_dir_all(&src).expect("mkdir");
    fs::create_dir(&dst).expect("mkdir");
    for i in 0..3000 {
        fs::write(src.join(format!("f{i}")), "x").expect("write");
    }
    let ctl = std::sync::Arc::new(Control {
        force_copy_for_move: true,
        ..Control::new()
    });
    // Cancel once a few hundred entries are copied.
    let watcher = {
        let ctl = ctl.clone();
        std::thread::spawn(move || loop {
            let done = ctl.progress.lock().map(|p| p.done_entries).unwrap_or(0);
            if done > 300 {
                ctl.cancel.cancel();
                return;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        })
    };
    let report = exec::run(Mode::Move, &[item(&src, &dst, "moved")], &ctl);
    watcher.join().expect("watcher");
    assert!(report.cancelled, "{report:?}");
    assert!(names(&dst).is_empty(), "{:?}", names(&dst));
    assert_eq!(fs::read_dir(&src).expect("read").count(), 3000);
}

// ---------------------------------------------------------------------------
// Trash folders (a fake freedesktop trash inside the temp dir).

use zyft::ops::trash::{self, TrashDir};

/// A trash folder in `root/Trash`, holding `name` (a file, or a folder with
/// a symlink inside) trashed from `orig` at `date`.
fn fake_trash(root: &Path) -> TrashDir {
    let dir = root.join("Trash");
    fs::create_dir_all(dir.join("files")).expect("mkdir");
    fs::create_dir_all(dir.join("info")).expect("mkdir");
    TrashDir {
        dir,
        topdir: root.to_path_buf(),
    }
}

fn put_in_trash(trash: &TrashDir, name: &str, orig: &str, date: &str, body: &str) {
    fs::write(trash.dir.join("files").join(name), body).expect("write");
    fs::write(
        trash.dir.join("info").join(format!("{name}.trashinfo")),
        format!("[Trash Info]\nPath={orig}\nDeletionDate={date}\n"),
    )
    .expect("write");
}

#[test]
fn restore_picks_the_latest_and_cleans_its_info() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    let home = tmp.path().join("home");
    fs::create_dir(&home).expect("mkdir");
    let orig = home.join("a b.txt");
    let encoded = format!("{}/a%20b.txt", home.display());
    put_in_trash(&trash, "a b.txt", &encoded, "2026-01-01T10:00:00", "old");
    put_in_trash(&trash, "a b.2.txt", &encoded, "2026-01-02T10:00:00", "new");

    let report = trash::restore_from(std::slice::from_ref(&trash), std::slice::from_ref(&orig));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.restored, vec![orig.clone()]);
    assert_eq!(fs::read_to_string(&orig).expect("restored"), "new");
    assert_eq!(names(&trash.dir.join("files")), vec!["a b.txt"]);
    assert_eq!(names(&trash.dir.join("info")), vec!["a b.txt.trashinfo"]);

    // Trashed again under the same name, then restored again: the earlier
    // gvfs-based restore lost track of exactly this.
    fs::rename(&orig, trash.dir.join("files").join("a b.2.txt")).expect("rename");
    put_in_trash(&trash, "a b.2.txt", &encoded, "2026-01-03T10:00:00", "new");
    let report = trash::restore_from(std::slice::from_ref(&trash), std::slice::from_ref(&orig));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(fs::read_to_string(&orig).expect("restored"), "new");
}

#[test]
fn restore_never_overwrites() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    let orig = tmp.path().join("x.txt");
    put_in_trash(
        &trash,
        "x.txt",
        &orig.display().to_string(),
        "2026-01-01T10:00:00",
        "trashed",
    );
    fs::write(&orig, "newer file").expect("write");

    let report = trash::restore_from(std::slice::from_ref(&trash), std::slice::from_ref(&orig));
    assert!(report.restored.is_empty());
    assert_eq!(report.errors.len(), 1);
    assert_eq!(fs::read_to_string(&orig).expect("kept"), "newer file");
    assert_eq!(names(&trash.dir.join("files")), vec!["x.txt"]);
    assert_eq!(names(&trash.dir.join("info")), vec!["x.txt.trashinfo"]);
}

#[test]
fn restore_relative_path_uses_topdir() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    put_in_trash(&trash, "r.txt", "r.txt", "2026-01-01T10:00:00", "r");
    let orig = tmp.path().join("r.txt");
    let report = trash::restore_from(std::slice::from_ref(&trash), std::slice::from_ref(&orig));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(orig.exists());
}

#[test]
fn empty_deletes_only_inside_the_trash_and_never_follows_links() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).expect("mkdir");
    fs::write(outside.join("keep.txt"), "keep").expect("write");

    put_in_trash(&trash, "f.txt", "/x/f.txt", "2026-01-01T10:00:00", "f");
    let folder = trash.dir.join("files").join("dir");
    fs::create_dir(&folder).expect("mkdir");
    fs::write(folder.join("inner.txt"), "i").expect("write");
    symlink(&outside, folder.join("link-to-outside")).expect("symlink");
    symlink(&outside, trash.dir.join("files").join("toplink")).expect("symlink");
    fs::write(
        trash.dir.join("info").join("dir.trashinfo"),
        "[Trash Info]\nPath=/x/dir\n",
    )
    .expect("write");
    fs::write(trash.dir.join("directorysizes"), "1 2 dir\n").expect("write");

    let report = trash::empty_dirs(std::slice::from_ref(&trash), &Control::new());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!report.cancelled);
    assert_eq!(report.deleted, 3);
    assert!(names(&trash.dir.join("files")).is_empty());
    assert!(names(&trash.dir.join("info")).is_empty());
    assert!(!trash.dir.join("directorysizes").exists());
    assert_eq!(names(&outside), vec!["keep.txt"]);
}

#[test]
fn cancelled_empty_deletes_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    put_in_trash(&trash, "f.txt", "/x/f.txt", "2026-01-01T10:00:00", "f");
    let ctl = Control::new();
    ctl.cancel.cancel();
    let report = trash::empty_dirs(std::slice::from_ref(&trash), &ctl);
    assert!(report.cancelled);
    assert_eq!(names(&trash.dir.join("files")), vec!["f.txt"]);
}

#[test]
fn tree_size_counts_links_as_links_and_honours_cancel() {
    use std::sync::atomic::AtomicBool;
    use zyft::ops::props::tree_size;
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("root");
    fs::create_dir_all(root.join("sub/deeper")).unwrap();
    fs::write(root.join("a"), vec![0u8; 100]).unwrap();
    fs::write(root.join("sub/b"), vec![0u8; 50]).unwrap();
    fs::write(root.join("sub/deeper/c"), vec![0u8; 7]).unwrap();
    // A link to a big file and to a folder outside: neither is followed.
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("big"), vec![0u8; 100_000]).unwrap();
    symlink(outside.join("big"), root.join("link")).unwrap();
    symlink(&outside, root.join("dirlink")).unwrap();
    let link_len = fs::symlink_metadata(root.join("link")).unwrap().len()
        + fs::symlink_metadata(root.join("dirlink")).unwrap().len();

    let no = AtomicBool::new(false);
    let t = tree_size(std::slice::from_ref(&root), &no, |_| {});
    // a, sub, b, deeper, c, link, dirlink
    assert_eq!(t.items, 7);
    assert_eq!(t.bytes, 157 + link_len);
    assert!(!t.cancelled);

    // A plain file root counts as one item.
    let t = tree_size(&[root.join("a"), root.join("sub")], &no, |_| {});
    assert_eq!((t.items, t.bytes), (1 + 3, 100 + 57));

    let yes = AtomicBool::new(true);
    assert!(tree_size(&[root], &yes, |_| {}).cancelled);
}

mod archives {
    use super::*;
    use zyft::ops::archive::{compress, extract, Format};

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn round_trip_keeps_links_and_never_overwrites() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("folder/sub")).unwrap();
        fs::write(src.join("folder/sub/a.txt"), "hello").unwrap();
        fs::write(src.join("b.txt"), "bee").unwrap();
        // A link to something outside: stored as a link, not its target.
        fs::write(tmp.path().join("secret"), "outside").unwrap();
        symlink(tmp.path().join("secret"), src.join("folder/link")).unwrap();
        fs::write(src.join("Archive.zip"), "existing").unwrap();

        for format in Format::ALL {
            let ctl = Control::new();
            let items = [OsString::from("folder"), OsString::from("b.txt")];
            let made = compress(&src, &items, "Archive", format, 0, &ctl).unwrap();
            let made_path = src.join(&made);
            if format == Format::Zip {
                assert_eq!(made, OsString::from("Archive (2).zip"));
                assert_eq!(
                    fs::read_to_string(src.join("Archive.zip")).unwrap(),
                    "existing"
                );
            }
            // Extract elsewhere: two top items -> a folder named after it.
            let out = tmp.path().join(format!("out{}", format.ext()));
            fs::create_dir(&out).unwrap();
            let copy = out.join(&made);
            fs::copy(&made_path, &copy).unwrap();
            let got = extract(&copy, None, &Control::new()).unwrap();
            let root = out.join(&got);
            assert_eq!(
                fs::read_to_string(root.join("folder/sub/a.txt")).unwrap(),
                "hello"
            );
            assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "bee");
            let link = fs::symlink_metadata(root.join("folder/link")).unwrap();
            assert!(link.file_type().is_symlink(), "{format:?}: link not kept");
            // nothing temporary left over
            assert!(names(&out).iter().all(|n| !n.starts_with(".zyft-partial")));
            fs::remove_file(&made_path).unwrap();
        }
        assert!(names(&src).iter().all(|n| !n.starts_with(".zyft-partial")));
    }

    #[test]
    fn single_top_item_is_moved_out_with_a_free_name() {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path();
        fs::create_dir(d.join("photos")).unwrap();
        fs::write(d.join("photos/1.jpg"), "x").unwrap();
        let made = compress(
            d,
            &[OsString::from("photos")],
            "photos",
            Format::TarGz,
            0,
            &Control::new(),
        )
        .unwrap();
        assert_eq!(made, OsString::from("photos.tar.gz"));
        // "photos" still exists, so the extracted folder gets " (2)".
        let got = extract(&d.join(&made), None, &Control::new()).unwrap();
        assert_eq!(got, OsString::from("photos (2)"));
        assert_eq!(fs::read_to_string(d.join("photos (2)/1.jpg")).unwrap(), "x");
        assert_eq!(fs::read_to_string(d.join("photos/1.jpg")).unwrap(), "x");
    }

    #[test]
    fn hostile_paths_stay_inside() {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path().join("d");
        fs::create_dir(&d).unwrap();
        // A tar with "../escaped" and "/abs-escaped" entries.
        let tar = d.join("evil.tar");
        let status = std::process::Command::new("python3")
            .arg("-I")
            .arg("-c")
            .arg(
                "import tarfile,io,sys\n\
                 t=tarfile.open(sys.argv[1],'w')\n\
                 for n in ['../escaped','/abs-escaped','ok.txt']:\n\
                 \x20 i=tarfile.TarInfo(n); i.size=2; t.addfile(i, io.BytesIO(b'hi'))\n\
                 t.close()",
            )
            .arg(&tar)
            .status()
            .unwrap();
        assert!(status.success());
        let _ = extract(&tar, None, &Control::new());
        assert!(!tmp.path().join("escaped").exists());
        assert!(!Path::new("/abs-escaped").exists());
        assert!(names(&d).iter().all(|n| !n.starts_with(".zyft-partial")));
    }

    #[test]
    fn names_that_look_like_options_or_includes_are_files() {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path().join("d");
        fs::create_dir(&d).unwrap();
        // "@x.tar" must be stored as a file, not replaced by the entries of
        // a real "x.tar" next to it; "--…" must not become an option.
        fs::write(d.join("@x.tar"), "at-file").unwrap();
        fs::write(d.join("x.tar"), "not an archive").unwrap();
        fs::write(d.join("--use-compress-program=false"), "dash").unwrap();
        let items = [
            OsString::from("@x.tar"),
            OsString::from("--use-compress-program=false"),
        ];
        let made = compress(&d, &items, "Archive", Format::TarGz, 0, &Control::new()).unwrap();
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::rename(d.join(&made), out.join(&made)).unwrap();
        let got = extract(&out.join(&made), None, &Control::new()).unwrap();
        let root = out.join(got);
        assert_eq!(fs::read_to_string(root.join("@x.tar")).unwrap(), "at-file");
        assert_eq!(
            fs::read_to_string(root.join("--use-compress-program=false")).unwrap(),
            "dash"
        );
    }

    #[test]
    fn cancelled_leaves_nothing() {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path();
        fs::write(d.join("f"), "x").unwrap();
        let ctl = Control::new();
        ctl.cancel.cancel();
        assert_eq!(
            compress(d, &[OsString::from("f")], "f", Format::Zip, 0, &ctl),
            Err(None)
        );
        assert_eq!(names(d), ["f"]);
    }
}

#[test]
fn archive_cancel_mid_run_leaves_nothing() {
    use std::sync::Arc;
    use zyft::ops::archive::{compress, Format};
    let tmp = TempDir::new().unwrap();
    let d = tmp.path().to_path_buf();
    fs::create_dir(d.join("data")).unwrap();
    // Incompressible data so xz takes a while.
    let mut seed: u64 = 1;
    for i in 0..60 {
        let mut buf = vec![0u8; 512 * 1024];
        for b in buf.iter_mut() {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *b = (seed >> 33) as u8;
        }
        fs::write(d.join("data").join(format!("f{i}")), buf).unwrap();
    }
    let ctl = Arc::new(Control::new());
    let c = ctl.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        c.cancel.cancel();
    });
    let result = compress(&d, &[OsString::from("data")], "big", Format::TarXz, 0, &ctl);
    canceller.join().unwrap();
    assert_eq!(result, Err(None));
    let left: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, vec![OsString::from("data")]);
}

/// Undo moves items back through `exec::run`: if the old name was taken
/// meanwhile, the move must fail and keep both files.
#[test]
fn move_back_onto_a_taken_name_never_overwrites() {
    let tmp = TempDir::new().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::write(b.join("f.txt"), "moved").unwrap();
    fs::write(a.join("f.txt"), "new one").unwrap();
    for force_copy in [false, true] {
        let mut ctl = Control::new();
        ctl.force_copy_for_move = force_copy;
        let report = exec::run(Mode::Move, &[item(&b.join("f.txt"), &a, "f.txt")], &ctl);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.done.is_empty());
        assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "new one");
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "moved");
    }
    // And when free, `done` maps source to destination.
    fs::remove_file(a.join("f.txt")).unwrap();
    let report = exec::run(
        Mode::Move,
        &[item(&b.join("f.txt"), &a, "f.txt")],
        &Control::new(),
    );
    assert_eq!(
        report.done,
        vec![(uri(&b.join("f.txt")), uri(&a.join("f.txt")))]
    );
}

// ---------------------------------------------------------------------------
// Encrypted archives

use zyft::ops::archive::{self as zarchive, ExtractError};

/// Makes `dir/enc.zip` holding `secret.txt`, encrypted with "hunter2".
fn encrypted_zip(dir: &Path) -> std::path::PathBuf {
    fs::write(dir.join("secret.txt"), "classified").unwrap();
    let zip = dir.join("enc.zip");
    let status = std::process::Command::new("bsdtar")
        .args([
            "--format",
            "zip",
            "--options",
            "zip:encryption=traditional",
            "--passphrase",
            "hunter2",
        ])
        .arg("-cf")
        .arg(&zip)
        .arg("-C")
        .arg(dir)
        .arg("secret.txt")
        .status()
        .unwrap();
    assert!(status.success());
    fs::remove_file(dir.join("secret.txt")).unwrap();
    zip
}

fn only_entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn encrypted_archive_asks_for_password_and_leaves_nothing() {
    let tmp = TempDir::new().unwrap();
    let zip = encrypted_zip(tmp.path());
    let r = zarchive::extract(&zip, None, &Control::new());
    assert_eq!(r, Err(ExtractError::Password { wrong: false }));
    let r = zarchive::extract(&zip, Some("nope"), &Control::new());
    assert_eq!(r, Err(ExtractError::Password { wrong: true }));
    // No temporary or partial output left behind.
    assert_eq!(only_entries(tmp.path()), vec!["enc.zip"]);
}

#[test]
fn encrypted_archive_extracts_with_the_right_password() {
    let tmp = TempDir::new().unwrap();
    let zip = encrypted_zip(tmp.path());
    let made = zarchive::extract(&zip, Some("hunter2"), &Control::new()).unwrap();
    assert_eq!(made, OsString::from("secret.txt"));
    assert_eq!(
        fs::read_to_string(tmp.path().join("secret.txt")).unwrap(),
        "classified"
    );
}

#[test]
fn restore_item_by_date_picks_that_exact_item() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    let home = tmp.path().join("home");
    fs::create_dir(&home).expect("mkdir");
    let orig = home.join("x.txt");
    let path = orig.display().to_string();
    put_in_trash(&trash, "x.txt", &path, "2026-01-01T10:00:00", "old");
    put_in_trash(&trash, "x.2.txt", &path, "2026-01-02T10:00:00", "new");
    let wanted = trash::Trashed {
        orig: orig.clone(),
        date: Some("2026-01-01T10:00:00".to_owned()),
    };
    let report = trash::restore_items_from(std::slice::from_ref(&trash), &[wanted]);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(fs::read_to_string(&orig).expect("restored"), "old");
    // The newer one stays in the trash with its info.
    assert!(trash.dir.join("files/x.2.txt").exists());
    assert!(trash.dir.join("info/x.2.txt.trashinfo").exists());
    assert!(!trash.dir.join("info/x.txt.trashinfo").exists());
}

#[test]
fn delete_items_removes_only_the_chosen_item() {
    let tmp = TempDir::new().expect("tempdir");
    let trash = fake_trash(tmp.path());
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    put_in_trash(
        &trash,
        "a",
        &a.display().to_string(),
        "2026-01-01T10:00:00",
        "a",
    );
    put_in_trash(
        &trash,
        "b",
        &b.display().to_string(),
        "2026-01-01T10:00:00",
        "b",
    );
    let wanted = trash::Trashed {
        orig: a,
        date: None,
    };
    let report = trash::delete_items_from(std::slice::from_ref(&trash), &[wanted], &Control::new());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.deleted, 1);
    assert!(!trash.dir.join("files/a").exists());
    assert!(!trash.dir.join("info/a.trashinfo").exists());
    assert!(trash.dir.join("files/b").exists());
}

#[test]
fn enclosed_permissions_skip_links_and_keep_exec() {
    use zyft::ops::props::{apply_tree_levels, TreeLevels};
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join("root");
    fs::create_dir_all(root.join("sub")).expect("mkdir");
    fs::write(root.join("a.txt"), "a").expect("write");
    fs::write(root.join("sub/run.sh"), "#!/bin/sh").expect("write");
    let outside = tmp.path().join("outside.txt");
    fs::write(&outside, "o").expect("write");
    symlink(&outside, root.join("link")).expect("symlink");
    let mode = |p: &Path| fs::symlink_metadata(p).expect("meta").permissions().mode() & 0o7777;
    fs::set_permissions(root.join("a.txt"), fs::Permissions::from_mode(0o666)).expect("chmod");
    fs::set_permissions(root.join("sub/run.sh"), fs::Permissions::from_mode(0o777)).expect("chmod");
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o666)).expect("chmod");
    let root_before = mode(&root);

    let levels = TreeLevels::from_dir_mode(0o40750);
    let never = std::sync::atomic::AtomicBool::new(false);
    let r = apply_tree_levels(&root, &levels, &never);
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert_eq!(mode(&root.join("a.txt")), 0o640);
    assert_eq!(mode(&root.join("sub/run.sh")), 0o751);
    assert_eq!(mode(&root.join("sub")), 0o750);
    assert_eq!(mode(&outside), 0o666, "symlink target must not change");
    assert_eq!(mode(&root), root_before, "the folder itself is not changed");
}
