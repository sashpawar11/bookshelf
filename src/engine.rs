//! The PDF engine: a single dedicated worker thread that owns PDFium.
//!
//! PDFium is not thread-safe, so every call goes through this one thread. The UI
//! talks to it through [`Engine`], which enqueues jobs with a priority. The
//! worker always picks the most urgent job first (visible pages, then prefetch,
//! then text extraction, then library thumbnails), and silently drops any job
//! whose requester has gone away (the receiving end of its oneshot channel was
//! dropped, e.g. because the page scrolled out of view). That keeps the reader
//! responsive even while hundreds of thumbnails are being generated.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;

use futures::channel::oneshot;
use gpui_kit::RenderImage;
use pdfium_render::prelude::*;

pub type DocId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Pages currently on screen. Served newest-first.
    Visible = 0,
    /// Pages just above / below the viewport.
    Prefetch = 1,
    /// Text geometry for selection & highlighting.
    Text = 2,
    /// Find-in-book, one page per job so on-screen work can cut in.
    Search = 3,
    /// Library thumbnails and metadata.
    Background = 4,
}

/// Colour treatment applied to rendered pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum PageTone {
    #[default]
    Paper,
    Sepia,
    Night,
}

impl PageTone {
    pub fn next(self) -> Self {
        match self {
            PageTone::Paper => PageTone::Sepia,
            PageTone::Sepia => PageTone::Night,
            PageTone::Night => PageTone::Paper,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PageTone::Paper => "Paper",
            PageTone::Sepia => "Sepia",
            PageTone::Night => "Night",
        }
    }

