//! An HTML body's lines in rich mode: each stretch in its style, wrapping that keeps the
//! styles, quoted runs folded as plain bodies fold them, outside text escaped, and the cap;
//! a rich body arriving in an open reader keeps the cursor's line and the 10 MiB note.

use std::collections::HashSet;

use rail_core::config::ThreadOrder;
use rail_core::provider::gmail::TRUNCATED_MARKER;
use rail_core::provider::html::Style;
use rail_core::store::view::{BodyState, MAX_SHOWN_BODY_CHARS};

use super::Reader;
use super::lines::{LineKind, ReaderLine, Tone};
use super::rich::{RichBody, from_html, lines};
use super::test_threads::{four, reader_of};

const BODY: LineKind = LineKind::Body { message: 0 };
const STRONG: Style = Style {
    strong: true,
    ..Style::PLAIN
};
const LINK: Style = Style {
    link: true,
    ..Style::PLAIN
};
const QUOTED: Style = Style {
    quote: true,
    ..Style::PLAIN
};

fn built(body: &RichBody, unfolded: &HashSet<(usize, usize)>, width: usize) -> Vec<ReaderLine> {
    let mut out = Vec::new();
    lines(&mut out, 0, body, unfolded, width, None);
    out
}

fn segments(line: &ReaderLine) -> Vec<(&str, Tone)> {
    line.segments()
        .iter()
        .map(|(text, tone)| (text.as_str(), *tone))
        .collect()
}

#[test]
fn each_stretch_keeps_its_style_and_plain_text_stays_plain() {
    let body = from_html(r#"<p>Hi <b>there</b>, see <a href="https://e.com">this</a></p>"#);
    let out = built(&body, &HashSet::new(), 80);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, BODY);
    assert_eq!(
        segments(&out[0]),
        vec![
            ("Hi ", Tone::Plain),
            ("there", Tone::Rich(STRONG)),
            (", see ", Tone::Plain),
            ("this[1]", Tone::Rich(LINK)),
        ]
    );
}

#[test]
fn wrapping_keeps_each_words_style() {
    let body = from_html("<p>one <b>two three</b> four</p>");
    let out = built(&body, &HashSet::new(), 10);
    let rows: Vec<Vec<(&str, Tone)>> = out.iter().map(segments).collect();
    assert_eq!(
        rows,
        vec![
            vec![("one ", Tone::Plain), ("two", Tone::Rich(STRONG))],
            vec![("three", Tone::Rich(STRONG)), (" four", Tone::Plain)],
        ]
    );
}

#[test]
fn table_siblings_share_a_wide_row_and_stack_in_a_narrow_pane() {
    let body = from_html(
        "<table><tr><td>First</td><td><a href='https://example.org'>Next</a></td></tr></table>",
    );
    let wide = built(&body, &HashSet::new(), 80);
    let row = wide.iter().find(|r| r.text().contains("First")).unwrap();
    assert!(row.text().find("Next[1]").unwrap() >= 20);
    assert_eq!(row.source(), Some((0, 1)));

    let narrow = built(&body, &HashSet::new(), 17);
    let rows: Vec<_> = narrow.iter().map(ReaderLine::text).collect();
    assert_eq!(rows, ["First", "Next[1]"]);
    assert!(narrow.iter().all(|row| row.source() == Some((0, 1))));
}

#[test]
fn a_table_inside_a_cell_keeps_its_single_column_beside_the_outer_caption() {
    let html = concat!(
        "<table><tr><td><table><tr><td>Map</td></tr></table></td>",
        "<td><strong>North loop</strong></td></tr></table>"
    );
    let body = from_html(html);
    let wide = built(&body, &HashSet::new(), 80);
    assert!(
        wide.iter()
            .any(|r| r.text().contains("Map") && r.text().contains("North loop"))
    );
    let narrow = built(&body, &HashSet::new(), 16);
    let words: Vec<_> = narrow
        .iter()
        .map(ReaderLine::text)
        .filter(|s| !s.is_empty())
        .collect();
    assert_eq!(words, ["Map", "North loop"]);
}

#[test]
fn a_line_break_inside_hidden_inline_content_does_not_split_the_visible_line() {
    let body = from_html("before<span hidden>preview<br>continued</span>after");
    let rows = built(&body, &HashSet::new(), 80);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text(), "beforeafter");
    assert!(rows[0].draws_source(0));
    assert!(rows[0].draws_source(1));
}

