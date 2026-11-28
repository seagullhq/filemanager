//! The colours of the window: those of Windows 11, with a chosen accent.

use windows_reactor::{Brush, Color};

use crate::settings::Accent;

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Color,
    pub foreground: Color,
    pub muted: Color,
    pub border: Color,
    pub input: Color,
    pub secondary: Color,
    /// Under the pointer.
    pub hover: Color,
    /// A selected row.
    pub active: Color,
    /// The shown folder of the sidebar.
    pub sidebar_active: Color,
    /// The active tab and the bars joined to it.
    pub bar: Color,
    pub title_bar: Color,
    pub accent: Color,
    pub red: Color,
    pub green: Color,
    pub yellow: Color,
    pub magenta: Color,
    pub cyan: Color,
}

const fn rgb(value: u32) -> Color {
    Color::rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub fn brush(color: Color) -> Brush {
    Brush::from(color)
}

impl Palette {
    pub fn new(dark: bool, accent: Accent) -> Self {
        // The accent on light and on dark backgrounds.
        let (on_light, on_dark) = match accent {
            Accent::Blue => (0x005fb8, 0x60cdff),
            Accent::Purple => (0x744da9, 0xc7a6ff),
            Accent::Green => (0x0f7b0f, 0x6ccb5f),
            Accent::Orange => (0xb4480a, 0xffa066),
            Accent::Pink => (0xbf0077, 0xff8fd0),
        };
        if dark {
            Self {
                background: rgb(0x202020),
                foreground: rgb(0xffffff),
                muted: rgb(0xc5c5c5),
                border: rgb(0x353535),
                input: rgb(0x454545),
                secondary: rgb(0x2d2d2d),
                hover: Color::argb(0x0d, 255, 255, 255),
                active: Color::argb(0x17, 255, 255, 255),
                sidebar_active: Color::argb(0x14, 255, 255, 255),
                bar: rgb(0x2c2c2c),
                title_bar: rgb(0x1a1a1a),
                accent: rgb(on_dark),
                red: rgb(0xff99a4),
                green: rgb(0x6ccb5f),
                yellow: rgb(0xffd666),
                magenta: rgb(0xc3a1ff),
                cyan: rgb(0x5fd9d9),
            }
        } else {
            Self {
                background: rgb(0xfcfcfc),
                foreground: rgb(0x1a1a1a),
                muted: rgb(0x5f5f5f),
                border: rgb(0xe5e5e5),
                input: rgb(0xd6d6d6),
                secondary: rgb(0xf3f3f3),
                hover: Color::argb(0x0a, 0, 0, 0),
                active: Color::argb(0x12, 0, 0, 0),
                sidebar_active: Color::argb(0x0f, 0, 0, 0),
                bar: rgb(0xf9f9f9),
                title_bar: rgb(0xebebeb),
                accent: rgb(on_light),
                red: rgb(0xc42b1c),
                green: rgb(0x0f7b0f),
                yellow: rgb(0xa76f00),
                magenta: rgb(0x8764b8),
                cyan: rgb(0x038387),
            }
        }
    }
}