    /// (ink colour, paper colour) as RGB.
    fn ramp(self) -> Option<([u8; 3], [u8; 3])> {
        match self {
            PageTone::Paper => None,
            PageTone::Sepia => Some(([62, 48, 38], [248, 238, 216])),
            PageTone::Night => Some(([214, 214, 208], [28, 28, 32])),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutlineItem {
    pub title: String,
    pub page: Option<usize>,
    pub depth: usize,
}

#[derive(Clone, Debug)]
pub struct DocInfo {
    pub doc_id: DocId,
    /// Page sizes in PDF points (width, height), rotation already applied.
    pub page_sizes: Vec<(f32, f32)>,
    pub outline: Vec<OutlineItem>,
}

/// One character with its box in normalised page coordinates
/// (0..1, origin top-left, already rotated like the rendered page).
#[derive(Clone, Copy, Debug)]
pub struct TextChar {
    pub ch: char,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl TextChar {
    pub fn has_area(&self) -> bool {
        self.x1 > self.x0 && self.y1 > self.y0
    }
}

#[derive(Clone, Debug)]
pub enum LinkTarget {
    /// Another page in this document; `y` is the target position in PDF points
    /// from the bottom of that page, when the link specifies one.
    Page { page: usize, y: Option<f32> },
    Uri(String),
}

#[derive(Clone, Debug)]
pub struct PageLink {
    /// Normalised [x0, y0, x1, y1] boxes (origin top-left).
    pub rects: Vec<[f32; 4]>,
    pub target: LinkTarget,
}

#[derive(Debug, Default)]
pub struct PageText {
    pub chars: Vec<TextChar>,
    pub links: Vec<PageLink>,
}

/// One find-in-book match: its line boxes in normalised page coordinates.
#[derive(Clone, Debug)]
pub struct SearchHit {
    pub page: usize,
    pub rects: Vec<[f32; 4]>,
}

#[derive(Clone, Debug)]
pub struct ThumbInfo {
    pub page_count: usize,
    pub title: Option<String>,
    pub author: Option<String>,
    /// Height / width of the first page.
    pub aspect: f32,
}

type Reply<T> = oneshot::Sender<Result<T, String>>;

enum Job {
    Open { path: PathBuf, reply: Reply<DocInfo> },
    Close { doc: DocId },
    Render { doc: DocId, page: usize, width_px: u32, tone: PageTone, reply: Reply<Arc<RenderImage>> },
    Text { doc: DocId, page: usize, reply: Reply<Arc<PageText>> },
    Search { doc: DocId, page: usize, query: Arc<str>, reply: Reply<Vec<SearchHit>> },
    Thumbnail { path: PathBuf, out: PathBuf, width_px: u32, reply: Reply<ThumbInfo> },
}

impl Job {
    fn is_canceled(&self) -> bool {
        match self {
            Job::Open { reply, .. } => reply.is_canceled(),
            Job::Close { .. } => false,
            Job::Render { reply, .. } => reply.is_canceled(),
            Job::Text { reply, .. } => reply.is_canceled(),
            Job::Search { reply, .. } => reply.is_canceled(),
            Job::Thumbnail { reply, .. } => reply.is_canceled(),
        }
    }
}

struct Queued {
    priority: Priority,
    seq: u64,
    job: Job,
}

/// Cheap, cloneable handle to the PDF worker thread.
#[derive(Clone)]
pub struct Engine {
    tx: mpsc::Sender<Queued>,
    seq: Arc<AtomicU64>,
}

impl Engine {
    /// Load PDFium from `library` and start the worker thread.
    pub fn start(library: PathBuf) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel::<Queued>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("pdf-engine".into())
            .spawn(move || {
                let bindings = match Pdfium::bind_to_library(&library) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("{}: {e}", library.display())));
                        return;
                    }
                };
                // Leaked on purpose: lives for the whole process and lets documents
                // borrow it with a 'static lifetime.
                let pdfium: &'static Pdfium = Box::leak(Box::new(Pdfium::new(bindings)));
                let _ = ready_tx.send(Ok(()));
                Worker::new(pdfium).run(rx);
            })
            .map_err(|e| e.to_string())?;
        ready_rx.recv().map_err(|e| e.to_string())??;
        Ok(Self { tx, seq: Arc::new(AtomicU64::new(0)) })
    }

    fn send(&self, priority: Priority, job: Job) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let _ = self.tx.send(Queued { priority, seq, job });
    }

    pub fn open(&self, path: PathBuf) -> oneshot::Receiver<Result<DocInfo, String>> {
        let (reply, rx) = oneshot::channel();
        self.send(Priority::Visible, Job::Open { path, reply });
        rx
    }

    pub fn close(&self, doc: DocId) {
        self.send(Priority::Visible, Job::Close { doc });
    }

    pub fn render(
        &self,
        doc: DocId,
        page: usize,
        width_px: u32,
        tone: PageTone,
        priority: Priority,
    ) -> oneshot::Receiver<Result<Arc<RenderImage>, String>> {
        let (reply, rx) = oneshot::channel();
        self.send(priority, Job::Render { doc, page, width_px, tone, reply });
        rx
    }

    pub fn text(&self, doc: DocId, page: usize) -> oneshot::Receiver<Result<Arc<PageText>, String>> {
        let (reply, rx) = oneshot::channel();
        self.send(Priority::Text, Job::Text { doc, page, reply });
        rx
    }

    /// Find `query` on one page. Dropping the receiver cancels the job.
    pub fn search(&self, doc: DocId, page: usize, query: Arc<str>) -> oneshot::Receiver<Result<Vec<SearchHit>, String>> {
        let (reply, rx) = oneshot::channel();
        self.send(Priority::Search, Job::Search { doc, page, query, reply });
        rx
    }

    pub fn thumbnail(
        &self,
        path: PathBuf,
        out: PathBuf,
        width_px: u32,
    ) -> oneshot::Receiver<Result<ThumbInfo, String>> {
        let (reply, rx) = oneshot::channel();
        self.send(Priority::Background, Job::Thumbnail { path, out, width_px, reply });
        rx
    }
}

