//! A peek inside items, for their icons (`art`): what a folder holds, and
//! the shape of a text file's first lines.
//!
//! Read in worker threads, at most `MAX_JOBS` at a time, newest request
//! first (what is on screen now), and remembered until the item changes.
//! Only a little is read: some names of a folder, 4 KB of a file.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::art::{extension, Shape};
use crate::theme::Kind;

const MAX_JOBS: usize = 2;
const MAX_KEPT: usize = 600;
const MAX_QUEUE: usize = 300;
/// Names read from a folder; enough to find something to show.
const MAX_NAMES: usize = 300;
const MAX_BYTES: u64 = 4096;
const MAX_LINES: usize = 10;
const MAX_COLUMNS: u32 = 32;

/// What a piece of a line is, for its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Plain,
    Keyword,
    Text,
    Number,
    Comment,
    Call,
}

/// One line: columns of indent, then pieces with their length.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub indent: u8,
    pub tokens: Vec<(u8, Token)>,
}

/// Something in a folder: its thumbnail, or a sheet in its kind's color.
#[derive(Debug, Clone)]
pub struct Sheet {
    pub kind: Kind,
    pub thumb: Option<gdk::Texture>,
}

#[derive(Debug, Clone, Default)]
pub struct Peek {
    /// Tells two versions of the same file apart.
    pub id: u64,
    pub sheets: Vec<Sheet>,
    pub git: bool,
    pub lines: Vec<Line>,
}

type Key = (String, u64);

struct Job {
    key: Key,
    path: PathBuf,
    is_dir: bool,
    prose: bool,
    info: gio::FileInfo,
}

pub struct Peeks {
    known: RefCell<HashMap<Key, Rc<Peek>>>,
    order: RefCell<VecDeque<Key>>,
    pending: RefCell<HashSet<Key>>,
    queue: RefCell<VecDeque<Job>>,
    in_flight: Cell<usize>,
    on_ready: Box<dyn Fn(&gio::FileInfo)>,
}

impl Peeks {
    /// `on_ready` is called with the item whose peek just arrived.
    pub fn new(on_ready: impl Fn(&gio::FileInfo) + 'static) -> Rc<Self> {
        Rc::new(Self {
            known: RefCell::default(),
            order: RefCell::default(),
            pending: RefCell::default(),
            queue: RefCell::default(),
            in_flight: Cell::new(0),
            on_ready: Box::new(on_ready),
        })
    }

    /// The peek into `info`, if ready; else it is requested. None for
    /// items without one, and for anything not on this computer.
    pub fn get(self: &Rc<Self>, info: &gio::FileInfo) -> Option<Rc<Peek>> {
        let kind = Kind::of_info(info);
        let is_dir = kind == Kind::Folder;
        let shape = Shape::of(kind, &extension(&info.display_name()));
        if !is_dir && (!shape.has_lines() || info.file_type() != gio::FileType::Regular) {
            return None;
        }
        let file = crate::view::model::item_file(info)?;
        if !file.is_native() {
            return None;
        }
        let path = file.path()?;
        // Not real files: reading some of them waits or has effects.
        if ["/proc", "/sys", "/dev"]
            .iter()
            .any(|p| path.starts_with(p))
        {
            return None;
        }
        let key = (
            file.uri().to_string(),
            info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
        );
        if let Some(p) = self.known.borrow().get(&key) {
            return Some(p.clone());
        }
        if !self.pending.borrow_mut().insert(key.clone()) {
            return None;
        }
        {
            let mut queue = self.queue.borrow_mut();
            queue.push_back(Job {
                key,
                path,
                is_dir,
                prose: shape != Shape::Code,
                info: info.clone(),
            });
            while queue.len() > MAX_QUEUE {
                if let Some(old) = queue.pop_front() {
                    self.pending.borrow_mut().remove(&old.key);
                }
            }
        }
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
                let (path, is_dir, prose) = (job.path, job.is_dir, job.prose);
                let mut peek = gio::spawn_blocking(move || {
                    if is_dir {
                        read_folder(&path)
                    } else {
                        read_lines(&path, prose)
                    }
                })
                .await
                .unwrap_or_default();
                peek.id = job.key.1;
                this.in_flight.set(this.in_flight.get() - 1);
                this.pending.borrow_mut().remove(&job.key);
                this.keep(job.key, peek);
                (this.on_ready)(&job.info);
                this.pump();
            });
        }
    }

    fn keep(&self, key: Key, peek: Peek) {
        let (mut known, mut order) = (self.known.borrow_mut(), self.order.borrow_mut());
        known.insert(key.clone(), Rc::new(peek));
        order.push_back(key);
        while order.len() > MAX_KEPT {
            if let Some(old) = order.pop_front() {
                known.remove(&old);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Worker side (blocking).

fn read_folder(path: &Path) -> Peek {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Peek::default();
    };
    let mut git = false;
    let mut items: Vec<(String, PathBuf, Kind, String)> = Vec::new();
    for entry in entries.flatten().take(MAX_NAMES) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            git |= name == ".git";
            continue;
        }
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        let mime = if is_dir {
            String::new()
        } else {
            gio::content_type_guess(Some(&name), None::<&[u8]>)
                .0
                .to_string()
        };
        items.push((name, entry.path(), Kind::of(&mime, is_dir), mime));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));

    // Pictures say the most; then one sheet per other kind.
    let mut sheets: Vec<Sheet> = Vec::new();
    let pictures = items
        .iter()
        .filter(|(_, _, kind, _)| matches!(kind, Kind::Image | Kind::Video));
    for (_, path, kind, mime) in pictures.take(3) {
        sheets.push(Sheet {
            kind: *kind,
            thumb: thumbnail(path, mime),
        });
    }
    for (_, _, kind, _) in &items {
        if sheets.len() >= 3 {
            break;
        }
        if !sheets.iter().any(|s| s.kind == *kind) {
            sheets.push(Sheet {
                kind: *kind,
                thumb: None,
            });
        }
    }
    // The best one in front.
    sheets.reverse();
    Peek {
        sheets,
        git,
        ..Peek::default()
    }
}

