//! An HTML body's lines in rich mode: each stretch in its style, wrapping that keeps the
//! styles, quoted runs folded as plain bodies fold them, outside text escaped, and the cap;
//! a rich body arriving in an open reader moves the cursor to the nearest line and keeps the
//! 10 MiB note; its markers open its own links; a body with no rich text is drawn plain.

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

fn built(body: &RichBody, unfolded: &HashSet<(i64, usize)>, width: usize) -> Vec<ReaderLine> {
    let mut out = Vec::new();
    lines(&mut out, 0, 0, body, unfolded, width, None);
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

    let narrow = built(&body, &HashSet::new(), 17);
    let rows: Vec<_> = narrow.iter().map(ReaderLine::text).collect();
    assert_eq!(rows, ["First", "Next[1]"]);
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
        links: Vec::new(),
        unavailable: false,
        hidden_text_at_eof: false,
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

/// A blockquote of four lines: rich mode folds it, the plain text (no `>`) does not.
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
        assert!(body.links.is_empty(), "a hidden link takes no number");
        // The stored text keeps what rich mode hides.
        let mut reader = rich_reader(format!("{}previewlink[1]", joined(&body)));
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
        assert!(
            plain
                .iter()
                .any(|line| line.text().ends_with("previewlink[1]"))
        );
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
fn a_rich_body_arriving_moves_the_cursor_to_the_nearest_line_by_position() {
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

/// Four lines quoted (rich mode folds them, the plain text does not), then six more.
const LETTERED: &str = "<p>Reply</p><blockquote>a<br>b<br>c<br>d</blockquote>\
                        <p>e<br>f<br>g<br>h<br>i<br>j</p>";

/// The cursor's line after `LETTERED`'s rich body arrived with the cursor on the plain line
/// that reads `on`.
fn lettered_after_rich(on: &str) -> String {
    let body = from_html(LETTERED);
    let mut reader = rich_reader(joined(&body));
    let lines = reader.lines(80);
    reader.cursor = lines.iter().position(|l| l.text() == on).unwrap();
    reader.rich_read(4, Some(body));
    reader.cursor_line().unwrap().text().to_string()
}

#[test]
fn the_cursor_lands_at_the_same_share_of_the_way_through_the_body() {
    // Plain: Reply, a blank, a to d, a blank, e to j (13 lines). Rich: Reply, a blank, the
    // fold, a blank, e to j (10 lines). Line k goes to line k * 9 / 12, rounded.
    assert_eq!(
        lettered_after_rich("Reply"),
        "Reply",
        "the first stays first"
    );
    assert_eq!(lettered_after_rich("b"), "[4 quoted lines]", "3 goes to 2");
    assert_eq!(lettered_after_rich("f"), "g", "8 goes to 6");
    assert_eq!(lettered_after_rich("j"), "j", "the last stays last");
}

/// The cursor's line after `html`'s rich body arrived over the plain text `stored` with the
/// cursor on the plain line that reads `on`.
fn after_rich(stored: &str, html: &str, on: &str) -> String {
    let mut reader = rich_reader(stored.into());
    let lines = reader.lines(80);
    reader.cursor = lines.iter().position(|l| l.text() == on).unwrap();
    reader.rich_read(4, Some(from_html(html)));
    reader.cursor_line().unwrap().text().to_string()
}

#[test]
fn the_first_and_last_body_lines_stay_first_and_last_whatever_the_lengths() {
    let five = "<p>a<br>b<br>c<br>d<br>e</p>";
    assert_eq!(after_rich("one\ntwo", five, "one"), "a");
    assert_eq!(
        after_rich("one\ntwo", five, "two"),
        "e",
        "a much longer body"
    );
    assert_eq!(
        after_rich("one\ntwo\nthree", five, "two"),
        "c",
        "the middle"
    );
    assert_eq!(after_rich("only", five, "only"), "a", "one plain line");
    let solo = "<p>solo</p>";
    assert_eq!(after_rich("one\ntwo\nthree", solo, "three"), "solo");
}

#[test]
fn a_rich_body_arriving_leaves_a_cursor_outside_that_body_where_it_was() {
    let body = from_html(LETTERED);
    let mut reader = rich_reader(joined(&body));
    for at in [0, 2] {
        reader.cursor = at;
        let before = reader.cursor_line().unwrap();
        assert!(!matches!(before.kind, LineKind::Body { .. }), "{before:?}");
        reader.rich_read(4, Some(from_html(LETTERED)));
        assert_eq!(reader.cursor, at);
        assert_eq!(reader.cursor_line().unwrap(), before);
        reader.rich_bodies.clear();
        reader.changed();
    }
}

#[test]
fn the_attachments_line_under_a_body_keeps_the_cursor_when_the_rich_body_arrives() {
    let body = from_html(LETTERED);
    let mut detail = four(0);
    let newest = detail.messages.last_mut().unwrap();
    newest.has_html = true;
    newest.body = BodyState::Text {
        text: joined(&body),
        cut: false,
    };
    newest.attachments = vec![rail_core::store::view::AttachmentView {
        part_id: "1".into(),
        filename: "plan.pdf".into(),
        mime_type: "application/pdf".into(),
        size: 10,
    }];
    let mut reader = reader_of(detail, ThreadOrder::Oldest).with_rich(true);
    let lines = reader.lines(80);
    reader.cursor = lines
        .iter()
        .position(|l| l.text().contains("plan.pdf"))
        .unwrap();
    reader.rich_read(4, Some(body));
    assert!(reader.cursor_line().unwrap().text().contains("plan.pdf"));
}

/// A tag reaching through `search`: `html_styled` falls back (`Fallback::Deviation`).
const UNTRUSTED: &str = "<span><search hidden>x</span>secret</search>";

#[test]
fn a_body_with_no_rich_text_is_drawn_plain_with_a_notice_in_rich_mode_only() {
    let body = from_html(UNTRUSTED);
    assert!(body.unavailable && body.runs.is_empty() && body.links.is_empty());
    let stored = "first\nx secret [1]\nlast";
    let mut reader = rich_reader(stored.into());
    reader.detail.messages[3].links = vec!["https://stored.test/".into()];
    let plain = reader.lines(80).to_vec();
    reader.cursor = plain.iter().position(|l| l.text() == "last").unwrap();

    reader.rich_read(4, Some(body));

    let lines = reader.lines(80);
    let notice = lines
        .iter()
        .position(|l| l.text() == "Rich view unavailable for this message")
        .expect("the notice");
    assert_eq!(lines[notice].kind, LineKind::Status { message: 3 });
    assert_eq!(
        segments(&lines[notice]),
        [("Rich view unavailable for this message", Tone::Muted)]
    );
    assert_eq!(lines[notice - 1].text(), "last", "under the plain body");
    let without: Vec<&ReaderLine> = lines
        .iter()
        .filter(|l| l.text() != lines[notice].text())
        .collect();
    assert_eq!(without, plain.iter().collect::<Vec<_>>(), "the plain lines");
    assert_eq!(reader.cursor_line().unwrap().text(), "last");
    // The plain text's markers open the stored list.
    reader.cursor = lines
        .iter()
        .position(|l| l.text() == "x secret [1]")
        .unwrap();
    let links = reader.links_at_cursor().unwrap();
    assert_eq!(links, (vec!["https://stored.test/".to_string()], vec![1]));

    reader.set_rich(false);
    assert_eq!(reader.lines(80).to_vec(), plain, "no notice in plain mode");
}

#[test]
fn a_body_with_no_rich_text_logs_why_and_its_size_but_none_of_its_text() {
    let (body, log) =
        crate::tui::test_util::logged_at(tracing::Level::DEBUG, || from_html(UNTRUSTED));
    assert!(body.unavailable);
    assert!(log.contains("reason=Deviation"), "{log}");
    assert!(log.contains(&format!("bytes={}", UNTRUSTED.len())), "{log}");
    assert!(!log.contains("secret"), "{log}");
    let (_, quiet) =
        crate::tui::test_util::logged_at(tracing::Level::DEBUG, || from_html("<p>fine</p>"));
    assert!(!quiet.contains("rich view"), "{quiet}");
}

/// The stored list numbers the hidden link first; the rich text numbers what it shows.
const TWO_LISTS: &str = "<a href='https://hidden.test/' hidden>h</a>\
                         <p><a href='https://shown.test/'>go</a></p>";

fn two_lists_reader() -> Reader {
    let mut reader = rich_reader("h[1]\ngo[2]".into());
    reader.detail.messages[3].links =
        vec!["https://hidden.test/".into(), "https://shown.test/".into()];
    reader.rich_read(4, Some(from_html(TWO_LISTS)));
    reader
}

fn cursor_on(reader: &mut Reader, text: &str) {
    let lines = reader.lines(80);
    reader.cursor = lines.iter().position(|l| l.text() == text).unwrap();
}

#[test]
fn a_rich_marker_opens_the_rich_bodys_own_link_and_a_plain_one_the_stored_link() {
    let mut reader = two_lists_reader();
    cursor_on(&mut reader, "go[1]");
    let rich = reader.links_at_cursor().unwrap();
    assert_eq!(rich, (vec!["https://shown.test/".to_string()], vec![1]));

    reader.set_rich(false);
    cursor_on(&mut reader, "go[2]");
    let (links, numbers) = reader.links_at_cursor().unwrap();
    assert_eq!(links, ["https://hidden.test/", "https://shown.test/"]);
    assert_eq!(numbers, [2]);
}

#[test]
fn a_rich_markers_hyperlink_is_the_address_the_key_follows() {
    let mut reader = two_lists_reader();
    let symbols = |reader: &Reader| -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(80, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let theme = crate::tui::theme::Theme::default();
        let depth = crate::tui::theme::choice::ColorDepth::TrueColor;
        terminal
            .draw(|frame| reader.render(frame, frame.area(), &theme, true, true, depth))
            .unwrap();
        let cells = terminal.backend().buffer().content().iter();
        cells
            .map(|c| c.symbol().to_string())
            .filter(|s| s.starts_with("\u{1b}]8;;"))
            .collect()
    };
    let rich = symbols(&reader);
    assert_eq!(rich.len(), 1, "{rich:?}");
    assert!(rich[0].contains("https://shown.test/"), "{rich:?}");
    cursor_on(&mut reader, "go[1]");
    assert_eq!(reader.links_at_cursor().unwrap().0, ["https://shown.test/"]);

    reader.set_rich(false);
    let plain = symbols(&reader);
    assert!(plain[0].contains("https://hidden.test/"), "{plain:?}");
    assert!(plain[1].contains("https://shown.test/"), "{plain:?}");
}
