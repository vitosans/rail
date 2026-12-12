//! Rich rows keep adjacent pictures, text, paint and their positions in the stored body.

use std::collections::HashSet;
use std::sync::Arc;

use image::DynamicImage;

use super::super::lines::{LineKind, ReaderLine, Tone};
use super::super::pictures::{DecodedPicture, Picture, Pictures, Source};
use super::{Placing, from_html, lines};

pub(super) fn render(html: &str, width: usize, pictures: &Pictures) -> Vec<ReaderLine> {
    let body = from_html(html);
    let placing = Placing {
        states: pictures,
        font: (8, 16),
        message_id: 7,
        remote_hint: None,
    };
    let mut rows = Vec::new();
    lines(&mut rows, 0, &body, &HashSet::new(), width, Some(&placing));
    rows
}

pub(super) fn picture_starts(line: &ReaderLine) -> Vec<usize> {
    match line.kind {
        LineKind::Picture {
            picture, row: 0, ..
        } => vec![picture],
        _ => line
            .images
            .iter()
            .filter(|p| p.row == 0)
            .map(|p| p.picture)
            .collect(),
    }
}

#[test]
fn two_pictures_and_text_share_a_wide_row_and_stack_in_order() {
    let html = concat!(
        "<table><tr><td><img src='cid:logo'></td>",
        "<td><img src='cid:avatar'></td><td>Today</td></tr></table>"
    );
    let pictures = ["logo", "avatar"]
        .map(|id| {
            let image = DynamicImage::new_rgba8(32, 32);
            let decoded = DecodedPicture {
                image,
                natural: (32, 32),
            };
            (
                (7, Source::Inline(id.into())),
                Picture::Ready(Arc::new(decoded)),
            )
        })
        .into();
    for width in [90, 150] {
        let rows = render(html, width, &pictures);
        let title = rows.iter().find(|r| r.text().contains("Today")).unwrap();
        assert_eq!(picture_starts(title), [0, 1]);
        let (logo, avatar) = (&title.images[0], &title.images[1]);
        assert!(logo.x + logo.cols <= avatar.x);
        assert!(usize::from(avatar.x + avatar.cols) <= title.text().find("Today").unwrap());
        assert!(
            rows.iter()
                .any(|r| r.images.len() == 2 && r.images.iter().all(|p| p.row == 1))
        );
    }
    let rows = render(html, 14, &pictures);
    let start = |picture| {
        rows.iter()
            .position(|r| picture_starts(r).contains(&picture))
            .unwrap()
    };
    let text = rows
        .iter()
        .position(|r| r.text().contains("Today"))
        .unwrap();
    assert!(start(0) < start(1) && start(1) < text);
}

#[test]
fn a_banner_fills_the_cell_while_its_link_has_its_own_paint_and_marker() {
    let html = concat!(
        "<table><tr><td bgcolor='#123456'>Weekly ",
        "<a href='https://example.org' style='background-color:#fedcba'>Open</a>",
        "</td></tr></table>"
    );
    let rows = render(html, 90, &Pictures::new());
    let row = rows.iter().find(|r| r.text().contains("Weekly")).unwrap();
    assert!(row.fills.contains(&(0, 90, [0x12, 0x34, 0x56])));
    assert!(row.text().contains("Open[1]"));
    assert!(row.segments().iter().any(|(text, tone)| {
        text.contains("Open")
            && matches!(tone, Tone::Rich(style) if style.link && style.background == Some([0xfe, 0xdc, 0xba]))
    }));
    assert!(row.fills.iter().all(|(_, _, bg)| bg != &[0xfe, 0xdc, 0xba]));
}

#[test]
fn nested_row_background_stops_before_the_next_cell_in_wide_and_stacked_layouts() {
    let html = concat!(
        "<table><tr><td><table><tr><td bgcolor=red>Alert<br><br>Details</td></tr>",
        "<tr><td>Body</td></tr></table></td><td bgcolor=red>Badge</td></tr></table>"
    );
    let red = Some([255, 0, 0]);
    for width in [90, 150, 14] {
        let rows = render(html, width, &Pictures::new());
        let row = |word: &str| rows.iter().position(|r| r.text().contains(word)).unwrap();
        let (alert, details, body) = (row("Alert"), row("Details"), row("Body"));
        assert!(alert + 1 < details && details + 1 < body);
        let paint = |y: usize, x: u16| {
            rows[y]
                .fills
                .iter()
                .find_map(|&(start, len, color)| (start..start + len).contains(&x).then_some(color))
        };
        for y in alert..=body {
            let nested = if y <= details { red } else { None };
            assert_eq!(paint(y, 0), nested, "width {width}, row {y}");
            if width >= 90 {
                let gutter = (width as u16 - 2) / 2;
                assert_eq!(paint(y, gutter - 1), nested);
                assert_eq!(paint(y, gutter), nested);
                assert_eq!(paint(y, gutter + 1), nested);
                assert_eq!(paint(y, gutter + 2), red);
            } else {
                assert_eq!(paint(y, width as u16 - 1), nested);
            }
        }
    }
}

