//! Home screen: sidebar with collections & folders, "Continue reading" row and
//! a virtualised bookshelf grid.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Sizable, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::assets::IconName;

use crate::library::Library;
use crate::store::{self, Book};
use crate::ui::palette::{Palette, cover_color, palette, with_alpha};

actions!(home, [AddFolder, FocusSearch, Rescan]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-o", AddFolder, Some("Home")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("Home")),
        KeyBinding::new("ctrl-r", Rescan, Some("Home")),
    ]);
}

pub enum HomeEvent {
    Open(String),
    ToggleTheme,
}

impl EventEmitter<HomeEvent> for HomeView {}

#[derive(Clone, PartialEq, Eq)]
enum Filter {
    All,
    Reading,
    Finished,
    Unread,
    Folder(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Recent,
    Title,
    Added,
}

#[derive(Clone)]
enum Row {
    Hero(Vec<String>),
    Header { title: SharedString, count: usize },
    Shelf(Vec<String>),
    Empty,
}

const SIDEBAR_W: f32 = 236.;
const GRID_PAD: f32 = 40.;
const COVER_W: f32 = 148.;
const COVER_MAX_H: f32 = 214.;
const COL_GAP: f32 = 32.;
const SHELF_ROW_H: f32 = COVER_MAX_H + 14. + 86.;

pub struct HomeView {
    library: Entity<Library>,
    search: Entity<InputState>,
    query: String,
    filter: Filter,
    sort: Sort,
    list: ListState,
    rows: Rc<Vec<Row>>,
    rows_key: u64,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl HomeView {
    pub fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search titles and authors")
        });
        let subs = vec![
            cx.subscribe(&search, |this, input, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    this.query = input.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            }),
            cx.observe(&library, |_, _, cx| cx.notify()),
        ];
        Self {
            library,
            search,
            query: String::new(),
            filter: Filter::All,
            sort: Sort::Recent,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            rows: Rc::new(Vec::new()),
            rows_key: 0,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn add_folder(&mut self, _: &AddFolder, _: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add to Library".into()),
        });
        let library = self.library.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = library.update(cx, |lib, cx| lib.add_folders(paths, cx));
            }
        })
        .detach();
    }

    fn visible_books(&self, lib: &Library) -> Vec<String> {
        let q = &self.query;
        let mut books: Vec<&Book> = lib
            .books
            .iter()
            .filter(|b| match &self.filter {
                Filter::All => true,
                Filter::Reading => b.is_reading(),
                Filter::Finished => b.is_finished(),
                Filter::Unread => b.last_opened.is_none(),
                Filter::Folder(f) => &b.folder == f,
            })
            .filter(|b| {
                q.is_empty()
                    || b.title.to_lowercase().contains(q)
                    || b.author.as_ref().is_some_and(|a| a.to_lowercase().contains(q))
                    || b.path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(q))
            })
            .collect();
        match self.sort {
            Sort::Recent => books.sort_by(|a, b| {
                b.last_opened
                    .cmp(&a.last_opened)
                    .then(b.added.cmp(&a.added))
                    .then_with(|| natural_cmp(&a.title, &b.title))
            }),
            Sort::Title => books.sort_by(|a, b| natural_cmp(&a.title, &b.title)),
            Sort::Added => books.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| natural_cmp(&a.title, &b.title))),
        }
        books.into_iter().map(|b| b.id.clone()).collect()
    }

    fn columns(&self, window: &Window) -> usize {
        let w = window.viewport_size().width.as_f32() - SIDEBAR_W - GRID_PAD * 2.;
        (((w + COL_GAP) / (COVER_W + COL_GAP)).floor() as usize).max(1)
    }

    /// Rebuild the row model; only resets the list (and its scroll) when the
    /// structure actually changed.
    fn update_rows(&mut self, window: &Window, cx: &App) {
        let lib = self.library.read(cx);
        let ids = self.visible_books(lib);
        let cols = self.columns(window);
        let mut rows = Vec::new();
        let show_hero = self.filter == Filter::All && self.query.is_empty();
        if show_hero {
            let mut recent: Vec<&Book> = lib.books.iter().filter(|b| b.is_reading()).collect();
            recent.sort_by(|a, b| b.last_opened.cmp(&a.last_opened));
            let hero: Vec<String> = recent.iter().take(3).map(|b| b.id.clone()).collect();
            if !hero.is_empty() {
                rows.push(Row::Hero(hero));
            }
        }
        let title = match &self.filter {
            Filter::All => "All Books".to_string(),
            Filter::Reading => "Currently Reading".into(),
            Filter::Finished => "Finished".into(),
            Filter::Unread => "Not Started".into(),
            Filter::Folder(f) => folder_name(f),
        };
        rows.push(Row::Header { title: title.into(), count: ids.len() });
        if ids.is_empty() {
            rows.push(Row::Empty);
        }
        for chunk in ids.chunks(cols) {
            rows.push(Row::Shelf(chunk.to_vec()));
        }

        // Structural key: anything that changes row count/heights.
        let mut key: u64 = 1469598103934665603;
        let mut mix = |v: u64| key = (key ^ v).wrapping_mul(1099511628211);
        mix(cols as u64);
        mix(self.sort as u64);
        for r in &rows {
            match r {
                Row::Hero(v) => mix(100 + v.len() as u64),
                Row::Header { .. } => mix(200),
                Row::Shelf(v) => mix(300 + v.len() as u64),
                Row::Empty => mix(400),
            }
        }
        for b in self.query.bytes() {
            mix(b as u64);
        }
        mix(match &self.filter {
            Filter::All => 1,
            Filter::Reading => 2,
            Filter::Finished => 3,
            Filter::Unread => 4,
            Filter::Folder(f) => 5 + f.as_os_str().len() as u64,
        });
        if key != self.rows_key {
            self.rows_key = key;
            self.list.reset(rows.len());
        }
        self.rows = Rc::new(rows);
    }

    fn set_filter(&mut self, f: Filter, cx: &mut Context<Self>) {
        self.filter = f;
        cx.notify();
    }

    // ----------------------------------------------------------------- render

    fn render_sidebar(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let lib = self.library.read(cx);
        let total = lib.books.len();
        let reading = lib.books.iter().filter(|b| b.is_reading()).count();
        let finished = lib.books.iter().filter(|b| b.is_finished()).count();
        let unread = lib.books.iter().filter(|b| b.last_opened.is_none()).count();
        let scanning = lib.scanning();
        let folders: Vec<(PathBuf, usize)> = lib
            .folders
            .iter()
            .map(|f| (f.clone(), lib.books.iter().filter(|b| &b.folder == f).count()))
            .collect();

        let item = |id: &'static str, icon: IconName, label: String, count: usize, filter: Filter, active: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2p5()
                .h(px(32.))
                .px_2p5()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .when(active, |d| d.bg(p.accent_soft).text_color(p.accent))
                .when(!active, |d| d.text_color(p.text).hover(|s| s.bg(p.surface_hover)))
                .child(div().text_color(if active { p.accent } else { p.muted }).child(icon))
                .child(div().flex_1().truncate().child(label))
                .child(div().text_xs().text_color(p.faint).child(count.to_string()))
                .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter.clone(), cx)))
        };

        let section = |label: &'static str| {
            div()
                .px_2p5()
                .pt_5()
                .pb_1p5()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.faint)
                .child(label.to_uppercase())
        };

        let f = self.filter.clone();
        div()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .bg(p.sidebar)
            .border_r_1()
            .border_color(p.border)
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_3()
                    .pb_3()
                    .child(section("Library"))
                    .child(item("f-all", IconName::LibraryBig, "All Books".into(), total, Filter::All, f == Filter::All, cx))
                    .child(item("f-reading", IconName::BookOpen, "Reading".into(), reading, Filter::Reading, f == Filter::Reading, cx))
                    .child(item("f-unread", IconName::BookMarked, "Not Started".into(), unread, Filter::Unread, f == Filter::Unread, cx))
                    .child(item("f-finished", IconName::CircleCheck, "Finished".into(), finished, Filter::Finished, f == Filter::Finished, cx))
                    .child(section("Folders"))
                    .children(folders.into_iter().enumerate().map(|(i, (folder, count))| {
                        let active = f == Filter::Folder(folder.clone());
                        let name = folder_name(&folder);
                        let remove_folder = folder.clone();
                        let select_folder = folder.clone();
                        div()
                            .id(("folder", i))
                            .group("folder-row")
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .h(px(32.))
                            .px_2p5()
                            .rounded_md()
                            .text_sm()
                            .cursor_pointer()
                            .when(active, |d| d.bg(p.accent_soft).text_color(p.accent))
                            .when(!active, |d| d.text_color(p.text).hover(|s| s.bg(p.surface_hover)))
                            .tooltip({
                                let path = folder.display().to_string();
                                move |window, cx| gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                            })
                            .child(div().text_color(if active { p.accent } else { p.muted }).child(IconName::Folder))
                            .child(div().flex_1().truncate().child(name))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.faint)
                                    .group_hover("folder-row", |s| s.invisible())
                                    .child(count.to_string()),
                            )
                            .child(
                                div()
                                    .id(("rm-folder", i))
                                    .absolute()
                                    .right(px(6.))
                                    .invisible()
                                    .group_hover("folder-row", |s| s.visible())
                                    .p_1()
                                    .rounded_sm()
                                    .text_color(p.muted)
                                    .hover(|s| s.bg(p.border).text_color(p.text))
                                    .child(IconName::X)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if this.filter == Filter::Folder(remove_folder.clone()) {
                                            this.filter = Filter::All;
                                        }
                                        let folder = remove_folder.clone();
                                        this.library.update(cx, |lib, cx| lib.remove_folder(&folder, cx));
                                    })),
                            )
                            .relative()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_filter(Filter::Folder(select_folder.clone()), cx)
                            }))
                    }))
                    .child(
                        div().pt_1().child(
                            Button::new("add-folder")
                                .ghost()
                                .small()
                                .icon(IconName::FolderPlus)
                                .label("Add Folder…")
                                .w_full()
                                .on_click(cx.listener(|this, _, window, cx| this.add_folder(&AddFolder, window, cx))),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .h(px(40.))
                    .border_t_1()
                    .border_color(p.border)
                    .text_xs()
                    .text_color(p.faint)
                    .child(if scanning { "Scanning folders…".to_string() } else { format!("{total} books") })
                    .child(
                        Button::new("rescan")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Rescan folders (Ctrl+R)")
                            .loading(scanning)
                            .on_click(cx.listener(|this, _, _, cx| this.library.update(cx, |l, cx| l.rescan(cx)))),
                    ),
            )
    }

    fn render_row(&mut self, ix: usize, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let Some(row) = self.rows.get(ix).cloned() else { return div().into_any_element() };
        let library = self.library.clone();
        let lookup = |ids: &[String], cx: &App| -> Vec<(Book, bool)> {
            let lib = self.library.read(cx);
            ids.iter().filter_map(|id| lib.book(id)).map(|b| (b.clone(), lib.has_thumb(&b.id))).collect()
        };
        match row {
            Row::Hero(ids) => {
                let cards: Vec<AnyElement> = lookup(&ids, cx)
                    .iter()
                    .map(|(b, t)| hero_card(b, *t, &library, p, cx).into_any_element())
                    .collect();
                div()
                    .px(px(GRID_PAD))
                    .pt_8()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.faint)
                            .mb_3()
                            .child("CONTINUE READING"),
                    )
                    .child(div().flex().gap_4().children(cards))
                    .into_any_element()
            }
            Row::Header { title, count } => {
                let sort = self.sort;
                let sort_btn = |id: &'static str, label: &'static str, s: Sort, cx: &mut Context<Self>| {
                    div()
                        .id(id)
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .text_xs()
                        .cursor_pointer()
                        .when(sort == s, |d| d.bg(p.surface).text_color(p.text).shadow_xs())
                        .when(sort != s, |d| d.text_color(p.muted).hover(|d| d.text_color(p.text)))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sort = s;
                            cx.notify();
                        }))
                };
                div()
                    .w_full()
                    .px(px(GRID_PAD))
                    .pt_8()
                    .pb_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_3()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.text)
                                    .child(title),
                            )
                            .child(div().text_sm().text_color(p.faint).child(format!(
                                "{count} {}",
                                if count == 1 { "book" } else { "books" }
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .p_0p5()
                            .gap_0p5()
                            .rounded_lg()
                            .bg(p.track)
                            .child(sort_btn("sort-recent", "Recent", Sort::Recent, cx))
                            .child(sort_btn("sort-title", "Title", Sort::Title, cx))
                            .child(sort_btn("sort-added", "Added", Sort::Added, cx)),
                    )
                    .into_any_element()
            }
            Row::Shelf(ids) => {
                let books: Vec<AnyElement> = lookup(&ids, cx)
                    .iter()
                    .map(|(b, t)| shelf_book(b, *t, &library, p, cx).into_any_element())
                    .collect();
                div()
                    .px(px(GRID_PAD))
                    .pt_6()
                    .h(px(SHELF_ROW_H + 24.))
                    .relative()
                    // The shelf plank the covers stand on.
                    .child(
                        div()
                            .absolute()
                            .left(px(GRID_PAD - 14.))
                            .right(px(GRID_PAD - 14.))
                            .top(px(24. + COVER_MAX_H))
                            .h(px(12.))
                            .rounded_sm()
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(p.shelf_top, 0.),
                                linear_color_stop(p.shelf_bottom, 1.),
                            ))
                            .shadow(vec![BoxShadow {
                                color: p.shelf_edge,
                                offset: point(px(0.), px(6.)),
                                blur_radius: px(10.),
                                spread_radius: px(-2.),
                inset: false,
                            }]),
                    )
                    .child(div().flex().gap(px(COL_GAP)).children(books))
                    .into_any_element()
            }
            Row::Empty => {
                let lib = self.library.read(cx);
                let info = EmptyInfo {
                    no_folders: lib.folders.is_empty(),
                    scanning: lib.scanning(),
                    no_books: lib.books.is_empty(),
                };
                empty_state(info, &self.query, p, cx).into_any_element()
            }
        }
    }
}

