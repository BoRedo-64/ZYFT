//! Compress and extract with `bsdtar` (libarchive, part of every Arch
//! system), run from a worker thread.
//!
//! Safety:
//! - compress stores symlinks as links (bsdtar never follows them unless
//!   asked) and writes to a hidden temporary name, renamed to a free final
//!   name only on success;
//! - extract goes into a hidden temporary folder (bsdtar refuses absolute
//!   paths and `..` by default and never writes through symlinks), then the
//!   single top item, or the folder named after the archive, is moved to a
//!   free name. Cancel or failure removes the temporary output.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use gtk::gio;
use gtk::gio::prelude::*;

use super::exec::{delete_tree, Control};
use super::unique_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    TarXz,
    TarGz,
    TarZst,
    SevenZip,
}

impl Format {
    pub const ALL: [Format; 5] = [
        Format::Zip,
        Format::TarXz,
        Format::TarGz,
        Format::TarZst,
        Format::SevenZip,
    ];

    pub fn ext(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::TarXz => ".tar.xz",
            Format::TarGz => ".tar.gz",
            Format::TarZst => ".tar.zst",
            Format::SevenZip => ".7z",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => ".zip (works everywhere)",
            Format::TarXz => ".tar.xz (smallest)",
            Format::TarGz => ".tar.gz",
            Format::TarZst => ".tar.zst (fast)",
            Format::SevenZip => ".7z",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Format::Zip => &["--format", "zip"],
            Format::TarXz => &["--format", "pax", "-J"],
            Format::TarGz => &["--format", "pax", "-z"],
            Format::TarZst => &["--format", "pax", "--zstd"],
            Format::SevenZip => &["--format", "7zip"],
        }
    }
}

/// Archive types bsdtar can extract.
const ARCHIVE_TYPES: &[&str] = &[
    "application/zip",
    "application/x-zip-compressed",
    "application/x-tar",
    "application/x-compressed-tar",
    "application/x-bzip-compressed-tar",
    "application/x-bzip2-compressed-tar",
    "application/x-xz-compressed-tar",
    "application/x-zstd-compressed-tar",
    "application/x-lzma-compressed-tar",
    "application/x-lz4-compressed-tar",
    "application/x-7z-compressed",
    "application/vnd.rar",
    "application/x-rar",
    "application/x-rar-compressed",
    "application/x-cpio",
    "application/x-iso9660-image",
    "application/x-xar",
    "application/vnd.ms-cab-compressed",
    "application/x-java-archive",
];

pub fn is_archive(content_type: &str) -> bool {
    ARCHIVE_TYPES.contains(&content_type)
}

