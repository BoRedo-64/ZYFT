//! Thumbnails (image, video, PDF... previews), following the freedesktop.org
//! thumbnail spec, so the cache in `~/.cache/thumbnails` is shared with
//! Nautilus and other file managers.
//!
//! A cached thumbnail is used if its `Thumb::MTime` matches the file. Otherwise
//! the system thumbnailer for the file type (`/usr/share/thumbnailers/*.thumbnailer`,
//! e.g. glycin for images, ffmpegthumbnailer for videos, papers for PDF) makes
//! one, which is then cached. All file work runs in worker threads, at most
//! `MAX_JOBS` at a time, newest request first (what is on screen now).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const MAX_JOBS: usize = 3;
/// Textures kept in memory (normal ones are at most 128×128).
const MAX_TEXTURES: usize = 600;
/// Requests beyond this are dropped, oldest first (scrolled away).
const MAX_QUEUE: usize = 400;
const THUMBNAILER_TIMEOUT: Duration = Duration::from_secs(15);

/// Content types worth asking a thumbnailer about. The worker checks that a
/// thumbnailer really exists for the exact type.
const PREFIXES: &[&str] = &[
    "image/",
    "video/",
    "audio/",
    "application/pdf",
    "application/vnd.oasis.opendocument",
    "application/vnd.openxmlformats",
    "application/vnd.ms-",
    "application/msword",
    "application/epub",
    "application/x-cb",
    "application/vnd.comicbook",
    "application/ogg",
    "application/x-matroska",
    "application/illustrator",
];

/// Thumbnail size class from the spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    Normal,
    Large,
}

