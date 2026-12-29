//! A warm, paper-like palette layered on top of gpui-component's theme.

use gpui_kit::component::ActiveTheme;
use gpui_kit::{App, Hsla, rgb, rgba};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub surface_hover: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,
    /// Background behind PDF pages.
    pub canvas: Hsla,
    pub shelf_top: Hsla,
    pub shelf_bottom: Hsla,
    pub shelf_edge: Hsla,
    pub selection: Hsla,
    pub track: Hsla,
}

pub fn palette(cx: &App) -> Palette {
    if cx.theme().is_dark() {
        Palette {
            dark: true,
            bg: rgb(0x18181b).into(),
            sidebar: rgb(0x141416).into(),
            surface: rgb(0x222226).into(),
            surface_hover: rgb(0x2a2a2f).into(),
            text: rgb(0xeceae6).into(),
            muted: rgb(0xa19d96).into(),
            faint: rgb(0x6b6862).into(),
            border: rgba(0xffffff14).into(),
            accent: rgb(0xe8a25b).into(),
            accent_soft: rgba(0xe8a25b26).into(),
            accent_text: rgb(0x1a1208).into(),
            canvas: rgb(0x0f0f11).into(),
            shelf_top: rgb(0x3d3833).into(),
            shelf_bottom: rgb(0x2b2724).into(),
            shelf_edge: rgba(0x00000080).into(),
            selection: rgba(0x4f8ff066).into(),
            track: rgba(0xffffff1a).into(),
        }
    } else {
        Palette {
            dark: false,
            bg: rgb(0xfaf8f4).into(),
            sidebar: rgb(0xf2eee7).into(),
            surface: rgb(0xffffff).into(),
            surface_hover: rgb(0xf5f1ea).into(),
            text: rgb(0x2b2622).into(),
            muted: rgb(0x7a7168).into(),
            faint: rgb(0xaaa197).into(),
            border: rgba(0x2b26221a).into(),
            accent: rgb(0xb8642a).into(),
            accent_soft: rgba(0xb8642a1f).into(),
            accent_text: rgb(0xffffff).into(),
            canvas: rgb(0xe7e3dc).into(),
            shelf_top: rgb(0xe4dacb).into(),
            shelf_bottom: rgb(0xd3c6b3).into(),
            shelf_edge: rgba(0x5a412433).into(),
            selection: rgba(0x2f6fe055).into(),
            track: rgba(0x2b262214).into(),
        }
    }
}

/// A deterministic, muted colour for generated covers.
pub fn cover_color(seed: &str) -> (Hsla, Hsla) {
    const COLORS: [(u32, u32); 8] = [
        (0x3d5a80, 0x293f5c),
        (0x7d4e57, 0x5a353d),
        (0x4f6d5a, 0x37503f),
        (0x8a6a3b, 0x664c26),
        (0x5b4e7a, 0x3f355a),
        (0x2f6b6b, 0x1f4d4d),
        (0x8c4a3c, 0x663328),
        (0x4a5568, 0x2d3748),
    ];
    let mut h: u32 = 2166136261;
    for b in seed.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    let (a, b) = COLORS[(h as usize) % COLORS.len()];
    (rgb(a).into(), rgb(b).into())
}

pub fn with_alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}
