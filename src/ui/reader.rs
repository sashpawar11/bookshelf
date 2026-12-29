//! The PDF reader: virtualised continuous scrolling, zoom, text selection,
//! highlights, notes, bookmarks, outline, and automatic progress saving.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Disableable, Selectable, Sizable, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::engine::{self, DocInfo, Engine, LinkTarget, PageLink, PageText, PageTone, SearchHit};
use crate::library::Library;
use crate::store::{AnnotationKind, BookState, HighlightColor};
use crate::ui::palette::{Palette, palette, with_alpha};
use crate::ui::textsel;

actions!(
    reader,
    [
        NextPage,
        PrevPage,
        ScrollDown,
        ScrollUp,
        ScreenDown,
        ScreenUp,
        FirstPage,
        LastPage,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ToggleBookmark,
        ToggleSidebar,
        CopySelection,
        HighlightSelection,
        Dismiss,
        CloseBook,
        ToggleFullscreen,
        CycleTone,
        GoToPage,
        SaveProgress,
        NavBack,
        GoToSaved,
        OpenFind,
        FindNext,
        FindPrev,
        CloseFind,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let r = Some("Reader");
    let c = Some("ReaderContent");
    cx.bind_keys([
        KeyBinding::new("ctrl-=", ZoomIn, r),
        KeyBinding::new("ctrl-+", ZoomIn, r),
        KeyBinding::new("ctrl-shift-=", ZoomIn, r),
        KeyBinding::new("ctrl--", ZoomOut, r),
        KeyBinding::new("ctrl-0", ZoomReset, r),
        KeyBinding::new("ctrl-b", ToggleSidebar, r),
        KeyBinding::new("ctrl-d", ToggleBookmark, r),
        KeyBinding::new("ctrl-g", GoToPage, r),
        KeyBinding::new("ctrl-s", SaveProgress, r),
        KeyBinding::new("ctrl-j", GoToSaved, r),
        KeyBinding::new("ctrl-w", CloseBook, r),
        KeyBinding::new("alt-left", NavBack, r),
        KeyBinding::new("f11", ToggleFullscreen, r),
        KeyBinding::new("ctrl-f", OpenFind, r),
        KeyBinding::new("f3", FindNext, r),
        KeyBinding::new("shift-f3", FindPrev, r),
        KeyBinding::new("escape", CloseFind, Some("FindBar")),
        KeyBinding::new("escape", Dismiss, Some("NoteEditor")),
        KeyBinding::new("down", ScrollDown, c),
        KeyBinding::new("j", ScrollDown, c),
        KeyBinding::new("up", ScrollUp, c),
        KeyBinding::new("k", ScrollUp, c),
        KeyBinding::new("space", ScreenDown, c),
        KeyBinding::new("pagedown", ScreenDown, c),
        KeyBinding::new("shift-space", ScreenUp, c),
        KeyBinding::new("pageup", ScreenUp, c),
        KeyBinding::new("right", NextPage, c),
        KeyBinding::new("n", NextPage, c),
        KeyBinding::new("left", PrevPage, c),
        KeyBinding::new("p", PrevPage, c),
        KeyBinding::new("home", FirstPage, c),
        KeyBinding::new("end", LastPage, c),
        KeyBinding::new("b", ToggleBookmark, c),
        KeyBinding::new("s", ToggleSidebar, c),
        KeyBinding::new("h", HighlightSelection, c),
        KeyBinding::new("t", CycleTone, c),
        KeyBinding::new("ctrl-c", CopySelection, c),
        KeyBinding::new("escape", Dismiss, c),
        KeyBinding::new("backspace", CloseBook, c),
    ]);
}

pub enum ReaderEvent {
    Close,
    ToggleTheme,
}

impl EventEmitter<ReaderEvent> for ReaderView {}

/// Vertical gap between pages (logical px).
const GAP: f32 = 18.;
const H_MARGIN: f32 = 28.;
const SIDEBAR_W: f32 = 300.;
/// "Auto" zoom never makes pages wider than this.
const AUTO_MAX_W: f32 = 980.;
/// 100% = 96 dpi.
const PX_PER_PT_100: f32 = 96. / 72.;
/// Pages kept rendered around the current one.
const KEEP_BEHIND: usize = 2;
const KEEP_AHEAD: usize = 4;
/// Low-resolution previews are cheap (1-6 ms), so keep a wide window of them.
const PREVIEW_BEHIND: usize = 6;
const PREVIEW_AHEAD: usize = 14;
/// Logical width of preview bitmaps.
const PREVIEW_W: f32 = 420.;
/// Above this scroll speed (px/s) only previews are rendered.
const FAST_SCROLL: f32 = 2500.;

/// Where in the viewport the "current page" probe sits (fraction of height).
const PROBE: f32 = 0.35;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Zoom {
    Auto,
    FitWidth,
    FitPage,
    /// Logical px per PDF point.
    Custom(f32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Highlight,
    Note,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Contents,
    Bookmarks,
    Notes,
}

#[derive(Clone, Copy)]
struct Selection {
    page: usize,
    anchor: usize,
    head: usize,
}

impl Selection {
    fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
}

enum Popover {
    Selection { at: Point<Pixels> },
    Annotation { id: u64, at: Point<Pixels> },
}

struct NoteEditor {
    id: u64,
    input: Entity<TextareaState>,
    at: Point<Pixels>,
    _sub: Subscription,
}

/// Find-in-book state while the find bar is open. Hits are kept sorted by page.
#[derive(Default)]
struct Find {
    /// The query the current hits belong to.
    query: String,
    hits: Vec<SearchHit>,
    current: Option<usize>,
    progress: SearchProgress,
    /// Pending search for a query still being typed.
    debounce: Option<Task<()>>,
}

#[derive(Default)]
enum SearchProgress {
    /// Nothing searched yet (empty query or empty book).
    #[default]
    Idle,
    /// Pages are being searched; dropping the task cancels the rest.
    Running { done: usize, total: usize, _task: Task<()> },
    /// Every page has been searched.
    Done,
}

impl Find {
    fn searching(&self) -> bool {
        matches!(self.progress, SearchProgress::Running { .. })
    }
}

/// What a held mouse button is currently doing in the page area.
#[derive(Clone, Copy, PartialEq)]
enum Gesture {
    Idle,
    /// Extending `selection` by dragging over text.
    Selecting,
    /// Grab-panning the view; `last` is the previous pointer position.
    Panning { last: Point<Pixels> },
}

/// Lifecycle of the open document.
enum Load {
    /// Waiting for the engine; dropping the task abandons the open.
    Opening(#[allow(dead_code)] Task<()>),
    Ready(DocInfo),
    Failed(String),
}

/// A transient message; dropping it cancels its hide timer.
struct Toast {
    msg: SharedString,
    _hide: Task<()>,
}

struct Rendered {
    image: Arc<RenderImage>,
    width_px: u32,
    tone: PageTone,
}

#[derive(Clone, Copy, PartialEq)]
struct ReadingPos {
    page: usize,
    top_item: usize,
    top_frac: f32,
}

struct Pending {
    width_px: u32,
    tone: PageTone,
    _task: Task<()>,
}

pub struct ReaderView {
    book_id: String,
    title: SharedString,
    engine: Engine,
    library: Entity<Library>,
    load: Load,
    max_page_w: f32,
    max_page_h: f32,
    list: ListState,
    focus: FocusHandle,
    zoom: Zoom,
    zoom_changed: Instant,
    zoom_refresh: Option<Task<()>>,
    pan_x: f32,
    /// Content width at the last render, to keep the view centred across resizes.
    last_cw: f32,
    rendered: HashMap<usize, Rendered>,
    pending: HashMap<usize, Pending>,
    previews: HashMap<usize, Rendered>,
    preview_pending: HashMap<usize, Pending>,
    scroll_y: f32,
    scroll_at: Instant,
    scroll_speed: f32,
    scroll_dir: i8,
    settle_task: Option<Task<()>>,
    /// The saved reading position (set with the Save progress button);
    /// `current_page` is just what's on screen.
    reading: ReadingPos,
    toast: Option<Toast>,
    /// Positions to return to after following internal links.
    link_back: Vec<ReadingPos>,
    stale_images: Vec<Arc<RenderImage>>,
    texts: HashMap<usize, Arc<PageText>>,
    text_pending: HashMap<usize, Task<()>>,
    state: BookState,
    current_page: usize,
    tool: Tool,
    color: HighlightColor,
    selection: Option<Selection>,
    gesture: Gesture,
    popover: Option<Popover>,
    note_editor: Option<NoteEditor>,
    sidebar: Option<SidebarTab>,
    page_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    progress_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    page_input: Entity<InputState>,
    find_input: Entity<InputState>,
    /// `None` while the find bar is closed.
    find: Option<Find>,
    save_pending: bool,
    sync_page_input: bool,
    _subs: Vec<Subscription>,
}

impl ReaderView {
    pub fn new(
        book_id: String,
        path: PathBuf,
        title: String,
        engine: Engine,
        library: Entity<Library>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = BookState::load(&book_id);
        let page_input = cx.new(|cx| InputState::new(window, cx).default_value((state.last_page + 1).to_string()));
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&page_input, window, |this, input, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let text = input.read(cx).value();
                if let Ok(n) = text.trim().parse::<usize>() {
                    this.go_to_page(n.saturating_sub(1), cx);
                }
                window.focus(&this.focus, cx);
            }
        }));

        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in book…"));
        subs.push(cx.subscribe_in(&find_input, window, |this, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { shift, .. } => {
                let Some(find) = &mut this.find else { return };
                let q = input.read(cx).value().trim().to_string();
                if q != find.query {
                    find.debounce = None;
                    this.start_search(q, window, cx);
                } else {
                    this.find_step(if *shift { -1 } else { 1 }, window, cx);
                }
            }
            InputEvent::Change => {
                let Some(find) = &mut this.find else { return };
                let q = input.read(cx).value().trim().to_string();
                find.debounce = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(220)).await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if this.find.as_ref().is_some_and(|f| f.query != q) {
                            this.start_search(q, window, cx);
                        }
                    });
                }));
            }
            _ => {}
        }));

        let list = ListState::new(0, ListAlignment::Top, px(900.));
        let weak = cx.entity().downgrade();
        // The list invokes this while its state is borrowed, so defer the work.
        list.set_scroll_handler(move |_, window, cx| {
            let weak = weak.clone();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |this, cx| this.on_scrolled(window, cx));
            });
        });

        let zoom = state.zoom.map(Zoom::Custom).unwrap_or(Zoom::Auto);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        window.set_window_title(&title);

        let rx = engine.open(path);
        let open_task = cx.spawn_in(window, async move |this, cx| {
            let result = rx.await.unwrap_or_else(|_| Err("engine stopped".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(info) => this.on_opened(info, window, cx),
                    Err(e) => this.load = Load::Failed(e),
                }
                cx.notify();
            });
        });

        Self {
            book_id,
            title: title.into(),
            engine,
            library,
            max_page_w: 612.,
            max_page_h: 792.,
            load: Load::Opening(open_task),
            list,
            focus,
            zoom,
            zoom_changed: Instant::now() - Duration::from_secs(10),
            zoom_refresh: None,
            pan_x: 0.,
            last_cw: 0.,
            rendered: HashMap::new(),
            pending: HashMap::new(),
            previews: HashMap::new(),
            preview_pending: HashMap::new(),
            scroll_y: 0.,
            scroll_at: Instant::now(),
            scroll_speed: 0.,
            scroll_dir: 1,
            settle_task: None,
            reading: ReadingPos { page: state.last_page, top_item: state.last_page, top_frac: state.page_offset },
            toast: None,
            link_back: Vec::new(),
            stale_images: Vec::new(),
            texts: HashMap::new(),
            text_pending: HashMap::new(),
            current_page: state.last_page,
            state,
            tool: Tool::Select,
            color: HighlightColor::Yellow,
            selection: None,
            gesture: Gesture::Idle,
            popover: None,
            note_editor: None,
            sidebar: None,
            page_bounds: Rc::new(RefCell::new(HashMap::new())),
            progress_bounds: Rc::new(Cell::new(None)),
            page_input,
            find_input,
            find: None,
            save_pending: false,
            sync_page_input: false,
            _subs: subs,
        }
    }

    fn on_opened(&mut self, info: DocInfo, window: &mut Window, cx: &mut Context<Self>) {
        let count = info.page_sizes.len();
        // Use a robust "typical" page size (ignore odd fold-outs) for fitting.
        let mut ws: Vec<f32> = info.page_sizes.iter().map(|s| s.0).collect();
        let mut hs: Vec<f32> = info.page_sizes.iter().map(|s| s.1).collect();
        ws.sort_by(f32::total_cmp);
        hs.sort_by(f32::total_cmp);
        self.max_page_w = ws.get(ws.len() * 9 / 10).copied().unwrap_or(612.);
        self.max_page_h = hs.get(hs.len() * 9 / 10).copied().unwrap_or(792.);
        self.load = Load::Ready(info);
        let scale = self.scale(window);
        let first_h = self.item_height(0, scale);
        self.list.reset_with_uniform_height(count, px(first_h));
        let page = self.state.last_page.min(count.saturating_sub(1));
        let offset = self.state.page_offset.clamp(0., 1.) * self.item_height(page, scale);
        self.list.scroll_to(ListOffset { item_ix: page, offset_in_item: px(offset) });
        // `state.last_page` is the top page of the saved view; the library
        // records the page that was actually saved (usually the same or next).
        let saved_page = self
            .library
            .read(cx)
            .book(&self.book_id)
            .filter(|b| b.last_opened.is_some())
            .map(|b| b.last_page)
            .filter(|&p| p >= page && p <= page + 2 && p < count)
            .unwrap_or(page);
        self.current_page = saved_page;
        self.reading = ReadingPos { page: saved_page, top_item: page, top_frac: self.state.page_offset.clamp(0., 1.) };
        self.set_page_input(window, cx);
        if self.state.last_page > 0 {
            self.show_toast(format!("Resumed on page {}", saved_page + 1), cx);
        }
    }

    fn doc(&self) -> Option<&DocInfo> {
        match &self.load {
            Load::Ready(doc) => Some(doc),
            _ => None,
        }
    }

    pub fn page_count(&self) -> usize {
        self.doc().map_or(0, |d| d.page_sizes.len())
    }

    // ------------------------------------------------------------ geometry

    fn content_width(&self, window: &Window) -> f32 {
        let w = window.viewport_size().width.as_f32();
        w - if self.sidebar.is_some() { SIDEBAR_W } else { 0. }
    }

    fn content_height(&self, window: &Window) -> f32 {
        let h = self.list.viewport_bounds().size.height.as_f32();
        if h > 10. { h } else { window.viewport_size().height.as_f32() - 46. - 36. }
    }

    /// Logical pixels per PDF point for the current zoom mode.
    fn scale(&self, window: &Window) -> f32 {
        let avail = (self.content_width(window) - 2. * H_MARGIN).max(120.);
        let fit_w = avail / self.max_page_w;
        let s = match self.zoom {
            Zoom::Auto => fit_w.min(AUTO_MAX_W / self.max_page_w),
            Zoom::FitWidth => fit_w,
            Zoom::FitPage => fit_w.min((self.content_height(window) - GAP * 2.).max(100.) / self.max_page_h),
            Zoom::Custom(s) => s,
        };
        s.clamp(0.15, 8.0)
    }

    fn page_size(&self, ix: usize, scale: f32) -> (f32, f32) {
        let (w, h) = self.doc().and_then(|d| d.page_sizes.get(ix).copied()).unwrap_or((612., 792.));
        ((w * scale).round(), (h * scale).round())
    }

    fn item_height(&self, ix: usize, scale: f32) -> f32 {
        self.page_size(ix, scale).1 + GAP
    }

    /// Page index and fraction within it at viewport y offset `y`.
    fn anchor_at(&self, y: f32, scale: f32) -> (usize, f32) {
        let top = self.list.logical_scroll_top();
        let mut ix = top.item_ix;
        let mut probe = top.offset_in_item.as_f32() + y;
        let count = self.page_count();
        while ix + 1 < count && probe > self.item_height(ix, scale) {
            probe -= self.item_height(ix, scale);
            ix += 1;
        }
        let h = self.item_height(ix, scale);
        (ix, (probe / h).clamp(0., 1.))
    }

    /// Scroll so that `frac` of page `ix` sits at viewport offset `y`.
    fn scroll_to_anchor(&self, ix: usize, frac: f32, y: f32, scale: f32) {
        let mut ix = ix;
        let mut offset = frac * self.item_height(ix, scale) - y;
        while offset < 0. && ix > 0 {
            ix -= 1;
            offset += self.item_height(ix, scale);
        }
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(offset.max(0.)) });
    }

    fn page_left(&self, page_w: f32, window: &Window) -> f32 {
        let cw = self.content_width(window);
        if page_w + 2. * H_MARGIN <= cw {
            ((cw - page_w) / 2.).floor()
        } else {
            H_MARGIN - self.pan_x
        }
    }

    fn max_pan(&self, window: &Window) -> f32 {
        let scale = self.scale(window);
        let widest = self.max_page_w * scale;
        (widest + 2. * H_MARGIN - self.content_width(window)).max(0.)
    }

    /// Keep the horizontally visible part of wide pages stable when the
    /// content width changes (window resize, sidebar toggle).
    fn sync_pan(&mut self, window: &Window) {
        let cw = self.content_width(window);
        let max = self.max_pan(window);
        if self.last_cw > 0. && (cw - self.last_cw).abs() > 0.5 {
            let old_max = max + cw - self.last_cw;
            self.pan_x = if old_max <= 0. { max / 2. } else { self.pan_x + (self.last_cw - cw) / 2. };
        }
        self.pan_x = self.pan_x.clamp(0., max);
        self.last_cw = cw;
    }

    fn start_pan(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.gesture = Gesture::Panning { last: at };
        self.selection = None;
        cx.notify();
    }

    fn on_gesture_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        match self.gesture {
            Gesture::Idle => {}
            // Button released somewhere we never heard about.
            _ if ev.pressed_button.is_none() => {
                self.gesture = Gesture::Idle;
                cx.notify();
            }
            Gesture::Selecting => self.extend_selection(ev, cx),
            Gesture::Panning { last } => self.pan_by(last, ev, window, cx),
        }
    }

    fn on_gesture_end(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        match gesture {
            Gesture::Idle => return,
            Gesture::Selecting => match self.selection {
                Some(sel) if sel.anchor != sel.head => self.finish_selection(ev.position, cx),
                _ => self.selection = None,
            },
            Gesture::Panning { .. } => {}
        }
        cx.notify();
    }

    fn pan_by(&mut self, last: Point<Pixels>, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let dx = (ev.position.x - last.x).as_f32();
        let dy = (ev.position.y - last.y).as_f32();
        self.gesture = Gesture::Panning { last: ev.position };
        let max = self.max_pan(window);
        self.pan_x = (self.pan_x - dx).clamp(0., max);
        if dy.abs() > 0. {
            self.list.scroll_by(px(-dy));
        }
        cx.notify();
    }

    // --------------------------------------------------------- navigation

    fn on_scrolled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            return;
        }
        let scale = self.scale(window);
        let (page, _) = self.anchor_at(self.content_height(window) * PROBE, scale);
        if self.popover.is_some() && self.gesture != Gesture::Selecting {
            self.popover = None;
        }
        self.track_scroll_speed(scale, cx);
        if page != self.current_page {
            self.current_page = page;
            self.set_page_input(window, cx);
        }
        cx.notify();
    }

    /// Absolute scroll offset in px (approximate for unvisited pages).
    fn scroll_px(&self, scale: f32) -> f32 {
        let top = self.list.logical_scroll_top();
        top.item_ix as f32 * self.item_height(0, scale) + top.offset_in_item.as_f32()
    }

    fn track_scroll_speed(&mut self, scale: f32, cx: &mut Context<Self>) {
        let y = self.scroll_px(scale);
        let dt = self.scroll_at.elapsed().as_secs_f32().max(0.001);
        let dy = y - self.scroll_y;
        if dy != 0. {
            self.scroll_dir = if dy > 0. { 1 } else { -1 };
        }
        let speed = dy.abs() / dt;
        // Light smoothing; reset after pauses.
        self.scroll_speed = if dt > 0.25 { speed } else { self.scroll_speed * 0.5 + speed * 0.5 };
        self.scroll_y = y;
        self.scroll_at = Instant::now();
        // Once scrolling stops, render sharp pages for whatever is on screen.
        self.settle_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(140)).await;
            let _ = this.update(cx, |this, cx| {
                this.scroll_speed = 0.;
                cx.notify();
            });
        }));
    }

    fn fast_scrolling(&self) -> bool {
        self.scroll_speed > FAST_SCROLL && self.scroll_at.elapsed() < Duration::from_millis(140)
    }

    /// Save the page on screen as the reading progress / resume point.
    fn save_progress(&mut self, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            return;
        }
        let top = self.list.logical_scroll_top();
        let ix = top.item_ix.min(self.page_count().saturating_sub(1));
        let h = self.last_item_h(ix).unwrap_or(1.);
        let frac = if h > 1. { (top.offset_in_item.as_f32() / h).clamp(0., 1.) } else { 0. };
        self.reading = ReadingPos { page: self.current_page, top_item: ix, top_frac: frac };
        let (page, count) = (self.reading.page, self.page_count());
        let book_id = self.book_id.clone();
        self.library.update(cx, |lib, cx| lib.record_progress(&book_id, page, count, cx));
        self.flush(cx);
        self.show_toast(format!("Progress saved · page {} of {}", page + 1, count), cx);
    }

    fn show_toast(&mut self, msg: String, cx: &mut Context<Self>) {
        let hide = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(2200)).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        });
        self.toast = Some(Toast { msg: msg.into(), _hide: hide });
        cx.notify();
    }

    fn set_page_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = (self.current_page + 1).to_string();
        self.page_input.update(cx, |s, cx| {
            if !s.focus_handle(cx).is_focused(window) {
                s.set_value(text, window, cx)
            }
        });
    }

    fn go_to_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let count = self.page_count();
        if count == 0 {
            return;
        }
        let page = page.min(count - 1);
        self.list.scroll_to(ListOffset { item_ix: page, offset_in_item: px(0.) });
        self.current_page = page;
        self.sync_page_input = true;
        self.popover = None;
        cx.notify();
    }

    fn scroll_by(&mut self, dy: f32, cx: &mut Context<Self>) {
        self.list.scroll_by(px(dy));
        self.popover = None;
        cx.notify();
    }

    // --------------------------------------------------------------- zoom

    fn set_zoom(&mut self, zoom: Zoom, anchor_y: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            self.zoom = zoom;
            return;
        }
        let old_scale = self.scale(window);
        let cw = self.content_width(window);
        let old_w = self.max_page_w * old_scale;
        let centre = (cw / 2. - self.page_left(old_w, window)) / old_w.max(1.);
        let y = anchor_y.unwrap_or(self.content_height(window) * PROBE);
        let (ix, frac) = self.anchor_at(y, old_scale);
        self.zoom = zoom;
        let new_scale = self.scale(window);
        if (new_scale - old_scale).abs() < 1e-4 {
            cx.notify();
            return;
        }
        self.list.reset_with_uniform_height(self.page_count(), px(self.item_height(0, new_scale)));
        self.scroll_to_anchor(ix, frac, y, new_scale);
        let new_w = self.max_page_w * new_scale;
        self.pan_x = (H_MARGIN + centre * new_w - cw / 2.).clamp(0., self.max_pan(window));
        self.last_cw = cw;
        self.zoom_changed = Instant::now();
        self.state.zoom = match zoom {
            Zoom::Custom(s) => Some(s),
            _ => None,
        };
        self.popover = None;
        // Re-render at the final resolution once zooming settles.
        self.zoom_refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(160)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        self.schedule_save(cx);
        cx.notify();
    }

    fn zoom_step(&mut self, factor: f32, anchor_y: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let s = (self.scale(window) * factor).clamp(0.25 * PX_PER_PT_100, 5.0 * PX_PER_PT_100);
        self.set_zoom(Zoom::Custom(s), anchor_y, window, cx);
    }

    fn zoom_percent(&self, window: &Window) -> u32 {
        (self.scale(window) / PX_PER_PT_100 * 100.).round() as u32
    }

    // ---------------------------------------------------------- rendering

    fn hires_width(&self, page_w: f32, window: &Window) -> u32 {
        ((page_w * window.scale_factor()).round() as u32).clamp(16, 6000)
    }

    fn preview_width(&self, window: &Window) -> u32 {
        (PREVIEW_W * window.scale_factor()).round() as u32
    }

    /// Request a sharp bitmap for a page (skipped while flinging).
    fn ensure_render(&mut self, ix: usize, page_w: f32, priority: engine::Priority, window: &Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc() else { return };
        let want = self.hires_width(page_w, window);
        let tone = self.state.tone;
        if let Some(r) = self.rendered.get(&ix)
            && r.tone == tone
            && (r.width_px as f32 - want as f32).abs() / want as f32 <= 0.02
        {
            return;
        }
        if let Some(p) = self.pending.get(&ix)
            && p.tone == tone
            && p.width_px == want
        {
            return;
        }
        // While zooming or flinging, show what we have (or a preview) and
        // render sharp pages once things settle.
        let has_something = self.rendered.contains_key(&ix) || self.previews.contains_key(&ix);
        if has_something && self.zoom_changed.elapsed() < Duration::from_millis(150) {
            return;
        }
        if self.fast_scrolling() {
            return;
        }
        // A sharp bitmap no bigger than the preview is pointless.
        let doc_id = doc.doc_id;
        let rx = self.engine.render(doc_id, ix, want, tone, priority);
        let task = cx.spawn(async move |this, cx| {
            let Ok(Ok(image)) = rx.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.pending.remove(&ix);
                if let Some(old) = this.rendered.insert(ix, Rendered { image, width_px: want, tone }) {
                    this.stale_images.push(old.image);
                }
                cx.notify();
            });
        });
        self.pending.insert(ix, Pending { width_px: want, tone, _task: task });
    }

    /// Request a cheap low-resolution bitmap, shown until the sharp one arrives.
    fn ensure_preview(&mut self, ix: usize, priority: engine::Priority, window: &Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc() else { return };
        let want = self.preview_width(window);
        let tone = self.state.tone;
        if self.previews.get(&ix).is_some_and(|r| r.tone == tone && r.width_px == want)
            || self.preview_pending.get(&ix).is_some_and(|p| p.tone == tone && p.width_px == want)
        {
            return;
        }
        let rx = self.engine.render(doc.doc_id, ix, want, tone, priority);
        let task = cx.spawn(async move |this, cx| {
            let Ok(Ok(image)) = rx.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.preview_pending.remove(&ix);
                if let Some(old) = this.previews.insert(ix, Rendered { image, width_px: want, tone }) {
                    this.stale_images.push(old.image);
                }
                cx.notify();
            });
        });
        self.preview_pending.insert(ix, Pending { width_px: want, tone, _task: task });
    }

    fn ensure_text(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.doc() else { return };
        if self.texts.contains_key(&ix) || self.text_pending.contains_key(&ix) {
            return;
        }
        let rx = self.engine.text(doc.doc_id, ix);
        let task = cx.spawn(async move |this, cx| {
            let Ok(Ok(text)) = rx.await else { return };
            let _ = this.update(cx, |this, _| {
                this.text_pending.remove(&ix);
                this.texts.insert(ix, text);
            });
        });
        self.text_pending.insert(ix, task);
    }

    /// Pages currently intersecting the viewport.
    fn visible_range(&self, window: &Window) -> (usize, usize) {
        let scale = self.scale(window);
        let (first, _) = self.anchor_at(0., scale);
        let (last, _) = self.anchor_at(self.content_height(window), scale);
        (first, last.max(first))
    }

    /// Drop bitmaps far from the viewport and free their GPU memory.
    fn evict(&mut self, window: &mut Window) {
        let (first, last) = self.visible_range(window);
        let lo = first.saturating_sub(KEEP_BEHIND + 1);
        let hi = last + KEEP_AHEAD + 1;
        let plo = first.saturating_sub(PREVIEW_BEHIND + 2);
        let phi = last + PREVIEW_AHEAD + 2;
        let far: Vec<usize> = self.rendered.keys().copied().filter(|&p| p < lo || p > hi).collect();
        for p in far {
            if let Some(r) = self.rendered.remove(&p) {
                self.stale_images.push(r.image);
            }
        }
        let far: Vec<usize> = self.previews.keys().copied().filter(|&p| p < plo || p > phi).collect();
        for p in far {
            if let Some(r) = self.previews.remove(&p) {
                self.stale_images.push(r.image);
            }
        }
        self.pending.retain(|&p, _| p >= lo && p <= hi);
        self.preview_pending.retain(|&p, _| p >= plo && p <= phi);
        self.text_pending.retain(|&p, _| p >= lo && p <= hi);
        if self.texts.len() > 40 {
            self.texts.retain(|&p, _| p >= lo && p <= hi);
        }
        for img in self.stale_images.drain(..) {
            let _ = window.drop_image(img);
        }
    }

    /// Queue work around the viewport, nearest first and biased towards the
    /// scroll direction: previews close by, then sharp pages, then far previews.
    fn prefetch(&mut self, window: &Window, cx: &mut Context<Self>) {
        let count = self.page_count();
        if count == 0 {
            return;
        }
        let scale = self.scale(window);
        let (first, last) = self.visible_range(window);
        let forward = self.scroll_dir >= 0;
        let (h_behind, h_ahead) = if forward { (1, KEEP_AHEAD) } else { (KEEP_AHEAD, 1) };
        let (p_behind, p_ahead) = if forward { (PREVIEW_BEHIND, PREVIEW_AHEAD) } else { (PREVIEW_AHEAD, PREVIEW_BEHIND) };
        let order = |behind: usize, ahead: usize| -> Vec<usize> {
            let lo = first.saturating_sub(behind);
            let hi = (last + ahead).min(count - 1);
            let mut v: Vec<usize> = (lo..=hi).collect();
            v.sort_by_key(|&p| if p < first { (first - p) * 2 + 1 } else { p.saturating_sub(last) * 2 });
            v
        };
        let near = order(h_behind, h_ahead);
        for &p in &near {
            self.ensure_preview(p, engine::Priority::Prefetch, window, cx);
        }
        for &p in &near {
            let (w, _) = self.page_size(p, scale);
            if self.hires_width(w, window) > self.preview_width(window) {
                self.ensure_render(p, w, engine::Priority::Prefetch, window, cx);
            }
        }
        for p in order(p_behind, p_ahead) {
            self.ensure_preview(p, engine::Priority::Prefetch, window, cx);
        }
    }

    /// GPUI's list forgets item heights when its width changes (including the
    /// first layout). Page heights are known up front, so re-seed them as hints
    /// to keep the scrollbar accurate across a whole book.
    fn ensure_height_hints(&mut self, window: &Window, cx: &mut Context<Self>) {
        let scale = self.scale(window);
        let count = self.page_count();
        let expected: f32 = (0..count).map(|i| self.item_height(i, scale)).sum::<f32>()
            - self.list.viewport_bounds().size.height.as_f32();
        let known = self.list.max_offset_for_scrollbar().y.as_f32();
        if expected > 0. && known < expected * 0.9 {
            let _ = self.list.clone().with_uniform_item_height(px(self.item_height(0, scale)));
            cx.notify();
        }
    }

    // -------------------------------------------------------- persistence

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.save_pending {
            return;
        }
        self.save_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(700)).await;
            let _ = this.update(cx, |this, cx| {
                if this.save_pending {
                    this.save_pending = false;
                    this.flush(cx);
                }
            });
        })
        .detach();
    }

    /// Persist the reading position (not merely what is on screen).
    fn capture_position(&mut self) {
        if self.doc().is_none() {
            return;
        }
        self.state.last_page = self.reading.top_item;
        self.state.page_offset = self.reading.top_frac;
    }

    fn last_item_h(&self, ix: usize) -> Option<f32> {
        self.list.bounds_for_item(ix).map(|b| b.size.height.as_f32()).filter(|h| *h > 1.)
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        self.capture_position();
        let bytes = serde_json::to_vec(&self.state).unwrap_or_default();
        let id = self.book_id.clone();
        cx.background_spawn(async move { BookState::save_bytes(&id, &bytes) }).detach();
    }

    /// Synchronous save + engine cleanup; call before discarding the view.
    pub fn shutdown(&mut self, _cx: &mut Context<Self>) {
        self.save_pending = false;
        self.capture_position();
        let bytes = serde_json::to_vec(&self.state).unwrap_or_default();
        BookState::save_bytes(&self.book_id, &bytes);
        if let Some(doc) = self.doc() {
            self.engine.close(doc.doc_id);
        }
        self.pending.clear();
        self.text_pending.clear();
    }

    pub fn release_images(&mut self, window: &mut Window) {
        for (_, r) in self.previews.drain() {
            let _ = window.drop_image(r.image);
        }
        for (_, r) in self.rendered.drain() {
            let _ = window.drop_image(r.image);
        }
        for img in self.stale_images.drain(..) {
            let _ = window.drop_image(img);
        }
    }

    // ------------------------------------------------------ annotations

    fn page_point(&self, page: usize, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let b = *self.page_bounds.borrow().get(&page)?;
        let x = (pos.x - b.origin.x).as_f32() / b.size.width.as_f32();
        let y = (pos.y - b.origin.y).as_f32() / b.size.height.as_f32();
        Some((x, y))
    }

    fn page_aspect(&self, page: usize) -> f32 {
        self.doc().and_then(|d| d.page_sizes.get(page)).map_or(1.3, |(w, h)| h / w)
    }

    fn annotation_at(&self, page: usize, x: f32, y: f32) -> Option<u64> {
        self.state
            .annotations
            .iter()
            .rev()
            .find(|a| {
                a.page == page
                    && match &a.kind {
                        AnnotationKind::Highlight { rects, .. } => textsel::point_in_rects(rects, x, y),
                        AnnotationKind::Note { .. } => false,
                    }
            })
            .map(|a| a.id)
    }

    fn link_at(&self, page: usize, x: f32, y: f32) -> Option<PageLink> {
        let text = self.texts.get(&page)?;
        text.links.iter().find(|l| textsel::point_in_rects(&l.rects, x, y)).cloned()
    }

    fn current_position(&self) -> ReadingPos {
        let top = self.list.logical_scroll_top();
        let ix = top.item_ix.min(self.page_count().saturating_sub(1));
        let h = self.last_item_h(ix).unwrap_or(1.);
        let frac = if h > 1. { (top.offset_in_item.as_f32() / h).clamp(0., 1.) } else { 0. };
        ReadingPos { page: self.current_page, top_item: ix, top_frac: frac }
    }

    fn follow_link(&mut self, link: PageLink, window: &mut Window, cx: &mut Context<Self>) {
        match link.target {
            LinkTarget::Uri(uri) => {
                let lower = uri.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
                    cx.open_url(&uri);
                    self.show_toast(format!("Opening {}", shorten(&uri, 60)), cx);
                } else {
                    self.show_toast(format!("Blocked link: {}", shorten(&uri, 60)), cx);
                }
            }
            LinkTarget::Page { page, y } => {
                let count = self.page_count();
                if page >= count {
                    return;
                }
                self.link_back.push(self.current_position());
                if self.link_back.len() > 50 {
                    self.link_back.remove(0);
                }
                let scale = self.scale(window);
                let page_h_pt = self.doc().map_or(792., |d| d.page_sizes[page].1);
                // Destination y is in points from the bottom; put it a little below the top edge.
                let frac = y.map_or(0., |y| (1. - y / page_h_pt).clamp(0., 1.));
                let (_, h) = self.page_size(page, scale);
                let offset = (frac * h - 24.).max(0.);
                self.list.scroll_to(ListOffset { item_ix: page, offset_in_item: px(offset) });
                self.current_page = page;
                self.sync_page_input = true;
                self.popover = None;
                cx.notify();
            }
        }
    }

    fn nav_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pos) = self.link_back.pop() else {
            cx.emit(ReaderEvent::Close);
            return;
        };
        let scale = self.scale(window);
        let offset = pos.top_frac * self.item_height(pos.top_item, scale);
        self.list.scroll_to(ListOffset { item_ix: pos.top_item, offset_in_item: px(offset) });
        self.current_page = pos.page;
        self.sync_page_input = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn on_page_mouse_down(&mut self, page: usize, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.note_editor = None;
        let had_popover = self.popover.take().is_some();
        let Some((x, y)) = self.page_point(page, ev.position) else { return };

        if self.tool == Tool::Note {
            let id = self.state.add_annotation(page, AnnotationKind::Note { x, y }, String::new());
            self.schedule_save(cx);
            self.open_note_editor(id, ev.position, window, cx);
            self.tool = Tool::Select;
            cx.notify();
            return;
        }

        if ev.click_count == 1
            && let Some(link) = self.link_at(page, x, y)
        {
            self.selection = None;
            self.follow_link(link, window, cx);
            return;
        }

        if ev.click_count == 1
            && let Some(id) = self.annotation_at(page, x, y)
        {
            self.selection = None;
            self.popover = Some(Popover::Annotation { id, at: ev.position });
            cx.notify();
            return;
        }

        self.ensure_text(page, cx);
        let aspect = self.page_aspect(page);
        let hit = self.texts.get(&page).and_then(|t| textsel::hit_char(t, x, y, aspect, Some(0.03)));
        match hit {
            Some(i) => {
                let (anchor, head) = match ev.click_count {
                    2 => textsel::word_at(&self.texts[&page], i),
                    _ => (i, i),
                };
                self.selection = Some(Selection { page, anchor, head });
                if ev.click_count == 1 {
                    self.gesture = Gesture::Selecting;
                }
                if ev.click_count >= 2 {
                    self.finish_selection(ev.position, cx);
                }
            }
            None => {
                self.selection = None;
                let _ = had_popover;
                if ev.click_count == 1 && self.tool == Tool::Select {
                    self.start_pan(ev.position, cx);
                }
            }
        }
        cx.notify();
    }

    fn extend_selection(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(sel) = self.selection else { return };
        let Some((x, y)) = self.page_point(sel.page, ev.position) else { return };
        let aspect = self.page_aspect(sel.page);
        if let Some(t) = self.texts.get(&sel.page)
            && let Some(i) = textsel::hit_char(t, x.clamp(0., 1.), y.clamp(0., 1.), aspect, None)
            && i != sel.head
        {
            self.selection = Some(Selection { head: i, ..sel });
            cx.notify();
        }
    }

    fn finish_selection(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.tool == Tool::Highlight {
            self.highlight_selection(self.color, cx);
        } else {
            self.popover = Some(Popover::Selection { at });
        }
    }

    fn selection_rects_and_text(&self) -> Option<(usize, Vec<[f32; 4]>, String)> {
        let sel = self.selection?;
        let text = self.texts.get(&sel.page)?;
        let (lo, hi) = sel.range();
        // Snap to whole words, like most e-readers do.
        let lo = textsel::word_at(text, lo).0;
        let hi = textsel::word_at(text, hi).1;
        let rects = textsel::selection_rects(text, lo, hi);
        if rects.is_empty() {
            return None;
        }
        Some((sel.page, rects, textsel::selection_text(text, lo, hi)))
    }

    fn highlight_selection(&mut self, color: HighlightColor, cx: &mut Context<Self>) -> Option<u64> {
        let (page, rects, text) = self.selection_rects_and_text()?;
        let excerpt = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let id = self.state.add_annotation(page, AnnotationKind::Highlight { rects, color }, excerpt);
        self.selection = None;
        self.popover = None;
        self.schedule_save(cx);
        cx.notify();
        Some(id)
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some((_, _, text)) = self.selection_rects_and_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.popover = None;
        cx.notify();
    }

    fn open_note_editor(&mut self, id: u64, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.state.annotations.iter().find(|a| a.id == id).map(|a| a.note.clone()).unwrap_or_default();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder("Write a note…")
                .default_value(existing)
        });
        // Focus after the current mouse event finishes, otherwise the reader
        // content (which tracks focus on mouse-down) takes focus back.
        let to_focus = input.clone();
        window.defer(cx, move |window, cx| to_focus.update(cx, |s, cx| s.focus(window, cx)));
        let sub = cx.subscribe(&input, move |this, input, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                let text = input.read(cx).value().to_string();
                if let Some(a) = this.state.annotation_mut(id) {
                    a.note = text;
                }
                this.schedule_save(cx);
                cx.notify();
            }
        });
        self.popover = None;
        self.note_editor = Some(NoteEditor { id, input, at, _sub: sub });
        cx.notify();
    }

    fn close_note_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ed) = self.note_editor.take() {
            // Drop empty sticky notes.
            if let Some(a) = self.state.annotations.iter().find(|a| a.id == ed.id)
                && matches!(a.kind, AnnotationKind::Note { .. })
                && a.note.trim().is_empty()
            {
                self.state.remove_annotation(ed.id);
            }
            self.schedule_save(cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // ------------------------------------------------------------- find

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            return;
        }
        // Seed the query from a one-line text selection, like most viewers.
        let seed = self
            .selection_rects_and_text()
            .map(|(_, _, t)| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty() && t.chars().count() <= 120);
        let find = self.find.get_or_insert_default();
        let query_changed = seed.as_ref().is_some_and(|seed| *seed != find.query);
        self.selection = None;
        self.popover = None;
        self.find_input.update(cx, |s, cx| {
            if let Some(seed) = &seed {
                s.set_value(seed.clone(), window, cx);
            }
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        if let Some(seed) = seed
            && query_changed
        {
            self.start_search(seed, window, cx);
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dropping the task cancels any page searches still queued.
        self.find = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Search the whole book, starting at the page on screen and wrapping, so
    /// the first match found is the next one from where you are.
    fn start_search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.page_count();
        let doc_id = self.doc().map(|d| d.doc_id);
        let Some(find) = &mut self.find else { return };
        // Replacing the progress drops (cancels) any search still running.
        *find = Find { query: query.clone(), debounce: find.debounce.take(), ..Find::default() };
        let Some(doc_id) = doc_id.filter(|_| !query.is_empty() && count > 0) else {
            cx.notify();
            return;
        };
        let q: Arc<str> = query.as_str().into();
        let start = self.current_page.min(count - 1);
        let jobs: Vec<_> = (0..count)
            .map(|k| (start + k) % count)
            .map(|pg| self.engine.search(doc_id, pg, q.clone()))
            .collect();
        let task = cx.spawn_in(window, async move |this, cx| {
            let mut batch: Vec<SearchHit> = Vec::new();
            let mut done = 0;
            let mut flushed = Instant::now();
            let total = jobs.len();
            let mut first = true;
            for rx in jobs {
                if let Ok(Ok(hits)) = rx.await {
                    batch.extend(hits);
                }
                done += 1;
                // Report the first hit immediately, then in ~10 Hz batches.
                if (first && !batch.is_empty()) || flushed.elapsed() > Duration::from_millis(100) || done == total {
                    first &= batch.is_empty();
                    flushed = Instant::now();
                    let hits = std::mem::take(&mut batch);
                    let ok = this.update_in(cx, |this, window, cx| this.add_hits(hits, done, window, cx));
                    if ok.is_err() {
                        return;
                    }
                }
            }
        });
        if let Some(find) = &mut self.find {
            find.progress = SearchProgress::Running { done: 0, total: count, _task: task };
        }
        cx.notify();
    }

    fn add_hits(&mut self, hits: Vec<SearchHit>, done: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let had_current = find.current.is_some();
        for hit in hits {
            let at = find.hits.partition_point(|h| h.page <= hit.page);
            match find.current {
                Some(c) if at <= c => find.current = Some(c + 1),
                None => find.current = Some(at),
                _ => {}
            }
            find.hits.insert(at, hit);
        }
        // The first match found is the next one from where you are: show it.
        let jump = if had_current { None } else { find.current };
        if let SearchProgress::Running { done: d, total, .. } = &mut find.progress {
            *d = done;
            if done >= *total {
                // The task is finishing on its own; dropping it here is fine.
                find.progress = SearchProgress::Done;
            }
        }
        if let Some(j) = jump {
            self.scroll_to_hit(j, window, cx);
        }
        cx.notify();
    }

    fn find_step(&mut self, dir: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            self.open_find(window, cx);
            return;
        };
        let n = find.hits.len();
        if n == 0 {
            return;
        }
        let next = match find.current {
            Some(c) => (c as i64 + dir as i64).rem_euclid(n as i64) as usize,
            None => 0,
        };
        find.current = Some(next);
        self.scroll_to_hit(next, window, cx);
    }

    /// Bring a match into view about a third of the way down the viewport.
    fn scroll_to_hit(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.find.as_ref().and_then(|f| f.hits.get(i)) else { return };
        let Some(r) = hit.rects.first().copied() else { return };
        let page = hit.page;
        let scale = self.scale(window);
        let (_, page_h) = self.page_size(page, scale);
        let frac = (GAP / 2. + r[1] * page_h) / self.item_height(page, scale);
        self.scroll_to_anchor(page, frac, self.content_height(window) * 0.3, scale);
        // Pan wide (zoomed-in) pages so the match is horizontally visible.
        let max = self.max_pan(window);
        if max > 0. {
            let (page_w, _) = self.page_size(page, scale);
            let cw = self.content_width(window);
            let x = H_MARGIN + r[0] * page_w;
            if x - self.pan_x < 0. || x + (r[2] - r[0]) * page_w - self.pan_x > cw {
                self.pan_x = (x - cw * 0.3).clamp(0., max);
            }
        }
        self.current_page = page;
        self.sync_page_input = true;
        self.popover = None;
        cx.notify();
    }

    fn render_find_bar(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.find.as_ref()?;
        let n = f.hits.len();
        let status: SharedString = if f.query.is_empty() {
            "".into()
        } else if let (0, SearchProgress::Running { done, total, .. }) = (n, &f.progress) {
            format!("Searching… {}%", done * 100 / (*total).max(1)).into()
        } else if n == 0 {
            "No results".into()
        } else {
            let cur = f.current.map_or(0, |c| c + 1);
            let more = if f.searching() { "+" } else { "" };
            format!("{cur} of {n}{more}").into()
        };
        let status_color = if !f.query.is_empty() && n == 0 && !f.searching() { rgb(0xdc2626).into() } else { p.muted };
        let page_label = f.current.and_then(|c| f.hits.get(c)).map(|h| format!("p. {}", h.page + 1));
        Some(
            div()
                .absolute()
                .top_3()
                .right_6()
                .key_context("FindBar")
                .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
                .child(
                    div()
                        .occlude()
                        .flex()
                        .items_center()
                        .gap_1()
                        .pl_2p5()
                        .pr_1()
                        .py_1()
                        .rounded_lg()
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border)
                        .shadow_lg()
                        .text_xs()
                        .text_color(p.muted)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().text_color(p.faint).child(IconName::Search))
                        .child(div().w(px(220.)).child(Input::new(&self.find_input).small().appearance(false)))
                        .child(div().min_w(px(78.)).text_right().text_color(status_color).child(status))
                        .when_some(page_label, |d, l| d.child(div().text_color(p.faint).child(l)))
                        .child(div().w(px(1.)).h(px(18.)).mx_0p5().bg(p.border))
                        .child(
                            Button::new("find-prev")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronUp)
                                .tooltip("Previous match (Shift+Enter / Shift+F3)")
                                .disabled(n == 0)
                                .on_click(cx.listener(|this, _, window, cx| this.find_step(-1, window, cx))),
                        )
                        .child(
                            Button::new("find-next")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronDown)
                                .tooltip("Next match (Enter / F3)")
                                .disabled(n == 0)
                                .on_click(cx.listener(|this, _, window, cx| this.find_step(1, window, cx))),
                        )
                        .child(
                            Button::new("find-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .tooltip("Close (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                        ),
                )
                .into_any_element(),
        )
    }

    fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            return;
        }
        self.state.toggle_bookmark(self.current_page);
        self.schedule_save(cx);
        cx.notify();
    }

    fn set_tone(&mut self, tone: PageTone, cx: &mut Context<Self>) {
        self.state.tone = tone;
        self.schedule_save(cx);
        cx.notify();
    }

    // -------------------------------------------------------------- views

    fn render_page(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let scale = self.scale(window);
        let (w, h) = self.page_size(ix, scale);
        // Sharp render first, then the preview: the engine serves visible jobs
        // newest-first, so the cheap preview lands almost immediately.
        self.ensure_render(ix, w, engine::Priority::Visible, window, cx);
        if !self.rendered.contains_key(&ix) && self.hires_width(w, window) > self.preview_width(window) {
            self.ensure_preview(ix, engine::Priority::Visible, window, cx);
        }
        self.ensure_text(ix, cx);
        let left = self.page_left(w, window);
        let paper = match self.state.tone {
            PageTone::Paper => rgb(0xffffff),
            PageTone::Sepia => rgb(0xf8eed8),
            PageTone::Night => rgb(0x1c1c20),
        };

        let image = self
            .rendered
            .get(&ix)
            .or_else(|| self.previews.get(&ix))
            .map(|r| r.image.clone());
        let bookmarked = self.state.is_bookmarked(ix);
        let bounds_map = self.page_bounds.clone();

        // Highlights & notes.
        let mut overlays: Vec<AnyElement> = Vec::new();
        if self.tool != Tool::Note
            && let Some(text) = self.texts.get(&ix)
        {
            for (li, link) in text.links.iter().enumerate() {
                let tip: SharedString = match &link.target {
                    LinkTarget::Uri(u) => shorten(u, 80).into(),
                    LinkTarget::Page { page, .. } => format!("Go to page {}", page + 1).into(),
                };
                for (ri, r) in link.rects.iter().enumerate() {
                    let tip = tip.clone();
                    overlays.push(
                        div()
                            .id(SharedString::from(format!("link-{ix}-{li}-{ri}")))
                            .absolute()
                            .left(px(r[0] * w - 1.))
                            .top(px(r[1] * h - 1.))
                            .w(px((r[2] - r[0]) * w + 2.))
                            .h(px((r[3] - r[1]) * h + 2.))
                            .rounded(px(2.))
                            .cursor_pointer()
                            .hover(|s| s.bg(with_alpha(p.accent, 0.16)))
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                            })
                            .into_any_element(),
                    );
                }
            }
        }
        for a in self.state.annotations.iter().filter(|a| a.page == ix) {
            match &a.kind {
                AnnotationKind::Highlight { rects, color } => {
                    let alpha = if p.dark || self.state.tone == PageTone::Night { 0.45 } else { 0.38 };
                    let c = with_alpha(rgb(color.hex()).into(), alpha);
                    for r in rects {
                        overlays.push(
                            div()
                                .absolute()
                                .left(px(r[0] * w - 1.))
                                .top(px(r[1] * h))
                                .w(px((r[2] - r[0]) * w + 2.))
                                .h(px((r[3] - r[1]) * h))
                                .rounded(px(2.))
                                .bg(c)
                                .into_any_element(),
                        );
                    }
                    if !a.note.is_empty()
                        && let Some(last) = rects.last()
                    {
                        let id = a.id;
                        overlays.push(
                            div()
                                .id(("note-badge", id as usize))
                                .absolute()
                                .left(px(last[2] * w + 2.))
                                .top(px(last[1] * h - 8.))
                                .size(px(16.))
                                .rounded_full()
                                .bg(rgb(color.hex()))
                                .text_color(rgb(0x1f1a14))
                                .text_size(px(10.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .shadow_sm()
                                .child(IconName::MessageSquare)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.open_note_editor(id, ev.position, window, cx);
                                    }),
                                )
                                .into_any_element(),
                        );
                    }
                }
                AnnotationKind::Note { x, y } => {
                    let id = a.id;
                    overlays.push(
                        div()
                            .id(("sticky", id as usize))
                            .absolute()
                            .left(px(x * w - 11.))
                            .top(px(y * h - 11.))
                            .size(px(22.))
                            .rounded(px(5.))
                            .bg(rgb(0xfcd34d))
                            .border_1()
                            .border_color(rgb(0xd4a514))
                            .text_color(rgb(0x5a4200))
                            .text_size(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .shadow_md()
                            .child(IconName::StickyNote)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_note_editor(id, ev.position, window, cx);
                                }),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        // Find-in-book matches.
        if let Some(find) = &self.find {
            let lo = find.hits.partition_point(|h| h.page < ix);
            let hi = find.hits.partition_point(|h| h.page <= ix);
            for i in lo..hi {
                let current = find.current == Some(i);
                for r in &find.hits[i].rects {
                    overlays.push(
                        div()
                            .absolute()
                            .left(px(r[0] * w - 1.))
                            .top(px(r[1] * h - 1.))
                            .w(px((r[2] - r[0]) * w + 2.))
                            .h(px((r[3] - r[1]) * h + 2.))
                            .rounded(px(2.))
                            .bg(with_alpha(rgb(if current { 0xf97316 } else { 0xfacc15 }).into(), if current { 0.5 } else { 0.4 }))
                            .when(current, |d| d.border_1().border_color(rgb(0xea580c)))
                            .into_any_element(),
                    );
                }
            }
        }

        // Live selection.
        if let Some(sel) = self.selection
            && sel.page == ix
            && let Some(text) = self.texts.get(&ix)
        {
            let (lo, hi) = sel.range();
            let (lo, hi) = (textsel::word_at(text, lo).0, textsel::word_at(text, hi).1);
            for r in textsel::selection_rects(text, lo, hi) {
                overlays.push(
                    div()
                        .absolute()
                        .left(px(r[0] * w - 1.))
                        .top(px(r[1] * h))
                        .w(px((r[2] - r[0]) * w + 2.))
                        .h(px((r[3] - r[1]) * h))
                        .bg(p.selection)
                        .into_any_element(),
                );
            }
        }

        let panning = matches!(self.gesture, Gesture::Panning { .. });
        let cursor = match self.tool {
            _ if panning => CursorStyle::ClosedHand,
            Tool::Select | Tool::Highlight => CursorStyle::IBeam,
            Tool::Note => CursorStyle::Crosshair,
        };

        div()
            .id(("page-row", ix))
            .w_full()
            .h(px(h + GAP))
            .relative()
            .when(panning, |d| d.cursor(CursorStyle::ClosedHand))
            // Grab the margins around a page to drag the view around.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.popover = None;
                    this.start_pan(ev.position, cx);
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                // Ctrl+wheel zooms; horizontal wheel / shift+wheel pans wide pages.
                let d = ev.delta.pixel_delta(px(20.));
                if ev.modifiers.control {
                    cx.stop_propagation();
                    let dy = d.y.as_f32();
                    if dy.abs() > 0.1 {
                        let anchor = this.list.viewport_bounds();
                        let y = (ev.position.y - anchor.origin.y).as_f32();
                        let f = (1.0 + dy.signum() * (dy.abs() / 400.).clamp(0.02, 0.25)).max(0.5);
                        this.zoom_step(f, Some(y), window, cx);
                    }
                    return;
                }
                let dx = if ev.modifiers.shift { d.y.as_f32() } else { d.x.as_f32() };
                if dx.abs() > 0.0 {
                    let max = this.max_pan(window);
                    if max > 0. {
                        this.pan_x = (this.pan_x - dx).clamp(0., max);
                        cx.notify();
                    }
                    if ev.modifiers.shift {
                        cx.stop_propagation();
                    }
                }
            }))
            .child(
                div()
                    .absolute()
                    .top(px(GAP / 2.))
                    .left(px(left))
                    .w(px(w))
                    .h(px(h))
                    .bg(paper)
                    .cursor(cursor)
                    .shadow(vec![
                        BoxShadow {
                            color: hsla(0., 0., 0., if p.dark { 0.55 } else { 0.14 }),
                            offset: point(px(0.), px(3.)),
                            blur_radius: px(12.),
                            spread_radius: px(0.),
                inset: false,
                        },
                        BoxShadow {
                            color: hsla(0., 0., 0., 0.08),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(1.),
                            spread_radius: px(0.),
                inset: false,
                        },
                    ])
                    .child(match image {
                        Some(image) => img(image).size_full().into_any_element(),
                        None => div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(with_alpha(p.faint, 0.6))
                            .text_size(px((w * 0.05).clamp(12., 28.)))
                            .child((ix + 1).to_string())
                            .into_any_element(),
                    })
                    .children(overlays)
                    .when(bookmarked, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(-2.))
                                .right(px(22.))
                                .w(px(18.))
                                .h(px(28.))
                                .bg(p.accent)
                                .rounded_b(px(2.))
                                .shadow_sm(),
                        )
                    })
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_map.borrow_mut().insert(ix, bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.on_page_mouse_down(ix, ev, window, cx)
                        }),
                    ),
            )
            .into_any_element()
    }

    fn render_toolbar(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tool_btn = |id: &'static str, icon: IconName, tip: &'static str, tool: Tool, cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .tooltip(tip)
                .selected(self.tool == tool)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tool = if this.tool == tool && tool != Tool::Select { Tool::Select } else { tool };
                    cx.notify();
                }))
        };
        let bookmarked = self.state.is_bookmarked(self.current_page);
        let tone = self.state.tone;
        TitleBar::new()
            .h(px(46.))
            .bg(p.sidebar)
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap_1()
                    .pr_2()
                    .child(
                        Button::new("back")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronLeft)
                            .label("Library")
                            .tooltip("Back to library (Ctrl+W)")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::Close))),
                    )
                    .child(
                        Button::new("sidebar")
                            .ghost()
                            .small()
                            .icon(IconName::PanelLeft)
                            .tooltip("Contents, bookmarks & notes (Ctrl+B)")
                            .selected(self.sidebar.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar = if this.sidebar.is_some() { None } else { Some(SidebarTab::Contents) };
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(self.title.clone()),
                            ),
                    )
                    .child(tool_btn("tool-select", IconName::MousePointer2, "Select text", Tool::Select, cx))
                    .child(tool_btn("tool-highlight", IconName::Highlighter, "Highlighter (select text to highlight)", Tool::Highlight, cx))
                    .when(self.tool == Tool::Highlight, |d| {
                        d.child(
                            div().flex().items_center().gap_1().px_1().children(HighlightColor::ALL.iter().map(|&c| {
                                let active = self.color == c;
                                div()
                                    .id(SharedString::from(format!("swatch-{}", c.name())))
                                    .size(px(16.))
                                    .rounded_full()
                                    .bg(rgb(c.hex()))
                                    .cursor_pointer()
                                    .border_2()
                                    .border_color(if active { p.text } else { gpui_kit::transparent_black() })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.color = c;
                                        cx.notify();
                                    }))
                            })),
                        )
                    })
                    .child(tool_btn("tool-note", IconName::StickyNote, "Sticky note (click on a page)", Tool::Note, cx))
                    .child(div().w(px(1.)).h(px(18.)).mx_1().bg(p.border))
                    .child(
                        Button::new("zoom-out")
                            .ghost()
                            .small()
                            .icon(IconName::ZoomOut)
                            .tooltip("Zoom out (Ctrl+-)")
                            .on_click(cx.listener(|this, _, window, cx| this.zoom_step(1. / 1.15, None, window, cx))),
                    )
                    .child(
                        Button::new("zoom-mode")
                            .ghost()
                            .small()
                            .label(format!("{}%", self.zoom_percent(window)))
                            .tooltip(match self.zoom {
                                Zoom::Auto => "Auto fit — click to fit width",
                                Zoom::FitWidth => "Fit width — click to fit page",
                                Zoom::FitPage => "Fit page — click for auto",
                                Zoom::Custom(_) => "Custom — click for auto (Ctrl+0)",
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                let next = match this.zoom {
                                    Zoom::Auto => Zoom::FitWidth,
                                    Zoom::FitWidth => Zoom::FitPage,
                                    Zoom::FitPage | Zoom::Custom(_) => Zoom::Auto,
                                };
                                this.set_zoom(next, None, window, cx);
                            })),
                    )
                    .child(
                        Button::new("zoom-in")
                            .ghost()
                            .small()
                            .icon(IconName::ZoomIn)
                            .tooltip("Zoom in (Ctrl+=)")
                            .on_click(cx.listener(|this, _, window, cx| this.zoom_step(1.15, None, window, cx))),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx_1().bg(p.border))
                    .child(
                        Button::new("tone")
                            .ghost()
                            .small()
                            .icon(match tone {
                                PageTone::Paper => IconName::Sun,
                                PageTone::Sepia => IconName::Coffee,
                                PageTone::Night => IconName::Moon,
                            })
                            .tooltip(format!("Page tone: {} (T)", tone.label()))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_tone(tone.next(), cx))),
                    )
                    .child({
                        let saved_here = self.doc().is_some() && self.reading.page == self.current_page;
                        Button::new("save-progress")
                            .ghost()
                            .small()
                            .icon(IconName::MapPin)
                            .label(format!("Save progress · p.{}", self.current_page + 1))
                            .selected(saved_here)
                            .tooltip(format!(
                                "Mark page {} as where you are (Ctrl+S). Saved: page {}",
                                self.current_page + 1,
                                self.reading.page + 1
                            ))
                            .on_click(cx.listener(|this, _, _, cx| this.save_progress(cx)))
                    })
                    .child(
                        Button::new("bookmark")
                            .ghost()
                            .small()
                            .icon(if bookmarked { IconName::BookmarkCheck } else { IconName::Bookmark })
                            .tooltip(if bookmarked { "Remove bookmark (B)" } else { "Bookmark this page (B)" })
                            .selected(bookmarked)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_bookmark(cx))),
                    )
                    .child(
                        Button::new("theme")
                            .ghost()
                            .small()
                            .icon(if p.dark { IconName::SunMoon } else { IconName::MoonStar })
                            .tooltip("Toggle app dark mode")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::ToggleTheme))),
                    ),
            )
    }

    fn render_status(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.page_count();
        let progress = if count > 0 { (self.current_page + 1) as f32 / count as f32 } else { 0. };
        div()
            .h(px(36.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .bg(p.sidebar)
            .border_t_1()
            .border_color(p.border)
            .text_xs()
            .text_color(p.muted)
            .child(
                Button::new("prev")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronLeft)
                    .tooltip("Previous page (←)")
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_page(this.current_page.saturating_sub(1), cx))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child("Page")
                    .child(div().w(px(56.)).child(Input::new(&self.page_input).xsmall()))
                    .child(format!("of {count}")),
            )
            .child(
                Button::new("next")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronRight)
                    .tooltip("Next page (→)")
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_page(this.current_page + 1, cx))),
            )
            .child(
                div()
                    .id("progress-track")
                    .flex_1()
                    .h(px(16.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(p.track)
                            .child(div().h_full().rounded_full().bg(p.accent).w(relative(progress))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            // Click-to-seek along the progress track.
                            if let Some(b) = this.progress_bounds.get() {
                                let f = ((ev.position.x - b.origin.x).as_f32() / b.size.width.as_f32()).clamp(0., 1.);
                                let n = this.page_count();
                                if n > 0 {
                                    this.go_to_page(((n as f32 - 1.) * f).round() as usize, cx);
                                }
                            }
                        }),
                    )
                    .child({
                        let cell = self.progress_bounds.clone();
                        canvas(
                            move |bounds, _, _| cell.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    }),
            )
            .child(div().w(px(36.)).text_right().child(format!("{}%", (progress * 100.).round() as u32)))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .text_color(p.faint)
                    .child(format!(
                        "{} annotation{} · {} bookmark{}",
                        self.state.annotations.len(),
                        if self.state.annotations.len() == 1 { "" } else { "s" },
                        self.state.bookmarks.len(),
                        if self.state.bookmarks.len() == 1 { "" } else { "s" }
                    )),
            )
            .child({
                let saved = self.reading.page;
                let here = self.doc().is_some() && self.current_page == saved;
                Button::new("goto-saved")
                    .ghost()
                    .xsmall()
                    .icon(IconName::MapPin)
                    .label(format!("Saved page {}", saved + 1))
                    .tooltip(if here {
                        "You're on your saved page".to_string()
                    } else {
                        format!("Jump to your saved progress, page {} (Ctrl+J)", saved + 1)
                    })
                    .disabled(self.doc().is_none() || here)
                    .on_click(cx.listener(|this, _, window, cx| this.go_to_saved(window, cx)))
            })
    }

    /// Jump to the saved progress position (exact spot within the page).
    fn go_to_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            return;
        }
        let r = self.reading;
        let scale = self.scale(window);
        let offset = r.top_frac * self.item_height(r.top_item, scale);
        self.list.scroll_to(ListOffset { item_ix: r.top_item, offset_in_item: px(offset) });
        self.current_page = r.page;
        self.sync_page_input = true;
        self.popover = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn render_sidebar(&self, tab: SidebarTab, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_btn = |id: &'static str, label: &'static str, t: SidebarTab, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex_1()
                .py_1()
                .rounded_md()
                .text_xs()
                .text_center()
                .cursor_pointer()
                .when(tab == t, |d| d.bg(p.surface).text_color(p.text).shadow_xs())
                .when(tab != t, |d| d.text_color(p.muted).hover(|d| d.text_color(p.text)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sidebar = Some(t);
                    cx.notify();
                }))
        };

        let body: AnyElement = match tab {
            SidebarTab::Contents => self.render_outline(p, cx).into_any_element(),
            SidebarTab::Bookmarks => self.render_bookmarks(p, cx).into_any_element(),
            SidebarTab::Notes => self.render_notes(p, cx).into_any_element(),
        };

        div()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(p.sidebar)
            .border_r_1()
            .border_color(p.border)
            .child(
                div().p_3().child(
                    div()
                        .flex()
                        .p_0p5()
                        .gap_0p5()
                        .rounded_lg()
                        .bg(p.track)
                        .child(tab_btn("tab-contents", "Contents", SidebarTab::Contents, cx))
                        .child(tab_btn("tab-bookmarks", "Bookmarks", SidebarTab::Bookmarks, cx))
                        .child(tab_btn("tab-notes", "Notes", SidebarTab::Notes, cx)),
                ),
            )
            .child(div().id("sidebar-body").flex_1().min_h_0().overflow_y_scroll().px_2().pb_4().child(body))
    }

    fn sidebar_empty(&self, icon: IconName, text: &'static str, p: Palette) -> AnyElement {
        div()
            .pt_12()
            .px_6()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .text_center()
            .child(div().text_size(px(26.)).text_color(p.faint).child(icon))
            .child(div().text_sm().text_color(p.muted).child(text))
            .into_any_element()
    }

    fn render_outline(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(doc) = self.doc() else { return div().into_any_element() };
        if doc.outline.is_empty() {
            return self.sidebar_empty(IconName::ListTree, "This book has no table of contents.", p);
        }
        // The current section is the last entry starting at or before this page.
        // (the first of several entries that share that page).
        let best_page = doc.outline.iter().filter_map(|o| o.page).filter(|&pg| pg <= self.current_page).max();
        let current = best_page.and_then(|bp| doc.outline.iter().position(|o| o.page == Some(bp)));
        div()
            .flex()
            .flex_col()
            .children(doc.outline.iter().enumerate().map(|(i, item)| {
                let page = item.page;
                let active = current == Some(i);
                div()
                    .id(("toc", i))
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .py_1p5()
                    .pr_2()
                    .pl(px(10. + item.depth.min(6) as f32 * 14.))
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .when(item.depth == 0, |d| d.font_weight(FontWeight::MEDIUM))
                    .when(active, |d| d.bg(p.accent_soft).text_color(p.accent))
                    .when(!active, |d| d.text_color(if item.depth == 0 { p.text } else { p.muted }).hover(|s| s.bg(p.surface_hover)))
                    .child(div().flex_1().line_clamp(2).child(item.title.clone()))
                    .when_some(page, |d, pg| d.child(div().text_xs().text_color(p.faint).child((pg + 1).to_string())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(pg) = page {
                            this.go_to_page(pg, cx);
                        }
                    }))
            }))
            .into_any_element()
    }

    fn render_bookmarks(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.state.bookmarks.is_empty() {
            return self.sidebar_empty(IconName::Bookmark, "No bookmarks yet. Press B to bookmark the page you're on.", p);
        }
        let outline = self.doc().map(|d| d.outline.clone()).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .children(self.state.bookmarks.iter().map(|b| {
                let page = b.page;
                let section = outline.iter().filter(|o| o.page.is_some_and(|pg| pg <= page)).last().map(|o| o.title.clone());
                div()
                    .id(("bm", page))
                    .group("bm-row")
                    .relative()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2p5()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(page == self.current_page, |d| d.bg(p.accent_soft))
                    .hover(|s| s.bg(p.surface_hover))
                    .child(div().text_color(p.accent).child(IconName::BookmarkCheck))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().text_color(p.text).child(format!("Page {}", page + 1)))
                            .when_some(section, |d, s| d.child(div().text_xs().text_color(p.muted).truncate().child(s))),
                    )
                    .child(
                        div()
                            .id(("bm-rm", page))
                            .invisible()
                            .group_hover("bm-row", |s| s.visible())
                            .p_1()
                            .rounded_sm()
                            .text_color(p.muted)
                            .hover(|s| s.bg(p.border).text_color(p.text))
                            .child(IconName::X)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.state.toggle_bookmark(page);
                                this.schedule_save(cx);
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to_page(page, cx)))
            }))
            .into_any_element()
    }

    fn render_notes(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.state.annotations.is_empty() {
            return self.sidebar_empty(
                IconName::Highlighter,
                "Select text to highlight it or attach a note. Use the sticky note tool to pin notes anywhere.",
                p,
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_1()
            .children(self.state.annotations.iter().map(|a| {
                let page = a.page;
                let id = a.id;
                let is_note = matches!(a.kind, AnnotationKind::Note { .. });
                let color: Hsla = if is_note { rgb(0xfcd34d).into() } else { rgb(a.color().hex()).into() };
                div()
                    .id(("ann", id as usize))
                    .flex()
                    .gap_2p5()
                    .p_2p5()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .cursor_pointer()
                    .hover(|s| s.border_color(with_alpha(p.accent, 0.45)))
                    .child(div().w(px(3.)).flex_shrink_0().rounded_full().bg(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(p.faint)
                                    .child(if is_note { "Note".to_string() } else { "Highlight".to_string() })
                                    .child(format!("p. {}", page + 1)),
                            )
                            .when(!a.text.is_empty(), |d| {
                                d.child(div().text_sm().text_color(p.text).line_clamp(4).child(a.text.clone()))
                            })
                            .when(!a.note.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(p.muted)
                                        .child(div().flex_shrink_0().pt_0p5().child(IconName::MessageSquare))
                                        .child(div().line_clamp(6).child(a.note.clone())),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to_page(page, cx)))
            }))
            .into_any_element()
    }

    fn popover_card(p: Palette) -> Div {
        div()
            .occlude()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .shadow_lg()
            .text_color(p.text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn swatches(&self, current: Option<HighlightColor>, p: Palette, cx: &mut Context<Self>, on_pick: impl Fn(&mut Self, HighlightColor, &mut Context<Self>) + Clone + 'static) -> impl IntoElement {
        div().flex().items_center().gap_1p5().px_1p5().children(HighlightColor::ALL.iter().map(move |&c| {
            let on_pick = on_pick.clone();
            div()
                .id(SharedString::from(format!("pick-{}", c.name())))
                .size(px(20.))
                .rounded_full()
                .bg(rgb(c.hex()))
                .cursor_pointer()
                .border_2()
                .border_color(if current == Some(c) { p.text } else { with_alpha(p.text, 0.08) })
                .hover(|s| s.border_color(with_alpha(p.text, 0.5)))
                .on_click(cx.listener(move |this, _, _, cx| on_pick(this, c, cx)))
        }))
    }

    fn render_popover(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pop = self.popover.as_ref()?;
        let (at, card): (Point<Pixels>, AnyElement) = match pop {
            Popover::Selection { at } => {
                let card = Self::popover_card(p)
                    .child(self.swatches(None, p, cx, |this, c, cx| {
                        this.color = c;
                        this.highlight_selection(c, cx);
                    }))
                    .child(div().w(px(1.)).h(px(18.)).bg(p.border))
                    .child(
                        Button::new("pop-note")
                            .ghost()
                            .xsmall()
                            .icon(IconName::MessageSquare)
                            .label("Note")
                            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                                let at = ev.position();
                                if let Some(id) = this.highlight_selection(this.color, cx) {
                                    this.open_note_editor(id, at, window, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("pop-copy")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .label("Copy")
                            .on_click(cx.listener(|this, _, _, cx| this.copy_selection(cx))),
                    )
                    .into_any_element();
                (*at, card)
            }
            Popover::Annotation { id, at } => {
                let id = *id;
                let ann = self.state.annotations.iter().find(|a| a.id == id)?;
                let has_note = !ann.note.is_empty();
                let card = Self::popover_card(p)
                    .child(self.swatches(Some(ann.color()), p, cx, move |this, c, cx| {
                        if let Some(a) = this.state.annotation_mut(id)
                            && let AnnotationKind::Highlight { color, .. } = &mut a.kind
                        {
                            *color = c;
                        }
                        this.color = c;
                        this.popover = None;
                        this.schedule_save(cx);
                        cx.notify();
                    }))
                    .child(div().w(px(1.)).h(px(18.)).bg(p.border))
                    .child(
                        Button::new("ann-note")
                            .ghost()
                            .xsmall()
                            .icon(IconName::MessageSquare)
                            .label(if has_note { "Edit note" } else { "Add note" })
                            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                this.open_note_editor(id, ev.position(), window, cx)
                            })),
                    )
                    .child(
                        Button::new("ann-copy")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip("Copy text")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(a) = this.state.annotations.iter().find(|a| a.id == id) {
                                    cx.write_to_clipboard(ClipboardItem::new_string(a.text.clone()));
                                }
                                this.popover = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("ann-delete")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Trash)
                            .tooltip("Remove highlight")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state.remove_annotation(id);
                                this.popover = None;
                                this.schedule_save(cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element();
                (*at, card)
            }
        };
        Some(
            deferred(
                anchored()
                    .position(point(at.x - px(120.), at.y + px(14.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn render_note_editor(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ed = self.note_editor.as_ref()?;
        let ann = self.state.annotations.iter().find(|a| a.id == ed.id)?;
        let id = ed.id;
        let accent: Hsla = match ann.kind {
            AnnotationKind::Highlight { color, .. } => rgb(color.hex()).into(),
            AnnotationKind::Note { .. } => rgb(0xfcd34d).into(),
        };
        let card = div()
            .key_context("NoteEditor")
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close_note_editor(window, cx)))
            .occlude()
            .w(px(340.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_xl()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .shadow_xl()
            .text_color(p.text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.muted)
                            .child(div().size(px(8.)).rounded_full().bg(accent))
                            .child(format!("NOTE · PAGE {}", ann.page + 1)),
                    )
                    .child(
                        Button::new("note-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .on_click(cx.listener(|this, _, window, cx| this.close_note_editor(window, cx))),
                    ),
            )
            .when(!ann.text.is_empty(), |d| {
                d.child(
                    div()
                        .pl_2p5()
                        .border_l_2()
                        .border_color(accent)
                        .text_sm()
                        .italic()
                        .text_color(p.muted)
                        .line_clamp(3)
                        .child(ann.text.clone()),
                )
            })
            .child(Textarea::new(&ed.input))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        Button::new("note-delete")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Trash)
                            .label("Delete")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.state.remove_annotation(id);
                                this.note_editor = None;
                                this.schedule_save(cx);
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("note-done")
                            .primary()
                            .xsmall()
                            .label("Done")
                            .on_click(cx.listener(|this, _, window, cx| this.close_note_editor(window, cx))),
                    ),
            );
        Some(
            deferred(
                anchored()
                    .position(point(ed.at.x - px(170.), ed.at.y + px(16.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

impl Render for ReaderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        if self.sync_page_input {
            self.sync_page_input = false;
            self.set_page_input(window, cx);
        }
        if self.doc().is_some() {
            self.sync_pan(window);
            self.ensure_height_hints(window, cx);
            self.evict(window);
            self.prefetch(window, cx);
        }

        let content: AnyElement = if let Load::Failed(err) = &self.load {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_size(px(32.)).text_color(p.faint).child(IconName::FileX))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Couldn't open this book"))
                .child(div().text_sm().text_color(p.muted).child(err.clone()))
                .child(
                    Button::new("err-back")
                        .primary()
                        .label("Back to Library")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::Close))),
                )
                .into_any_element()
        } else if self.doc().is_none() {
            div().size_full().into_any_element()
        } else {
            div()
                .size_full()
                .relative()
                .child(
                    list(self.list.clone(), cx.processor(|this, ix, window, cx| this.render_page(ix, window, cx)))
                        .size_full(),
                )
                .child(Scrollbar::vertical(&self.list))
                .when_some(self.link_back.last().map(|p| p.page), |d, back_page| {
                    d.child(
                        div().absolute().bottom_4().left_0().right_0().flex().justify_center().child(
                            div()
                                .occlude()
                                .flex()
                                .items_center()
                                .gap_0p5()
                                .p_0p5()
                                .rounded_full()
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border)
                                .shadow_lg()
                                .child(
                                    Button::new("link-back")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ArrowLeft)
                                        .label(format!("Back to page {}", back_page + 1))
                                        .tooltip("Return to where you were before following the link (Alt+←)")
                                        .on_click(cx.listener(|this, _, window, cx| this.nav_back(window, cx))),
                                )
                                .child(
                                    Button::new("link-back-dismiss")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::X)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.link_back.clear();
                                            window.focus(&this.focus, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                    )
                })
                .when_some(self.toast.as_ref().map(|t| t.msg.clone()), |d, msg| {
                    d.child(
                        div().absolute().top_3().left_0().right_0().flex().justify_center().child(
                            div()
                                .px_3()
                                .py_1p5()
                                .rounded_full()
                                .bg(with_alpha(p.text, 0.85))
                                .text_color(p.bg)
                                .text_xs()
                                .shadow_md()
                                .child(msg),
                        ),
                    )
                })
                .into_any_element()
        };

        let popover = self.render_popover(p, cx);
        let note_editor = self.render_note_editor(p, cx);
        let find_bar = self.render_find_bar(p, cx);

        div()
            .key_context("Reader")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| this.zoom_step(1.15, None, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| this.zoom_step(1. / 1.15, None, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| this.set_zoom(Zoom::Auto, None, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar = if this.sidebar.is_some() { None } else { Some(SidebarTab::Contents) };
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleBookmark, _, cx| this.toggle_bookmark(cx)))
            .on_action(cx.listener(|this, _: &SaveProgress, _, cx| this.save_progress(cx)))
            .on_action(cx.listener(|this, _: &NavBack, window, cx| this.nav_back(window, cx)))
            .on_action(cx.listener(|this, _: &GoToSaved, window, cx| this.go_to_saved(window, cx)))
            .on_action(cx.listener(|this, _: &GoToPage, window, cx| {
                this.page_input.update(cx, |s, cx| {
                    s.focus(window, cx);
                    s.select_all(window, cx);
                });
            }))
            .on_action(cx.listener(|this, _: &OpenFind, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, window, cx| this.find_step(1, window, cx)))
            .on_action(cx.listener(|this, _: &FindPrev, window, cx| this.find_step(-1, window, cx)))
            .on_action(cx.listener(|_, _: &CloseBook, _, cx| cx.emit(ReaderEvent::Close)))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| window.toggle_fullscreen()))
            .child(self.render_toolbar(p, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .relative()
                    .when_some(self.sidebar, |d, tab| d.child(self.render_sidebar(tab, p, cx)))
                    .child(
                        div()
                            .id("reader-content")
                            .key_context("ReaderContent")
                            .track_focus(&self.focus)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(p.canvas)
                            .on_action(cx.listener(|this, _: &ScrollDown, _, cx| this.scroll_by(60., cx)))
                            .on_action(cx.listener(|this, _: &ScrollUp, _, cx| this.scroll_by(-60., cx)))
                            .on_action(cx.listener(|this, _: &ScreenDown, window, cx| {
                                let h = this.content_height(window);
                                this.scroll_by(h - 48., cx)
                            }))
                            .on_action(cx.listener(|this, _: &ScreenUp, window, cx| {
                                let h = this.content_height(window);
                                this.scroll_by(-(h - 48.), cx)
                            }))
                            .on_action(cx.listener(|this, _: &NextPage, _, cx| this.go_to_page(this.current_page + 1, cx)))
                            .on_action(cx.listener(|this, _: &PrevPage, _, cx| {
                                this.go_to_page(this.current_page.saturating_sub(1), cx)
                            }))
                            .on_action(cx.listener(|this, _: &FirstPage, _, cx| this.go_to_page(0, cx)))
                            .on_action(cx.listener(|this, _: &LastPage, _, cx| this.go_to_page(usize::MAX, cx)))
                            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_selection(cx)))
                            .on_action(cx.listener(|this, _: &CycleTone, _, cx| this.set_tone(this.state.tone.next(), cx)))
                            .on_action(cx.listener(|this, _: &HighlightSelection, _, cx| {
                                if this.selection.is_some() {
                                    this.highlight_selection(this.color, cx);
                                } else {
                                    this.tool = if this.tool == Tool::Highlight { Tool::Select } else { Tool::Highlight };
                                    cx.notify();
                                }
                            }))
                            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                                if this.note_editor.is_some() {
                                    this.close_note_editor(window, cx);
                                } else if this.popover.is_some() || this.selection.is_some() {
                                    this.popover = None;
                                    this.selection = None;
                                } else {
                                    this.tool = Tool::Select;
                                }
                                cx.notify();
                            }))
                            // Middle-button drag pans from anywhere.
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.start_pan(ev.position, cx)),
                            )
                            .on_mouse_move(cx.listener(Self::on_gesture_move))
                            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_gesture_end))
                            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_gesture_end))
                            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_gesture_end))
                            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_gesture_end))
                            .child(content),
                    )
                    .children(find_bar),
            )
            .child(self.render_status(p, cx))
            .children(popover)
            .children(note_editor)
    }
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}
