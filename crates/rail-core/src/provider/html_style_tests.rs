//! The rich text's styles: which stretches are strong, emphasised, linked or quoted, cells
//! and paint, that hidden text is left out, and that hostile nesting stays bounded.

use super::cpu_clock::CpuClock;
use super::gmail::SLOWDOWN;
use super::html::{Fallback, Run, Style, html_styled, html_text};

/// The text the reader shows: the runs not marked hidden.
fn joined(html: &str) -> String {
    let runs = html_styled(html).runs;
    runs.iter().map(|r| r.text.as_str()).collect()
}

fn runs(html: &str) -> Vec<(String, Style)> {
    html_styled(html)
        .runs
        .into_iter()
        .map(|Run { text, style }| (text, style))
        .collect()
}

fn plain(text: &str) -> (String, Style) {
    (text.to_string(), Style::default())
}

fn styled(text: &str, style: Style) -> (String, Style) {
    (text.to_string(), style)
}

const STRONG: Style = Style {
    strong: true,
    ..Style::PLAIN
};
const EMPHASIS: Style = Style {
    emphasis: true,
    ..Style::PLAIN
};
const LINK: Style = Style {
    link: true,
    ..Style::PLAIN
};
const QUOTE: Style = Style {
    quote: true,
    ..Style::PLAIN
};

#[test]
fn bold_italic_headings_and_quotes_are_styled() {
    let html = "<p>Hi <b>there</b>, <em>you</em></p><h2>Title</h2>\
                <blockquote>said <strong><i>this</i></strong></blockquote>after";
    assert_eq!(
        runs(html),
        vec![
            plain("Hi "),
            styled("there", STRONG),
            plain(", "),
            styled("you", EMPHASIS),
            plain("\n\n"),
            styled("Title", STRONG),
            plain("\n\n"),
            styled("said ", QUOTE),
            styled(
                "this",
                Style {
                    strong: true,
                    emphasis: true,
                    quote: true,
                    ..Style::PLAIN
                }
            ),
            plain("\nafter"),
        ]
    );
}

#[test]
fn a_kept_links_text_and_marker_are_link_styled() {
    let html = r#"<p>See <a href="https://example.com/a">the <b>docs</b></a> and
                  <a href="javascript:x">this</a>.</p>"#;
    let styled_text = html_styled(html);
    assert_eq!(styled_text.links, vec!["https://example.com/a".to_string()]);
    assert_eq!(
        runs(html),
        vec![
            plain("See "),
            styled("the ", LINK),
            styled(
                "docs",
                Style {
                    strong: true,
                    link: true,
                    ..Style::PLAIN
                }
            ),
            styled("[1]", LINK),
            plain(" and this."),
        ]
    );
}

#[test]
fn stray_end_tags_do_not_unbalance_the_styles() {
    assert_eq!(
        runs("</b></em>x <b>y</b></b> z"),
        vec![plain("x "), styled("y", STRONG), plain(" z")]
    );
}

/// The rich reader draws these runs: a spacer of `&zwnj;` between spaces (marketing mail's
/// padding over a hero picture) leaves neither the references nor a row of spaces.
#[test]
fn a_spacer_of_invisible_references_leaves_no_run() {
    let spacer = "&zwnj; ".repeat(200);
    let html = format!("<p>Offer</p><div>{spacer}</div><p><b>Apply</b></p>");
    assert_eq!(
        runs(&html),
        vec![plain("Offer\n\n"), styled("Apply", STRONG)]
    );
    // Between two styles, the space it stood beside stays plain, as it would without it.
    assert_eq!(
        runs("<b>a</b>&zwnj; <i>b</i>"),
        vec![styled("a", STRONG), plain(" "), styled("b", EMPHASIS)]
    );
}

/// Control and format characters are dropped as from stored text. An `li` without its end
/// tag ends where the next starts, so it breaks the line as a closed one does.
#[test]
fn the_text_follows_the_stored_texts_rules_with_controls_removed() {
    let html = "<p>a<b>b&#x202e;c</b></p><ul><li>one<li><i>two</i></ul>\
                <table><tr><td>x</td><td><a href='https://e.com'>y</a></td></tr></table>";
    assert_eq!(joined(html), "abc\n\none\n\ntwo\n\nx y[1]");
    assert_eq!(html_text(html), "abc\n\none\ntwo\n\nx y[1]");
}