/// Case-insensitive "natural" ordering so "Volume 3" sorts before "Volume 10".
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    b.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn folder_name(f: &std::path::Path) -> String {
    f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| f.display().to_string())
}

/// A cover image, or a generated typographic cover while the thumbnail is missing.
fn cover(book: &Book, has_thumb: bool, w: f32, h: f32, p: Palette) -> impl IntoElement {
    let (c1, c2) = cover_color(&book.id);
    let placeholder = div()
        .absolute()
        .inset_0()
        .bg(linear_gradient(160., linear_color_stop(c1, 0.), linear_color_stop(c2, 1.)))
        .flex()
        .flex_col()
        .justify_between()
        .p(px(w * 0.09))
        .child(
            div()
                .text_color(rgb(0xfdfaf3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px((w * 0.1).clamp(10., 17.)))
                .line_height(relative(1.2))
                .line_clamp(5)
                .child(book.title.clone()),
        )
        .child(
            div()
                .text_color(with_alpha(rgb(0xfdfaf3).into(), 0.7))
                .text_size(px((w * 0.07).clamp(8., 12.)))
                .truncate()
                .child(book.author.clone().unwrap_or_default()),
        );
    div()
        .w(px(w))
        .h(px(h))
        .flex_shrink_0()
        .relative()
        .rounded(px(3.))
        .overflow_hidden()
        .bg(p.surface)
        .shadow(vec![
            BoxShadow {
                color: hsla(0., 0., 0., if p.dark { 0.5 } else { 0.18 }),
                offset: point(px(0.), px(8.)),
                blur_radius: px(18.),
                spread_radius: px(-4.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.12),
                offset: point(px(0.), px(1.)),
                blur_radius: px(2.),
                spread_radius: px(0.),
                inset: false,
            },
        ])
        .child(placeholder)
        .when(has_thumb, |d| {
            d.child(img(store::thumb_path(&book.id)).absolute().inset_0().size_full().object_fit(ObjectFit::Cover))
        })
        // Spine shading for a bit of physicality.
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(7.))
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(hsla(0., 0., 0., 0.22), 0.),
                    linear_color_stop(hsla(0., 0., 1., 0.0), 1.),
                )),
        )
        .child(div().absolute().top_0().bottom_0().left(px(7.)).w(px(1.)).bg(hsla(0., 0., 1., 0.12)))
}

