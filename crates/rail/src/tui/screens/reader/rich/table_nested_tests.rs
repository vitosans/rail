//! Rich rows nested in one column of a wider row: composed inside that column, on the paint
//! of the cell holding them, with their pictures and stored lines in place.

use std::sync::Arc;

use image::DynamicImage;

use super::super::lines::ReaderLine;
use super::super::pictures::{DecodedPicture, Picture, Pictures, Source};
use super::from_html;
use super::table_tests::{RED, WHITE, paints, picture_starts, render};

#[test]
fn collapsed_wrapper_rows_keep_their_own_band_paint() {
    let html = concat!(
        "<table><tr><td><table>",
        "<tr><td bgcolor='#003366'>Header</td></tr>",
        "<tr><td bgcolor='#ffffff'>Body</td></tr>",
        "</table></td><td>Side</td></tr></table>"
    );
    let (navy, white) = ([0x00, 0x33, 0x66], [0xff; 3]);
    for width in [90, 20] {
        let rows = render(html, width, &Pictures::new());
        let row = |word| rows.iter().find(|r| r.text().contains(word)).unwrap();
        assert!(
            row("Header")
                .fills
                .iter()
                .any(|&(x, _, bg)| x == 0 && bg == navy),
            "{width}"
        );
        let body = row("Body");
        assert!(
            body.fills.iter().any(|&(x, _, bg)| x == 0 && bg == white),
            "{width}: {:?}",
            body.fills
        );
        assert!(body.fills.iter().all(|&(_, _, bg)| bg != navy), "{width}");
    }
}

const NAVY: [u8; 3] = [0x00, 0x33, 0x66];

/// Two single-cell wrapper rows beside a side cell: a navy header, then `inner` in a cell
/// with attributes `second`.
fn two_wrappers(second: &str, inner: &str) -> String {
    format!(
        "<table><tr><td><table><tr><td bgcolor='#003366'>Header</td></tr>\
         <tr><td{second}>{inner}</td></tr></table></td><td>Side</td></tr></table>"
    )
}

/// A row of Alpha and Beta, Beta's cell with attributes `beta`.
fn alpha_beta(beta: &str) -> String {
    format!("<table><tr><td>Alpha</td><td{beta}>Beta</td></tr></table>")
}

/// A row nested in a collapsed wrapper lies on the paint of the cell holding it, never on the
/// band of the wrapper above: it is painted line for line as the same wrapper of text is.
#[test]
fn a_nested_row_in_a_collapsed_wrapper_keeps_its_holders_paint() {
    let unpainted = two_wrappers("", &alpha_beta(""));
    for width in [20, 90, 150] {
        let rows = render(&unpainted, width, &Pictures::new());
        let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
        let alpha = texts.iter().position(|t| t.contains("Alpha")).unwrap();
        for row in &rows[alpha..] {
            assert!(
                row.fills.iter().all(|&(_, _, bg)| bg != NAVY),
                "{width} {texts:?}: {:?} {:?}",
                row.text(),
                row.fills
            );
        }
    }
    let paints_of = |html: &str| -> Vec<_> {
        let rows = render(html, 90, &Pictures::new());
        rows.iter().map(|r| paints(r, 90)).collect()
    };
    assert_eq!(paints_of(&unpainted), paints_of(&two_wrappers("", "Body")));
}

/// Between differently painted cells of a nested row, the gutter shows the paint of the cell
/// holding the row, not that of a wrapper above it.
#[test]
fn a_nested_rows_gutter_shows_its_holders_paint() {
    let html = two_wrappers(" bgcolor='#ffffff'", &alpha_beta(" bgcolor='#cc0000'"));
    let rows = render(&html, 90, &Pictures::new());
    let row = rows.iter().find(|r| r.text().contains("Alpha")).unwrap();
    let mut painted = vec![Some(WHITE); 23];
    painted.extend([Some(RED); 21]);
    painted.extend([None; 46]);
    assert_eq!(paints(row, 90), painted, "{:?}", row.fills);
    for width in [20, 90] {
        let rows = render(&html, width, &Pictures::new());
        let alpha = rows.iter().position(|r| r.text().contains("Alpha"));
        for row in &rows[alpha.unwrap()..] {
            let fills = &row.fills;
            assert!(
                fills.iter().all(|&(_, _, bg)| bg != NAVY),
                "{width} {fills:?}"
            );
        }
    }
}

