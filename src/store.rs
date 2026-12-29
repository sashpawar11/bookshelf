//! Persistent data: the library catalog and per-book reading state.
//!
//! * `~/.local/share/bookshelf/library.json` holds watched folders and the book
//!   catalog (with a small progress summary for the home screen).
//! * `~/.local/share/bookshelf/books/<id>.json` holds one book's bookmarks,
//!   annotations and exact reading position.
//! * `~/.cache/bookshelf/thumbs/<id>.jpg` holds cover thumbnails.
//!
//! Book ids are derived from file *content* (size + head + tail), so progress
//! and annotations survive renaming or moving a file between folders.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::engine::PageTone;

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("bookshelf")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".")).join("bookshelf")
}

/// Thumbnail cache version: bump to invalidate every cover.
const THUMB_VERSION: u32 = 1;

pub fn thumb_path(id: &str) -> PathBuf {
    cache_dir().join("thumbs").join(format!("{id}-v{THUMB_VERSION}.jpg"))
}

/// Write `bytes` to `path` atomically (temp file + rename).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)
}

// ---------------------------------------------------------------------------
// Library catalog
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Book {
    pub id: String,
    pub path: PathBuf,
    /// The watched folder this file was found in.
    pub folder: PathBuf,
    pub title: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub pages: usize,
    /// Cover height / width.
    #[serde(default = "default_aspect")]
    pub aspect: f32,
    pub size: u64,
    pub mtime: u64,
    pub added: u64,
    #[serde(default)]
    pub last_opened: Option<u64>,
    #[serde(default)]
    pub last_page: usize,
    /// True once metadata + thumbnail were extracted.
    #[serde(default)]
    pub indexed: bool,
}

fn default_aspect() -> f32 {
    1.414
}

impl Book {
    pub fn progress(&self) -> f32 {
        if self.pages <= 1 || self.last_opened.is_none() {
            return 0.0;
        }
        ((self.last_page + 1) as f32 / self.pages as f32).clamp(0.0, 1.0)
    }

    pub fn is_finished(&self) -> bool {
        self.pages > 0 && self.last_opened.is_some() && self.last_page + 1 >= self.pages
    }

    pub fn is_reading(&self) -> bool {
        self.last_opened.is_some() && !self.is_finished()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub books: Vec<Book>,
}

impl Catalog {
    fn path() -> PathBuf {
        data_dir().join("library.json")
    }