/// Right-click menu shared by shelf books and "Continue reading" cards.
fn book_menu(menu: PopupMenu, book: &Book, library: Entity<Library>, home: WeakEntity<HomeView>) -> PopupMenu {
    let (id1, id2, id3) = (book.id.clone(), book.id.clone(), book.id.clone());
    let (lib1, lib2) = (library.clone(), library);
    let path = book.path.clone();
    menu.item(PopupMenuItem::new("Open").icon(IconName::BookOpen).on_click(move |_, _, cx| {
        let _ = home.update(cx, |_, cx| cx.emit(HomeEvent::Open(id1.clone())));
    }))
    .separator()
    .item(
        PopupMenuItem::new("Reset progress")
            .icon(IconName::RotateCcw)
            .disabled(book.last_opened.is_none())
            .on_click(move |_, _, cx| lib1.update(cx, |l, cx| l.reset_progress(&id2, cx))),
    )
    .item(
        PopupMenuItem::new("Mark as finished")
            .icon(IconName::CircleCheck)
            .disabled(book.is_finished())
            .on_click(move |_, _, cx| lib2.update(cx, |l, cx| l.mark_finished(&id3, cx))),
    )
    .separator()
    .item(PopupMenuItem::new("Show in Files").icon(IconName::FolderOpen).on_click(move |_, _, cx| {
        cx.reveal_path(&path);
    }))
}