#[test]
fn adjacent_cells_and_nested_paint_have_separate_runs() {
    let html = "<table><tr><td>left</td><td bgcolor='#abcdef'>right\
                <a style='background:#123;color:white' href='https://e.com'>go</a>\
                </td></tr></table>";
    let styled = html_styled(html);
    let look = |text: &str| styled.runs.iter().find(|r| r.text == text).unwrap().style;
    assert_eq!(look("left").cell, Some((1, 0)));
    assert_eq!(look("right").cell, Some((1, 1)));
    assert_eq!(look("right").background, Some([0xab, 0xcd, 0xef]));
    let button = look("go[1]");
    assert_eq!(button.cell, look("right").cell);
    assert_eq!(button.cell_background, look("right").background);
    assert_eq!(button.background, Some([0x11, 0x22, 0x33]));
    assert_eq!(button.foreground, Some([255; 3]));
    assert_eq!(styled.links, ["https://e.com"]);
}

#[test]
fn nested_tables_restore_the_outer_row_and_implicit_cells_end_at_their_sibling() {
    let html = "<table><tr><td bgcolor=navy>before<table><tr><th>map<td><img src=cid:map>\
                </table>after<th><img src=cid:avatar></th></table><table><tr><td>last</table>";
    let rich = html_styled(html);
    for (word, cell) in [
        ("before", (1, 0)),
        ("map", (2, 0)),
        ("after", (1, 0)),
        ("last", (3, 0)),
    ] {
        let run = rich.runs.iter().find(|r| r.text == word).unwrap();
        assert_eq!(run.style.cell, Some(cell));
    }
    assert_eq!(rich.images.len(), 2);
    assert_eq!(rich.images[0].cell, Some((2, 1)));
    assert_eq!(rich.images[0].cell_background, Some([0, 0, 128]));
    assert_eq!(rich.images[1].cell, Some((1, 1)));
    assert_eq!(rich.images[1].cell_background, None);
}

#[test]
fn singleton_wrappers_inherit_the_column_that_has_a_sibling() {
    let html = "<table><tr><td><table><tr><td bgcolor=navy><table><tr><td>logo\
                <img src=cid:x></td></tr></table></td></tr></table></td>\
                <td>caption</td></tr></table>";
    let rich = html_styled(html);
    let logo = rich.runs.iter().find(|r| r.text == "logo").unwrap();
    let caption = rich.runs.iter().find(|r| r.text == "caption").unwrap();
    assert_eq!(logo.style.cell, Some((1, 0)));
    assert_eq!(caption.style.cell, Some((1, 1)));
    assert_eq!(rich.images[0].cell, logo.style.cell);
    assert_eq!(rich.images[0].cell_background, Some([0, 0, 128]));
}

/// Hidden text is marked and never shown, its links are numbered, its pictures left out.
#[test]
fn hidden_preheaders_leave_no_text_no_link_number_and_no_image() {
    let html = "<head hidden bgcolor=red><title>title</title></head>\
                <span style='display:none'><b>preview</b><a href='https://hidden.test'>x</a>\
                <img src=cid:tracking></span><img hidden src=cid:hidden><div hidden>again</div>\
                <p><a href='https://shown.test'>read</a><img src=cid:visible></p>";
    let rich = html_styled(html);
    assert_eq!(joined(html), "read[1]");
    assert!(rich.runs.iter().all(|r| r.style.background.is_none()));
    assert_eq!(rich.links, ["https://shown.test"]);
    assert_eq!(rich.images.len(), 1);
    assert_eq!(rich.images[0].src, "cid:visible");
    assert!(!rich.hidden_text_at_eof);
    assert!(html_text(html).contains("previewx[1]"));
}

#[test]
fn a_comment_in_a_style_does_not_keep_display_none_from_hiding() {
    assert_eq!(
        joined("<div style=\"/* preheader */ display:none\">secret</div>ok"),
        "ok"
    );
    assert_eq!(
        joined("<div style=\"display:/* x */none\">secret</div>ok"),
        "ok"
    );
    assert_eq!(
        joined("<div style=\"/* x display:none\">shown</div>"),
        "shown"
    );
}

#[test]
fn a_no_break_space_is_not_white_space_to_a_style() {
    let second = "<div style=\"display:none;display:/**/&nbsp;block\">secret</div>ok";
    assert_eq!(joined(second), "ok");
    assert_eq!(
        joined("<div style=\" \n display:none \t \">secret</div>ok"),
        "ok"
    );
    assert_eq!(
        joined("<div style=\"&nbsp;display:none\">shown</div>"),
        "shown"
    );
}

