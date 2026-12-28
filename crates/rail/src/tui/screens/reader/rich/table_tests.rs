//! Rich rows keep adjacent pictures, text, paint and their positions in the stored body.

use std::collections::HashSet;
use std::sync::Arc;

use image::DynamicImage;

use super::super::lines::{LineKind, ReaderLine, Tone};
use super::super::pictures::{DecodedPicture, Picture, Pictures, Source};
use super::{Placing, from_html, lines};

fn render(html: &str, width: usize, pictures: &Pictures) -> Vec<ReaderLine> {
    render_unfolded(html, width, pictures, &HashSet::new())
}

fn render_unfolded(
    html: &str,
    width: usize,
    pictures: &Pictures,
    unfolded: &HashSet<(i64, usize)>,
) -> Vec<ReaderLine> {
    let body = from_html(html);
    let placing = Placing {
        states: pictures,
        font: (8, 16),
        message_id: 7,
        remote_hint: None,
    };
    let mut rows = Vec::new();
    lines(&mut rows, 0, 0, &body, unfolded, width, Some(&placing));
    rows
}

fn picture_starts(line: &ReaderLine) -> Vec<usize> {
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

const QUOTE_ROW: &str = concat!(
    "<table><tr><td>Left cell</td>",
    "<td><blockquote>q1<br>q2<br>q3<br>q4<br>q5</blockquote></td>",
    "<td>Right cell</td></tr></table>"
);

#[test]
fn a_folded_quote_stays_in_its_column_beside_the_other_cells() {
    let rows = render(QUOTE_ROW, 90, &Pictures::new());
    let texts: Vec<&str> = rows.iter().map(ReaderLine::text).collect();
    let fold = rows
        .iter()
        .find(|r| r.text().contains("[5 quoted lines]"))
        .unwrap_or_else(|| panic!("{texts:?}"));
    let at = |word: &str| {
        fold.text()
            .find(word)
            .unwrap_or_else(|| panic!("{texts:?}"))
    };
    let (left, label, right) = (at("Left cell"), at("[5 quoted lines]"), at("Right cell"));
    assert_eq!(left, 0);
    assert!(label >= 16 && right >= label + 16, "{texts:?}");
    assert!(matches!(fold.kind, LineKind::Fold { message: 0, .. }));
    assert!(texts.iter().all(|t| !t.contains("q1")), "{texts:?}");
}

#[test]
fn an_unfolded_quote_in_a_cell_keeps_every_line_in_its_column() {
    let folded = render(QUOTE_ROW, 90, &Pictures::new());
    let fold = folded
        .iter()
        .find(|r| matches!(r.kind, LineKind::Fold { .. }))
        .unwrap();
    let LineKind::Fold { message, block } = fold.kind else {
        unreachable!()
    };
    let column = fold.text().find("[5 quoted lines]").unwrap();
    let open = HashSet::from([(message as i64, block)]);
    let rows = render_unfolded(QUOTE_ROW, 90, &Pictures::new(), &open);
    let first = rows.iter().position(|r| r.text().contains("q1")).unwrap();
    assert!(rows[first].text().starts_with("Left cell"));
    assert!(rows[first].text().contains("Right cell"));
    for (offset, word) in ["q1", "q2", "q3", "q4", "q5"].into_iter().enumerate() {
        let row = &rows[first + offset];
        assert_eq!(row.text().find(word), Some(column), "{:?}", row.text());
        assert_eq!(row.kind, LineKind::Quote { message, block });
    }
}

#[test]
fn a_quote_in_a_cell_stacks_with_its_row_in_a_narrow_pane() {
    let rows = render(QUOTE_ROW, 20, &Pictures::new());
    let texts: Vec<&str> = rows
        .iter()
        .map(ReaderLine::text)
        .filter(|t| !t.is_empty())
        .collect();
    assert_eq!(texts, ["Left cell", "[5 quoted lines]", "Right cell"]);
}

#[test]
fn a_quote_outside_any_table_is_unchanged() {
    let html = "<p>Reply</p><blockquote>a<br>b<br>c<br>d</blockquote><p>Bye";
    let rows = render(html, 90, &Pictures::new());
    let texts: Vec<&str> = rows.iter().map(ReaderLine::text).collect();
    assert_eq!(texts, ["Reply", "", "[4 quoted lines]", "", "Bye"]);
    assert!(matches!(rows[2].kind, LineKind::Fold { message: 0, .. }));
    assert!(
        rows.iter()
            .all(|r| r.fills.is_empty() && r.images.is_empty())
    );
}
