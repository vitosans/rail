//! Drawing the reader: its lines from the scroll offset (the title block first, so a long
//! newest message scrolls the subject away), each segment in its tone's style and the cursor
//! line highlighted, and (where the terminal supports them) the link markers as OSC 8
//! hyperlinks.

use std::num::NonZeroU16;

use ratatui::Frame;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui_image::sliced::{SignedPosition, SlicedImage};

use super::lines::RowPicture;
use super::picture_protocols::PictureProtocol;
use super::{LineKind, Reader, ReaderLine, Tone};
use crate::tui::screens::mail::visible_offset;
use crate::tui::text::{markers, osc8, safe_link, width};
use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

mod colors;
use colors::{rgb, sender_colors};

#[cfg(test)]
mod picture_tests;

/// A segment's style in `tone`; `badge` is the account's colour.
fn style(tone: Tone, theme: &Theme, badge: Color, depth: ColorDepth) -> Style {
    match tone {
        Tone::Plain => theme.text,
        Tone::Strong => theme.text.add_modifier(Modifier::BOLD),
        Tone::Muted => theme.muted,
        Tone::Quote => theme.muted.add_modifier(Modifier::ITALIC),
        Tone::Error => theme.error,
        Tone::Accent => theme.accent.add_modifier(Modifier::BOLD),
        Tone::Badge => Style::new().fg(Color::Black).bg(badge),
        Tone::Number => number(theme),
        Tone::Rich(look) => rich(look, theme, depth),
    }
}

/// An HTML body's stretch: quoted text as a plain body's quotes, then bold, italic and
/// underlined (a link) on top.
fn rich(look: rail_core::provider::html::Style, theme: &Theme, depth: ColorDepth) -> Style {
    let mut style = if look.quote {
        theme.muted.add_modifier(Modifier::ITALIC)
    } else {
        theme.text
    };
    for (on, modifier) in [
        (look.strong, Modifier::BOLD),
        (look.emphasis, Modifier::ITALIC),
        (look.link, Modifier::UNDERLINED),
    ] {
        if on {
            style = style.add_modifier(modifier);
        }
    }
    sender_colors(style, theme, look, depth)
}

/// A card number's box: the theme's text colour on its border colour (a grey box in the
/// default theme).
fn number(theme: &Theme) -> Style {
    let style = theme
        .border
        .fg
        .map_or(Style::new(), |bg| Style::new().bg(bg));
    theme.text.fg.map_or(style, |fg| style.fg(fg))
}

/// `line` as drawn: each segment in its tone's style, or, on the cursor row, every segment and
/// the row itself in `theme.selected`.
fn styled(
    line: &ReaderLine,
    theme: &Theme,
    badge: Color,
    cursor: bool,
    depth: ColorDepth,
) -> Line<'static> {
    let mut column = 0;
    let spans: Vec<Span<'static>> = line
        .segments()
        .iter()
        .map(|(text, tone)| {
            let style = if cursor {
                theme.selected
            } else if depth == ColorDepth::TrueColor && !line.fills.is_empty() {
                // The last fill wins, as in `paint_fills`: a nested cell lies over its column.
                let background = line.fills.iter().rev().find_map(|&(x, cols, color)| {
                    (usize::from(x)..usize::from(x) + usize::from(cols))
                        .contains(&column)
                        .then_some(color)
                });
                column += width(text);
                cell_style(text, *tone, theme, badge, background)
            } else {
                style(*tone, theme, badge, depth)
            };
            Span::styled(text.clone(), style)
        })
        .collect();
    let row = if cursor { theme.selected } else { Style::new() };
    Line::from(spans).style(row)
}

