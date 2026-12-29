//! Root view: switches between the library and the reader.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::engine::Engine;
use crate::library::Library;
use crate::settings::Settings;
use crate::ui::home::{HomeEvent, HomeView};
use crate::ui::palette::palette;
use crate::ui::reader::{ReaderEvent, ReaderView};

pub struct AppView {
    engine: Engine,
    library: Entity<Library>,
    home: Entity<HomeView>,
    reader: Option<(Entity<ReaderView>, Subscription)>,
    settings: Settings,
    _subs: Vec<Subscription>,
}

impl AppView {
    pub fn new(engine: Engine, settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = cx.new(|cx| Library::new(engine.clone(), cx));
        let home = cx.new(|cx| HomeView::new(library.clone(), window, cx));
        home.update(cx, |h, cx| h.focus(window, cx));
        let subs = vec![
            cx.subscribe_in(&home, window, |this, _, ev: &HomeEvent, window, cx| match ev {
                HomeEvent::Open(id) => this.open_book(id.clone(), window, cx),
                HomeEvent::ToggleTheme => this.toggle_theme(window, cx),
            }),
            cx.on_app_quit(|this, cx| {
                if let Some((reader, _)) = this.reader.take() {
                    reader.update(cx, |r, cx| r.shutdown(cx));
                }
                this.library.read(cx).save_now();
                async {}
            }),
        ];
        Self { engine, library, home, reader: None, settings, _subs: subs }
    }

    fn open_book(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(book) = self.library.read(cx).book(&id).cloned() else { return };
        let engine = self.engine.clone();
        let library = self.library.clone();
        let reader = cx.new(|cx| ReaderView::new(book.id, book.path, book.title, engine, library, window, cx));
        let sub = cx.subscribe_in(&reader, window, |this, _, ev: &ReaderEvent, window, cx| match ev {
            ReaderEvent::Close => this.close_book(window, cx),
            ReaderEvent::ToggleTheme => this.toggle_theme(window, cx),
        });
        self.reader = Some((reader, sub));
        cx.notify();
    }

    fn close_book(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((reader, _)) = self.reader.take() {
            reader.update(cx, |r, cx| {
                r.shutdown(cx);
                r.release_images(window);
            });
        }
        window.set_window_title("Bookshelf");
        self.home.update(cx, |h, cx| h.focus(window, cx));
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = !cx.theme().is_dark();
        Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, Some(window), cx);
        self.settings.dark = Some(dark);
        self.settings.save();
        window.refresh();
    }
}

impl Render for AppView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div().size_full().bg(p.bg).child(match &self.reader {
            Some((reader, _)) => reader.clone().into_any_element(),
            None => self.home.clone().into_any_element(),
        })
    }
}

use gpui_kit::component::ActiveTheme;

/// Shown when the PDFium library could not be loaded.
pub struct MissingEngineView {
    pub message: String,
}

impl Render for MissingEngineView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(p.bg)
            .text_color(p.text)
            .child(gpui_kit::component::TitleBar::new())
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("PDF engine not found"))
            .child(div().max_w(px(520.)).text_center().text_sm().text_color(p.muted).child(
                "Bookshelf uses PDFium to render books. Run ./scripts/fetch-pdfium.sh in the project \
                 folder (or place libpdfium.so next to the executable) and start the app again.",
            ))
            .child(div().max_w(px(520.)).text_xs().text_color(p.faint).child(self.message.clone()))
    }
}
