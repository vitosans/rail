//! The scanner's styled text: which stretches are strong, emphasised, linked or quoted, that
//! the text is the body text Rail stores, and that hostile nesting stays linear.

use std::time::Instant;

use super::gmail::SLOWDOWN;
use super::html::{Run, Style, html_styled, html_text};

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

#[test]
fn the_text_is_the_body_text_rail_stores_with_controls_removed() {
    let html = "<p>a<b>b&#x202e;c</b></p><ul><li>one<li><i>two</i></ul>\
                <table><tr><td>x</td><td><a href='https://e.com'>y</a></td></tr></table>";
    let joined: String = html_styled(html)
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(joined, html_text(html).replace('\u{202e}', ""));
    assert!(!joined.contains('\u{202e}'));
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
    assert_eq!(
        rich.runs
            .iter()
            .map(|r| r.text.as_str())
            .collect::<String>(),
        html_text(html)
    );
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

#[test]
fn hidden_preheaders_keep_plain_text_and_numbers_without_exposing_their_images() {
    let html = "<head hidden bgcolor=red><title>title</title></head>\
                <span style='display:none'><b>preview</b><a href='https://hidden.test'>x</a>\
                <img src=cid:tracking></span><img hidden src=cid:hidden><div hidden>again</div>\
                <p><a href='https://shown.test'>read</a><img src=cid:visible></p>";
    let rich = html_styled(html);
    let joined: String = rich.runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(joined, html_text(html));
    assert!(joined.contains("previewx[1]"));
    let visible: String = rich
        .runs
        .iter()
        .filter(|r| !r.style.hidden)
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(visible.trim(), "read[2]");
    assert!(rich.runs.iter().all(|r| r.style.background.is_none()));
    assert_eq!(rich.links, ["https://hidden.test", "https://shown.test"]);
    assert_eq!(rich.images.len(), 1);
    assert_eq!(rich.images[0].src, "cid:visible");
}

#[test]
fn optional_paragraph_and_list_end_tags_do_not_hide_visible_siblings() {
    let html = "<p hidden>preview<div>body</div><ul><li hidden>old<ul><li>nested</li></ul>\
                <li>new</ul>";
    let rich = html_styled(html);
    let visible: String = rich
        .runs
        .iter()
        .filter(|r| !r.style.hidden)
        .map(|r| r.text.as_str())
        .collect();
    assert!(visible.contains("body"));
    assert!(visible.contains("new"));
    assert!(!visible.contains("old"));
    assert!(!visible.contains("nested"));
}

/// Rich mode shows exactly `Visible`; the stored text keeps every word, hidden or not.
fn assert_paragraph_visibility(html: &str) {
    let (mut visible, mut joined) = (String::new(), String::new());
    for run in html_styled(html).runs {
        joined.push_str(&run.text);
        if !run.style.hidden {
            visible.push_str(&run.text);
        }
    }
    assert_eq!(visible.trim(), "Visible", "{html}");
    assert_eq!(joined, html_text(html), "{html}");
    assert!(joined.contains("preview"), "{html}");
}

/// Everything after the hidden element stays hidden, and the reader is told so.
fn assert_hidden_to_the_end(html: &str) {
    let rich = html_styled(html);
    assert!(rich.runs.iter().all(|r| r.style.hidden), "{html}");
    assert!(rich.hidden_text_at_eof, "{html}");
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
fn an_unstyled_ancestors_end_tag_closes_hidden_descendants() {
    assert_paragraph_visibility("<div><span hidden>preview</div>Visible");
    assert_paragraph_visibility("<b><span hidden>preview</b>Visible");
    assert_paragraph_visibility(
        "<html><body><center><span style='display:none'>preview</center>Visible",
    );
    for html in [
        "<div><span hidden>preview</div>Visible",
        "<b><span hidden>preview</b>Visible",
    ] {
        assert!(!html_styled(html).hidden_text_at_eof, "{html}");
    }
}

#[test]
fn an_unstyled_ancestors_end_tag_closes_nested_unclosed_hidden_descendants() {
    assert_paragraph_visibility(
        "<div><div><span hidden>preview<em><span style='display:none'>deeper</div>Visible</div>",
    );
    // The inner end tag closes only what the inner element holds.
    assert_paragraph_visibility("<div><span hidden>preview<div><u>inner</div>still</div>Visible");
}

#[test]
fn a_cell_end_closes_hidden_descendants_of_the_cell() {
    assert_paragraph_visibility(
        "<table><tr><td><span hidden>preview</td><td>Visible</td></tr></table>",
    );
    assert_paragraph_visibility(
        "<div><table><tr><td><font><span hidden>preview</font></td></tr></table></div>Visible",
    );
}

#[test]
fn an_end_tag_without_an_open_element_closes_nothing() {
    assert_paragraph_visibility(
        "<div><span hidden>preview</section></b></td></p>more</div>Visible",
    );
    assert_hidden_to_the_end("<span hidden>preview</div></b>more");
}

/// A browser ignores an end tag that would have to cross a special element (or, for `body`
/// and `html`, any end tag at all), so the text after it is still inside the hidden element.
#[test]
fn an_end_tag_does_not_cut_through_an_element_a_browser_keeps_open() {
    for html in [
        "<span><div hidden>preview</span>secret</div>Visible",
        "<body><div hidden>preview</body>secret</div>Visible",
        "<html><body><p hidden>preview</html>secret</p>Visible",
        "<b><div hidden>preview</b>secret</div>Visible",
        "<a><div hidden>preview<a>secret</div>Visible",
        "<form><div hidden>preview</form>secret</div>Visible",
        "<h1 hidden><div><h2>preview</h1>secret</h2>Visible",
        "<ul><li><section hidden>preview<li>secret</section></ul>Visible",
        "<td><span hidden>preview</td>secret</span>Visible",
        "<svg><span hidden>preview</svg>secret</span>Visible",
        "<p hidden>preview<button></p>secret</button></p>Visible",
        "<div hidden><object>preview</div>secret</object></div>Visible",
    ] {
        assert_paragraph_visibility(html);
    }
}

/// Markup inside these elements is text to a browser, so it closes nothing around them.
#[test]
fn tags_inside_a_raw_text_element_close_nothing() {
    for raw in ["textarea", "xmp", "iframe", "noembed", "noframes"] {
        assert_paragraph_visibility(&format!(
            "<div hidden>preview<{raw}></div><span></{raw}>secret</div>Visible"
        ));
    }
    assert_hidden_to_the_end("<div hidden>preview<plaintext></div></plaintext>secret");
    // Where a browser ends the raw text sooner (an end tag inside a quoted attribute, or
    // inside `svg`, where these are ordinary elements), a hidden element there hides the rest.
    assert_hidden_to_the_end("<textarea><x y=\"</textarea>\"><span hidden>preview</span>secret");
    assert_hidden_to_the_end("<svg><textarea><span hidden>preview</span>secret");
}

/// Inside `svg` and `math` a browser reads tags by other rules, and some of their elements
/// stop an end tag as a table cell does: no tag reaches out of them.
#[test]
fn no_tag_reaches_out_of_foreign_content() {
    for html in [
        "<div hidden>preview<svg><foreignObject></div>secret</foreignObject></svg></div>Visible",
        "<span hidden>preview<math><mi></span>secret</mi></math></span>Visible",
        "<p hidden>preview<svg><section>secret</section></svg></p>Visible",
    ] {
        assert_paragraph_visibility(html);
    }
}

/// Only the first bytes of a name are kept, so a long name's end tag cannot be told apart.
#[test]
fn a_hidden_element_with_a_long_name_hides_the_rest_of_the_message() {
    assert_hidden_to_the_end("<my-custom-element hidden>preview</my-custom-elemenX>secret");
    assert_paragraph_visibility("<div hidden>preview<my-custom-element></div>Visible");
}

/// Without a doctype a browser keeps a table inside the open paragraph.
#[test]
fn a_table_stays_inside_a_hidden_paragraph() {
    assert_paragraph_visibility(
        "<p hidden>preview<table><tr><td>secret</td></tr></table></p>Visible",
    );
    let rich = html_styled("<p style=color:red>one<table><tr><td>two</td></tr></table>");
    let two = rich.runs.iter().find(|r| r.text.contains("two")).unwrap();
    assert_eq!(two.style.foreground, None);
}

#[test]
fn a_formatting_end_tag_across_a_block_ends_its_paint_with_the_block() {
    let html = "<font color=red><div>one</font>two</div>three";
    let rich = html_styled(html);
    let look = |word: &str| {
        rich.runs
            .iter()
            .find(|r| r.text.contains(word))
            .unwrap()
            .style
    };
    assert_eq!(look("one").foreground, Some([255, 0, 0]));
    assert_eq!(look("three").foreground, None);
    assert_paragraph_visibility("<b hidden><div>preview</b>more</div>Visible");
}

#[test]
fn a_hidden_body_tag_hides_the_rest_of_the_message() {
    let rich = html_styled("<div>shown<body hidden>preview</div>secret");
    let visible: Vec<_> = rich.runs.iter().filter(|r| !r.style.hidden).collect();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].text, "shown");
    assert!(rich.hidden_text_at_eof);
}