/// Padding can cross several cell backgrounds and the gutter. Its spaces let each fill show
/// through. Placeholders and other reader-supplied text use legible ink on the cell colour.
fn cell_style(
    text: &str,
    tone: Tone,
    theme: &Theme,
    badge: Color,
    background: Option<[u8; 3]>,
) -> Style {
    if tone == Tone::Plain && text.bytes().all(|byte| byte == b' ') {
        return Style::new();
    }
    if let Tone::Rich(mut look) = tone {
        look.background = look.background.or(background);
        return rich(look, theme, ColorDepth::TrueColor);
    }
    let base = style(tone, theme, badge, ColorDepth::TrueColor);
    let look = rail_core::provider::html::Style {
        background,
        ..rail_core::provider::html::Style::PLAIN
    };
    sender_colors(base, theme, look, ColorDepth::TrueColor)
}

/// Paint the part of each cell extending beyond its text without storing padding in body lines.
fn paint_fills(buffer: &mut Buffer, area: Rect, row: u16, line: &ReaderLine) {
    for &(x, width, color) in &line.fills {
        let width = width.min(area.width.saturating_sub(x));
        if width > 0 {
            let rect = Rect::new(
                area.x.saturating_add(x),
                area.y.saturating_add(row),
                width,
                1,
            );
            buffer.set_style(rect, Style::new().bg(rgb(color)));
        }
    }
}

impl Reader {
    /// The lines in `area` from the scroll offset, the cursor line highlighted while
    /// `focused`, and the link markers as OSC 8 hyperlinks when `hyperlinks`.
    pub fn render(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        hyperlinks: bool,
        focused: bool,
        depth: ColorDepth,
    ) {
        self.size.set((area.width, area.height));
        let lines = self.lines(area.width);
        let height = usize::from(area.height);
        let scroll = visible_offset(self.scroll, self.cursor, height);
        let badge = self.account.color(theme);
        let visible = &lines[scroll.min(lines.len())..];
        let shown: Vec<Line> = visible
            .iter()
            .take(height)
            .enumerate()
            .map(|(row, line)| {
                let cursor = focused && row + scroll == self.cursor;
                if cursor && !line.fills.is_empty() {
                    let rect = Rect::new(area.x, area.y.saturating_add(row as u16), area.width, 1);
                    frame.buffer_mut().set_style(rect, theme.selected);
                } else if depth == ColorDepth::TrueColor {
                    paint_fills(frame.buffer_mut(), area, row as u16, line);
                }
                styled(line, theme, badge, cursor, depth)
            })
            .collect();
        frame.render_widget(Paragraph::new(shown), area);
        self.draw_pictures(frame, area, &lines, scroll);
        if hyperlinks {
            self.link_cells(frame.buffer_mut(), area, visible);
        }
    }

    /// Each picture with a row in view, once, over the rows its lines keep for it: from above
    /// the area when its top has scrolled away, so only its visible slices are drawn.
    fn draw_pictures(&self, frame: &mut Frame, area: Rect, lines: &[ReaderLine], scroll: usize) {
        self.begin_picture_frame();
        let visible = lines.iter().skip(scroll).take(usize::from(area.height));
        for (screen_row, line) in visible.enumerate() {
            let Some(message) = line.kind.message() else {
                continue;
            };
            for image in line.pictures() {
                self.draw_picture(frame, area, screen_row as u16, message, image);
            }
        }
    }

    fn draw_picture(
        &self,
        frame: &mut Frame,
        area: Rect,
        screen_row: u16,
        message: usize,
        image: RowPicture,
    ) {
        // Render once, on the first visible row of each picture. A scroll can expose its middle.
        if (image.row != 0 && screen_row != 0) || image.x >= area.width {
            return;
        }
        let viewport = Rect::new(
            area.x.saturating_add(image.x),
            area.y.saturating_add(screen_row),
            image.cols.min(area.width - image.x),
            image
                .rows
                .saturating_sub(image.row)
                .min(area.height - screen_row),
        );
        if viewport.is_empty() {
            return;
        }
        let Some(encoded) = self.protocol(message, image.picture, image.cols, image.rows) else {
            return;
        };
        let Ok(row) = i16::try_from(image.row) else {
            return;
        };
        match encoded {
            PictureProtocol::Classic(bitmap) => self.place_classic_picture(bitmap, viewport, -row),
            PictureProtocol::Sliced(protocol) => frame.render_widget(
                SlicedImage::new(protocol, SignedPosition { x: 0, y: -row }),
                viewport,
            ),
        }
    }

