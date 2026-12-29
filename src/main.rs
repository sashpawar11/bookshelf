// Hide the console window on Windows release builds.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod engine;
mod library;
mod settings;
mod store;
mod ui;

use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

use crate::engine::Engine;
use crate::settings::Settings;
use crate::ui::app::{AppView, MissingEngineView};

actions!(bookshelf, [Quit]);

/// Find libpdfium: $BOOKSHELF_PDFIUM, next to the executable, the user data
/// dir, the project's vendor dir (dev builds), then the system library path.
fn pdfium_candidates() -> Vec<PathBuf> {
    let name = pdfium_render::prelude::Pdfium::pdfium_platform_library_name();
    let mut out = Vec::new();
    if let Ok(p) = std::env::var("BOOKSHELF_PDFIUM") {
        out.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        out.push(dir.join(&name));
        out.push(dir.join("lib").join(&name));
        out.push(dir.join("../lib/bookshelf").join(&name));
        out.push(dir.join("../lib").join(&name));
    }
    out.push(store::data_dir().join("lib").join(&name));
    out.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/pdfium/lib").join(&name));
    for sys in ["/usr/local/lib", "/usr/lib", "/usr/lib64", "/usr/lib/x86_64-linux-gnu"] {
        out.push(PathBuf::from(sys).join(&name));
    }
    out
}

fn start_engine() -> Result<Engine, String> {
    let mut errors = Vec::new();
    for path in pdfium_candidates() {
        if path.exists() {
            match Engine::start(path) {
                Ok(e) => return Ok(e),
                Err(e) => errors.push(e),
            }
        }
    }
    Err(if errors.is_empty() { "libpdfium was not found in any search location".into() } else { errors.join("; ") })
}

fn main() {
    let engine = start_engine();
    let settings = Settings::load();

    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx: &mut App| {
        gpui_kit::init(cx);
        ui::home::bind_keys(cx);
        ui::reader::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(480.))),
            app_id: Some("bookshelf".into()),
            ..gpui_kit::component::TitleBar::window_options()
        };

        let dark_pref = settings.dark;
        let apply_theme = move |window: &mut Window, cx: &mut App| {
            let dark = dark_pref.unwrap_or(matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ));
            Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, Some(window), cx);
            window.set_window_title("Bookshelf");
        };
        let result = match engine.clone() {
            Ok(engine) => {
                let settings = settings.clone();
                gpui_kit::open_window(options, cx, move |window, cx| {
                    apply_theme(window, cx);
                    cx.new(|cx| AppView::new(engine, settings, window, cx))
                })
                .map(|_| ())
            }
            Err(message) => gpui_kit::open_window(options, cx, move |window, cx| {
                apply_theme(window, cx);
                cx.new(|_| MissingEngineView { message })
            })
            .map(|_| ()),
        };
        result.expect("failed to open window");
        cx.activate(true);
    });
}