fn progress_bar(progress: f32, w: f32, p: Palette) -> impl IntoElement {
    div()
        .w(px(w))
        .h(px(3.))
        .rounded_full()
        .bg(p.track)
        .child(div().h_full().rounded_full().bg(p.accent).w(px((w * progress).max(3.))))
}

fn shelf_book(book: &Book, has_thumb: bool, library: &Entity<Library>, p: Palette, cx: &mut Context<HomeView>) -> impl IntoElement {
    let h = (COVER_W * book.aspect).clamp(COVER_W * 1.0, COVER_MAX_H);
    let id = book.id.clone();
    let status: AnyElement = if book.is_finished() {
        div().flex().items_center().gap_1().text_color(p.accent).child(IconName::Check).child("Finished").into_any_element()
    } else if book.is_reading() {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(progress_bar(book.progress(), 82., p))
            .child(format!("{}%", (book.progress() * 100.).round() as u32))
            .into_any_element()
    } else if book.pages > 0 {
        div().child(format!("{} page{}", book.pages, if book.pages == 1 { "" } else { "s" })).into_any_element()
    } else {
        div().into_any_element()
    };
    div()
        .id(SharedString::from(format!("book-{}", book.id)))
        .group("book")
        .w(px(COVER_W))
        .flex()
        .flex_col()
        .cursor_pointer()
        .child(
            div()
                .h(px(COVER_MAX_H))
                .flex()
                .flex_col()
                .justify_end()
                .child(div().group_hover("book", |s| s.mb(px(4.))).child(cover(book, has_thumb, COVER_W, h, p))),
        )
        .child(
            div()
                .pt(px(24.))
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .line_height(relative(1.25))
                .line_clamp(2)
                .group_hover("book", |s| s.text_color(p.accent))
                .child(book.title.clone()),
        )
        .child(
            div()
                .pt_1()
                .text_xs()
                .text_color(p.muted)
                .truncate()
                .when_some(book.author.clone(), |d, a| d.child(a)),
        )
        .child(div().pt_1p5().text_xs().text_color(p.faint).child(status))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Open(id.clone()))))
        .context_menu({
            let book = book.clone();
            let library = library.clone();
            let home = cx.entity().downgrade();
            move |menu, _, _| book_menu(menu, &book, library.clone(), home.clone())
        })
}