/// A browser opens a formatting element again after the end tag of the element around it,
/// so its text stays hidden until its own end tag.
#[test]
fn a_hidden_formatting_element_stays_hidden_after_its_ancestor_closes() {
    for html in [
        "<div><b hidden>preview</div>secret</b>Visible",
        "<center><i style='display:none'>preview</center>secret</i>Visible",
        "<p><a hidden>preview<p>secret</a>Visible",
        "<div><b hidden>preview</div><div>secret</b>Visible</div>",
        "<b><i hidden>preview</b>secret</i>Visible",
        "<div><a hidden>preview</div>secret<a>Visible",
        "<div><b><div><b hidden>preview</div>secret</b>Visible</b>",
        // Its end tag ends the newest of that name, which may be one that hides nothing.
        "<div><b hidden>preview<b></div>one</b>secret</b>Visible",
        "<div><b hidden>preview<i></div></i>secret</b>Visible",
        "<b hidden><div>preview<b></div>one</b>secret</b>Visible",
        "<b><span hidden>preview<i><b></i>one</b>secret</span></b>Visible",
        // A cell's end drops it, and an ancestor's own `hidden` ends with the ancestor.
        "<table><tr><td><b hidden>preview</td><td>Visible</td></tr></table>",
        "<div hidden><b>preview</div>Visible",
    ] {
        assert_paragraph_visibility(html);
    }
    assert_hidden_to_the_end("<div><b hidden>preview</div>secret");
    assert_hidden_to_the_end("<center><i style=\"display:none\">x</center>Visible");
    // An end tag inside a later cell cannot reach it.
    assert_hidden_to_the_end("<div><b hidden>preview</div><table><tr><td></b>secret");
    // More of them than Rail remembers: hidden to the end.
    let many = format!(
        "<div>{}preview</div>{}secret",
        "<b hidden>".repeat(40),
        "</b>".repeat(40)
    );
    assert_hidden_to_the_end(&many);
}

