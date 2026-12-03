//! The colours of the window: those of Windows 11, with a chosen accent.

use windows_reactor::{Brush, Color};

use crate::settings::Accent;

pub const SPACE_XS: f64 = 4.0;
pub const SPACE_SM: f64 = 8.0;
pub const SPACE_MD: f64 = 12.0;
pub const SPACE_LG: f64 = 16.0;
pub const SPACE_XL: f64 = 24.0;

pub const RADIUS_SM: f64 = 4.0;
pub const RADIUS_MD: f64 = 6.0;
pub const RADIUS_LG: f64 = 8.0;

pub const CONTROL_HEIGHT_SM: f64 = 28.0;
pub const CONTROL_HEIGHT_MD: f64 = 32.0;
pub const CONTROL_HEIGHT_LG: f64 = 36.0;

#[derive(Clone, Copy)]
pub struct Palette {
    /// Whether this is the dark theme.
    pub dark: bool,
    /// The layer behind the content.
    pub surface: Color,
    /// A raised block on the background.
    pub card: Color,
    /// A card under the pointer.
    pub card_hover: Color,
    /// A faint tint of the accent.
    pub accent_soft: Color,
    /// Text on the accent.
    pub on_accent: Color,
    /// The faintest readable text.
    pub text_tertiary: Color,
    /// A faint separator.
    pub subtle_border: Color,
    pub background: Color,
    pub foreground: Color,
    pub muted: Color,
    pub input: Color,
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
        let accent = rgb(if dark { on_dark } else { on_light });
        let accent_soft = Color::argb(if dark { 0x33 } else { 0x1f }, accent.r, accent.g, accent.b);
        if dark {
            Self {
                dark,
                surface: rgb(0x202020),
                card: rgb(0x2d2d2d),
                card_hover: rgb(0x353535),
                accent_soft,
                on_accent: rgb(0x000000),
                text_tertiary: rgb(0x9e9e9e),
                subtle_border: rgb(0x353535),
                background: rgb(0x242424),
                foreground: rgb(0xffffff),
                muted: rgb(0xc5c5c5),
                input: rgb(0x4a4a4a),
                hover: Color::argb(0x0d, 255, 255, 255),
                active: Color::argb(0x17, 255, 255, 255),
                sidebar_active: Color::argb(0x14, 255, 255, 255),
                bar: rgb(0x2b2b2b),
                title_bar: rgb(0x1a1a1a),
                accent,
                red: rgb(0xff99a4),
                green: rgb(0x6ccb5f),
                yellow: rgb(0xffd666),
                magenta: rgb(0xc3a1ff),
                cyan: rgb(0x5fd9d9),
            }
        } else {
            Self {
                dark,
                surface: rgb(0xf3f3f3),
                card: rgb(0xffffff),
                card_hover: rgb(0xf5f5f5),
                accent_soft,
                on_accent: rgb(0xffffff),
                text_tertiary: rgb(0x6e6e6e),
                subtle_border: rgb(0xe5e5e5),
                background: rgb(0xf9f9f9),
                foreground: rgb(0x1a1a1a),
                muted: rgb(0x5d5d5d),
                input: rgb(0xd1d1d1),
                hover: Color::argb(0x0a, 0, 0, 0),
                active: Color::argb(0x12, 0, 0, 0),
                sidebar_active: Color::argb(0x0f, 0, 0, 0),
                bar: rgb(0xfbfbfb),
                title_bar: rgb(0xe8e8e8),
                accent,
                red: rgb(0xc42b1c),
                green: rgb(0x0f7b0f),
                yellow: rgb(0xa76f00),
                magenta: rgb(0x8764b8),
                cyan: rgb(0x038387),
            }
        }
    }

    /// The colour of a drive's usage bar; `used` is a fraction of its size.
    pub fn usage_color(&self, used: f64) -> Color {
        if used >= 0.9 { self.red } else { self.accent }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCENTS: [Accent; 5] = [
        Accent::Blue,
        Accent::Purple,
        Accent::Green,
        Accent::Orange,
        Accent::Pink,
    ];

    /// `top` painted over the opaque `base`.
    fn over(top: Color, base: Color) -> Color {
        let alpha = f64::from(top.a) / 255.0;
        let mix =
            |t: u8, b: u8| (f64::from(t) * alpha + f64::from(b) * (1.0 - alpha)).round() as u8;
        Color::rgb(mix(top.r, base.r), mix(top.g, base.g), mix(top.b, base.b))
    }

    /// WCAG relative luminance of an opaque colour.
    fn luminance(color: Color) -> f64 {
        let linear = |channel: u8| {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    /// WCAG contrast of `text` over the opaque `base`.
    fn contrast(text: Color, base: Color) -> f64 {
        let a = luminance(over(text, base));
        let b = luminance(base);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_in_every_theme() {
        let mut failures = Vec::new();
        for dark in [false, true] {
            for (index, accent) in ACCENTS.into_iter().enumerate() {
                let p = Palette::new(dark, accent);
                let mut check = |what: &str, text: Color, base: Color, least: f64| {
                    let got = contrast(text, base);
                    if got < least {
                        failures.push(format!(
                            "dark={dark} accent={index} {what}: {got:.2} < {least}"
                        ));
                    }
                };
                let bases = [
                    ("background", p.background),
                    ("surface", p.surface),
                    ("bar", p.bar),
                    ("card", p.card),
                    ("card_hover", p.card_hover),
                ];
                for (name, base) in bases {
                    let soft = over(p.accent_soft, base);
                    for (text_name, text) in [
                        ("foreground", p.foreground),
                        ("muted", p.muted),
                        ("text_tertiary", p.text_tertiary),
                        ("accent", p.accent),
                    ] {
                        check(&format!("{text_name} on {name}"), text, base, 4.5);
                    }
                    check(
                        &format!("foreground on soft {name}"),
                        p.foreground,
                        soft,
                        4.5,
                    );
                    check(&format!("accent on soft {name}"), p.accent, soft, 3.0);
                }
                check("muted on title_bar", p.muted, p.title_bar, 4.5);
                check("on_accent on accent", p.on_accent, p.accent, 4.5);
            }
        }
        assert!(
            failures.is_empty(),
            "{}",
            failures.join(
                "
"
            )
        );
    }

    #[test]
    fn a_nearly_full_drive_is_red() {
        let p = Palette::new(false, Accent::Blue);
        assert!(p.usage_color(0.89) == p.accent);
        assert!(p.usage_color(0.9) == p.red);
    }
}