fn hero_card(book: &Book, has_thumb: bool, library: &Entity<Library>, p: Palette, cx: &mut Context<HomeView>) -> impl IntoElement {
    let id = book.id.clone();
    let id2 = book.id.clone();
    let cover_w = 78.;
    let cover_h = (cover_w * book.aspect).clamp(cover_w, 116.);
    div()
        .id(SharedString::from(format!("hero-{}", book.id)))
        .group("hero")
        .flex_1()
        .max_w(px(440.))
        .min_w(px(260.))
        .flex()
        .gap_4()
        .items_center()
        .p_4()
        .rounded_xl()
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .cursor_pointer()
        .hover(|s| s.border_color(with_alpha(p.accent, 0.5)))
        .child(cover(book, has_thumb, cover_w, cover_h, p))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .line_clamp(2)
                        .group_hover("hero", |s| s.text_color(p.accent))
                        .child(book.title.clone()),
                )
                .when_some(book.author.clone(), |d, a| d.child(div().text_xs().text_color(p.muted).truncate().child(a)))
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(progress_bar(book.progress(), 120., p))
                        .child(div().text_xs().text_color(p.faint).child(format!(
                            "{}%",
                            (book.progress() * 100.).round() as u32
                        ))),
                )
                .child(div().text_xs().text_color(p.faint).child(format!(
                    "Page {} of {}",
                    book.last_page + 1,
                    book.pages.max(1)
                )))
                .child(
                    div().pt_2().flex().child(
                        Button::new(SharedString::from(format!("resume-{}", book.id)))
                            .primary()
                            .xsmall()
                            .icon(IconName::BookOpen)
                            .label("Resume")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(HomeEvent::Open(id2.clone()))
                            })),
                    ),
                ),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Open(id.clone()))))
        .context_menu({
            let book = book.clone();
            let library = library.clone();
            let home = cx.entity().downgrade();
            move |menu, _, _| book_menu(menu, &book, library.clone(), home.clone())
        })
}

struct EmptyInfo {
    no_folders: bool,
    scanning: bool,
    no_books: bool,
}