#[test]
fn nested_row_background_paints_every_picture_row_and_restores_outer_padding() {
    let html = concat!(
        "<table><tr><td bgcolor=navy><table><tr><td bgcolor=red><img src='cid:logo'>",
        "</td></tr></table></td><td>One<br>Two<br>Three<br>Four</td></tr></table>"
    );
    let decoded = DecodedPicture {
        image: DynamicImage::new_rgba8(32, 32),
        natural: (32, 32),
    };
    let pictures = [(
        (7, Source::Inline("logo".into())),
        Picture::Ready(Arc::new(decoded)),
    )]
    .into();
    for width in [90, 14] {
        let rows = render(html, width, &pictures);
        let mut painted_picture_rows = 0;
        for row in &rows {
            if matches!(row.kind, LineKind::Picture { .. }) || !row.images.is_empty() {
                assert!(
                    row.fills
                        .iter()
                        .any(|&(x, _, bg)| x == 0 && bg == [255, 0, 0])
                );
                painted_picture_rows += 1;
            }
        }
        assert_eq!(painted_picture_rows, 2);
        let last = rows.iter().find(|r| r.text().contains("Four")).unwrap();
        if width == 90 {
            assert!(
                last.fills
                    .iter()
                    .any(|&(x, _, bg)| x == 0 && bg == [0, 0, 128])
            );
        } else {
            assert!(last.fills.is_empty());
        }
    }
}

#[test]
fn an_unloaded_picture_without_alt_occupies_no_column() {
    let html = concat!(
        "<table><tr><td><img src='https://example.org/blank'></td>",
        "<td>Visible caption</td></tr></table>",
    );
    let rows = render(html, 80, &Pictures::new());
    assert_eq!(
        rows.iter().map(ReaderLine::text).collect::<Vec<_>>(),
        ["Visible caption"]
    );
}

#[test]
fn a_hidden_preheader_consumes_stored_lines_without_displaying_blank_rows() {
    let html = "<div style='display:none'>Preview<br>more preview</div><div>Visible title</div>";
    let body = from_html(html);
    let stored: String = body.runs.iter().map(|r| r.text.as_str()).collect();
    let source = stored
        .lines()
        .position(|l| l.contains("Visible title"))
        .unwrap();
    assert!(source > 0);
    let rows = render(html, 90, &Pictures::new());
    assert_eq!(rows[0].text(), "Visible title");
    assert!(rows[0].draws_source(source));
    assert!(!rows[0].draws_source(0));
}

#[test]
fn empty_table_cells_do_not_make_a_sparse_grid() {
    let html = format!(
        "<table><tr><td>First</td>{}<td>Last</td></tr></table>",
        "<td></td>".repeat(100)
    );
    let wide = render(&html, 90, &Pictures::new());
    assert_eq!(wide.len(), 1);
    assert!(wide[0].text().contains("First") && wide[0].text().contains("Last"));
    assert!(crate::tui::text::width(wide[0].text()) <= 90);

    for width in [0, 1] {
        let narrow = render(&html, width, &Pictures::new());
        let text: String = narrow.iter().map(ReaderLine::text).collect();
        assert_eq!(text, "FirstLast");
    }
}

#[test]
fn no_break_space_spacer_cells_beside_content_take_no_column() {
    let text = |html: &str, width| -> Vec<String> {
        render(html, width, &Pictures::new())
            .iter()
            .map(|r| r.text().to_string())
            .collect()
    };
    let plain = "<table><tr><td>Left story</td><td>Right story</td></tr></table>";
    let spaced = "<table><tr><td>Left story</td><td>&nbsp;</td><td>Right story</td></tr></table>";
    let framed = concat!(
        "<table><tr><td>&nbsp;</td><td>Left story</td><td>&#160;</td>",
        "<td>Right story</td><td>&nbsp;</td></tr></table>"
    );
    let wide = text(spaced, 90);
    assert_eq!(wide.len(), 1);
    let at = wide[0].find("Right story").unwrap();
    assert_eq!(crate::tui::text::width(&wide[0][..at]), 46);
    assert_eq!(wide, text(plain, 90));
    let narrow = text(framed, 80);
    assert_eq!(narrow.len(), 1);
    assert!(narrow[0].contains("Left story") && narrow[0].contains("Right story"));
    assert_eq!(narrow, text(plain, 80));
}