    /// Turn each marker of a visible body line into an OSC 8 hyperlink: the marker's first
    /// cell carries the whole sequence and claims the marker's width, so the diff writes it raw
    /// and skips the cells it covers. Only addresses `safe_link` accepts.
    fn link_cells(&self, buffer: &mut Buffer, area: Rect, visible: &[ReaderLine]) {
        for (row, line) in visible.iter().take(usize::from(area.height)).enumerate() {
            let message = match line.kind {
                LineKind::Body { message } | LineKind::Quote { message, .. } => message,
                _ => continue,
            };
            let Some(links) = self.detail.messages.get(message).map(|m| &m.links) else {
                continue;
            };
            for marker in markers(line.text(), links.len()) {
                let Some(url) = links.get(marker.number - 1).and_then(|a| safe_link(a)) else {
                    continue;
                };
                let (Ok(x), Ok(y), Ok(w)) = (
                    u16::try_from(marker.col),
                    u16::try_from(row),
                    u16::try_from(marker.width),
                ) else {
                    continue;
                };
                if x.saturating_add(w) > area.width {
                    continue;
                }
                let (Some(cell), Some(width)) = (
                    buffer.cell_mut((area.x + x, area.y + y)),
                    NonZeroU16::new(w),
                ) else {
                    continue;
                };
                cell.set_symbol(&osc8(&url, &format!("[{}]", marker.number)));
                cell.set_diff_option(CellDiffOption::ForcedWidth(width));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::screens::reader::ReaderAccount;

    /// A line of `segments`, built as the reader builds them.
    fn line(segments: &[(&str, Tone)]) -> ReaderLine {
        ReaderLine::of(
            LineKind::Note,
            segments
                .iter()
                .map(|(text, tone)| ((*text).to_string(), *tone))
                .collect(),
        )
    }

    #[test]
    fn each_segment_is_drawn_in_its_tone_and_the_cursor_row_is_selected_throughout() {
        let theme = Theme::default();
        let tones = [
            Tone::Plain,
            Tone::Strong,
            Tone::Muted,
            Tone::Quote,
            Tone::Error,
            Tone::Accent,
            Tone::Badge,
            Tone::Number,
        ];
        let segments: Vec<(&str, Tone)> = tones.iter().map(|&tone| ("x", tone)).collect();
        let drawn = styled(
            &line(&segments),
            &theme,
            Color::Yellow,
            false,
            ColorDepth::TrueColor,
        );
        let styles: Vec<Style> = drawn.spans.iter().map(|s| s.style).collect();
        assert_eq!(
            styles,
            [
                theme.text,
                theme.text.add_modifier(Modifier::BOLD),
                theme.muted,
                theme.muted.add_modifier(Modifier::ITALIC),
                theme.error,
                theme.accent.add_modifier(Modifier::BOLD),
                Style::new().fg(Color::Black).bg(Color::Yellow),
                Style::new().bg(Color::DarkGray),
            ]
        );
        assert_eq!(drawn.style, Style::new(), "no row style off the cursor");
        let cursor = styled(
            &line(&segments),
            &theme,
            Color::Yellow,
            true,
            ColorDepth::TrueColor,
        );
        assert!(cursor.spans.iter().all(|s| s.style == theme.selected));
        assert_eq!(cursor.style, theme.selected);
        let text: String = cursor.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "xxxxxxxx");
    }

    #[test]
    fn an_html_stretch_is_bold_italic_or_underlined_over_the_body_or_quote_style() {
        use rail_core::provider::html::Style as Look;
        let theme = Theme::default();
        let strong_link = Look {
            strong: true,
            link: true,
            ..Look::PLAIN
        };
        assert_eq!(
            style(
                Tone::Rich(strong_link),
                &theme,
                Color::Yellow,
                ColorDepth::TrueColor
            ),
            theme
                .text
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        );
        let quoted = Look {
            quote: true,
            emphasis: true,
            ..Look::PLAIN
        };
        assert_eq!(
            style(
                Tone::Rich(quoted),
                &theme,
                Color::Yellow,
                ColorDepth::TrueColor
            ),
            theme.muted.add_modifier(Modifier::ITALIC)
        );
    }

    #[test]
    fn sender_colors_keep_readable_pairs_and_correct_low_contrast_on_both_backgrounds() {
        use rail_core::provider::html::Style as Look;
        let sender = |foreground, background| Look {
            foreground,
            background: Some(background),
            link: true,
            ..Look::PLAIN
        };
        let theme = Theme::default();
        let depth = ColorDepth::TrueColor;
        for (look, expected_fg, expected_bg) in [
            (sender(Some([17, 34, 51]), [255; 3]), [17, 34, 51], [255; 3]),
            (sender(Some([239; 3]), [255; 3]), [0; 3], [255; 3]),
            (sender(Some([32; 3]), [8; 3]), [255; 3], [8; 3]),
            (sender(None, [222, 204, 0]), [0; 3], [222, 204, 0]),
        ] {
            let expected = Style::new()
                .fg(rgb(expected_fg))
                .bg(rgb(expected_bg))
                .add_modifier(Modifier::UNDERLINED);
            assert_eq!(rich(look, &theme, depth), expected);
            let row = line(&[("Read more", Tone::Rich(look))]);
            let selected = styled(&row, &theme, Color::Yellow, true, depth);
            assert_eq!(selected.spans[0].style, theme.selected);
            assert_eq!(
                rich(look, &theme, ColorDepth::Ansi),
                theme.text.add_modifier(Modifier::UNDERLINED)
            );
        }
    }

    #[test]
    fn a_foreground_only_stretch_uses_the_known_theme_background() {
        use rail_core::provider::html::Style as Look;
        let look = Look {
            foreground: Some([0, 30, 60]),
            ..Look::PLAIN
        };
        let theme = Theme {
            text: Style::new().fg(rgb([32; 3])).bg(rgb([255; 3])),
            background: Some(rgb([255; 3])),
            ..Theme::default()
        };
        assert_eq!(
            rich(look, &theme, ColorDepth::TrueColor),
            theme.text.fg(rgb([0, 30, 60]))
        );
        let default = Theme::default();
        assert_eq!(rich(look, &default, ColorDepth::TrueColor), default.text);
    }

    fn dracula() -> Theme {
        use crate::tui::theme::{choice::ThemeChoice, scheme::scheme};
        Theme::from_choice(
            ThemeChoice {
                scheme: scheme("Dracula"),
                ..ThemeChoice::default()
            },
            ColorDepth::TrueColor,
        )
    }

    #[test]
    fn themed_table_padding_and_picture_placeholders_keep_the_cell_background() {
        use crate::tui::screens::reader::{pictures_tests::reader_with_pictures, rich::from_html};
        use ratatui::{Terminal, backend::TestBackend};

        let mut reader = reader_with_pictures(1);
        let html = r##"<table><tr><td bgcolor="#232023"><span style="background-color:#ff6600">Buy</span></td><td bgcolor="#6272a4"><img src="cid:p0@x" alt="Map"></td></tr></table>"##;
        reader.rich_read(4, Some(from_html(html)));
        let theme = dracula();
        let depth = ColorDepth::TrueColor;
        for (cols, rows) in [(90, 24), (150, 40)] {
            let lines = reader.lines(cols);
            let row = lines
                .iter()
                .position(|line| line.text().contains("Buy"))
                .unwrap();
            let right = lines[row].text().find("[image: Map]").unwrap() as u16;
            drop(lines);
            reader.scroll = row;
            reader.cursor = row;
            let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
            let render = |frame: &mut Frame, focused| {
                let area = frame.area();
                frame.buffer_mut().set_style(area, theme.text);
                reader.render(frame, area, &theme, false, focused, depth);
            };
            let frame = terminal.draw(|frame| render(frame, false)).unwrap();
            assert_eq!(frame.buffer[(0, 0)].bg, rgb([255, 102, 0]), "CTA");
            assert_eq!(frame.buffer[(3, 0)].bg, rgb([35, 32, 35]), "cell padding");
            assert_eq!(
                Some(frame.buffer[(right - 1, 0)].bg),
                theme.background,
                "gutter"
            );
            assert_eq!(
                frame.buffer[(right, 0)].bg,
                rgb([98, 114, 164]),
                "placeholder"
            );
            assert_ne!(Some(frame.buffer[(right, 0)].fg), theme.muted.fg);
            let selected = terminal.draw(|frame| render(frame, true)).unwrap();
            assert!((0..cols).all(|x| Some(selected.buffer[(x, 0)].bg) == theme.selected.bg));
        }
    }

    /// A nested cell's paint lies over its painted outer column, under text as under padding.
    #[test]
    fn a_nested_cells_paint_shows_under_its_placeholder_inside_a_painted_column() {
        use crate::tui::screens::reader::{pictures_tests::reader_with_pictures, rich::from_html};
        use ratatui::{Terminal, backend::TestBackend};

        let mut reader = reader_with_pictures(1);
        let html = concat!(
            r##"<table><tr><td bgcolor="#232023">Intro<table><tr><td>Alpha</td>"##,
            r##"<td bgcolor="#6272a4"><img src="cid:p0@x" alt="Map"></td></tr></table></td>"##,
            "<td>Side</td></tr></table>"
        );
        reader.rich_read(4, Some(from_html(html)));
        let theme = dracula();
        for (cols, rows) in [(90, 24), (150, 40)] {
            let lines = reader.lines(cols);
            let row = lines
                .iter()
                .position(|line| line.text().contains("[image: Map]"))
                .unwrap();
            let x = lines[row].text().find("[image: Map]").unwrap() as u16;
            drop(lines);
            reader.scroll = row;
            reader.cursor = row;
            let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
            let frame = terminal
                .draw(|frame| {
                    let area = frame.area();
                    frame.buffer_mut().set_style(area, theme.text);
                    reader.render(frame, area, &theme, false, false, ColorDepth::TrueColor);
                })
                .unwrap();
            assert_eq!(frame.buffer[(0, 0)].bg, rgb([35, 32, 35]), "outer column");
            assert_eq!(frame.buffer[(x - 1, 0)].bg, rgb([35, 32, 35]), "gutter");
            assert_eq!(frame.buffer[(x, 0)].bg, rgb([98, 114, 164]), "placeholder");
        }
    }

    #[test]
    fn the_number_box_is_the_text_colour_on_the_border_colour() {
        let theme = Theme {
            text: Style::new().fg(Color::White),
            border: Style::new().fg(Color::Blue),
            ..Theme::default()
        };
        assert_eq!(
            number(&theme),
            Style::new().fg(Color::White).bg(Color::Blue)
        );
    }

    #[test]
    fn the_badge_takes_the_accounts_own_colour_else_the_themes_by_place() {
        let theme = Theme::default();
        let own = ReaderAccount {
            index: 1,
            color: Some(Color::Yellow),
            badge: "A".into(),
            label: "axon".into(),
        };
        assert_eq!(own.color(&theme), Color::Yellow);
        let by_place = ReaderAccount {
            color: None,
            ..own.clone()
        };
        assert_eq!(
            by_place.color(&theme),
            Color::Magenta,
            "the second account's"
        );
        let gone = ReaderAccount::unknown();
        assert_eq!(
            gone.color, None,
            "nothing of it is drawn, so it has no colour"
        );
        assert!(gone.badge.is_empty() && gone.label.is_empty());
    }
}