/// An open document plus a small cache of parsed pages and extracted text.
struct OpenDoc {
    // NOTE: field order matters, pages must drop before the document.
    pages: Vec<(usize, PdfPage<'static>)>,
    texts: HashMap<usize, Arc<PageText>>,
    doc: PdfDocument<'static>,
}

const PAGE_CACHE: usize = 8;

impl OpenDoc {
    /// Fetch a parsed page, keeping the most recently used ones loaded so that
    /// re-rendering at a new zoom level does not re-parse page content.
    fn page(&mut self, index: usize) -> Result<&PdfPage<'static>, String> {
        if let Some(pos) = self.pages.iter().position(|(i, _)| *i == index) {
            let entry = self.pages.remove(pos);
            self.pages.push(entry);
        } else {
            let page = self
                .doc
                .pages()
                .get(index as PdfPageIndex)
                .map_err(|e| format!("page {index}: {e}"))?;
            if self.pages.len() >= PAGE_CACHE {
                self.pages.remove(0);
            }
            self.pages.push((index, page));
        }
        Ok(&self.pages.last().unwrap().1)
    }
}

struct Worker {
    pdfium: &'static Pdfium,
    docs: HashMap<DocId, OpenDoc>,
    next_doc: DocId,
    queue: Vec<Queued>,
}

impl Worker {
    fn new(pdfium: &'static Pdfium) -> Self {
        Self { pdfium, docs: HashMap::new(), next_doc: 1, queue: Vec::new() }
    }

    fn run(mut self, rx: mpsc::Receiver<Queued>) {
        loop {
            if self.queue.is_empty() {
                match rx.recv() {
                    Ok(job) => self.queue.push(job),
                    Err(_) => return,
                }
            }
            while let Ok(job) = rx.try_recv() {
                self.queue.push(job);
            }
            self.queue.retain(|q| !q.job.is_canceled());
            let Some(best) = self.pick() else { continue };
            let q = self.queue.swap_remove(best);
            self.execute(q.job);
        }
    }

    /// Lowest priority value wins. Visible pages are served LIFO (the most recent
    /// scroll position matters most); everything else FIFO.
    fn pick(&self) -> Option<usize> {
        self.queue
            .iter()
            .enumerate()
            .min_by_key(|(_, q)| {
                let order = if q.priority == Priority::Visible { u64::MAX - q.seq } else { q.seq };
                (q.priority, order)
            })
            .map(|(i, _)| i)
    }

    fn execute(&mut self, job: Job) {
        static PROFILE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let profile = *PROFILE.get_or_init(|| std::env::var_os("BOOKSHELF_PROFILE").is_some());
        let start = std::time::Instant::now();
        let label = match &job {
            Job::Open { .. } => "open".to_string(),
            Job::Close { .. } => "close".to_string(),
            Job::Render { page, width_px, .. } => format!("render p{page} @{width_px}px"),
            Job::Text { page, .. } => format!("text p{page}"),
            Job::Search { page, .. } => format!("search p{page}"),
            Job::Thumbnail { .. } => "thumbnail".to_string(),
        };
        self.run_job(job);
        if profile {
            eprintln!("[engine] {label}: {:.1} ms (queue {})", start.elapsed().as_secs_f64() * 1000.0, self.queue.len());
        }
    }

    fn run_job(&mut self, job: Job) {
        match job {
            Job::Open { path, reply } => {
                let _ = reply.send(self.open(&path));
            }
            Job::Close { doc } => {
                self.docs.remove(&doc);
            }
            Job::Render { doc, page, width_px, tone, reply } => {
                let result = self
                    .docs
                    .get_mut(&doc)
                    .ok_or_else(|| "document closed".to_string())
                    .and_then(|d| render_page(d, page, width_px, tone));
                let _ = reply.send(result);
            }
            Job::Text { doc, page, reply } => {
                let result = self
                    .docs
                    .get_mut(&doc)
                    .ok_or_else(|| "document closed".to_string())
                    .and_then(|d| page_text(d, page));
                let _ = reply.send(result);
            }
            Job::Search { doc, page, query, reply } => {
                let result = self
                    .docs
                    .get_mut(&doc)
                    .ok_or_else(|| "document closed".to_string())
                    .and_then(|d| search_page(d, page, &query));
                let _ = reply.send(result);
            }
            Job::Thumbnail { path, out, width_px, reply } => {
                let _ = reply.send(self.thumbnail(&path, &out, width_px));
            }
        }
    }