/// "photos.tar.gz" -> "photos", "a.zip" -> "a", "noext" -> "noext".
pub fn archive_stem(name: &str) -> &str {
    const DOUBLE: [&str; 7] = [
        ".tar.gz",
        ".tar.xz",
        ".tar.zst",
        ".tar.bz2",
        ".tar.lz4",
        ".tar.lzma",
        ".tar.z",
    ];
    let lower = name.to_ascii_lowercase();
    for ext in DOUBLE {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    match name.rfind('.') {
        Some(0) | None => name,
        Some(at) => &name[..at],
    }
}

fn exists(dir: &Path, name: &OsStr) -> bool {
    std::fs::symlink_metadata(dir.join(name)).is_ok()
}

fn temp_path(dir: &Path, name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let mut short: String = name.chars().take(180).collect();
    if short.is_empty() {
        short.push('x');
    }
    dir.join(format!(".zyft-partial-{}-{n}-{short}", std::process::id()))
}

/// Moves `from` to a free name based on `want` in `dir`, never
/// overwriting. Returns the name used.
fn move_to_free_name(
    from: &Path,
    dir: &Path,
    want: &OsStr,
    is_dir: bool,
) -> Result<OsString, String> {
    for _ in 0..20 {
        let name = unique_name(want, is_dir, |n| exists(dir, n));
        let result = gio::File::for_path(from).move_(
            &gio::File::for_path(dir.join(&name)),
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            gio::Cancellable::NONE,
            None,
        );
        match result {
            Ok(()) => return Ok(name),
            Err(e) if e.matches(gio::IOErrorEnum::Exists) => continue, // raced
            Err(e) => return Err(e.message().to_owned()),
        }
    }
    Err("no free name".to_owned())
}

fn remove_temp(path: &Path) {
    if std::fs::symlink_metadata(path).is_ok() {
        if let Err(e) = delete_tree(&gio::File::for_path(path)) {
            tracing::warn!(?path, e, "could not remove temporary archive output");
        }
    }
}

/// What bsdtar prints (without a newline) before reading a passphrase.
const PROMPT: &str = "Enter passphrase:";

/// Runs bsdtar until it ends or `ctl` is cancelled. `on_line` sees each
/// stderr line; `watch` (if any) is a file whose read position is reported
/// as progress; `input` (if any) is written to its stdin. Returns Ok(()) on
/// success, Err(None) if cancelled, Err(Some(message)) on failure.
fn run(
    mut cmd: Command,
    ctl: &Control,
    watch: Option<&Path>,
    input: Option<&str>,
    mut on_line: impl FnMut(&str),
) -> Result<(), Option<String>> {
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let mut child: Child = cmd
        .spawn()
        .map_err(|e| Some(format!("Cannot run bsdtar: {e}")))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        // Small enough for the pipe buffer; dropping closes it (EOF).
        if let Err(e) = stdin.write_all(text.as_bytes()) {
            tracing::warn!(%e, "could not pass input to bsdtar");
        }
    }
    let (tx, rx) = mpsc::channel::<String>();
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let mut errors: Vec<String> = Vec::new();
    loop {
        while let Ok(line) = rx.try_recv() {
            let line = line.replace(PROMPT, "");
            on_line(&line);
            if !line.starts_with("a ") && !line.starts_with("x ") {
                errors.push(line);
            }
        }
        if ctl.cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(None);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // Read what is left, until the reader sees the pipe close
                // (a fixed short wait lost the last lines under load).
                while let Ok(line) = rx.recv_timeout(Duration::from_secs(2)) {
                    let line = line.replace(PROMPT, "");
                    if !line.starts_with("a ") && !line.starts_with("x ") {
                        errors.push(line);
                    }
                }
                if status.success() {
                    return Ok(());
                }
                errors.retain(|l| !l.trim().is_empty());
                let msg = if errors.is_empty() {
                    format!("bsdtar failed ({status})")
                } else {
                    errors
                        .iter()
                        .take(5)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                return Err(Some(msg));
            }
            Ok(None) => {}
            Err(e) => return Err(Some(e.to_string())),
        }
        if let Some(path) = watch {
            if let Some(pos) = read_position(child.id(), path) {
                ctl.update(|p| p.done_bytes = pos);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How far process `pid` has read `path` (from /proc), if it has it open.
fn read_position(pid: u32, path: &Path) -> Option<u64> {
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    for fd in fds.flatten() {
        if std::fs::read_link(fd.path()).ok().as_deref() == Some(path) {
            let info = std::fs::read_to_string(format!(
                "/proc/{pid}/fdinfo/{}",
                fd.file_name().to_string_lossy()
            ))
            .ok()?;
            return info
                .lines()
                .find_map(|l| l.strip_prefix("pos:"))
                .and_then(|v| v.trim().parse().ok());
        }
    }
    None
}

/// How a name in the folder is passed to `bsdtar -c`: names starting with
/// `@` would be read as "add the entries of this archive", so they get a
/// `./` prefix. (Names starting with `-` are already safe after `--`.)
fn member_arg(name: &OsStr) -> OsString {
    if name.as_encoded_bytes().first() == Some(&b'@') {
        let mut arg = OsString::from("./");
        arg.push(name);
        arg
    } else {
        name.to_os_string()
    }
}

/// Compresses `names` (in `dir`) into `dir/<name><ext>` (a free name).
/// `entries` is the number of items inside, for progress (0 = unknown).
pub fn compress(
    dir: &Path,
    names: &[OsString],
    name: &str,
    format: Format,
    entries: u64,
    ctl: &Control,
) -> Result<OsString, Option<String>> {
    let final_name = format!("{name}{}", format.ext());
    let temp = temp_path(dir, &final_name);
    ctl.update(|p| {
        p.total_entries = entries;
        p.current = final_name.clone();
    });
    let mut cmd = Command::new("bsdtar");
    cmd.arg("-c")
        .arg("-v")
        .args(format.args())
        .arg("-f")
        .arg(&temp);
    cmd.arg("-C").arg(dir).arg("--");
    cmd.args(names.iter().map(|n| member_arg(n)));
    let result = run(cmd, ctl, None, None, |line| {
        if line.starts_with("a ") {
            ctl.update(|p| p.done_entries += 1);
        }
    });
    match result {
        Ok(()) => move_to_free_name(&temp, dir, OsStr::new(&final_name), false).map_err(|e| {
            remove_temp(&temp);
            Some(e)
        }),
        Err(e) => {
            remove_temp(&temp);
            Err(e)
        }
    }
}

/// Why an extraction did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    Cancelled,
    /// The archive is encrypted: no password was given (`wrong` false) or
    /// the one given did not work (`wrong` true).
    Password {
        wrong: bool,
    },
    Failed(String),
}

/// True if a bsdtar error is about a missing or wrong passphrase.
fn is_password_error(message: &str) -> bool {
    message.contains("passphrase")
}

/// Extracts `archive` next to it, with `password` for an encrypted
/// archive. Returns the name created.
///
/// bsdtar reads the passphrase from its terminal, or from stdin when it has
/// none, so it runs in a new session (no controlling terminal) and gets the
/// password on stdin: never on the command line, where other users could
/// read it in /proc.
pub fn extract(
    archive: &Path,
    password: Option<&str>,
    ctl: &Control,
) -> Result<OsString, ExtractError> {
    let dir = archive
        .parent()
        .ok_or_else(|| ExtractError::Failed("The archive has no folder".to_owned()))?;
    let file_name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = archive_stem(&file_name).to_owned();
    let size = std::fs::metadata(archive).map(|m| m.len()).unwrap_or(0);
    ctl.update(|p| {
        p.total_bytes = size;
        p.done_bytes = 0;
        p.current = file_name.clone();
    });
    let temp = temp_path(dir, &stem);
    std::fs::create_dir(&temp)
        .map_err(|e| ExtractError::Failed(format!("Cannot create a folder here: {e}")))?;
    // `setsid` (util-linux) execs in place: the child is not a process
    // group leader, so the pid stays bsdtar's and Cancel still kills it.
    let mut cmd = Command::new("setsid");
    cmd.arg("bsdtar")
        .arg("-x")
        .arg("-f")
        .arg(archive)
        .arg("-C")
        .arg(&temp);
    // Never restore owners or odd permissions from the archive.
    cmd.arg("--no-same-owner").arg("--no-same-permissions");
    let input = password.map(|p| format!("{p}\n"));
    if let Err(e) = run(cmd, ctl, Some(archive), input.as_deref(), |_| {}) {
        remove_temp(&temp);
        return Err(match e {
            None => ExtractError::Cancelled,
            Some(m) if is_password_error(&m) => ExtractError::Password {
                wrong: password.is_some(),
            },
            Some(m) => ExtractError::Failed(m),
        });
    }
    ctl.update(|p| p.done_bytes = size);
    let entries: Vec<std::fs::DirEntry> = match std::fs::read_dir(&temp) {
        Ok(rd) => rd.flatten().collect(),
        Err(e) => {
            remove_temp(&temp);
            return Err(ExtractError::Failed(e.to_string()));
        }
    };
    let result = if let [only] = entries.as_slice() {
        // One top item: move it out under its own name.
        let is_dir = only.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let r = move_to_free_name(&only.path(), dir, &only.file_name(), is_dir);
        if r.is_ok() {
            remove_temp(&temp);
        }
        r
    } else {
        let s = if stem.is_empty() { "Extracted" } else { &stem };
        move_to_free_name(&temp, dir, OsStr::new(s), true)
    };
    result.map_err(|e| {
        remove_temp(&temp);
        ExtractError::Failed(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(archive_stem("photos.tar.gz"), "photos");
        assert_eq!(archive_stem("a.b.zip"), "a.b");
        assert_eq!(archive_stem("X.TAR.XZ"), "X");
        assert_eq!(archive_stem(".tar.gz"), ".tar");
        assert_eq!(archive_stem("noext"), "noext");
    }
}