#[test]
fn a_row_nested_in_one_column_stays_in_that_column_beside_its_sibling() {
    let html = concat!(
        "<table><tr><td>Intro<table><tr><td>Alpha</td><td>Beta</td></tr></table>Outro</td>",
        "<td>Sidebar</td></tr></table>"
    );
    let rows = render(html, 90, &Pictures::new());
    let at = |word| rows.iter().position(|r| r.text().contains(word)).unwrap();
    let column = |word| rows[at(word)].text().find(word).unwrap();
    assert_eq!(at("Intro"), at("Sidebar"));
    assert_eq!(at("Alpha"), at("Beta"));
    assert!(at("Intro") < at("Alpha") && at("Alpha") < at("Outro"));
    assert!(column("Beta") < column("Sidebar"));

    let narrow = render(html, 20, &Pictures::new());
    let words: Vec<_> = narrow
        .iter()
        .map(ReaderLine::text)
        .filter(|t| !t.is_empty())
        .collect();
    assert_eq!(words, ["Intro", "Alpha", "Beta", "Outro", "Sidebar"]);
    for width in [0, 1] {
        let text: String = render(html, width, &Pictures::new())
            .iter()
            .map(ReaderLine::text)
            .collect();
        assert_eq!(text, "IntroAlphaBetaOutroSidebar");
    }
}

#[test]
fn a_nested_row_keeps_its_paint_and_stored_lines_inside_the_outer_column() {
    let html = concat!(
        "<table><tr><td>Intro<table><tr><td>Alpha<br>more</td>",
        "<td bgcolor='#123456'>Beta</td></tr></table>Outro</td><td>Sidebar</td></tr></table>"
    );
    let body = from_html(html);
    let stored: String = body.runs.iter().map(|r| r.text.as_str()).collect();
    let source = |word| stored.lines().position(|l| l.contains(word)).unwrap();
    let rows = render(html, 90, &Pictures::new());
    let row = rows.iter().find(|r| r.text().contains("Beta")).unwrap();
    let beta = crate::tui::text::width(&row.text()[..row.text().find("Beta").unwrap()]);
    assert_eq!(beta, 23);
    assert!(
        row.fills.contains(&(23, 21, [0x12, 0x34, 0x56])),
        "{:?}",
        row.fills
    );
    assert!(row.draws_source(source("Alpha")) && row.draws_source(source("Beta")));
}

/// A painted cell whose content opens with a nested row keeps its own paint beside, between
/// and below that row's cells, even where those cells have paint of their own.
#[test]
fn a_painted_cell_opening_with_a_nested_row_stays_painted_beside_and_below_it() {
    let (grey, navy) = (Some([0xee; 3]), Some([0x00, 0x33, 0x66]));
    let html = |inner: &str| {
        format!(
            "<table><tr><td bgcolor='#eeeeee'><table><tr><td{inner}>A</td><td{inner}>B</td>\
             </tr></table></td><td bgcolor='#eeeeee'>Side<br>more<br>lines</td></tr></table>"
        )
    };
    let inherited = render(&html(""), 90, &Pictures::new());
    assert_eq!(inherited.len(), 3);
    assert!(inherited[0].text().contains('A') && inherited[0].text().contains("Side"));
    for row in &inherited {
        assert_eq!(paints(row, 90), vec![grey; 90], "{:?}", row.fills);
    }

    let own = render(&html(" bgcolor='#003366'"), 90, &Pictures::new());
    assert_eq!(own.len(), 3);
    let mut first = vec![navy; 44];
    first.extend([grey; 46]);
    assert_eq!(paints(&own[0], 90), first, "{:?}", own[0].fills);
    for row in &own[1..] {
        assert_eq!(paints(row, 90), vec![grey; 90], "{:?}", row.fills);
    }
}