    pub fn load() -> Self {
        std::fs::read(Self::path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn save_bytes(bytes: &[u8]) {
        if let Err(e) = write_atomic(&Self::path(), bytes) {
            eprintln!("bookshelf: failed to save library: {e}");
        }
    }
}

/// A PDF found on disk during a scan.
#[derive(Clone, Debug)]
pub struct FoundFile {
    pub path: PathBuf,
    pub folder: PathBuf,
    pub size: u64,
    pub mtime: u64,
}

/// Recursively find PDFs under `folders`. Skips hidden directories.
pub fn scan_folders(folders: &[PathBuf]) -> Vec<FoundFile> {
    let mut out = Vec::new();
    for folder in folders {
        let mut stack = vec![folder.clone()];
        let mut visited = 0usize;
        while let Some(dir) = stack.pop() {
            visited += 1;
            if visited > 50_000 {
                break;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(ft) = entry.file_type() else { continue };
                let path = entry.path();
                if ft.is_dir() {
                    stack.push(path);
                } else if (ft.is_file() || ft.is_symlink())
                    && name.to_ascii_lowercase().ends_with(".pdf")
                {
                    let Ok(meta) = std::fs::metadata(&path) else { continue };
                    if !meta.is_file() || meta.len() == 0 {
                        continue;
                    }
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    out.push(FoundFile { path, folder: folder.clone(), size: meta.len(), mtime });
                }
            }
        }
    }
    out
}

/// Content fingerprint: FNV-1a over size, first 64 KiB and last 64 KiB.
pub fn content_id(path: &Path, size: u64) -> Option<String> {
    const CHUNK: u64 = 64 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    feed(&size.to_le_bytes());
    let mut buf = vec![0u8; CHUNK as usize];
    let n = file.read(&mut buf).ok()?;
    feed(&buf[..n]);
    if size > CHUNK * 2 {
        file.seek(SeekFrom::Start(size - CHUNK)).ok()?;
        let n = file.read(&mut buf).ok()?;
        feed(&buf[..n]);
    }
    Some(format!("{hash:016x}"))
}

/// Make a readable title from a file name: "the_rust-book_2e.pdf" -> "The rust book 2e".
pub fn title_from_path(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let cleaned: String = stem
        .chars()
        .map(|c| if c == '_' || c == '-' || c == '.' { ' ' } else { c })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = cleaned.chars();
    match chars.next() {
        Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Untitled".into(),
    }
}

/// Embedded PDF titles are frequently junk ("Microsoft Word - final2.docx").
pub fn usable_meta_title(title: &str) -> bool {
    let t = title.trim();
    let lower = t.to_lowercase();
    t.chars().count() >= 3
        && t.chars().count() <= 160
        && !lower.starts_with("microsoft word")
        && !lower.starts_with("untitled")
        && !lower.ends_with(".pdf")
        && !lower.ends_with(".doc")
        && !lower.ends_with(".docx")
        && !lower.ends_with(".dvi")
        && !lower.ends_with(".indd")
        && !lower.contains("\\")
        && !lower.contains("/")
        && t.chars().any(|c| c.is_alphabetic())
}

/// Result of merging a fresh scan into the catalog.
pub struct ScanResult {
    pub books: Vec<Book>,
}

/// Merge scanned files with existing catalog entries. Runs on a background thread.
pub fn reconcile(existing: Vec<Book>, found: Vec<FoundFile>) -> ScanResult {
    let mut by_path: HashMap<PathBuf, Book> =
        existing.iter().cloned().map(|b| (b.path.clone(), b)).collect();
    let by_id: HashMap<String, Book> = existing.into_iter().map(|b| (b.id.clone(), b)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut books = Vec::with_capacity(found.len());
    for f in found {
        // Fast path: unchanged file at the same path.
        if let Some(b) = by_path.remove(&f.path)
            && b.size == f.size
            && b.mtime == f.mtime
        {
            if seen.insert(b.id.clone()) {
                books.push(Book { folder: f.folder.clone(), ..b });
            }
            continue;
        }
        let Some(id) = content_id(&f.path, f.size) else { continue };
        if !seen.insert(id.clone()) {
            continue; // duplicate copy of the same file
        }
        if let Some(prev) = by_id.get(&id) {
            // Same content seen before (moved / renamed / touched): keep progress.
            books.push(Book {
                path: f.path.clone(),
                folder: f.folder.clone(),
                size: f.size,
                mtime: f.mtime,
                ..prev.clone()
            });
        } else {
            books.push(Book {
                id,
                title: title_from_path(&f.path),
                path: f.path,
                folder: f.folder,
                author: None,
                pages: 0,
                aspect: default_aspect(),
                size: f.size,
                mtime: f.mtime,
                added: now_secs(),
                last_opened: None,
                last_page: 0,
                indexed: false,
            });
        }
    }
    ScanResult { books }
}

// ---------------------------------------------------------------------------
// Per-book state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HighlightColor {
    #[default]
    Yellow,
    Green,
    Blue,
    Pink,
    Purple,
}

impl HighlightColor {
    pub const ALL: [HighlightColor; 5] = [
        HighlightColor::Yellow,
        HighlightColor::Green,
        HighlightColor::Blue,
        HighlightColor::Pink,
        HighlightColor::Purple,
    ];

    /// RGB hex.
    pub fn hex(self) -> u32 {
        match self {
            HighlightColor::Yellow => 0xFACC15,
            HighlightColor::Green => 0x4ADE80,
            HighlightColor::Blue => 0x60A5FA,
            HighlightColor::Pink => 0xF472B6,
            HighlightColor::Purple => 0xA78BFA,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            HighlightColor::Yellow => "Yellow",
            HighlightColor::Green => "Green",
            HighlightColor::Blue => "Blue",
            HighlightColor::Pink => "Pink",
            HighlightColor::Purple => "Purple",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AnnotationKind {
    /// A text highlight: normalised [x0, y0, x1, y1] boxes, one per line.
    Highlight { rects: Vec<[f32; 4]>, color: HighlightColor },
    /// A free-standing sticky note pinned at a normalised point.
    Note { x: f32, y: f32 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub page: usize,
    pub kind: AnnotationKind,
    /// The highlighted text (empty for sticky notes).
    #[serde(default)]
    pub text: String,
    /// User note.
    #[serde(default)]
    pub note: String,
    pub created: u64,
}

impl Annotation {
    pub fn color(&self) -> HighlightColor {
        match &self.kind {
            AnnotationKind::Highlight { color, .. } => *color,
            AnnotationKind::Note { .. } => HighlightColor::Yellow,
        }
    }

    /// Top of the annotation in normalised page space (for sorting / jumping).
    pub fn top(&self) -> f32 {
        match &self.kind {
            AnnotationKind::Highlight { rects, .. } => {
                rects.iter().map(|r| r[1]).fold(f32::MAX, f32::min).min(1.0)
            }
            AnnotationKind::Note { y, .. } => *y,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bookmark {
    pub page: usize,
    pub created: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BookState {
    #[serde(default)]
    pub last_page: usize,
    /// Fraction of the page height scrolled past (0..1).
    #[serde(default)]
    pub page_offset: f32,
    /// Custom zoom (logical px per point), None = automatic.
    #[serde(default)]
    pub zoom: Option<f32>,
    #[serde(default)]
    pub tone: PageTone,
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    #[serde(default)]
    pub next_id: u64,
}

impl BookState {
    fn path(id: &str) -> PathBuf {
        data_dir().join("books").join(format!("{id}.json"))
    }

    pub fn load(id: &str) -> Self {
        std::fs::read(Self::path(id))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_bytes(id: &str, bytes: &[u8]) {
        if let Err(e) = write_atomic(&Self::path(id), bytes) {
            eprintln!("bookshelf: failed to save book state: {e}");
        }
    }

    pub fn is_bookmarked(&self, page: usize) -> bool {
        self.bookmarks.iter().any(|b| b.page == page)
    }

    pub fn toggle_bookmark(&mut self, page: usize) -> bool {
        if let Some(pos) = self.bookmarks.iter().position(|b| b.page == page) {
            self.bookmarks.remove(pos);
            false
        } else {
            self.bookmarks.push(Bookmark { page, created: now_secs() });
            self.bookmarks.sort_by_key(|b| b.page);
            true
        }
    }

    pub fn add_annotation(&mut self, page: usize, kind: AnnotationKind, text: String) -> u64 {
        self.next_id = self.next_id.max(self.annotations.iter().map(|a| a.id).max().unwrap_or(0)) + 1;
        let id = self.next_id;
        self.annotations.push(Annotation { id, page, kind, text, note: String::new(), created: now_secs() });
        self.annotations
            .sort_by(|a, b| a.page.cmp(&b.page).then(a.top().total_cmp(&b.top())));
        id
    }

    pub fn annotation_mut(&mut self, id: u64) -> Option<&mut Annotation> {
        self.annotations.iter_mut().find(|a| a.id == id)
    }

    pub fn remove_annotation(&mut self, id: u64) {
        self.annotations.retain(|a| a.id != id);
    }
}