#[test]
fn hidden_text_past_the_style_cap_ends_only_at_its_own_end_tag() {
    for depth in [63, 64, 65, 120] {
        let html = format!(
            "{}<span hidden>preview</q>secret</span>Visible",
            "<div>".repeat(depth)
        );
        assert_paragraph_visibility(&html);
        let html = format!(
            "<div hidden>{}preview{}secret{}Visible",
            "<div>".repeat(depth),
            "</q>".repeat(depth),
            "</div>".repeat(depth + 1)
        );
        assert_paragraph_visibility(&html);
    }
}

#[test]
fn nesting_past_the_open_element_cap_never_shows_hidden_text_again() {
    let nested = |depth: usize| {
        format!(
            "{}<span hidden>preview</q></span>{}secret",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        )
    };
    let visible = |html: &str| -> String {
        let runs = html_styled(html).runs;
        let shown = runs.iter().filter(|r| !r.style.hidden);
        shown.map(|r| r.text.as_str()).collect()
    };
    assert_eq!(visible(&nested(127)).trim(), "secret");
    for depth in [128, 129, 1000] {
        assert_hidden_to_the_end(&nested(depth));
    }
    // Past the cap no end tag is believed: text is shown until the next hidden element.
    let later = format!(
        "{}shown{}<span hidden>preview</span>secret",
        "<div>".repeat(300),
        "</div>".repeat(300)
    );
    assert_eq!(visible(&later).trim(), "shown");
    assert!(html_styled(&later).hidden_text_at_eof);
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
fn overflow_falls_back_to_text_and_restores_visibility_and_outer_paint() {
    let html = format!(
        "<table><tr><td bgcolor=red>{}<span hidden>preview<img src=cid:hidden></span>\
         visible{}restored</td></tr></table>",
        "<div>".repeat(80),
        "</div>".repeat(80),
    );
    let rich = html_styled(&html);
    let look = |word| {
        rich.runs
            .iter()
            .find(|r| r.text.contains(word))
            .unwrap()
            .style
    };
    assert!(look("preview").hidden);
    assert!(rich.images.is_empty());
    assert!(!look("visible").hidden);
    assert_eq!(look("visible").cell, None);
    assert_eq!(look("restored").cell_background, Some([255, 0, 0]));
}

#[test]
fn deep_style_nesting_stays_linear_and_short() {
    let mut html = String::new();
    while html.len() < 10 * 1024 * 1024 {
        html.push_str("<b><i><blockquote>x");
    }
    html.push_str("<p>zzend</p>");
    let started = Instant::now();
    let styled_text = html_styled(&html);
    let took = started.elapsed();
    let length: usize = styled_text.runs.iter().map(|r| r.text.len()).sum();
    assert!(took.as_secs() < 5 * u64::from(SLOWDOWN), "took {took:?}");
    assert!(styled_text.runs.len() <= length);
    assert!(
        styled_text
            .runs
            .last()
            .is_some_and(|r| r.text.ends_with("zzend"))
    );
}

/// A stray end tag finds no open element of its name without walking the open ones.
#[test]
fn stray_end_tags_over_open_wrappers_stay_linear_and_short() {
    for wrapper in ["<u>", "<div style=color:red>"] {
        let mut html = wrapper.repeat(64);
        while html.len() < 10 * 1024 * 1024 {
            html.push_str("</q>x");
        }
        html.push_str("<p>zzend</p>");
        let started = Instant::now();
        let styled_text = html_styled(&html);
        let took = started.elapsed();
        assert!(
            took.as_secs() < 5 * u64::from(SLOWDOWN),
            "{wrapper} took {took:?}"
        );
        let last = styled_text.runs.last();
        assert!(last.is_some_and(|r| r.text.ends_with("zzend")));
    }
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