#[test]
fn hidden_content_breaks_no_line_and_a_hidden_cell_keeps_its_column() {
    assert_eq!(joined("A<div hidden>x</div>B"), "AB");
    assert_eq!(joined("<p>A</p><div hidden>x</div><p>B</p>"), "A\n\nB");
    assert_eq!(joined("A<br><span hidden>x<br>y</span><br>B"), "A\n\nB");
    let cells = runs("<table><tr><td hidden>x</td><td>B</td></tr></table>");
    assert_eq!(cells.len(), 1);
    assert_eq!((cells[0].0.as_str(), cells[0].1.cell), ("B", Some((1, 1))));
}

#[test]
fn optional_paragraph_and_list_end_tags_do_not_hide_visible_siblings() {
    let html = "<p hidden>preview<div>body</div><ul><li hidden>old<ul><li>nested</li></ul>\
                <li>new</ul>";
    let rich = html_styled(html);
    let visible: String = rich.runs.iter().map(|r| r.text.as_str()).collect();
    assert!(visible.contains("body"));
    assert!(visible.contains("new"));
    assert!(!visible.contains("old"));
    assert!(!visible.contains("nested"));
}

fn assert_paragraph_visibility(html: &str) {
    let rich = html_styled(html);
    let visible: String = rich.runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(visible.trim(), "Visible");
    assert_eq!(joined(html).trim(), "Visible");
    assert!(html_text(html).contains("preview"));
}

#[test]
fn paragraph_end_closes_hidden_descendants() {
    assert_paragraph_visibility("<p><span hidden>preview</p>Visible");
}

#[test]
fn paragraph_start_closes_hidden_descendants_of_its_sibling() {
    assert_paragraph_visibility("<p class=lead><span hidden>preview<p>Visible</p>");
}

#[test]
fn paragraph_end_preserves_a_hidden_ancestor() {
    assert_paragraph_visibility("<div hidden><p>preview</p><p>more</p></div><p>Visible</p>");
}

#[test]
fn excess_columns_are_unassigned_and_stray_cell_closes_stop_at_inner_tables() {
    let html = format!(
        "<table><tr><td>outer<table></td></table>still{}<td>tail</table>",
        "<td>x".repeat(255)
    );
    let rich = html_styled(&html);
    let look = |word: &str| {
        rich.runs
            .iter()
            .find(|r| r.text.contains(word))
            .unwrap()
            .style
    };
    assert_eq!(look("outer").cell, Some((1, 0)));
    assert_eq!(look("still").cell, Some((1, 0)));
    assert_eq!(look("tail").cell, None);
}

#[test]
fn deep_nesting_keeps_cells_visibility_and_outer_paint() {
    let html = format!(
        "<table><tr><td bgcolor=red>{}<span hidden>preview<img src=cid:hidden></span>\
         visible{}restored</td></tr></table>",
        "<div>".repeat(80),
        "</div>".repeat(80),
    );
    let rich = html_styled(&html);
    let look = |word| {
        let run = rich.runs.iter().find(|r| r.text.contains(word));
        run.unwrap().style
    };
    assert!(!joined(&html).contains("preview"));
    assert!(rich.images.is_empty());
    assert_eq!(look("visible").cell, Some((1, 0)));
    assert_eq!(look("restored").cell_background, Some([255, 0, 0]));
}

/// Nesting past the depth cap is not drawn at all: the reader shows the plain text.
#[test]
fn deep_style_nesting_falls_back_in_bounded_time() {
    let mut html = String::new();
    while html.len() < 10 * 1024 * 1024 {
        html.push_str("<b><i><blockquote>x");
    }
    let started = CpuClock::start();
    let styled_text = html_styled(&html);
    let took = started.elapsed();
    assert!(took.as_secs() < 5 * u64::from(SLOWDOWN), "took {took:?}");
    assert_eq!(styled_text.fallback, Some(Fallback::Cap));
    assert!(styled_text.runs.is_empty() && styled_text.links.is_empty());
}

#[test]
fn debug_output_names_sizes_and_styles_never_the_mail() {
    let styled_text = html_styled(r#"<p>secret <b>plan</b> <a href="https://e.com/x">go</a></p>"#);
    let shown = format!("{styled_text:?} {:?}", styled_text.runs[1]);
    for mail in ["secret", "plan", "e.com", "go"] {
        assert!(!shown.contains(mail), "{mail} in {shown}");
    }
    assert!(shown.contains("strong: true"), "{shown}");
}