/// Spacer cells padded with invisible characters (zero-width and format characters, the
/// combining grapheme joiner) take no column beside content, as `&nbsp;` alone does; nor does
/// such padding between two cells.
#[test]
fn invisible_spacer_cells_beside_content_take_no_column() {
    let text = |html: &str| -> Vec<String> {
        render(html, 90, &Pictures::new())
            .iter()
            .map(|r| r.text().to_string())
            .collect()
    };
    let plain = text("<table><tr><td>Left story</td><td>Right story</td></tr></table>");
    for spacer in ["&zwnj;", "&#8203;&nbsp;", "&#847;", "&#847;&zwnj;&nbsp;"] {
        let html = format!(
            "<table><tr><td>Left story</td><td>{spacer}</td><td>Right story</td></tr></table>"
        );
        let wide = text(&html);
        assert_eq!(wide.len(), 1, "{spacer}: {wide:?}");
        let at = wide[0].find("Right story").unwrap();
        assert_eq!(crate::tui::text::width(&wide[0][..at]), 46, "{spacer}");
        assert_eq!(wide, plain, "{spacer}");
    }
    let between = "<table><tr><td>Left story</td>&#847;<td>Right story</td></tr></table>";
    assert_eq!(text(between), plain);
}

pub(super) const RED: [u8; 3] = [0xcc, 0, 0];

/// A painted spacer beside content is an accent bar: one column of its paint, then the gutter,
/// with the content taking the rest of the row rather than an equal share of it. However much
/// padding the spacer holds, the bar is as tall as the content beside it.
#[test]
fn a_painted_spacer_beside_content_is_a_one_column_bar() {
    let story = "A story long enough to need more than half of a ninety column row";
    for (spacer, width) in [
        ("&nbsp;", 90_u16),
        ("&nbsp;", 150),
        ("&nbsp; &nbsp;<br>&nbsp;", 90),
    ] {
        let html = format!(
            "<table><tr><td bgcolor=#cc0000 width=4>{spacer}</td><td>{story}</td></tr></table>"
        );
        let rows = render(&html, usize::from(width), &Pictures::new());
        let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
        assert_eq!(rows.len(), 1, "{spacer} {width}: {texts:?}");
        let at = rows[0].text().find(story).unwrap();
        assert_eq!(
            crate::tui::text::width(&rows[0].text()[..at]),
            3,
            "{spacer} {width}"
        );
        let mut painted = vec![None; usize::from(width)];
        painted[0] = Some(RED);
        assert_eq!(
            paints(&rows[0], width),
            painted,
            "{spacer} {width}: {:?}",
            rows[0].fills
        );
    }
}

/// A painted spacer between two cells is a bar between their columns, each beyond a gutter.
#[test]
fn a_painted_spacer_between_cells_is_a_bar_between_their_columns() {
    let html = concat!(
        "<table><tr><td>Left story</td><td bgcolor=#cc0000>&nbsp;</td>",
        "<td>Right story</td></tr></table>"
    );
    for (width, bar, right) in [(90_u16, 44, 47), (150, 74, 77)] {
        let rows = render(html, usize::from(width), &Pictures::new());
        let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
        assert_eq!(rows.len(), 1, "{width}: {texts:?}");
        let text = rows[0].text();
        assert!(text.starts_with("Left story"), "{width}: {text:?}");
        let at = text.find("Right story").unwrap();
        assert_eq!(crate::tui::text::width(&text[..at]), right, "{width}");
        let mut painted = vec![None; usize::from(width)];
        painted[bar] = Some(RED);
        assert_eq!(
            paints(&rows[0], width),
            painted,
            "{width}: {:?}",
            rows[0].fills
        );
    }
}

/// Beside cells of pictures only, the room they leave widens the first picture's column, never
/// the bar.
#[test]
fn a_bar_beside_a_picture_keeps_its_one_column() {
    let html =
        "<table><tr><td bgcolor=#cc0000>&nbsp;</td><td><img src='cid:logo'></td></tr></table>";
    let rows = render(html, 90, &Pictures::new());
    let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
    assert_eq!(texts, ["   [image]"]);
    let mut painted = vec![None; 90];
    painted[0] = Some(RED);
    assert_eq!(paints(&rows[0], 90), painted, "{:?}", rows[0].fills);
}

