//! Which text stays hidden when markup leaves elements open: what a start tag ends implicitly,
//! what a stray end tag cannot reach, and that past the depth cap the scan still knows the
//! order of open elements, so a body hides the same words there as at a shallow depth.

use std::fmt::Write as _;
use std::time::Instant;

use super::gmail::SLOWDOWN;
use super::html::{MAX_DEPTH, MAX_PLAIN, MAX_TAG_BYTES, Style, Styled, html_styled, html_text};

/// The style of the first run holding `word`.
pub(super) fn style_of(rich: &Styled, word: &str) -> Style {
    rich.runs
        .iter()
        .find(|r| r.text.contains(word))
        .unwrap_or_else(|| panic!("no run holds {word}"))
        .style
}

/// `body` in a table cell after an open `<i>probe`, scanned shallow and with `<div>`s filling
/// the cap below the `<i>`, so that the `<i>` and all of `body` open past the cap.
pub(super) fn at_both_depths(body: &str) -> [(&'static str, Styled); 2] {
    let shallow = html_styled(&format!("<table><tr><td><i>probe{body}"));
    let fill = "<div>".repeat(MAX_DEPTH - 3);
    let deep = html_styled(&format!("<table><tr><td>{fill}<i>probe{body}"));
    assert_eq!(style_of(&deep, "probe").cell, None, "{body}: past the cap");
    assert!(
        style_of(&shallow, "probe").cell.is_some(),
        "{body}: shallow"
    );
    [("shallow", shallow), ("past the cap", deep)]
}

/// Each `(body, word, hidden)`: whether `word` is hidden, at both depths. Every case runs
/// before the test fails, and the failure lists each one that went wrong.
pub(super) fn assert_hidden_at_both_depths(cases: &[(&str, &str, bool)]) {
    let mut wrong = Vec::new();
    for &(body, word, hidden) in cases {
        for (depth, rich) in at_both_depths(body) {
            if style_of(&rich, word).hidden != hidden {
                wrong.push(format!("{depth}: {word} hidden {}: {body}", !hidden));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Past the cap, a list or block that has closed no longer stands between a start tag and the
/// item it ends, and an end tag cannot reach past a table opened there. So an item's or
/// paragraph's end tag that is stray shallow is stray past the cap too, and cannot end hiding.
#[test]
fn overflow_ends_what_a_shallow_scan_ends_after_blocks_close() {
    let mut names = String::new();
    for i in 0..=16 {
        write!(names, "<x{i}>").expect("a String takes any text");
    }
    assert_hidden_at_both_depths(&[
        (
            "<li>a<ul>q</ul><li>b</li><span hidden>s</li>more",
            "more",
            true,
        ),
        (
            "<dd>a<blockquote>q</blockquote><dd>b</dd><span hidden>s</dd>more",
            "more",
            true,
        ),
        ("<b>a<table><td><i hidden>s</b>more", "more", true),
        (
            &format!("{names}<li>a<li>b</li><span hidden>s</li>more"),
            "more",
            true,
        ),
        (
            "<li>a<ul>q</ul><li>b</li><span hidden>s</span>shown",
            "shown",
            false,
        ),
        ("<q><span hidden>s</q>shown", "shown", false),
    ]);
}

/// A table opened past the cap lays nothing out: it takes no row id and no column of the
/// capped row around it.
#[test]
fn a_table_past_the_cap_takes_no_row_or_column() {
    let fill = "<div>".repeat(MAX_DEPTH - 3);
    let close = "</div>".repeat(MAX_DEPTH - 3);
    let html = format!(
        "<table><tr><td>a{fill}<table><tr><td>deep<td>deeper</td></tr></table>{close}</td>\
         <td>next</td></tr></table><table><tr><td>later"
    );
    let rich = html_styled(&html);
    assert_eq!(style_of(&rich, "deep").cell, None);
    assert_eq!(style_of(&rich, "deeper").cell, None);
    assert_eq!(style_of(&rich, "next").cell, Some((1, 1)));
    assert_eq!(style_of(&rich, "later").cell, Some((2, 0)));
}

/// Past `MAX_PLAIN` open elements beyond the cap the scan stops following the markup: text
/// keeps the visibility it has there, and from the first hidden element on, the rest of the
/// mail stays hidden. It fails closed: no end tag past that point can reveal what an element
/// it lost track of hides.
#[test]
fn past_the_plain_scopes_hidden_text_stays_hidden_to_the_end() {
    let fill = "<div>".repeat(MAX_DEPTH - 3 + MAX_PLAIN);
    let rich = html_styled(&format!(
        "<table><tr><td>{fill}<b>bold</b>plain<span hidden>secret</span>after</td><td>tail"
    ));
    assert!(!style_of(&rich, "bold").hidden);
    assert!(!style_of(&rich, "plain").hidden);
    assert!(style_of(&rich, "secret").hidden);
    assert!(style_of(&rich, "after").hidden);
    assert!(style_of(&rich, "tail").hidden);
    assert_eq!(style_of(&rich, "tail").cell, None);
}

/// As in browsers, a list item ends an open one only up to the nearest list, item, term or
/// other block but a div, p or address: what the one left open hides stays hidden.
#[test]
fn a_list_item_ends_an_open_one_only_up_to_the_nearest_block_but_a_div_p_or_address() {
    assert_hidden_at_both_depths(&[
        ("<ul><li hidden>pre<blockquote><li>secret", "secret", true),
        ("<ul><li hidden>pre<section><li>secret", "secret", true),
        ("<ul><li hidden>pre<dd>x<li>secret", "secret", true),
        ("<ul><li hidden>pre<ol><li>secret", "secret", true),
        ("<ul><li hidden>pre<div><li>shown", "shown", false),
        ("<ul><li hidden>pre<p>x<li>shown", "shown", false),
        ("<ul><li hidden>pre<span>x<li>shown", "shown", false),
        ("<dl><dd hidden>pre<li>x<dt>secret", "secret", true),
    ]);
}

/// `applet`, `marquee` and `object` bound every scope but a table's, and `button` a
/// paragraph's: a block or end tag inside one cannot end a hidden element outside it.
#[test]
fn scope_boundaries_keep_what_stands_outside_them_open() {
    assert_hidden_at_both_depths(&[
        ("<p hidden>a<object><div>secret", "secret", true),
        ("<p hidden>a<applet><div>secret", "secret", true),
        ("<p hidden>a<marquee><div>secret", "secret", true),
        ("<p hidden>a<button><div>secret", "secret", true),
        ("<p hidden>a<object></p>secret", "secret", true),
        ("<div hidden>a<object></div>secret", "secret", true),
        ("<span hidden>a<marquee></span>secret", "secret", true),
        ("<p hidden>a<button></p>secret", "secret", true),
        ("<p hidden>a<span><div>shown", "shown", false),
        ("<div hidden>a<button></div>shown", "shown", false),
    ]);
}

/// A cell's own start and end tags still close it through an `object` left open, as a table's
/// structure is bounded by the table alone.
#[test]
fn cells_close_through_a_scope_boundary_left_open() {
    let rich = html_styled("<table><tr><td>a<object>x</td><td>y<object>z<td>w</table>after");
    assert_eq!(style_of(&rich, "y").cell, Some((1, 1)));
    assert_eq!(style_of(&rich, "w").cell, Some((1, 2)));
    assert_eq!(style_of(&rich, "after").cell, None);
}

/// Every block a browser starts by ending an open paragraph ends it here too, so what follows
/// a hidden paragraph left open shows.
#[test]
fn blocks_that_end_a_paragraph_show_what_follows() {
    let bodies: Vec<String> = [
        "center",
        "dialog",
        "dir",
        "summary",
        "listing",
        "xmp",
        "dd",
        "dt",
        "plaintext",
    ]
    .iter()
    .map(|block| format!("<p hidden>a<{block}>shown"))
    .collect();
    let cases: Vec<(&str, &str, bool)> = bodies
        .iter()
        .map(|b| (b.as_str(), "shown", false))
        .collect();
    assert_hidden_at_both_depths(&cases);
}

/// As in the current HTML standard, an option inside a select first ends the paragraphs, items,
/// terms and options left open on top of the stack, so the option before it ends even when such
/// an element was left open inside it; outside a select, an option ends only an option it
/// follows directly. A table or cell between them leaves the select out of scope. Anything else
/// left open still keeps the option before it open.
#[test]
fn an_option_in_a_select_ends_the_one_before_through_implied_ends() {
    assert_hidden_at_both_depths(&[
        ("<select><option hidden>a<p>b<option>shown", "shown", false),
        ("<select><option hidden>a<li>b<option>shown", "shown", false),
        (
            "<select><option hidden>a<p>b<li>c<option>shown",
            "shown",
            false,
        ),
        (
            "<select><option hidden>a<span>b<option>secret",
            "secret",
            true,
        ),
        (
            "<select><option hidden>a<p>b<span>c<option>secret",
            "secret",
            true,
        ),
        ("<option hidden>a<p>b<option>secret", "secret", true),
        (
            "<select><option hidden>a<table><tr><td><option>secret",
            "secret",
            true,
        ),
        (
            "<select><table><tr><td><option hidden>a<p>b<option>secret",
            "secret",
            true,
        ),
    ]);
}

/// The HTML special elements a list item, term or description start tag stops at: all but
/// address, div and p, and but the table parts a table already bounds.
const SPECIAL_BLOCKS: &[&str] = &[
    "applet",
    "article",
    "aside",
    "blockquote",
    "button",
    "center",
    "dd",
    "details",
    "dir",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "iframe",
    "listing",
    "main",
    "marquee",
    "menu",
    "nav",
    "noembed",
    "noframes",
    "object",
    "ol",
    "plaintext",
    "pre",
    "search",
    "section",
    "select",
    "summary",
    "textarea",
    "ul",
    "xmp",
];

/// The special elements whose content a browser reads as text and never draws: no tag inside
/// them opens, so none is left open with an item start inside it.
const DROPPED_BLOCKS: &[&str] = &["iframe", "noembed", "noframes"];

/// Every special element left open keeps a list item or a description open past a new one,
/// and a caption, which a browser never opens outside a table, does not. Inside an element
/// whose content is dropped, the item start is never read: it shows nowhere, and the text after
/// that element's end tag is still in the item it was in.
#[test]
fn every_special_element_stops_an_item_start_but_a_stray_caption() {
    let mut bodies = Vec::new();
    for block in SPECIAL_BLOCKS {
        let dropped = DROPPED_BLOCKS.contains(block);
        let after = if dropped {
            format!("x</{block}>")
        } else {
            String::new()
        };
        if dropped {
            for body in [
                format!("<ul><li hidden>pre<{block}><li>secret</{block}>"),
                format!("<dl><dd hidden>pre<{block}><dt>secret</{block}>"),
            ] {
                for (depth, rich) in at_both_depths(&body) {
                    let leaked = rich.runs.iter().any(|r| r.text.contains("secret"));
                    assert!(!leaked, "{depth}: {body}");
                }
            }
        }
        bodies.push(format!("<ul><li hidden>pre<{block}><li>{after}secret"));
        if !matches!(*block, "dd" | "dt") {
            bodies.push(format!("<dl><dd hidden>pre<{block}><dt>{after}secret"));
        }
    }
    let mut cases: Vec<(&str, &str, bool)> = bodies
        .iter()
        .map(|b| (b.as_str(), "secret", true))
        .collect();
    cases.push(("<ul><li hidden>pre<caption><li>shown", "shown", false));
    assert_hidden_at_both_depths(&cases);
}

/// As in the HTML standard, an end tag for an element that is neither special nor a formatting
/// element closes nothing when a special element left open stands before it, so what the
/// element hides stays hidden; a formatting element's end tag still ends it, and an end tag with
/// nothing special between still closes.
#[test]
fn an_inline_end_tag_cannot_close_past_a_block_left_open() {
    assert_hidden_at_both_depths(&[
        ("<span hidden>s<div>x</span>more", "more", true),
        ("<span hidden>a<p>b</span>more", "more", true),
        ("<label hidden>a<ul><li>b</label>more", "more", true),
        ("<q hidden>a<blockquote>b</q>more", "more", true),
        ("<select><option hidden>a<p>b</option>more", "more", true),
        ("<i hidden>a<div>b</i>shown", "shown", false),
        ("<font hidden>a<ul><li>b</font>shown", "shown", false),
        ("<span hidden>a<em>b</span>shown", "shown", false),
        ("<span hidden>a<div>b</div></span>shown", "shown", false),
    ]);
}

/// The end tags with a rule of their own in the HTML standard, a caption's, a column group's and a
/// dialog's, still close past a block left open inside: what follows is not hidden with them.
#[test]
fn end_tags_with_rules_of_their_own_close_past_a_block_left_open() {
    assert_hidden_at_both_depths(&[
        (
            "<table><caption hidden>t<p>x</caption><tr><td>cell",
            "cell",
            false,
        ),
        (
            "<table><colgroup hidden><div>x</colgroup><tr><td>cell",
            "cell",
            false,
        ),
        ("<dialog hidden>a<div>b</dialog>shown", "shown", false),
    ]);
}

/// As in browsers, `</body>` and `</html>` close nothing, even with no block left open before
/// them: a footer after them is still inside what was left open.
#[test]
fn body_and_html_end_tags_close_nothing() {
    assert_hidden_at_both_depths(&[
        ("<body><div hidden>s</body>more", "more", true),
        ("<html><body><div hidden>s</body></html>more", "more", true),
        ("<body><span hidden>s</body>more", "more", true),
        ("<html><span hidden>s</html>more", "more", true),
        ("<body><div hidden>s</div></body>shown", "shown", false),
    ]);
    let rich = html_styled("<html><body><div hidden>secret</body></html>footer");
    assert!(style_of(&rich, "footer").hidden);
}

/// One scope short of the freeze, the scan still follows the markup: an end tag there closes
/// the hidden element it ends.
#[test]
fn one_scope_short_of_the_freeze_end_tags_still_close() {
    let fill = "<div>".repeat(MAX_DEPTH - 3 + MAX_PLAIN - 1);
    let rich = html_styled(&format!(
        "<table><tr><td>{fill}<span hidden>secret</span>after"
    ));
    assert!(style_of(&rich, "secret").hidden);
    assert!(!style_of(&rich, "after").hidden);
}

/// As in browsers, `xmp`, `textarea` and `plaintext` read their content as text up to their own
/// end tag (`plaintext` to the end of the mail), so a tag inside closes and opens nothing;
/// `textarea` decodes character references, `xmp` keeps them as written.
#[test]
fn raw_text_elements_read_the_tags_inside_as_text() {
    assert_hidden_at_both_depths(&[
        ("<div hidden><xmp></div></xmp>a1</div>b1", "a1", true),
        ("<div hidden><xmp></div></xmp>a1</div>b1", "b1", false),
        (
            "<div hidden><textarea></div></textarea>a1</div>b1",
            "a1",
            true,
        ),
        (
            "<div hidden><textarea></div></textarea>a1</div>b1",
            "b1",
            false,
        ),
        ("<div hidden><plaintext></div>a1</div>b1", "a1", true),
        ("<div hidden><plaintext></div>a1</div>b1", "b1", true),
    ]);
    let rich = html_styled("<xmp><b>a1</b> x&amp;y</xmp><textarea>c&amp;d</textarea>");
    let text: String = rich.runs.iter().map(|r| r.text.as_str()).collect();
    assert!(text.contains("<b>a1</b> x&amp;y"), "{text}");
    assert!(text.contains("c&d"), "{text}");
    assert!(!style_of(&rich, "a1").strong);
    assert_eq!(html_text("<xmp><p>a</p></xmp>"), "<p>a</p>");
}

/// `iframe`, `noembed` and `noframes` content is never drawn: it is dropped like a script's, and
/// a tag inside it closes nothing.
#[test]
fn iframe_noembed_and_noframes_content_is_dropped() {
    for name in ["iframe", "noembed", "noframes"] {
        let body = format!("<div hidden><{name}></div></{name}>a1</div>b1");
        assert_hidden_at_both_depths(&[(&body, "a1", true), (&body, "b1", false)]);
        let rich = html_styled(&format!("<{name}>secret<p>x</p></{name}>after"));
        assert!(
            !rich.runs.iter().any(|r| r.text.contains("secret")),
            "{name}"
        );
        assert!(!style_of(&rich, "after").hidden, "{name}");
        assert_eq!(html_text(&format!("<{name}>secret</{name}>after")), "after");
    }
    let in_head = html_text("<html><head><noframes><body>x</noframes></head><body>after");
    assert_eq!(in_head, "after");
}

/// The void elements browsers still know, `keygen`, `basefont`, `bgsound` and `frame`, and
/// `image`, which a browser reads as `img`, hold nothing: what follows one is not inside it.
#[test]
fn void_elements_hold_nothing() {
    let bodies: Vec<String> = ["keygen", "basefont", "bgsound", "frame", "image"]
        .iter()
        .map(|name| format!("<{name} hidden>a1"))
        .collect();
    let cases: Vec<(&str, &str, bool)> = bodies.iter().map(|b| (b.as_str(), "a1", false)).collect();
    assert_hidden_at_both_depths(&cases);
}

/// An element whose name is longer than the bytes a plain scan compares, such as a custom
/// element, is tracked by its whole name, in any case: it hides what it holds, its own end tag
/// closes it, an end tag of another name sharing its first bytes does not, and, like any other
/// end tag, its own stops at a special element left open inside it.
#[test]
fn elements_with_long_names_open_and_close_by_their_whole_name() {
    let same_prefix = "<aaaaaaaaaaX hidden>a1<aaaaaaaaaaY>b1</aaaaaaaaaaY>c1</aaaaaaaaaaX>d1";
    let nested = "<my-long-element hidden>a1<my-long-element>b1</my-long-element>c1\
                  </my-long-element>d1";
    assert_hidden_at_both_depths(&[
        ("<custom-element hidden>a1</custom-element>b1", "a1", true),
        ("<custom-element hidden>a1</custom-element>b1", "b1", false),
        ("<CUSTOM-ELEMENT hidden>a1</custom-element>b1", "a1", true),
        ("<CUSTOM-ELEMENT hidden>a1</custom-element>b1", "b1", false),
        (same_prefix, "b1", true),
        (same_prefix, "c1", true),
        (same_prefix, "d1", false),
        ("<aaaaaaaaaaX hidden>a1<span>b1</aaaaaaaaaaY>c1", "c1", true),
        (nested, "b1", true),
        (nested, "c1", true),
        (nested, "d1", false),
        (
            "<long-element-name hidden>a1<span>b1</long-element-name>c1",
            "c1",
            false,
        ),
        (
            "<custom-element hidden>a1<div>b1</custom-element>c1",
            "c1",
            true,
        ),
    ]);
}

/// Ten MiB of elements named as long as a tag may be, each closed by an end tag of another
/// such name, scans in time linear in its size: a long name costs work in its own length only,
/// past the stack's cap too.
#[test]
fn long_names_scan_in_linear_time() {
    let name = "A".repeat(MAX_TAG_BYTES / 2);
    let pattern = format!("<{name}1>x</{name}2>");
    let mut html = String::new();
    while html.len() < 10 * 1024 * 1024 {
        html.push_str(&pattern);
    }
    html.push_str("<p>zzend</p>");
    let started = Instant::now();
    let rich = html_styled(&html);
    let took = started.elapsed();
    assert!(took.as_secs() < 5 * u64::from(SLOWDOWN), "took {took:?}");
    assert!(!style_of(&rich, "zzend").hidden);
}

/// As in browsers, a form end tag ends only the form a form start tag last opened, and only
/// when nothing that bounds a scope stands between: what it ends implicitly closes, and the
/// form leaves the stack from under anything else left open inside it, which stays open and
/// stays the form's, hidden with it. Until that end tag no other form opens, and a form start
/// tag directly in a table opens none. Every case was checked against a browser.
#[test]
fn a_form_end_tag_takes_its_form_out_from_under_what_is_left_open_inside() {
    let cleared = "<form>a1<table><tr><td></form><form hidden>b1</form>c1</td></tr></table>d1";
    let caption = "<table><caption><form hidden>a1</form></caption></table>b1";
    assert_hidden_at_both_depths(&[
        ("<form><div hidden>a1</form>b1</div>c1", "b1", true),
        ("<form><div hidden>a1</form>b1</div>c1", "c1", false),
        ("<form hidden><div>a1</form>b1</div>c1", "b1", true),
        ("<form hidden><div>a1</form>b1</div>c1", "c1", false),
        (
            "<form hidden><div><div>a1</form>b1</div>c1</div>d1",
            "c1",
            true,
        ),
        (
            "<form hidden><div><div>a1</form>b1</div>c1</div>d1",
            "d1",
            false,
        ),
        (
            "<b>a1<div>b1<form hidden><span>c1</form>d1</div>e1</b>f1",
            "d1",
            true,
        ),
        (
            "<b>a1<div>b1<form hidden><span>c1</form>d1</div>e1</b>f1",
            "e1",
            false,
        ),
        ("<div>b1<form hidden><p>c1</form>d1</div>e1", "d1", false),
        ("<ul><li hidden>pre<form><div></form><li>b1", "b1", false),
        ("<ul><li hidden>pre<form><div><li>b1", "b1", true),
        ("<form>a1<form hidden>b1</form>c1", "b1", false),
        ("<form hidden>a1<form>b1</form>c1", "b1", true),
        ("<form hidden>a1<form>b1</form>c1", "c1", false),
        ("<form>a1</form><form hidden>b1</form>c1", "b1", true),
        ("<form>a1</form><form hidden>b1</form>c1", "c1", false),
        ("<div><form>a1</div><form hidden>b1</form>c1", "b1", false),
        ("<form>x<p hidden>a1<form>b1", "b1", true),
        (cleared, "b1", true),
        (cleared, "c1", false),
        (cleared, "d1", false),
        (
            "<form hidden>a1<table><tr><td></form>b1<form>c1</form>d1</td></tr></table>e1",
            "e1",
            true,
        ),
        (
            "<table><form hidden><tr><td>a1</td></tr></form></table>b1",
            "a1",
            false,
        ),
        (
            "<table><tr><form hidden><td>a1</td></tr></table>b1",
            "a1",
            false,
        ),
        ("<table><form><tr><td><form hidden>a1", "a1", false),
        ("<table><tr><td><form hidden>a1", "a1", true),
        (caption, "a1", true),
        (caption, "b1", false),
    ]);
}

/// As in browsers, a heading start tag ends a heading that is the innermost element, and a
/// heading end tag ends the innermost heading of any level; a button or select start tag ends
/// one already open, and a select's then opens nothing; an option group in a select ends
/// what ends implicitly before it, option groups too, and outside a select an option directly
/// before it; and a `menu` does not keep a list item's end tag from ending it, as a `ul` or
/// `ol` does. Every case was checked against a browser.
#[test]
fn headings_buttons_selects_and_option_groups_end_one_left_open_as_browsers_do() {
    let past_form = "<h1 hidden>a1<form></h2>b1<form hidden>c1";
    assert_hidden_at_both_depths(&[
        ("<h1 hidden>a1<h2>b1", "b1", false),
        ("<h1 hidden>a1<p>x<h2>b1", "b1", false),
        ("<h1 hidden>a1<span><h2>b1", "b1", true),
        ("<h1 hidden>a1</h2>b1", "b1", false),
        ("<h1 hidden>a1<span>b1</h3>c1", "c1", false),
        (past_form, "b1", false),
        (past_form, "c1", false),
        ("<button hidden>a1<button>b1", "b1", false),
        ("<button hidden>a1<span><button>b1", "b1", false),
        ("<button hidden>a1<div><button>b1", "b1", false),
        ("<select hidden><option>a1<select>b1", "b1", false),
        ("<select hidden><option>a1</select>b1", "b1", false),
        ("<select hidden><table><tr><td><select>b1", "b1", true),
        (
            "<select><optgroup hidden><option>a1<optgroup>b1</select>",
            "b1",
            false,
        ),
        (
            "<select><optgroup hidden><option>a1<p>x<optgroup>b1</select>",
            "b1",
            false,
        ),
        (
            "<select><optgroup hidden><option>a1<span>x<optgroup>b1</select>",
            "b1",
            true,
        ),
        ("<option hidden>a1<optgroup>b1", "b1", false),
        ("<li hidden>a1<menu></li>b1", "b1", false),
        ("<li hidden>a1<menu><li>b1", "b1", true),
        ("<li hidden>a1<ul></li>b1", "b1", true),
    ]);
}

/// A form end tag takes its form out from under every element left open inside it, but each
/// of those opened after the form, and no form opens below one, so a mail of such forms still
/// scans in time linear in its length.
#[test]
fn forms_taken_out_from_under_open_elements_scan_in_linear_time() {
    let open = "<span>".repeat(500);
    let close = "</span>".repeat(500);
    let pattern = format!("<form hidden>{open}</form>x{close}");
    let mut html = String::new();
    while html.len() < 10 * 1024 * 1024 {
        html.push_str(&pattern);
    }
    html.push_str("<p>zzend</p>");
    let started = Instant::now();
    let rich = html_styled(&html);
    let took = started.elapsed();
    assert!(took.as_secs() < 5 * u64::from(SLOWDOWN), "took {took:?}");
    assert!(style_of(&rich, "x").hidden);
    assert!(!style_of(&rich, "zzend").hidden);
}

/// As in browsers, `html` and `body` open once: a later start tag of either opens nothing and
/// only gives its element the attributes it lacks. A `hidden` attribute, or a style where the
/// element had none, then hides all of the mail, the text and pictures before that tag too; a
/// style where the element had one already changes nothing. Every case was checked against a
/// browser.
#[test]
fn a_later_body_or_html_start_tag_only_adds_the_attributes_its_element_lacks() {
    let mut shown = Vec::new();
    for body in [
        "<body>a1<body hidden>b1",
        "<body style='color:red'>a1<body hidden>b1",
        "<body>a1<body style='display:none'>b1",
        "<p>a1</p><body hidden>b1",
        "<p>a1</p><body style='display:none'>b1",
        "<p>a1</p><html hidden>b1",
        "<body hidden>a1</body><body>b1",
        "<span>a1<body hidden>b1</span>c1",
        "<img src=cid:c>a1<body hidden>b1",
    ] {
        for (depth, rich) in at_both_depths(body) {
            if rich.runs.iter().any(|r| !r.style.hidden) || !rich.images.is_empty() {
                shown.push(format!("{depth}: {body}"));
            }
        }
    }
    assert!(shown.is_empty(), "{}", shown.join("\n"));
    assert_hidden_at_both_depths(&[
        (
            "<body style='color:red'>a1<body style='display:none'>b1",
            "b1",
            false,
        ),
        (
            "<html style='color:red'>a1<html style='display:none'>b1",
            "b1",
            false,
        ),
        ("<div hidden>a1<body>b1</div>c1", "c1", false),
        (
            "<span hidden>a1<body style='color:red'>b1</span>c1",
            "c1",
            false,
        ),
        ("<p hidden>a1<body>b1", "b1", true),
    ]);
}

/// Once every scope is taken, a `body` start tag with a `hidden` attribute still hides all of
/// the mail: the scan no longer follows the markup, but it fails closed.
#[test]
fn a_hidden_body_start_tag_past_the_plain_scopes_hides_all_of_the_mail() {
    let fill = "<div>".repeat(MAX_DEPTH - 3 + MAX_PLAIN + 1);
    let rich = html_styled(&format!("<table><tr><td>a1{fill}b1<body hidden>c1"));
    assert!(rich.runs.iter().all(|r| r.style.hidden));
}

/// Whether hidden content still open at the end of the mail hid text there (`Styled`'s
/// `hidden_text_at_eof`, which the reader shows as a muted line), however the content came to
/// be hidden: a formatting element a browser opens again after the block that closed it, text
/// a browser moves out of a table into such an element, the scan freezing hidden past the
/// plain scopes, or `html` or `body` hiding, which `</body>` does not end. Content a block
/// closed, with nothing opened again after it, or holding nothing that draws, is not counted.
#[test]
fn hidden_content_left_open_to_the_end_counts_however_it_hides() {
    let fill = "<div>".repeat(MAX_DEPTH - 3 + MAX_PLAIN);
    let frozen = format!("<table><tr><td>{fill}<span hidden>secret</span>after");
    let frozen_shown = format!("<table><tr><td>{fill}<b>bold</b>plain");
    let frozen_blank = format!("<table><tr><td>shown{fill}<span hidden>&nbsp;");
    let cases: [(&str, bool); 14] = [
        ("<p><font style=display:none>x</p>tail", true),
        ("<p><font style=display:none>x</p>", false),
        ("<p><font style=display:none>x</p>&nbsp;\u{200b}", false),
        ("<p><b hidden>x</p><table><tr>moved", true),
        ("<p><b hidden>x</p><table><tr>&nbsp;", false),
        ("<p><b hidden>x</p><table><tr><td>cell", false),
        (&frozen, true),
        (&frozen_shown, false),
        (&frozen_blank, false),
        ("<body>Text<body hidden>", true),
        ("Visible<body style='display:none'>", true),
        ("<body hidden>Text</body>", true),
        ("<body hidden></body>", false),
        ("<div><span hidden>preview</div>Body text", false),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .filter(|&&(html, hides)| html_styled(html).hidden_text_at_eof != hides)
        .map(|(html, hides)| format!("{hides}: {}", &html[html.len().saturating_sub(60)..]))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