fn empty_state(lib: EmptyInfo, query: &str, p: Palette, cx: &mut Context<HomeView>) -> impl IntoElement {
    let (icon, title, body, show_button) = if lib.no_folders {
        (
            IconName::LibraryBig,
            "Your shelf is empty".to_string(),
            "Add a folder with PDF books and they'll appear here. Subfolders are included.".to_string(),
            true,
        )
    } else if !query.is_empty() {
        (IconName::Search, format!("No books match “{query}”"), "Try a different title or author.".into(), false)
    } else if lib.scanning {
        (IconName::RefreshCw, "Looking for books…".into(), "Scanning your folders for PDFs.".into(), false)
    } else if lib.no_books {
        (
            IconName::FolderOpen,
            "No PDFs found".into(),
            "None of your folders contain PDF files yet. Add another folder or drop some books in.".into(),
            true,
        )
    } else {
        (IconName::BookOpen, "Nothing here yet".into(), "Books you open will show up in this list.".into(), false)
    };
    div()
        .pt(px(90.))
        .flex()
        .flex_col()
        .items_center()
        .gap_3()
        .child(
            div()
                .size(px(72.))
                .rounded_full()
                .bg(p.accent_soft)
                .text_color(p.accent)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(30.))
                .child(icon),
        )
        .child(div().pt_2().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
        .child(div().max_w(px(380.)).text_center().text_sm().text_color(p.muted).child(body))
        .when(show_button, |d| {
            d.child(
                div().pt_3().child(
                    Button::new("empty-add")
                        .primary()
                        .icon(IconName::FolderPlus)
                        .label("Add Folder")
                        .on_click(cx.listener(|this, _, window, cx| this.add_folder(&AddFolder, window, cx))),
                ),
            )
            .child(div().text_xs().text_color(p.faint).child("or drag a folder onto this window"))
        })
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        self.update_rows(window, cx);
        // GPUI's list forgets row heights on width changes; seed a shelf-row
        // estimate so the scrollbar stays sensible for very large libraries.
        let expected = self.rows.len() as f32 * (SHELF_ROW_H + 24.) * 0.8 - self.list.viewport_bounds().size.height.as_f32();
        if expected > 0. && self.list.max_offset_for_scrollbar().y.as_f32() < expected * 0.5 {
            let _ = self.list.clone().with_uniform_item_height(px(SHELF_ROW_H + 24.));
        }
        let list = list(self.list.clone(), cx.processor(|this, ix, window, cx| this.render_row(ix, window, cx)))
            .size_full()
            .pb_10();

        div()
            .key_context("Home")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::add_folder))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &Rescan, _, cx| this.library.update(cx, |l, cx| l.rescan(cx))))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.text)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let dirs: Vec<PathBuf> = paths
                    .paths()
                    .iter()
                    .filter_map(|p| if p.is_dir() { Some(p.clone()) } else { p.parent().map(|d| d.to_path_buf()) })
                    .collect();
                this.library.update(cx, |l, cx| l.add_folders(dirs, cx));
            }))
            .child(
                TitleBar::new()
                    .h(px(46.))
                    .bg(p.sidebar)
                    .border_color(p.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .pr_2()
                            .child(
                                div()
                                    .w(px(SIDEBAR_W - 12.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(24.))
                                            .rounded_md()
                                            .bg(p.accent)
                                            .text_color(p.accent_text)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_sm()
                                            .child(IconName::BookOpen),
                                    )
                                    .child(div().font_weight(FontWeight::BOLD).text_color(p.text).child("Bookshelf")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .justify_center()
                                    .child(
                                        div().w(px(360.)).child(
                                            Input::new(&self.search)
                                                .small()
                                                .prefix(div().text_color(p.faint).child(IconName::Search))
                                                .cleanable(true),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .child(
                                        Button::new("hdr-add")
                                            .ghost()
                                            .small()
                                            .icon(IconName::FolderPlus)
                                            .tooltip("Add folder (Ctrl+O)")
                                            .on_click(cx.listener(|this, _, window, cx| this.add_folder(&AddFolder, window, cx))),
                                    )
                                    .child(
                                        Button::new("hdr-theme")
                                            .ghost()
                                            .small()
                                            .icon(if p.dark { IconName::Sun } else { IconName::Moon })
                                            .tooltip("Toggle dark mode")
                                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::ToggleTheme))),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(p, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .child(list)
                            .child(Scrollbar::vertical(&self.list)),
                    ),
            )
    }
}