/// Too narrow for columns, a row stacks and its accent bar is not drawn: no line and no paint
/// of its own. The bar and one column of content fit side by side from 19 columns.
#[test]
fn a_stacked_row_draws_no_accent_bar() {
    type Drawn = Vec<(String, Vec<(u16, u16, [u8; 3])>)>;
    let drawn = |html: &str, width| -> Drawn {
        render(html, width, &Pictures::new())
            .iter()
            .map(|r| (r.text().to_string(), r.fills.clone()))
            .collect()
    };
    let between = concat!(
        "<table><tr><td>Left story</td><td bgcolor=#cc0000>&nbsp;</td>",
        "<td>Right story</td></tr></table>"
    );
    let plain = "<table><tr><td>Left story</td><td>Right story</td></tr></table>";
    for width in [0, 1, 20] {
        assert_eq!(drawn(between, width), drawn(plain, width), "{width}");
    }
    let beside = "<table><tr><td bgcolor=#cc0000>&nbsp;</td><td>Story</td></tr></table>";
    let alone = "<table><tr><td>Story</td></tr></table>";
    for width in [0, 1, 18] {
        assert_eq!(drawn(beside, width), drawn(alone, width), "{width}");
    }
    let fits = render(beside, 19, &Pictures::new());
    assert_eq!(
        fits[0].text().find("Story"),
        Some(3),
        "{:?}",
        fits[0].text()
    );
    assert_eq!(paints(&fits[0], 3), [Some(RED), None, None]);
}

/// A bar never stacks a row whose content fits side by side: where the bar does not fit as
/// well, it is dropped and the cells are composed as they are without it.
#[test]
fn a_bar_that_does_not_fit_is_dropped_rather_than_stacking_the_row() {
    let between = concat!(
        "<table><tr><td>Left story</td><td bgcolor=#cc0000>&nbsp;</td>",
        "<td>Right story</td></tr></table>"
    );
    let plain = "<table><tr><td>Left story</td><td>Right story</td></tr></table>";
    for width in [34, 35, 36] {
        let rows = drawn(between, width);
        assert_eq!(rows.len(), 1, "{width}: {rows:?}");
        assert_eq!(rows, drawn(plain, width), "{width}");
    }
    let rows = drawn(between, 37);
    let mut painted = vec![None; 37];
    painted[18] = Some(RED);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let at = rows[0].0.find("Right story").unwrap();
    assert_eq!(crate::tui::text::width(&rows[0].0[..at]), 21, "{rows:?}");
    assert_eq!(rows[0].1, painted);
}

pub(super) const WHITE: [u8; 3] = [0xff; 3];

/// Each line's text and the paint of each of its first `width` columns.
fn drawn(html: &str, width: u16) -> Vec<(String, Vec<Option<[u8; 3]>>)> {
    render(html, usize::from(width), &Pictures::new())
        .iter()
        .map(|r| (r.text().to_string(), paints(r, width)))
        .collect()
}

/// A spacer painted only by its table or row, as the content beside it is, takes no column:
/// the row is drawn as the same painted row without its spacers.
#[test]
fn a_spacer_painted_by_its_table_or_row_takes_no_column() {
    let plain = "<td>Left story</td><td>Right story</td>";
    let spaced = "<td>Left story</td><td>&nbsp;</td><td>Right story</td>";
    let framed = concat!(
        "<td>&nbsp;</td><td>Left story</td><td>&#160;</td>",
        "<td>Right story</td><td>&nbsp;</td>"
    );
    let tables: [fn(&str) -> String; 2] = [
        |row| format!("<table bgcolor='#ffffff'><tr>{row}</tr></table>"),
        |row| format!("<table><tr bgcolor='#ffffff'>{row}</tr></table>"),
    ];
    for table in tables {
        for width in [90, 80, 40, 150] {
            let expected = drawn(&table(plain), width);
            assert_eq!(expected[0].1[0], Some(WHITE), "{width}");
            for row in [framed, spaced] {
                let html = table(row);
                assert_eq!(drawn(&html, width), expected, "{html} {width}");
            }
        }
    }
}

