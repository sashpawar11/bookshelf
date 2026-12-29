//! The live library model shared by the home screen and the reader.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{AppContext, Context, Task};

use crate::engine::Engine;
use crate::store::{self, Book, Catalog};

const THUMB_WIDTH_PX: u32 = 360;

/// Cover/metadata extraction state of one book. Books with no entry have
/// not been indexed yet.
enum Thumb {
    /// Extraction is running; dropping the task cancels it.
    Indexing(#[allow(dead_code)] Task<()>),
    /// The cover image exists on disk.
    Ready,
    /// Extraction failed; not retried until the app restarts.
    Failed,
}

pub struct Library {
    pub folders: Vec<PathBuf>,
    pub books: Vec<Book>,
    thumbs: HashMap<String, Thumb>,
    engine: Engine,
    /// The folder scan in flight, if any.
    scan: Option<Task<()>>,
    save_pending: bool,
}

impl Library {
    pub fn new(engine: Engine, cx: &mut Context<Self>) -> Self {
        // Show the cached catalog immediately; rescan in the background.
        let catalog = Catalog::load();
        let thumbs = catalog
            .books
            .iter()
            .filter(|b| b.indexed)
            .map(|b| (b.id.clone(), Thumb::Ready))
            .collect();
        let mut this = Self {
            folders: catalog.folders,
            books: catalog.books,
            thumbs,
            engine,
            scan: None,
            save_pending: false,
        };
        this.rescan(cx);
        this
    }

    pub fn book(&self, id: &str) -> Option<&Book> {
        self.books.iter().find(|b| b.id == id)
    }

    pub fn has_thumb(&self, id: &str) -> bool {
        matches!(self.thumbs.get(id), Some(Thumb::Ready))
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    pub fn add_folders(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut changed = false;
        for p in paths {
            let p = p.canonicalize().unwrap_or(p);
            // Skip folders already covered by (or equal to) a watched folder.
            if self.folders.iter().any(|f| p.starts_with(f)) {
                continue;
            }
            // A new parent folder replaces its watched children.
            self.folders.retain(|f| !f.starts_with(&p));
            self.folders.push(p);
            changed = true;
        }
        if changed {
            self.folders.sort();
            self.rescan(cx);
            self.schedule_save(cx);
        }
    }

    pub fn remove_folder(&mut self, folder: &PathBuf, cx: &mut Context<Self>) {
        self.folders.retain(|f| f != folder);
        self.books.retain(|b| &b.folder != folder);
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        let folders = self.folders.clone();
        let existing = self.books.clone();
        cx.notify();
        // Replacing an earlier scan cancels it.
        self.scan = Some(cx.spawn(async move |this, cx| {
            let (result, missing_thumbs) = cx
                .background_spawn(async move {
                    let found = store::scan_folders(&folders);
                    let result = store::reconcile(existing, found);
                    let missing: HashSet<String> = result
                        .books
                        .iter()
                        .filter(|b| b.indexed && !store::thumb_path(&b.id).exists())
                        .map(|b| b.id.clone())
                        .collect();
                    (result, missing)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.books = result.books;
                for b in &mut this.books {
                    if missing_thumbs.contains(&b.id) {
                        b.indexed = false;
                        if matches!(this.thumbs.get(&b.id), Some(Thumb::Ready)) {
                            this.thumbs.remove(&b.id);
                        }
                    }
                }
                this.scan = None;
                this.schedule_save(cx);
                this.index_missing(cx);
                cx.notify();
            });
        }));
    }

    /// Queue thumbnail + metadata extraction for every book that lacks it.
    /// Recently added books first, so new additions show up quickly.
    fn index_missing(&mut self, cx: &mut Context<Self>) {
        let mut todo: Vec<(String, PathBuf, u64)> = self
            .books
            .iter()
            .filter(|b| !b.indexed && !self.thumbs.contains_key(&b.id))
            .map(|b| (b.id.clone(), b.path.clone(), b.last_opened.unwrap_or(0)))
            .collect();
        todo.sort_by(|a, b| b.2.cmp(&a.2));
        for (id, path, _) in todo {
            let rx = self.engine.thumbnail(path, store::thumb_path(&id), THUMB_WIDTH_PX);
            let task_id = id.clone();
            let task = cx.spawn(async move |this, cx| {
                let result = rx.await.unwrap_or_else(|_| Err("canceled".into()));
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(info) => {
                            if let Some(book) = this.books.iter_mut().find(|b| b.id == task_id) {
                                if let Some(t) = info.title.filter(|t| store::usable_meta_title(t)) {
                                    book.title = t;
                                }
                                book.author = info.author.filter(|a| a.chars().count() < 80);
                                book.pages = info.page_count;
                                book.aspect = info.aspect.clamp(0.5, 2.0);
                                book.indexed = true;
                            }
                            this.thumbs.insert(task_id, Thumb::Ready);
                        }
                        Err(e) => {
                            eprintln!("bookshelf: could not index {task_id}: {e}");
                            this.thumbs.insert(task_id, Thumb::Failed);
                        }
                    }
                    this.schedule_save(cx);
                    cx.notify();
                });
            });
            self.thumbs.insert(id, Thumb::Indexing(task));
        }
    }

    /// Record reading progress for the home screen.
    pub fn record_progress(&mut self, id: &str, page: usize, pages: usize, cx: &mut Context<Self>) {
        if let Some(b) = self.books.iter_mut().find(|b| b.id == id) {
            b.last_page = page;
            if pages > 0 {
                b.pages = pages;
            }
            b.last_opened = Some(store::now_secs());
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Forget reading progress (bookmarks and annotations are kept).
    pub fn reset_progress(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(b) = self.books.iter_mut().find(|b| b.id == id) {
            b.last_page = 0;
            b.last_opened = None;
        }
        Self::update_state(id, |s| {
            s.last_page = 0;
            s.page_offset = 0.;
        });
        self.schedule_save(cx);
        cx.notify();
    }

    /// Mark a book as read to the end.
    pub fn mark_finished(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut last = 0;
        if let Some(b) = self.books.iter_mut().find(|b| b.id == id) {
            last = b.pages.saturating_sub(1);
            b.last_page = last;
            b.last_opened = Some(store::now_secs());
        }
        Self::update_state(id, |s| {
            s.last_page = last;
            s.page_offset = 0.;
        });
        self.schedule_save(cx);
        cx.notify();
    }

    fn update_state(id: &str, f: impl FnOnce(&mut store::BookState)) {
        let mut state = store::BookState::load(id);
        f(&mut state);
        if let Ok(bytes) = serde_json::to_vec(&state) {
            store::BookState::save_bytes(id, &bytes);
        }
    }

    /// Persist the catalog, coalescing bursts of changes into one write.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.save_pending {
            return;
        }
        self.save_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let Ok(bytes) = this.update(cx, |this, _| {
                this.save_pending = false;
                Catalog { folders: this.folders.clone(), books: this.books.clone() }.to_bytes()
            }) else {
                return;
            };
            cx.background_spawn(async move { Catalog::save_bytes(&bytes) }).await;
        })
        .detach();
    }

    /// Synchronous save used on quit.
    pub fn save_now(&self) {
        let bytes = Catalog { folders: self.folders.clone(), books: self.books.clone() }.to_bytes();
        Catalog::save_bytes(&bytes);
    }
}