impl Class {
    fn for_pixels(px: i32) -> Self {
        if px <= 128 {
            Class::Normal
        } else {
            Class::Large
        }
    }
    fn dir(self) -> &'static str {
        match self {
            Class::Normal => "normal",
            Class::Large => "large",
        }
    }
    fn size(self) -> u32 {
        match self {
            Class::Normal => 128,
            Class::Large => 256,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    uri: String,
    mtime: u64,
    class: Class,
}

struct Job {
    key: Key,
    path: PathBuf,
    mime: String,
    info: gio::FileInfo,
}

/// Main-thread thumbnail cache and job queue.
pub struct Thumbs {
    textures: RefCell<HashMap<Key, gdk::Texture>>,
    order: RefCell<VecDeque<Key>>,
    failed: RefCell<HashSet<Key>>,
    pending: RefCell<HashSet<Key>>,
    queue: RefCell<VecDeque<Job>>,
    in_flight: Cell<usize>,
    on_ready: Box<dyn Fn(&gio::FileInfo)>,
}

impl Thumbs {
    /// `on_ready` is called with the item whose thumbnail just arrived, so
    /// its cells can redraw.
    pub fn new(on_ready: impl Fn(&gio::FileInfo) + 'static) -> Rc<Self> {
        Rc::new(Self {
            textures: RefCell::default(),
            order: RefCell::default(),
            failed: RefCell::default(),
            pending: RefCell::default(),
            queue: RefCell::default(),
            in_flight: Cell::new(0),
            on_ready: Box::new(on_ready),
        })
    }

    /// The thumbnail for `info` shown at `px` pixels, if ready. If not, and
    /// the file can have one, it is requested; `on_ready` fires later.
    pub fn get(self: &Rc<Self>, info: &gio::FileInfo, px: i32) -> Option<gdk::Texture> {
        if info.file_type() != gio::FileType::Regular {
            return None;
        }
        let mime = info
            .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
            .or_else(|| info.content_type())?;
        if !PREFIXES.iter().any(|p| mime.starts_with(p)) {
            return None;
        }
        let file = crate::view::model::item_file(info)?;
        let path = file.path()?;
        let key = Key {
            uri: file.uri().to_string(),
            mtime: info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
            class: Class::for_pixels(px),
        };
        if let Some(t) = self.textures.borrow().get(&key) {
            return Some(t.clone());
        }
        if self.failed.borrow().contains(&key) || !self.pending.borrow_mut().insert(key.clone()) {
            return None;
        }
        let mut queue = self.queue.borrow_mut();
        queue.push_back(Job {
            key,
            path,
            mime: mime.to_string(),
            info: info.clone(),
        });
        while queue.len() > MAX_QUEUE {
            if let Some(old) = queue.pop_front() {
                self.pending.borrow_mut().remove(&old.key);
            }
        }
        drop(queue);
        self.pump();
        None
    }

    fn pump(self: &Rc<Self>) {
        while self.in_flight.get() < MAX_JOBS {
            let Some(job) = self.queue.borrow_mut().pop_back() else {
                return;
            };
            self.in_flight.set(self.in_flight.get() + 1);
            let this = self.clone();
            glib::spawn_future_local(async move {
                let Job {
                    key,
                    path,
                    mime,
                    info,
                } = job;
                let (k, started) = (key.clone(), Instant::now());
                let result = gio::spawn_blocking(move || load_or_make(&k, &path, &mime)).await;
                this.in_flight.set(this.in_flight.get() - 1);
                this.pending.borrow_mut().remove(&key);
                match result {
                    Ok(Ok(texture)) => {
                        tracing::trace!(
                            uri = key.uri,
                            ms = started.elapsed().as_millis(),
                            "thumbnail"
                        );
                        this.store(key, texture);
                        (this.on_ready)(&info);
                    }
                    Ok(Err(reason)) => {
                        tracing::debug!(uri = key.uri, "no thumbnail: {reason}");
                        this.failed.borrow_mut().insert(key);
                    }
                    Err(_) => {
                        this.failed.borrow_mut().insert(key);
                    }
                }
                this.pump();
            });
        }
    }

    fn store(&self, key: Key, texture: gdk::Texture) {
        let mut textures = self.textures.borrow_mut();
        let mut order = self.order.borrow_mut();
        textures.insert(key.clone(), texture);
        order.push_back(key);
        while order.len() > MAX_TEXTURES {
            if let Some(old) = order.pop_front() {
                textures.remove(&old);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Worker side (blocking).

fn cache_path(key: &Key) -> PathBuf {
    let md5 = glib::compute_checksum_for_string(glib::ChecksumType::Md5, &key.uri)
        .map(|s| s.to_string())
        .unwrap_or_default();
    glib::user_cache_dir()
        .join("thumbnails")
        .join(key.class.dir())
        .join(format!("{md5}.png"))
}

/// A large (256 px) thumbnail for one file, from the cache or made now by
/// the system thumbnailer. Blocking: call from a worker thread.
pub fn large_blocking(uri: &str, path: &Path, mtime: u64, mime: &str) -> Option<gdk::Texture> {
    let key = Key {
        uri: uri.to_owned(),
        mtime,
        class: Class::Large,
    };
    load_or_make(&key, path, mime).ok()
}

/// The same, 128 px.
pub fn normal_blocking(uri: &str, path: &Path, mtime: u64, mime: &str) -> Option<gdk::Texture> {
    let key = Key {
        uri: uri.to_owned(),
        mtime,
        class: Class::Normal,
    };
    load_or_make(&key, path, mime).ok()
}

fn load_or_make(key: &Key, path: &Path, mime: &str) -> Result<gdk::Texture, String> {
    let cached = cache_path(key);
    if let Ok(bytes) = std::fs::read(&cached) {
        if png_text(&bytes, "Thumb::MTime").and_then(|m| m.parse::<u64>().ok()) == Some(key.mtime) {
            return texture_from(&bytes);
        }
    }
    let thumbnailer = thumbnailers()
        .iter()
        .find(|t| t.mime_types.iter().any(|m| m == mime))
        .ok_or_else(|| format!("no thumbnailer for {mime}"))?;
    let dir = cached.parent().ok_or("bad cache path")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    static N: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".zyft-{}-{}.png",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let made = run_thumbnailer(thumbnailer, path, &key.uri, &tmp, key.class.size());
    let bytes = std::fs::read(&tmp);
    let _ = std::fs::remove_file(&tmp); // our own temporary file
    made?;
    let bytes = bytes.map_err(|e| format!("thumbnailer wrote nothing: {e}"))?;
    let texture = texture_from(&bytes)?;
    // Cache it with the spec's tags, atomically.
    let tagged = png_with_text(
        &bytes,
        &[
            ("Thumb::URI", key.uri.as_str()),
            ("Thumb::MTime", &key.mtime.to_string()),
            ("Software", "ZYFT"),
        ],
    );
    if let Some(tagged) = tagged {
        let tmp2 = tmp.with_extension("tagged");
        if std::fs::write(&tmp2, tagged).is_ok() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp2, std::fs::Permissions::from_mode(0o600));
            if std::fs::rename(&tmp2, &cached).is_err() {
                let _ = std::fs::remove_file(&tmp2);
            }
        }
    }
    Ok(texture)
}

fn texture_from(bytes: &[u8]) -> Result<gdk::Texture, String> {
    gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).map_err(|e| e.to_string())
}

#[derive(Debug)]
struct Thumbnailer {
    exec: Vec<String>,
    mime_types: Vec<String>,
}

/// Installed thumbnailers, read once (in a worker thread).
fn thumbnailers() -> &'static [Thumbnailer] {
    static LIST: OnceLock<Vec<Thumbnailer>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut dirs = vec![glib::user_data_dir()];
        dirs.extend(glib::system_data_dirs());
        let mut list = Vec::new();
        for dir in dirs {
            let Ok(read) = std::fs::read_dir(dir.join("thumbnailers")) else {
                continue;
            };
            let mut entries: Vec<_> = read.flatten().map(|e| e.path()).collect();
            entries.sort();
            for path in entries {
                if path.extension().is_some_and(|e| e == "thumbnailer") {
                    if let Some(t) = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| parse_thumbnailer(&text))
                    {
                        list.push(t);
                    }
                }
            }
        }
        tracing::debug!(count = list.len(), "thumbnailers");
        list
    })
}