fn thumbnail(path: &Path, mime: &str) -> Option<gdk::Texture> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let mtime = u64::try_from(meta.mtime()).ok()?;
    let uri = gio::File::for_path(path).uri();
    crate::thumbs::normal_blocking(&uri, path, mtime, mime)
}

fn read_lines(path: &Path, prose: bool) -> Peek {
    use std::io::Read;
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES).read_to_end(&mut bytes))
        .is_ok();
    if !read || bytes.contains(&0) || bytes.starts_with(b"%PDF") {
        return Peek::default();
    }
    Peek {
        lines: parse_lines(&String::from_utf8_lossy(&bytes), prose),
        ..Peek::default()
    }
}

// ---------------------------------------------------------------------------
// Text to lines (pure).

const KEYWORDS: &[&str] = &[
    "and",
    "as",
    "async",
    "await",
    "break",
    "case",
    "class",
    "const",
    "continue",
    "def",
    "default",
    "do",
    "done",
    "elif",
    "else",
    "enum",
    "esac",
    "export",
    "extends",
    "false",
    "fi",
    "final",
    "fn",
    "for",
    "from",
    "func",
    "function",
    "if",
    "impl",
    "import",
    "in",
    "include",
    "interface",
    "let",
    "local",
    "match",
    "mod",
    "mut",
    "new",
    "nil",
    "None",
    "not",
    "null",
    "or",
    "package",
    "private",
    "pub",
    "public",
    "require",
    "return",
    "self",
    "static",
    "struct",
    "switch",
    "then",
    "this",
    "trait",
    "true",
    "True",
    "False",
    "try",
    "type",
    "use",
    "using",
    "var",
    "void",
    "while",
    "with",
];

/// The first lines of `text`. Prose has headings but no code colors.
pub fn parse_lines(text: &str, prose: bool) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for raw in text.lines() {
        if lines.len() >= MAX_LINES {
            break;
        }
        let line = parse_line(raw, prose);
        // One empty line between blocks is enough, and none at the top.
        let empty = line.tokens.is_empty();
        if empty && lines.last().is_none_or(|l| l.tokens.is_empty()) {
            continue;
        }
        lines.push(line);
    }
    lines
}