fn row_texts(rows: &[ReaderLine]) -> Vec<&str> {
    rows.iter().map(ReaderLine::text).collect()
}

/// A hidden block, with text or only a picture, takes no room: the paragraphs around it keep
/// the one blank line they have without it.
#[test]
fn a_hidden_block_between_paragraphs_keeps_their_blank_line() {
    let text = from_html("<p>A</p><div style='display:none'>pre</div><p>B</p>");
    let picture = from_html("<p>A</p><div style='display:none'><img src='cid:x'></div><p>B</p>");
    assert_eq!(joined(&text), "A\n\npre\n\nB");
    assert_eq!(joined(&picture), "A\n\nB");
    let with_text = built(&text, &HashSet::new(), 80);
    let with_picture = built(&picture, &HashSet::new(), 80);
    assert_eq!(
        (row_texts(&with_text), row_texts(&with_picture)),
        (vec!["A", "", "B"], vec!["A", "", "B"])
    );
    assert!(with_text[1].draws_source(1));
    assert!(with_text[2].draws_source(4));
    let without = built(&from_html("<p>A</p><p>B</p>"), &HashSet::new(), 80);
    let sources = |rows: &[ReaderLine]| rows.iter().map(ReaderLine::source).collect::<Vec<_>>();
    assert_eq!(sources(&with_picture), sources(&without));
}

/// Hidden text inside a paragraph adds no second gap, and hidden text at the end of the body
/// leaves no blank row under the last line.
#[test]
fn hidden_text_adds_no_second_gap_and_no_trailing_blank_row() {
    let between = from_html("<p>A</p><p><span hidden>x</span></p><p>B</p>");
    let trailing = from_html("<p>A</p><span hidden>x</span><br><span hidden>y</span>");
    assert_eq!(
        row_texts(&built(&between, &HashSet::new(), 80)),
        ["A", "", "B"]
    );
    assert_eq!(row_texts(&built(&trailing, &HashSet::new(), 80)), ["A"]);
}

/// Bodies with a hidden block (text, a line break, only a picture; at the top, between
/// paragraphs, at the end), each with the same body without the block and the rows both draw.
const HIDDEN_BLOCKS: &[(&str, &str, &[&str])] = &[
    (
        "<p>A</p><div style='display:none'>x</div>B",
        "<p>A</p>B",
        &["A", "B"],
    ),
    ("A<br><span hidden><br></span>B", "A<br>B", &["A", "B"]),
    (
        "<p>A</p><div style='display:none'>pre</div><p>B</p>",
        "<p>A</p><p>B</p>",
        &["A", "", "B"],
    ),
    (
        "<div style='display:none'>pre</div><p>A</p>",
        "<p>A</p>",
        &["A"],
    ),
    (
        "<p>A</p><div style='display:none'><img src='cid:x'></div><p>B</p>",
        "<p>A</p><p>B</p>",
        &["A", "", "B"],
    ),
    (
        "<p>A</p><p><span hidden>x</span></p><p>B</p>",
        "<p>A</p><p></p><p>B</p>",
        &["A", "", "B"],
    ),
    (
        "<p>A</p><span hidden>x</span><br><span hidden>y</span>",
        "<p>A</p><br>",
        &["A"],
    ),
    (
        "<p>A</p><span hidden>x</span><br>B",
        "<p>A</p><br>B",
        &["A", "", "B"],
    ),
];

/// A hidden block takes no room: wherever it stands and whatever it holds (text, a line
/// break, only a picture), the rows drawn with it are the rows of the same body without it.
#[test]
fn a_hidden_block_draws_the_rows_of_the_body_without_it() {
    let rows = |html: &str| -> Vec<String> {
        let drawn = built(&from_html(html), &HashSet::new(), 80);
        drawn.iter().map(|row| row.text().to_string()).collect()
    };
    let drawn: Vec<_> = HIDDEN_BLOCKS
        .iter()
        .map(|&(with, without, _)| (with, rows(with), rows(without)))
        .collect();
    let expected: Vec<_> = HIDDEN_BLOCKS
        .iter()
        .map(|&(with, _, rows)| {
            let rows: Vec<String> = rows.iter().map(ToString::to_string).collect();
            (with, rows.clone(), rows)
        })
        .collect();
    assert_eq!(drawn, expected);
}

#[test]
fn wrapping_a_long_link_in_a_cell_keeps_its_marker_actionable() {
    let html = "<table><tr><td>Left</td><td><a href='https://example.org'>abcdefghijklmno</a></td></tr></table>";
    let narrow_columns = built(&from_html(html), &HashSet::new(), 34);
    assert!(
        narrow_columns
            .iter()
            .any(|line| line.text().contains("[1]"))
    );
}