#[test]
fn a_picture_in_a_nested_row_keeps_its_place_in_the_outer_column() {
    let html = concat!(
        "<table><tr><td>Lead</td><td><table><tr><td><img src='cid:logo'></td>",
        "<td>Caption</td></tr></table></td></tr></table>"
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
    let rows = render(html, 90, &pictures);
    let row = rows.iter().find(|r| r.text().contains("Caption")).unwrap();
    assert!(row.text().contains("Lead"));
    assert_eq!(picture_starts(row), [0]);
    assert_eq!(row.images[0].x, 46);
}

#[test]
fn pictures_in_a_row_nested_in_one_column_stay_side_by_side() {
    let html = concat!(
        "<table><tr><td>Lead</td><td><table><tr><td><img src='cid:logo'></td>",
        "<td><img src='cid:avatar'></td></tr></table></td></tr></table>"
    );
    let pictures = ["logo", "avatar"]
        .map(|id| {
            let decoded = DecodedPicture {
                image: DynamicImage::new_rgba8(32, 32),
                natural: (32, 32),
            };
            (
                (7, Source::Inline(id.into())),
                Picture::Ready(Arc::new(decoded)),
            )
        })
        .into();
    let rows = render(html, 90, &pictures);
    let row = rows.iter().find(|r| !picture_starts(r).is_empty()).unwrap();
    assert!(row.text().contains("Lead"));
    assert_eq!(picture_starts(row), [0, 1]);
}

/// On either side of the caption, a nested row of remote pictures without alt text (which draw
/// nothing) takes no column: nothing stands before the caption.
#[test]
fn a_nested_row_of_unloaded_pictures_without_alt_occupies_no_column() {
    let pictures = concat!(
        "<td><table><tr><td><img src='https://example.org/a'></td>",
        "<td><img src='https://example.org/b'></td></tr></table></td>"
    );
    let caption = "<td>Visible caption</td>";
    for cells in [
        format!("{caption}{pictures}"),
        format!("{pictures}{caption}"),
    ] {
        let html = format!("<table><tr>{cells}</tr></table>");
        let rows = render(&html, 80, &Pictures::new());
        assert_eq!(
            rows.iter().map(ReaderLine::text).collect::<Vec<_>>(),
            ["Visible caption"],
            "{html}"
        );
    }
}

#[test]
fn rows_nested_past_the_limit_still_draw_every_word_once_in_order() {
    let mut html = String::from("Top");
    for level in 0..6 {
        html = format!("<table><tr><td>L{level}</td><td>{html}</td></tr></table>");
    }
    let order = ["L5", "L4", "L3", "L2", "L1", "L0", "Top"];
    let rows = render(&html, 160, &Pictures::new());
    let words: Vec<&str> = rows
        .iter()
        .flat_map(|r| r.text().split_whitespace())
        .collect();
    assert_eq!(words, order);
    let narrow: String = render(&html, 1, &Pictures::new())
        .iter()
        .map(ReaderLine::text)
        .collect();
    assert_eq!(narrow, order.concat());
}

/// Beside a picture placeholder each level keeps most of the width, so only the nesting limit
/// (`table::MAX_NESTING`, 4) stops the composing: a row four tables deep still sets its cells
/// side by side, while one five deep stacks them in the deepest column kept.
#[test]
fn a_row_nested_past_the_limit_stacks_where_its_cells_would_fit() {
    let place = |levels: usize| {
        let mut html = String::from("<table><tr><td>Alpha</td><td>Beta</td></tr></table>");
        for level in 1..levels {
            html =
                format!("<table><tr><td><img src='cid:p{level}'></td><td>{html}</td></tr></table>");
        }
        let rows = render(&html, 160, &Pictures::new());
        let place = |word| {
            let y = rows.iter().position(|r| r.text().contains(word)).unwrap();
            let text = rows[y].text();
            (
                y,
                crate::tui::text::width(&text[..text.find(word).unwrap()]),
            )
        };
        (place("Alpha"), place("Beta"))
    };
    let ((alpha_y, alpha_x), (beta_y, beta_x)) = place(4);
    assert_eq!(alpha_y, beta_y);
    assert_eq!((alpha_x, beta_x), (27, 94));
    let ((alpha_y, alpha_x), (beta_y, beta_x)) = place(5);
    assert_eq!(beta_y, alpha_y + 1);
    assert_eq!((alpha_x, beta_x), (36, 36));
}

/// An unstyled blank line between two wrappers painted alike continues their band rather than
/// leaving a stripe; between wrappers painted otherwise it shows the column's own paint, here
/// none.
#[test]
fn a_blank_line_between_wrappers_takes_their_band_only_where_they_share_it() {
    let alike = two_wrappers(" bgcolor='#003366'", "Body");
    let unlike = two_wrappers(" bgcolor='#ffffff'", "Body");
    for (html, gap) in [(alike, Some(NAVY)), (unlike, None)] {
        for width in [20, 90] {
            let rows = render(&html, width, &Pictures::new());
            let texts: Vec<_> = rows.iter().map(ReaderLine::text).collect();
            let header = texts.iter().position(|t| t.contains("Header")).unwrap();
            let body = texts.iter().position(|t| t.contains("Body")).unwrap();
            assert_eq!(body, header + 2, "{width}: {texts:?}");
            assert_eq!(paints(&rows[header + 1], 1), [gap], "{width} {html}");
        }
    }
}