fn parse_thumbnailer(text: &str) -> Option<Thumbnailer> {
    let (exec, mimes, try_exec) = parse_thumbnailer_fields(text)?;
    if let Some(program) = try_exec {
        glib::find_program_in_path(&program)?;
    }
    let exec = glib::shell_parse_argv(&exec)
        .ok()?
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    glib::find_program_in_path(exec.first()?)?;
    Some(Thumbnailer {
        exec,
        mime_types: mimes,
    })
}

/// `Exec`, `MimeType` list and `TryExec` of a `.thumbnailer` file.
pub fn parse_thumbnailer_fields(text: &str) -> Option<(String, Vec<String>, Option<String>)> {
    let mut in_entry = false;
    let (mut exec, mut mimes, mut try_exec) = (None, Vec::new(), None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Thumbnailer Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(v) = line.strip_prefix("Exec=") {
            exec = Some(v.to_owned());
        } else if let Some(v) = line.strip_prefix("TryExec=") {
            try_exec = Some(v.to_owned());
        } else if let Some(v) = line.strip_prefix("MimeType=") {
            mimes = v
                .split(';')
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }
    Some((exec?, mimes, try_exec))
}

/// Replaces `%i` (input path), `%u` (input URI), `%o` (output), `%s`
/// (size) and `%%` in one argument.
pub fn expand_arg(arg: &str, input: &str, uri: &str, output: &str, size: u32) -> String {
    let mut out = String::new();
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('i') => out.push_str(input),
            Some('u') => out.push_str(uri),
            Some('o') => out.push_str(output),
            Some('s') => out.push_str(&size.to_string()),
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

fn run_thumbnailer(
    t: &Thumbnailer,
    input: &Path,
    uri: &str,
    output: &Path,
    size: u32,
) -> Result<(), String> {
    let input = input.to_string_lossy();
    let output = output.to_string_lossy();
    let args: Vec<String> = t
        .exec
        .iter()
        .map(|a| expand_arg(a, &input, uri, &output, size))
        .collect();
    let mut child = std::process::Command::new(&args[0])
        .args(&args[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", args[0]))?;
    let deadline = Instant::now() + THUMBNAILER_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{} failed: {status}", args[0])),
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} timed out", args[0]));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// PNG text chunks (pure).

const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Value of the `tEXt` chunk `key`, if any.
pub fn png_text(png: &[u8], key: &str) -> Option<String> {
    let mut rest = png.strip_prefix(PNG_SIG)?;
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest[0..4].try_into().ok()?) as usize;
        let kind = &rest[4..8];
        let data = rest.get(8..8 + len)?;
        if kind == b"tEXt" {
            if let Some(nul) = data.iter().position(|&b| b == 0) {
                if &data[..nul] == key.as_bytes() {
                    return Some(String::from_utf8_lossy(&data[nul + 1..]).into_owned());
                }
            }
        }
        if kind == b"IEND" {
            return None;
        }
        rest = rest.get(12 + len..)?;
    }
    None
}

/// `png` with `tEXt` chunks added right after the header (existing chunks
/// with the same keys are dropped). `None` if it is not a PNG.
pub fn png_with_text(png: &[u8], texts: &[(&str, &str)]) -> Option<Vec<u8>> {
    let mut rest = png.strip_prefix(PNG_SIG)?;
    let mut out = PNG_SIG.to_vec();
    let mut first = true;
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest[0..4].try_into().ok()?) as usize;
        let chunk = rest.get(..12 + len)?;
        let kind = &chunk[4..8];
        let data = &chunk[8..8 + len];
        let replaced = kind == b"tEXt"
            && texts.iter().any(|(k, _)| {
                data.len() > k.len() && &data[..k.len()] == k.as_bytes() && data[k.len()] == 0
            });
        if !replaced {
            out.extend_from_slice(chunk);
        }
        if first {
            if kind != b"IHDR" {
                return None;
            }
            for (k, v) in texts {
                let mut body = b"tEXt".to_vec();
                body.extend_from_slice(k.as_bytes());
                body.push(0);
                body.extend_from_slice(v.as_bytes());
                out.extend_from_slice(&((body.len() - 4) as u32).to_be_bytes());
                out.extend_from_slice(&body);
                out.extend_from_slice(&crc32(&body).to_be_bytes());
            }
            first = false;
        }
        rest = &rest[12 + len..];
    }
    Some(out)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smallest valid PNG: 1×1 gray pixel.
    fn tiny_png() -> Vec<u8> {
        let chunk = |kind: &[u8], data: &[u8]| {
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            let mut c = (data.len() as u32).to_be_bytes().to_vec();
            c.extend_from_slice(&body);
            c.extend_from_slice(&crc32(&body).to_be_bytes());
            c
        };
        let mut png = PNG_SIG.to_vec();
        png.extend(chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]));
        png.extend(chunk(
            b"IDAT",
            &[0x78, 0x9c, 0x63, 0x60, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01],
        ));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    #[test]
    fn crc_matches_known_value() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn png_text_round_trip() {
        let png = tiny_png();
        assert_eq!(png_text(&png, "Thumb::MTime"), None);
        let tagged = png_with_text(
            &png,
            &[("Thumb::MTime", "123"), ("Thumb::URI", "file:///a")],
        )
        .expect("png");
        assert_eq!(png_text(&tagged, "Thumb::MTime").as_deref(), Some("123"));
        assert_eq!(
            png_text(&tagged, "Thumb::URI").as_deref(),
            Some("file:///a")
        );
        // Re-tagging replaces instead of duplicating.
        let again = png_with_text(&tagged, &[("Thumb::MTime", "456")]).expect("png");
        assert_eq!(png_text(&again, "Thumb::MTime").as_deref(), Some("456"));
        assert_eq!(png_text(&again, "Thumb::URI").as_deref(), Some("file:///a"));
        assert_eq!(again.len(), tagged.len());
        assert_eq!(png_with_text(b"not a png", &[]), None);
    }

    #[test]
    fn thumbnailer_files() {
        let text = "[Thumbnailer Entry]\nTryExec=ffmpegthumbnailer\nExec=ffmpegthumbnailer -i %i -o %o -s %s -f\nMimeType=video/mp4;video/webm;\n";
        let (exec, mimes, try_exec) = parse_thumbnailer_fields(text).expect("parsed");
        assert_eq!(exec, "ffmpegthumbnailer -i %i -o %o -s %s -f");
        assert_eq!(mimes, ["video/mp4", "video/webm"]);
        assert_eq!(try_exec.as_deref(), Some("ffmpegthumbnailer"));
        assert!(parse_thumbnailer_fields("[Other]\nExec=x\n").is_none());
        assert_eq!(expand_arg("%i", "/a b", "u", "o", 1), "/a b");
        assert_eq!(expand_arg("-s%s%%", "", "", "", 128), "-s128%");
        assert_eq!(
            expand_arg("%u>%o", "", "file:///x", "/t.png", 1),
            "file:///x>/t.png"
        );
    }
}