#[test]
fn a_long_quote_folds_and_unfolds_like_a_plain_one() {
    // Two lines quoted in HTML and two in text, one run.
    let body = from_html("<p>Reply</p><blockquote>a<br>b</blockquote>&gt; c<br>&gt; d<p>Bye");
    let folded = built(&body, &HashSet::new(), 80);
    let texts: Vec<&str> = folded.iter().map(ReaderLine::text).collect();
    assert_eq!(texts, vec!["Reply", "", "[4 quoted lines]", "Bye"]);
    let fold = folded[2].kind;
    assert_eq!(
        fold,
        LineKind::Fold {
            message: 0,
            block: 2
        }
    );

    let open = built(&body, &HashSet::from([(0, 2)]), 80);
    let quoted: Vec<&ReaderLine> = open
        .iter()
        .filter(|l| matches!(l.kind, LineKind::Quote { block: 2, .. }))
        .collect();
    assert_eq!(quoted.len(), 4);
    assert_eq!(segments(quoted[0]), vec![("a", Tone::Rich(QUOTED))]);
    assert_eq!(segments(quoted[3]), vec![("> d", Tone::Rich(QUOTED))]);
}

/// Marketing mail pads a hero picture with hundreds of `&zwnj;` between spaces: the reader
/// draws neither the references nor rows of spaces for them.
#[test]
fn padding_of_invisible_references_draws_no_rows() {
    let html = format!(
        "<p>Offer</p><div>{}</div><p><a href=\"https://e.com\">Get the card</a></p>",
        "&zwnj; ".repeat(200)
    );
    let out = built(&from_html(&html), &HashSet::new(), 80);
    let texts: Vec<&str> = out.iter().map(ReaderLine::text).collect();
    assert_eq!(texts, vec!["Offer", "", "Get the card[1]"]);
}

#[test]
fn outside_text_is_escaped() {
    let body = RichBody {
        runs: vec![rail_core::provider::html::Run {
            text: "a\u{1b}[31mb".into(),
            style: STRONG,
        }],
        cut: false,
        pictures: Vec::new(),
        hidden_text_at_eof: false,
        enclosing: Vec::new(),
    };
    let out = built(&body, &HashSet::new(), 80);
    assert_eq!(
        segments(&out[0]),
        vec![("a\\u{1b}[31mb", Tone::Rich(STRONG))]
    );
}

#[test]
fn a_body_past_the_shown_limit_is_cut_and_says_so() {
    let html = format!("<b>{}</b>tail", "x".repeat(MAX_SHOWN_BODY_CHARS + 10));
    let body = from_html(&html);
    let kept: usize = body.runs.iter().map(|r| r.text.chars().count()).sum();
    assert_eq!(kept, MAX_SHOWN_BODY_CHARS);
    assert!(body.cut);
    assert!(!from_html("<p>short</p>").cut);
}

/// A blockquote of four lines: rich mode folds it, its stored text (no `>`) does not.
const QUOTING: &str = "<p>Reply</p><blockquote>a<br>b<br>c<br>d</blockquote><p>Tail line</p>";

fn joined(body: &RichBody) -> String {
    body.runs.iter().map(|r| r.text.as_str()).collect()
}

/// `four`, its newest message (open under the title) an HTML one stored as `stored`, in rich
/// mode with the HTML not read yet.
fn rich_reader(stored: String) -> Reader {
    let mut detail = four(0);
    let newest = detail.messages.last_mut().unwrap();
    newest.has_html = true;
    newest.body = BodyState::Text {
        text: stored,
        cut: false,
    };
    reader_of(detail, ThreadOrder::Oldest).with_rich(true)
}

#[test]
fn hidden_eof_warns_in_rich_mode_and_keeps_the_stored_text_in_plain_mode() {
    let hidden = "<span style='display:none'>preview<a href='https://example.org'>link</a>\
                  <img src='https://example.org/pixel.png'>";
    for prefix in ["", "<p>Visible</p>"] {
        let body = from_html(&format!("{prefix}{hidden}"));
        assert!(body.pictures.is_empty());
        let mut reader = rich_reader(joined(&body));
        assert_eq!(reader.rich_wanted(), [4]);
        reader.rich_read(4, Some(body));
        for width in [90, 150] {
            let lines = reader.lines(width);
            let note = lines
                .iter()
                .find(|line| line.text() == "Hidden text omitted");
            assert_eq!(
                segments(note.expect("notice for the unclosed span")),
                [("Hidden text omitted", Tone::Muted)]
            );
            assert!(!lines.iter().any(|line| line.text().contains("preview")));
            assert_eq!(
                lines.iter().any(|line| line.text() == "Visible"),
                !prefix.is_empty()
            );
        }
        reader.set_rich(false);
        let plain = reader.lines(90);
        assert!(plain.iter().any(|line| line.text() == "previewlink[1]"));
        assert!(
            !plain
                .iter()
                .any(|line| line.text() == "Hidden text omitted")
        );
    }
}