/// A spacer painted as the content beside it takes no column, in a painted table or a row
/// nested in a painted cell; one painted otherwise than both its neighbours is still a bar.
#[test]
fn only_a_spacer_painted_unlike_the_content_beside_it_is_a_bar() {
    let grey = |row: &str| format!("<table bgcolor=#eeeeee><tr>{row}</tr></table>");
    let outer = |row: &str| {
        format!(
            "<table><tr><td bgcolor=#232023><table><tr>{row}</tr></table></td>\
             <td>Side</td></tr></table>"
        )
    };
    for (wrap, name) in [
        (&outer as &dyn Fn(&str) -> String, "outer"),
        (&grey, "grey"),
    ] {
        for width in [90, 150] {
            let spaced = drawn(&wrap("<td>&nbsp;</td><td>Story</td>"), width);
            assert_eq!(
                spaced,
                drawn(&wrap("<td>Story</td>"), width),
                "{name} {width}"
            );
        }
    }
    let either = grey("<td>Left story</td><td>&nbsp;</td><td bgcolor=#cc0000>Right story</td>");
    let without = grey("<td>Left story</td><td bgcolor=#cc0000>Right story</td>");
    assert_eq!(drawn(&either, 90), drawn(&without, 90));
    // Beside a cell opening with a nested row, the spacer is compared with that cell's paint.
    let red_row = "<table><tr><td bgcolor=#cc0000>A</td><td bgcolor=#cc0000>B</td></tr></table>";
    let holding = grey(&format!("<td>&nbsp;</td><td>{red_row}</td>"));
    assert_eq!(
        drawn(&holding, 90),
        drawn(&grey(&format!("<td>{red_row}</td>")), 90)
    );

    let accent = drawn(&grey("<td bgcolor=#cc0000>&nbsp;</td><td>Story</td>"), 90);
    let mut painted = vec![Some([0xee; 3]); 90];
    painted[0] = Some(RED);
    painted[1..3].fill(None);
    assert_eq!(accent, [("   Story".to_string(), painted)]);
}

/// A row made only of spacer cells keeps its line, so a painted band stays.
#[test]
fn a_painted_spacer_row_keeps_its_band() {
    let html = concat!(
        "<table><tr><td bgcolor='#123456'>&nbsp;</td></tr>",
        "<tr><td bgcolor='#654321'>Title</td></tr></table>"
    );
    let rows = render(html, 40, &Pictures::new());
    let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
    assert_eq!(rows[0].text(), "\u{a0}", "{texts:?}");
    assert!(rows[0].fills.contains(&(0, 40, [0x12, 0x34, 0x56])));
    let title = rows.iter().find(|r| r.text().contains("Title")).unwrap();
    assert!(title.fills.contains(&(0, 40, [0x65, 0x43, 0x21])));
}

/// A blank line ending a painted cell is part of that cell, as a browser draws the cell's last
/// empty line in its paint, though the next row is unpainted.
#[test]
fn a_blank_line_ending_a_painted_cell_keeps_its_paint() {
    let html = concat!(
        "<table><tr><td bgcolor='#123456'>Title<br><br></td></tr>",
        "<tr><td>Body</td></tr></table>"
    );
    for width in [40_u16, 90] {
        let rows = render(html, usize::from(width), &Pictures::new());
        let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
        assert_eq!(texts, ["Title", "", "Body"], "{width}");
        for row in &rows[..2] {
            assert!(
                row.fills.contains(&(0, width, [0x12, 0x34, 0x56])),
                "{width}: {:?}",
                row.fills
            );
        }
        assert!(rows[2].fills.is_empty(), "{width}: {:?}", rows[2].fills);
    }
}

/// The paint of each of the first `width` columns, the last fill over it winning as in the view.
pub(super) fn paints(line: &ReaderLine, width: u16) -> Vec<Option<[u8; 3]>> {
    (0..width)
        .map(|x| {
            line.fills
                .iter()
                .rev()
                .find(|&&(from, cols, _)| (from..from.saturating_add(cols)).contains(&x))
                .map(|&(_, _, color)| color)
        })
        .collect()
}

#[test]
fn a_shared_row_draws_only_its_cells_stored_lines() {
    let html = "<table><tr><td>First<br>Middle<br>Last</td><td>Next<br>Final</td></tr></table>";
    let body = from_html(html);
    let stored: String = body.runs.iter().map(|r| r.text.as_str()).collect();
    let source = |word| stored.lines().position(|l| l.contains(word)).unwrap();
    let rows = render(html, 90, &Pictures::new());
    let row = rows.iter().find(|r| r.text().contains("First")).unwrap();
    assert!(row.text().contains("Next"));
    assert!(row.draws_source(source("First")) && row.draws_source(source("Next")));
    assert!(!row.draws_source(source("Middle")));
}
