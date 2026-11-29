//! Solid colours in an HTML message are scoped to its body. Rail still owns navigation colours.

use rail_core::provider::html;
use ratatui::style::{Color, Style};

use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

pub(super) fn rgb([r, g, b]: [u8; 3]) -> Color {
    Color::Rgb(r, g, b)
}

fn channels(color: Color) -> Option<[u8; 3]> {
    match color {
        Color::Rgb(r, g, b) => Some([r, g, b]),
        _ => None,
    }
}

/// Relative luminance in linear sRGB, used to compare text with the actual painted backdrop.
fn luminance(color: [u8; 3]) -> f64 {
    let [r, g, b] = color.map(|channel| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub(super) fn sender_colors(
    mut style: Style,
    theme: &Theme,
    look: html::Style,
    depth: ColorDepth,
) -> Style {
    if depth == ColorDepth::Ansi || (look.background.is_none() && look.foreground.is_none()) {
        return style;
    }
    let background = look
        .background
        .or_else(|| style.bg.or(theme.background).and_then(channels));
    let Some(background) = background else {
        // The terminal chooses its own background. Keep its foreground paired with it.
        return style;
    };
    if let Some(color) = look.background {
        style = style.bg(rgb(color));
    }
    let light = luminance(background) + 0.05;
    let readable = |color: &[u8; 3]| {
        let ink = luminance(*color) + 0.05;
        light.max(ink) >= 4.5 * light.min(ink)
    };
    let foreground = look
        .foreground
        .filter(readable)
        .or_else(|| style.fg.and_then(channels).filter(readable))
        // Choose the higher-contrast of absolute black and white.
        .unwrap_or_else(|| {
            if light / 0.05 >= 1.05 / light {
                [0; 3]
            } else {
                [255; 3]
            }
        });
    style.fg(rgb(foreground))
}