#[test]
fn hidden_eof_ignores_closed_previews_and_empty_unclosed_elements() {
    for (html, visible) in [
        ("Visible<span hidden>preview</span>", "Visible"),
        ("<p hidden>preview<p>Visible", "Visible"),
        ("<p><span hidden>preview</p>Visible", "Visible"),
        (
            "Visible<span hidden>preview</span><span hidden>&nbsp;<br>",
            "Visible",
        ),
        (
            "Visible<span hidden>preview</span><span hidden>\u{200b}",
            "Visible",
        ),
        ("<p hidden>preview<p hidden>", ""),
    ] {
        let out = built(&from_html(html), &HashSet::new(), 90);
        assert!(
            !out.iter().any(|line| line.text() == "Hidden text omitted"),
            "{html}"
        );
        assert!(
            !out.iter().any(|line| line.text().contains("preview")),
            "{html}"
        );
        if !visible.is_empty() {
            assert!(out.iter().any(|line| line.text() == visible), "{html}");
        }
    }
}

#[test]
fn a_rich_body_arriving_keeps_the_cursor_on_its_line() {
    let body = from_html(QUOTING);
    let mut reader = rich_reader(joined(&body));
    let lines = reader.lines(80);
    reader.cursor = lines.iter().position(|l| l.text() == "Tail line").unwrap();

    reader.rich_read(4, Some(body));

    assert!(
        reader
            .lines(80)
            .iter()
            .any(|l| l.text() == "[4 quoted lines]")
    );
    assert_eq!(reader.cursor_line().unwrap().text(), "Tail line");
}

#[test]
fn a_body_rail_cut_at_10_mib_says_so_in_rich_mode_too() {
    let body = from_html(QUOTING);
    let stored = format!("{}{TRUNCATED_MARKER}", joined(&body));
    let mut reader = rich_reader(stored.clone());

    reader.rich_read(4, Some(body));

    let rich = &reader.rich_bodies[&4];
    assert_eq!(joined(rich), stored, "the rich text is the stored text");
    let note = TRUNCATED_MARKER.trim_start();
    assert!(reader.lines(80).iter().any(|l| l.text() == note));
}

/// Four `x` lines quoted (rich mode folds them, the stored text does not), then six more.
const REPEATED: &str = "<p>Reply</p><blockquote>x<br>x<br>x<br>x</blockquote>\
                        <p>x<br>x<br>x<br>x<br>x<br>x</p>";

/// A reader of `REPEATED` with the cursor on the `nth` `x` line of the plain text, after the
/// rich body arrived.
fn repeated_after_rich(nth: usize) -> (Reader, Vec<ReaderLine>) {
    let body = from_html(REPEATED);
    let mut reader = rich_reader(joined(&body));
    let lines = reader.lines(80);
    reader.cursor = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.text() == "x")
        .nth(nth)
        .unwrap()
        .0;
    reader.rich_read(4, Some(body));
    let lines = reader.lines(80).to_vec();
    (reader, lines)
}

#[test]
fn a_rich_body_folding_lines_that_read_the_same_keeps_the_cursor_on_its_own() {
    // The cursor on the second `x` after the quote: two of the four above it fold away.
    let (reader, lines) = repeated_after_rich(5);
    let fold = lines
        .iter()
        .position(|l| l.text() == "[4 quoted lines]")
        .unwrap();
    let second_after = lines
        .iter()
        .enumerate()
        .skip(fold)
        .filter(|(_, l)| l.text() == "x")
        .nth(1)
        .unwrap()
        .0;
    assert_eq!(reader.cursor, second_after);
}

#[test]
fn a_rich_body_folding_the_cursors_line_puts_the_cursor_on_the_fold() {
    let (reader, _) = repeated_after_rich(2);
    assert_eq!(reader.cursor_line().unwrap().text(), "[4 quoted lines]");
}