    fn open(&mut self, path: &Path) -> Result<DocInfo, String> {
        let doc = self.pdfium.load_pdf_from_file(path, None).map_err(describe_error)?;
        let page_sizes = doc
            .pages()
            .page_sizes()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| (r.width().value.max(1.0), r.height().value.max(1.0)))
            .collect::<Vec<_>>();
        let mut outline = Vec::new();
        if let Some(root) = doc.bookmarks().root() {
            collect_outline(root, 0, &mut outline, 0);
        }
        let doc_id = self.next_doc;
        self.next_doc += 1;
        self.docs.insert(doc_id, OpenDoc { pages: Vec::new(), texts: HashMap::new(), doc });
        Ok(DocInfo { doc_id, page_sizes, outline })
    }

    fn thumbnail(&mut self, path: &Path, out: &Path, width_px: u32) -> Result<ThumbInfo, String> {
        let doc = self.pdfium.load_pdf_from_file(path, None).map_err(describe_error)?;
        let page_count = doc.pages().len() as usize;
        let meta = |tag| {
            doc.metadata()
                .get(tag)
                .map(|t| t.value().trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let title = meta(PdfDocumentMetadataTagType::Title);
        let author = meta(PdfDocumentMetadataTagType::Author);
        let page = doc.pages().get(0).map_err(|e| e.to_string())?;
        let aspect = page.height().value / page.width().value.max(1.0);
        let config = PdfRenderConfig::new()
            .set_target_width(width_px as i32)
            .set_maximum_height((width_px as f32 * 1.8) as i32)
            .set_reverse_byte_order(true) // RGBA, easier to encode
            .render_form_data(false);
        let bitmap = page.render_with_config(&config).map_err(|e| e.to_string())?;
        let (w, h) = (bitmap.width() as u32, bitmap.height() as u32);
        let rgba = tightly_packed(bitmap.as_raw_bytes(), w, h);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in rgba.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = out.with_extension("tmp");
        {
            let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
            let mut writer = std::io::BufWriter::new(file);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 84)
                .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, out).map_err(|e| e.to_string())?;
        Ok(ThumbInfo { page_count, title, author, aspect })
    }
}

fn describe_error(e: PdfiumError) -> String {
    let s = e.to_string();
    if s.to_lowercase().contains("password") {
        "This PDF is password protected".into()
    } else {
        format!("Could not open PDF ({s})")
    }
}

fn collect_outline(first: PdfBookmark<'_>, depth: usize, out: &mut Vec<OutlineItem>, guard: usize) {
    if guard > 64 || out.len() > 5000 {
        return;
    }
    let mut node = Some(first);
    while let Some(bm) = node {
        let page = bm
            .destination()
            .and_then(|d| d.page_index().ok())
            .or_else(|| match bm.action() {
                Some(PdfAction::LocalDestination(a)) => {
                    a.destination().ok().and_then(|d| d.page_index().ok())
                }
                _ => None,
            })
            .map(|p| p as usize);
        let title = bm.title().unwrap_or_default().trim().to_string();
        if !title.is_empty() {
            out.push(OutlineItem { title, page, depth });
        }
        if let Some(child) = bm.first_child() {
            collect_outline(child, depth + 1, out, guard + 1);
        }
        node = bm.next_sibling();
        if out.len() > 5000 {
            return;
        }
    }
}

/// PDFium bitmaps can have row padding; GPUI wants tightly packed rows.
fn tightly_packed(bytes: Vec<u8>, w: u32, h: u32) -> Vec<u8> {
    let row = (w * 4) as usize;
    if h == 0 || bytes.len() == row * h as usize {
        return bytes;
    }
    let stride = bytes.len() / h as usize;
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&bytes[y * stride..y * stride + row]);
    }
    out
}

