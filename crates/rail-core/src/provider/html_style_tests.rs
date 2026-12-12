//! The scanner's styled text: which stretches are strong, emphasised, linked or quoted, that
//! the text is the body text Rail stores, and that hostile nesting stays linear.

use std::time::{Duration, Instant};

use super::gmail::SLOWDOWN;
use super::html::{MAX_DEPTH, MAX_LEADING, Run, Style, Styled, html_styled, html_text};

/// The style of the first run holding `word`.
fn style_of(rich: &Styled, word: &str) -> Style {
    rich.runs
        .iter()
        .find(|r| r.text.contains(word))
        .unwrap_or_else(|| panic!("no run holds {word}"))
        .style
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
fn legacy_color_attributes_paint_bare_six_digit_hex() {
    let html =
        r#"<table><tr><td bgcolor="003366"><font color="ffffff">Header</font></td></tr></table>"#;
    let styled = html_styled(html);
    let header = styled
        .runs
        .iter()
        .find(|r| r.text == "Header")
        .unwrap()
        .style;
    assert_eq!(header.background, Some([0, 0x33, 0x66]));
    assert_eq!(header.cell_background, Some([0, 0x33, 0x66]));
    assert_eq!(header.foreground, Some([255; 3]));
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

/// Breaks between the rows of a table nested in a painted cell carry that cell and its paint.
#[test]
fn breaks_between_nested_rows_carry_the_painted_cell_holding_them() {
    let html = "<table><tr><td bgcolor=navy>Intro<table><tr><td>A</td><td>B</td></tr>\
                </table></td><td>Side</td></tr></table>";
    let runs = html_styled(html).runs;
    let navy = (Some((1, 0)), Some([0, 0, 128]));
    let cell = |at: usize| (runs[at].style.cell, runs[at].style.cell_background);
    assert_eq!(
        (runs[0].text.as_str(), runs[2].text.as_str()),
        ("Intro", "A")
    );
    assert_eq!((runs[1].text.as_str(), cell(1)), ("\n\n", navy));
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
fn a_wider_row_nested_in_one_column_names_that_column_past_single_cell_wrappers() {
    let nested = "<table><tr><td>Intro<table><tr><td>A</td><td>B</td></tr></table>Outro</td>\
                  <td>Sidebar</td></tr></table>";
    assert_eq!(html_styled(nested).enclosing, [None, Some((1, 0))]);
    let wrapped = "<table><tr><td>Lead</td><td><table><tr><td><table><tr><td>a</td>\
                   <td>b</td></tr></table></td></tr></table></td></tr></table>";
    assert_eq!(html_styled(wrapped).enclosing, [None, None, Some((1, 1))]);
    let single = "<table><tr><td><table><tr><td>a</td><td>b</td></tr></table></td></tr></table>";
    assert!(html_styled(single).enclosing.iter().all(Option::is_none));
}

#[test]
fn a_nested_row_carries_the_paint_of_the_cell_holding_it_not_of_its_own_cells() {
    let (grey, navy) = (Some([0xee; 3]), Some([0, 0, 128]));
    let holders = |html| html_styled(html).holder_paint;
    let nested = "<table><tr><td bgcolor='#eeeeee'><table><tr><td bgcolor=navy>A</td>\
                  <td>B</td></tr></table></td><td>Side</td></tr></table>";
    assert_eq!(holders(nested), [None, grey]);
    let wrapped = "<table><tr><td>Lead</td><td bgcolor='#eeeeee'><table><tr><td bgcolor=navy>\
                   <table><tr><td>a</td><td>b</td></tr></table></td></tr></table></td></tr>\
                   </table>";
    assert_eq!(holders(wrapped), [None, grey, navy]);
    let unpainted = "<table><tr><td><table><tr><td bgcolor=navy>a</td><td>b</td></tr></table>\
                     </td><td>c</td></tr></table>";
    assert!(holders(unpainted).iter().all(Option::is_none));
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

fn assert_paragraph_visibility(html: &str) {
    let rich = html_styled(html);
    let visible: String = rich
        .runs
        .iter()
        .filter(|r| !r.style.hidden)
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(visible.trim(), "Visible");
    let plain = html_text(html);
    let joined: String = rich.runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(joined, plain);
    assert!(plain.contains("preview"));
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

/// Like a browser, an end tag closes a non-formatting element left open inside it, even when
/// no outer element was painted.
#[test]
fn an_end_tag_closes_hiding_left_open_inside_an_unpainted_parent() {
    let rich = html_styled("<div><span style='display:none'>preview</div>Body text");
    let visible: String = rich
        .runs
        .iter()
        .filter(|r| !r.style.hidden)
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(visible.trim(), "Body text");
}

#[test]
fn an_end_tag_closes_paint_left_open_inside_an_unpainted_parent() {
    let grey = Style {
        foreground: Some([0x99; 3]),
        ..Style::PLAIN
    };
    assert_eq!(
        runs("<div><span style='color:#999999'>Footer</div>Main body"),
        vec![styled("Footer", grey), plain("\nMain body")]
    );
}

/// Browsers differ here. `font` is one of the WHATWG active formatting elements (a, b, big,
/// code, em, font, i, nobr, s, small, strike, strong, tt, u): when a block's end tag closes
/// one left open, a browser reopens it for the text that follows, so "Main body" turns grey
/// too. Rail ends the paint at the block's end tag instead, as it does for a `span`: mail
/// leaves footer and preheader tags open, and carrying their colour on would paint the body
/// the reader opened the message for.
#[test]
fn paint_left_open_in_a_formatting_element_ends_with_its_block() {
    let grey = Style {
        foreground: Some([0x99; 3]),
        ..Style::PLAIN
    };
    assert_eq!(
        runs("<div><font color=#999999>Footer</div>Main body"),
        vec![styled("Footer", grey), plain("\nMain body")]
    );
    assert_eq!(
        runs("<p><font color=#999999>Footer</p><p>Main body"),
        vec![styled("Footer", grey), plain("\n\nMain body")]
    );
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
fn overflow_unclosed_element_does_not_swallow_a_capped_end_tag() {
    // table, tr, td and the divs fill the cap; the unclosed <p> opens past it.
    let html = format!(
        "<table><tr><td bgcolor=red>{}<p>deep</div><div>later</div>{}</td></tr></table>",
        "<div>".repeat(MAX_DEPTH - 3),
        "</div>".repeat(MAX_DEPTH - 4),
    );
    let rich = html_styled(&html);
    let look = |word| {
        rich.runs
            .iter()
            .find(|r| r.text.contains(word))
            .unwrap()
            .style
    };
    assert_eq!(look("deep").cell, None, "the <p> opened past the cap");
    assert_eq!(look("later").cell, Some((1, 0)));
    assert_eq!(look("later").cell_background, Some([255, 0, 0]));
}

#[test]
fn overflow_stray_end_tag_cannot_reveal_hidden_text() {
    let html = format!(
        "<table><tr><td>{}<span hidden>secret</b>still</span>shown{}</td></tr></table>",
        "<div>".repeat(MAX_DEPTH - 3),
        "</div>".repeat(MAX_DEPTH - 3),
    );
    let rich = html_styled(&html);
    let look = |word| {
        rich.runs
            .iter()
            .find(|r| r.text.contains(word))
            .unwrap()
            .style
    };
    assert_eq!(look("secret").cell, None, "the <span> opened past the cap");
    assert!(look("still").hidden);
    assert!(!look("shown").hidden);
    assert_eq!(
        look("shown").cell,
        Some((1, 0)),
        "its end tag ended the overflow"
    );
}

/// Past the cap, under seventeen elements of distinct names left open, a stray end tag
/// cannot end hiding that started there.
#[test]
fn overflow_stray_end_tag_past_many_names_cannot_reveal_hidden_text() {
    let mut names = String::new();
    for i in 0..=16 {
        names.push_str("<x");
        names.push_str(&i.to_string());
        names.push('>');
    }
    let html = format!(
        "<table><tr><td>{}{names}<span hidden>secret</b>still</span>after",
        "<div>".repeat(MAX_DEPTH - 3)
    );
    let rich = html_styled(&html);
    assert_eq!(style_of(&rich, "secret").cell, None, "past the cap");
    assert!(style_of(&rich, "secret").hidden);
    assert!(style_of(&rich, "still").hidden);
    assert!(!style_of(&rich, "after").hidden);
}

/// Past the cap, hiding ends at its element's own end tag (not a nested one of the same
/// name) or at the end tag of an element opened before it, which closes it too; not at the
/// end tag of an element opened inside it, even one named like an element opened before it.
/// Elements opened inside it end with it, so a later end tag of theirs is stray.
#[test]
fn overflow_hiding_ends_with_its_element() {
    let full = format!("<table><tr><td>{}", "<div>".repeat(MAX_DEPTH - 3));
    for (html, hidden, shown) in [
        (
            format!("{full}<span hidden>a<span>b</span>inner</span>outer"),
            "inner",
            "outer",
        ),
        (
            format!("{full}<q><span hidden>secret</q>after"),
            "secret",
            "after",
        ),
        (
            format!("{full}<q><span hidden>a<q>b</q>still</span>after"),
            "still",
            "after",
        ),
        (
            format!("{full}<span hidden>a<q>b</span>shown<span hidden>c</q>still"),
            "still",
            "shown",
        ),
    ] {
        let rich = html_styled(&html);
        assert_eq!(style_of(&rich, hidden).cell, None, "{hidden}: past the cap");
        assert!(style_of(&rich, hidden).hidden, "{hidden}");
        assert!(!style_of(&rich, shown).hidden, "{shown}");
    }
}

/// Unpainted wrappers take a scope each, so a cell as deep as newsletter templates nest it
/// keeps its layout and paint.
#[test]
fn a_cell_under_deep_unpainted_wrappers_keeps_its_layout_and_paint() {
    let html = format!(
        "{}<table><tr><td bgcolor=red>{}x",
        "<div>".repeat(40),
        "<div>".repeat(30)
    );
    let x = style_of(&html_styled(&html), "x");
    assert_eq!(x.cell, Some((1, 0)));
    assert_eq!(x.cell_background, Some([255, 0, 0]));
}

/// Unpainted wrappers below the first table, painted or hidden element (a mail's `html`,
/// `body` and outer `div`s) take a scope each but leave the whole cap to what they hold, as
/// when Rail did not keep them: a cell under them keeps its layout and paint as deep as the
/// cap allows, and no deeper. Past their own budget, and from a painted or hidden one up,
/// wrappers count toward the cap.
#[test]
fn leading_unpainted_wrappers_leave_the_cap_to_what_they_hold() {
    let x = |outer: &str, inner: usize| {
        let inner = "<div>".repeat(inner);
        let html = format!("{outer}<table><tr><td bgcolor=red>{inner}x");
        style_of(&html_styled(&html), "x")
    };
    let wrappers = |count: usize| "<div class=wrap>".repeat(count);
    let newsletter = x(&"<div>".repeat(19), 61);
    assert_eq!(newsletter.cell, Some((1, 0)));
    assert_eq!(newsletter.cell_background, Some([255, 0, 0]));
    let full = x(&wrappers(19), MAX_DEPTH - 3);
    assert_eq!(full.cell, Some((1, 0)));
    assert_eq!(full.cell_background, Some([255, 0, 0]));
    assert_eq!(
        x(&wrappers(19), MAX_DEPTH - 2).cell,
        None,
        "one more overflows"
    );
    assert_eq!(x(&wrappers(MAX_LEADING), MAX_DEPTH - 3).cell, Some((1, 0)));
    let spent = x(&wrappers(MAX_LEADING + 1), MAX_DEPTH - 3);
    assert_eq!(spent.cell, None, "past the budget, a wrapper counts");
    let closed = format!("{}{}", wrappers(19), "</div>".repeat(19));
    let after_closed = x(&closed, MAX_DEPTH - 2);
    assert_eq!(
        after_closed.cell, None,
        "closed wrappers leave no room behind"
    );
    for marked in ["<font color=red>", "<div hidden>"] {
        // The marked wrapper, 18 inside it and the table's three scopes leave 60 to the cell.
        let outer = format!("{}{marked}{}", wrappers(19), wrappers(18));
        assert_eq!(x(&outer, MAX_DEPTH - 22).cell, Some((1, 0)), "{marked}");
        assert_eq!(
            x(&outer, MAX_DEPTH - 21).cell,
            None,
            "{marked}: one more overflows"
        );
    }
}

/// More pairs than the stack could hold, leading wrappers and cap together: each `dt` and
/// `dd` whose end tag mail left out ends at the next one.
#[test]
fn unclosed_terms_and_descriptions_end_at_the_next_one() {
    let html = format!(
        "<dl>{}<table><tr><td bgcolor=red>z",
        "<dt>x<dd>y".repeat(MAX_LEADING + MAX_DEPTH)
    );
    let z = style_of(&html_styled(&html), "z");
    assert_eq!(z.cell, Some((1, 0)));
    assert_eq!(z.cell_background, Some([255, 0, 0]));
}

#[test]
fn unclosed_table_sections_end_at_the_next_section() {
    let sections = "<thead><tr><td>h</td></tr><tbody><tr><td>b</td></tr><tfoot><tr><td>f</td></tr>";
    let html = format!(
        "<table>{}<tbody><tr><td bgcolor=red>z",
        sections.repeat(MAX_DEPTH)
    );
    let z = style_of(&html_styled(&html), "z");
    let row = u32::try_from(3 * MAX_DEPTH + 1).unwrap();
    assert_eq!(z.cell, Some((row, 0)));
    assert_eq!(z.cell_background, Some([255, 0, 0]));
}

#[test]
fn unclosed_options_end_at_the_next_option() {
    let html = format!(
        "<table><tr><td bgcolor=red><select>{}<option>z",
        "<option>o".repeat(MAX_DEPTH)
    );
    let z = style_of(&html_styled(&html), "z");
    assert_eq!(z.cell, Some((1, 0)));
    assert_eq!(z.cell_background, Some([255, 0, 0]));
}

/// A term in a nested list cannot end the outer list's hidden description, nor an option in a
/// nested select the outer hidden option.
#[test]
fn implied_ends_stop_at_a_nested_list_or_select() {
    for html in [
        "<dl><dd hidden>preview<dl><dt>secret</dl></dl>shown",
        "<option hidden>preview<select><option>secret</select></option>shown",
    ] {
        let rich = html_styled(html);
        assert!(style_of(&rich, "secret").hidden, "{html}");
        assert!(!style_of(&rich, "shown").hidden, "{html}");
    }
}

/// As in browsers, a term or description ends an open one only up to the nearest list, list
/// item or other block but a div, p or address, and an option ends an option only when it is
/// the innermost element. What the one left open hides stays hidden.
#[test]
fn implied_ends_stop_where_browsers_stop() {
    for (html, word, hidden) in [
        ("<dl><dd hidden>preview<ul><li><dt>secret", "secret", true),
        ("<dl><dd hidden>preview<ul><dt>secret", "secret", true),
        (
            "<dl><dd hidden>preview<blockquote><dt>secret",
            "secret",
            true,
        ),
        ("<dl><dt hidden>preview<section><dd>secret", "secret", true),
        ("<dl><dd hidden>preview<div><dt>shown", "shown", false),
        ("<dl><dd hidden>preview<p>more<dt>shown", "shown", false),
        ("<option hidden>a<span>b<option>secret", "secret", true),
        ("<option hidden>a<option>shown", "shown", false),
    ] {
        let rich = html_styled(html);
        assert_eq!(style_of(&rich, word).hidden, hidden, "{html}");
    }
}

/// An end tag closes its term or description through a nested list left open, as in browsers
/// and before implied ends were added: the text after it shows.
#[test]
fn a_term_or_description_end_tag_closes_through_a_nested_list() {
    for html in [
        "<dl><dd hidden>a<dl><dt>b</dd>shown",
        "<dl><dt hidden>a<dl><dd>b</dt>shown",
    ] {
        assert!(!style_of(&html_styled(html), "shown").hidden, "{html}");
    }
}

/// Past the cap, a start tag still ends the element it ends at a shallow depth, so that
/// element's end tag is stray there too and cannot reveal hidden text. A list, select or other
/// block opened past the cap still keeps its items from ending one outside it, and an option
/// still ends no option it does not follow directly. Each body runs at both depths, its first
/// element filling the cap: what it hides shallow stays hidden past the cap.
#[test]
fn overflow_implied_ends_hide_what_they_hide_shallow() {
    let deep = |body: &str| {
        let fill = "<div>".repeat(MAX_DEPTH - 4);
        html_styled(&format!("<table><tr><td>{fill}{body}"))
    };
    for (body, hidden) in [
        (
            "<div><i>probe<p>lead<div><span hidden>secret</p>more</span>after",
            "more",
        ),
        (
            "<div><i>probe<dd>lead<dt><span hidden>secret</dd>more",
            "more",
        ),
        ("<p><i>probe<div>lead<span hidden>secret</p>more", "more"),
        (
            "<div><i>probe<li>lead<span hidden>secret<ul><li>inner",
            "inner",
        ),
        ("<li hidden><i>probe<ul><li>inner", "inner"),
        ("<dd hidden><i>probe<dl><dt>inner", "inner"),
        ("<option hidden><i>probe<select><option>inner", "inner"),
        ("<dd hidden><i>probe<blockquote><dt>inner", "inner"),
        ("<dd hidden><i>probe<ul><dt>inner", "inner"),
        ("<option hidden><i>probe<span>b<option>inner", "inner"),
    ] {
        let shallow = html_styled(&format!("<table><tr><td>{body}"));
        let rich = deep(body);
        assert_eq!(style_of(&rich, "probe").cell, None, "{body}: past the cap");
        assert!(style_of(&shallow, hidden).hidden, "{body}: hidden shallow");
        assert!(style_of(&rich, hidden).hidden, "{body}");
    }
    // As shallow, the `div` ends the paragraph opened before the hidden element, and hiding with
    // it, so the paragraph's end tag is stray and what follows shows.
    let rich = deep("<div><i>probe<p>lead<span hidden>secret<div>x</p>more");
    assert_eq!(style_of(&rich, "probe").cell, None, "past the cap");
    assert!(!style_of(&rich, "more").hidden);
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

/// The shape that cost most while tags searched the stack: a stack held full, where every
/// cell and stray end tag looks for an element to close and every cell for its row. The same
/// stream runs under a shallow stack and a full one, in turn, and the best time of each is
/// compared: work that grew with the stack makes the full one several times slower on any
/// machine, while a busy machine slows both.
#[test]
fn cells_and_stray_end_tags_under_a_full_stack_stay_linear_and_short() {
    const ROUNDS: usize = 5;
    let stream = format!(
        "<td>cell</td>{}<p>zzend</p>",
        "<td></td></b></b></b>".repeat(50_000)
    );
    let shallow = format!("<table><tr>{stream}");
    let full = format!("<table><tr>{}{stream}", "<div>".repeat(MAX_DEPTH - 3));
    let cell = style_of(&html_styled(&full), "cell").cell;
    assert_eq!(cell, Some((1, 0)), "the cells sit at the cap, not past it");
    let time = |html: &str| {
        let started = Instant::now();
        let styled_text = html_styled(html);
        let took = started.elapsed();
        assert!(
            styled_text
                .runs
                .last()
                .is_some_and(|r| r.text.ends_with("zzend"))
        );
        took
    };
    let (mut shallow_best, mut full_best, mut full_total) =
        (Duration::MAX, Duration::MAX, Duration::ZERO);
    for _ in 0..ROUNDS {
        shallow_best = shallow_best.min(time(&shallow));
        let took = time(&full);
        full_best = full_best.min(took);
        full_total += took;
    }
    eprintln!("{MAX_DEPTH} deep: best {full_best:?}, shallow {shallow_best:?}, all {full_total:?}");
    assert!(
        full_best < shallow_best * 2,
        "{full_best:?} against {shallow_best:?} shallow"
    );
    assert!(
        full_total.as_secs() < 5 * u64::from(SLOWDOWN),
        "took {full_total:?}"
    );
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