fn parse_line(raw: &str, prose: bool) -> Line {
    let text = raw.trim_start();
    let indent: u32 = raw[..raw.len() - text.len()]
        .chars()
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    let text = text.trim_end();
    let indent = indent.min(MAX_COLUMNS / 2);
    let mut line = Line {
        indent: indent as u8,
        tokens: Vec::new(),
    };
    let mut left = MAX_COLUMNS - indent;
    let mut push = |len: usize, token: Token| {
        let len = u32::try_from(len).unwrap_or(left).min(left);
        if len > 0 {
            line.tokens.push((len as u8, token));
            left = left.saturating_sub(len + 1);
        }
    };

    if prose {
        let token = if text.starts_with('#') {
            Token::Keyword
        } else {
            Token::Plain
        };
        for word in text.split_whitespace() {
            push(word.chars().count(), token);
        }
        return line;
    }
    let comment = ["//", "/*", "*", "--", "<!--", ";", "\"\"\""]
        .iter()
        .any(|c| text.starts_with(c))
        || text.starts_with('#') && !text.starts_with("#[") && !text.starts_with("#include");
    if comment {
        push(text.chars().count(), Token::Comment);
        return line;
    }
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut len = 1;
        if matches!(c, '"' | '\'' | '`') {
            while let Some(n) = chars.next() {
                len += 1;
                if n == c {
                    break;
                }
                if n == '\\' && chars.next().is_some() {
                    len += 1;
                }
            }
            push(len, Token::Text);
        } else if c.is_alphanumeric() || c == '_' {
            let mut word = c.to_string();
            while let Some(n) = chars.next_if(|n| n.is_alphanumeric() || *n == '_') {
                word.push(n);
                len += 1;
            }
            let token = if c.is_ascii_digit() {
                Token::Number
            } else if KEYWORDS.contains(&word.as_str()) {
                Token::Keyword
            } else if matches!(chars.peek(), Some('(' | '!')) {
                Token::Call
            } else {
                Token::Plain
            };
            push(len, token);
        } else {
            while chars
                .next_if(|n| !n.is_whitespace() && !n.is_alphanumeric() && !"_\"'`".contains(*n))
                .is_some()
            {
                len += 1;
            }
            // Lone brackets would only be dust at this size.
            if len > 1 || text.len() == 1 {
                push(len, Token::Plain);
            }
        }
    }
    line
}

/// Shown until a file's own lines are read, or when it has none.
pub fn sample_code() -> Vec<Line> {
    parse_lines(
        "use std::io;\n\nfn main() {\n    let name = \"zyft\";\n    // hello\n    if ready(3) {\n        \
         open(name);\n    }\n}\n",
        false,
    )
}

pub fn sample_text() -> Vec<Line> {
    parse_lines(
        "# The heading\n\nSome words that fill up the line\nand a few more of them here\nto end \
         it early.\n\nThen another paragraph begins\nand goes on for two lines.\n",
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_tokens() {
        let l = parse_lines("\tlet x = \"a b\"; // no\n", false);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].indent, 4);
        assert_eq!(l[0].tokens[0], (3, Token::Keyword));
        assert_eq!(l[0].tokens[1], (1, Token::Plain));
        assert!(l[0].tokens.contains(&(5, Token::Text)));
        let c = parse_lines("# comment here", false);
        assert_eq!(c[0].tokens, [(14, Token::Comment)]);
        let call = parse_lines("print(12)", false);
        assert_eq!(call[0].tokens[0], (5, Token::Call));
        assert_eq!(call[0].tokens[1], (2, Token::Number));
    }

    #[test]
    fn long_and_empty_lines() {
        let l = parse_lines("\n\n# Title\n\n\n\nword ", true);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].tokens[0].1, Token::Keyword);
        assert!(l[1].tokens.is_empty());
        let long = parse_lines(&"word ".repeat(500), true);
        let columns: u32 = long[0].tokens.iter().map(|t| u32::from(t.0)).sum();
        assert!(columns <= MAX_COLUMNS);
        assert_eq!(parse_lines(&"x\n".repeat(99), false).len(), MAX_LINES);
        assert!(parse_lines("", false).is_empty());
        // Unclosed strings and odd characters do not panic.
        parse_lines("\"abc\\", false);
        parse_lines("\u{a0}\u{3000}é漢字(", false);
    }

    #[test]
    fn folder_contents() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_folder(dir.path()).sheets.is_empty());
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        for name in ["a.rs", "b.rs", "c.zip", "d.mp3", "e.pdf", ".hidden.png"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let p = read_folder(dir.path());
        assert!(p.git);
        assert_eq!(p.sheets.len(), 3);
        // The first name's kind is in front, and no kind comes twice.
        assert_eq!(p.sheets[2].kind, Kind::Code);
        assert_eq!(p.sheets[1].kind, Kind::Archive);
        assert!(read_folder(&dir.path().join("missing")).sheets.is_empty());
    }

    #[test]
    fn binary_files_have_no_lines() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.txt");
        std::fs::write(&f, b"ab\0cd").unwrap();
        assert!(read_lines(&f, true).lines.is_empty());
        std::fs::write(&f, "hello there").unwrap();
        assert_eq!(read_lines(&f, true).lines.len(), 1);
    }
}