fn render_page(doc: &mut OpenDoc, index: usize, width_px: u32, tone: PageTone) -> Result<Arc<RenderImage>, String> {
    let page = doc.page(index)?;
    let width_px = width_px.clamp(16, 6000) as i32;
    let config = PdfRenderConfig::new()
        .set_target_width(width_px)
        .set_maximum_height(12000)
        // GPUI's RenderImage is BGRA, which is PDFium's native order: no conversion.
        .set_reverse_byte_order(false)
        .render_form_data(true)
        .render_annotations(true);
    let bitmap = page.render_with_config(&config).map_err(|e| e.to_string())?;
    let (w, h) = (bitmap.width() as u32, bitmap.height() as u32);
    let mut bgra = tightly_packed(bitmap.as_raw_bytes(), w, h);
    drop(bitmap);
    apply_tone(&mut bgra, tone);
    let buffer = image::RgbaImage::from_raw(w, h, bgra).ok_or("bad bitmap size")?;
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

fn apply_tone(bgra: &mut [u8], tone: PageTone) {
    let Some((ink, paper)) = tone.ramp() else { return };
    // Per-channel lookup tables mapping black->ink and white->paper.
    let lut = |c: usize| -> [u8; 256] {
        let mut t = [0u8; 256];
        for (v, slot) in t.iter_mut().enumerate() {
            let f = v as f32 / 255.0;
            *slot = (ink[c] as f32 + (paper[c] as f32 - ink[c] as f32) * f).round() as u8;
        }
        t
    };
    let (lr, lg, lb) = (lut(0), lut(1), lut(2));
    for px in bgra.chunks_exact_mut(4) {
        px[0] = lb[px[0] as usize];
        px[1] = lg[px[1] as usize];
        px[2] = lr[px[2] as usize];
    }
}

fn page_text(doc: &mut OpenDoc, index: usize) -> Result<Arc<PageText>, String> {
    if let Some(t) = doc.texts.get(&index) {
        return Ok(t.clone());
    }
    let text = Arc::new(extract_text(doc.page(index)?)?);
    doc.texts.insert(index, text.clone());
    Ok(text)
}

/// Search one page. Uses cached text when the page has been viewed; otherwise
/// extracts it without touching the page / text caches, so a whole-book search
/// neither evicts the pages on screen nor keeps every page's text in memory.
fn search_page(doc: &mut OpenDoc, index: usize, query: &str) -> Result<Vec<SearchHit>, String> {
    let text = match doc.texts.get(&index) {
        Some(t) => t.clone(),
        None => match doc.pages.iter().find(|(i, _)| *i == index) {
            Some((_, page)) => Arc::new(extract_text(page)?),
            None => {
                let page = doc.doc.pages().get(index as PdfPageIndex).map_err(|e| format!("page {index}: {e}"))?;
                Arc::new(extract_text(&page)?)
            }
        },
    };
    Ok(crate::ui::textsel::find_matches(&text, query)
        .into_iter()
        .map(|(lo, hi)| SearchHit { page: index, rects: crate::ui::textsel::selection_rects(&text, lo, hi) })
        .filter(|h| !h.rects.is_empty())
        .collect())
}

fn extract_text(page: &PdfPage<'_>) -> Result<PageText, String> {
    // Derive the page->normalised-device affine transform once (handles crop box
    // offsets and /Rotate), then map every character box in plain Rust.
    const PRECISION: i32 = 100_000;
    let config = PdfRenderConfig::new().set_target_width(PRECISION);
    let w_pt = page.width().value.max(1.0);
    let h_pt = page.height().value.max(1.0);
    let dev_w = PRECISION as f32;
    let dev_h = PRECISION as f32 * h_pt / w_pt;
    let map = |x: f32, y: f32| -> Result<(f32, f32), String> {
        let (dx, dy) = page
            .points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &config)
            .map_err(|e| e.to_string())?;
        Ok((dx as f32, dy as f32))
    };
    let o = map(0.0, 0.0)?;
    let ax = map(1000.0, 0.0)?;
    let ay = map(0.0, 1000.0)?;
    let (a, c) = ((ax.0 - o.0) / 1000.0, (ax.1 - o.1) / 1000.0);
    let (b, d) = ((ay.0 - o.0) / 1000.0, (ay.1 - o.1) / 1000.0);
    let transform = |x: f32, y: f32| -> (f32, f32) {
        ((o.0 + a * x + b * y) / dev_w, (o.1 + c * x + d * y) / dev_h)
    };

    let text = page.text().map_err(|e| e.to_string())?;
    let chars = text.chars();
    let mut out = Vec::with_capacity(chars.len());
    for ch in chars.iter() {
        let Some(c) = ch.unicode_char() else { continue };
        let (x0, y0, x1, y1) = match ch.loose_bounds() {
            Ok(r) if r.width().value > 0.0 || r.height().value > 0.0 => {
                let p = transform(r.left().value, r.top().value);
                let q = transform(r.right().value, r.bottom().value);
                (p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1))
            }
            _ => (0.0, 0.0, 0.0, 0.0),
        };
        out.push(TextChar { ch: c, x0, y0, x1, y1 });
    }
    let mut links = Vec::new();
    for link in page.links().iter() {
        let Ok(r) = link.rect() else { continue };
        let p = transform(r.left().value, r.top().value);
        let q = transform(r.right().value, r.bottom().value);
        let rect = [p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)];
        let dest_target = |d: PdfDestination| -> Option<LinkTarget> {
            let page = d.page_index().ok()? as usize;
            let y = match d.view_settings() {
                Ok(PdfDestinationViewSettings::SpecificCoordinatesAndZoom(_, y, _))
                | Ok(PdfDestinationViewSettings::FitPageHorizontallyToWindow(y))
                | Ok(PdfDestinationViewSettings::FitBoundsHorizontallyToWindow(y)) => y.map(|v| v.value),
                _ => None,
            };
            Some(LinkTarget::Page { page, y })
        };
        let target = match link.action() {
            Some(PdfAction::Uri(a)) => a.uri().ok().map(LinkTarget::Uri),
            Some(PdfAction::LocalDestination(a)) => a.destination().ok().and_then(dest_target),
            _ => link.destination().and_then(dest_target),
        };
        if let Some(target) = target {
            links.push(PageLink { rects: vec![rect], target });
        }
    }
    detect_text_urls(&out, &mut links);
    Ok(PageText { chars: out, links })
}

/// Plain-text URLs ("https://...", "www....") that have no link annotation.
fn detect_text_urls(chars: &[TextChar], links: &mut Vec<PageLink>) {
    let text: Vec<char> = chars.iter().map(|c| c.ch).collect();
    let starts_with = |i: usize, pat: &str| pat.chars().enumerate().all(|(k, p)| text.get(i + k).is_some_and(|c| c.to_ascii_lowercase() == p));
    let mut i = 0;
    while i < text.len() {
        let is_start = (i == 0 || !text[i - 1].is_alphanumeric())
            && (starts_with(i, "https://") || starts_with(i, "http://") || starts_with(i, "www."));
        if !is_start {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < text.len() && !text[j].is_whitespace() && text[j] != '\u{2}' {
            j += 1;
        }
        // Trim trailing punctuation that usually isn't part of the URL.
        while j > i && matches!(text[j - 1], '.' | ',' | ';' | ':' | ')' | ']' | '\'' | '"' | '>') {
            j -= 1;
        }
        let url: String = text[i..j].iter().collect();
        if url.len() > 8 {
            let rects: Vec<[f32; 4]> = chars[i..j]
                .iter()
                .filter(|c| c.has_area())
                .map(|c| [c.x0, c.y0, c.x1, c.y1])
                .collect();
            let already = links.iter().any(|l| {
                l.rects.iter().any(|r| rects.first().is_some_and(|c| c[0] >= r[0] && c[2] <= r[2] && c[1] >= r[1] - 0.005 && c[3] <= r[3] + 0.005))
            });
            if !rects.is_empty() && !already {
                let full = if url.to_lowercase().starts_with("www.") { format!("https://{url}") } else { url };
                links.push(PageLink { rects: merge_line_rects(&rects), target: LinkTarget::Uri(full) });
            }
        }
        i = j.max(i + 1);
    }
}

fn merge_line_rects(rects: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let mut out: Vec<[f32; 4]> = Vec::new();
    for r in rects {
        let cy = (r[1] + r[3]) / 2.0;
        if let Some(cur) = out.last_mut()
            && cy > cur[1]
            && cy < cur[3]
        {
            cur[0] = cur[0].min(r[0]);
            cur[1] = cur[1].min(r[1]);
            cur[2] = cur[2].max(r[2]);
            cur[3] = cur[3].max(r[3]);
            continue;
        }
        out.push(*r);
    }
    out
}

