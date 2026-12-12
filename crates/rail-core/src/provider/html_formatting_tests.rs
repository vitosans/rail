//! Formatting elements (`a`, `b`, `font`, `i` and the rest) in HTML mail, read as browsers read
//! them: an end tag misnested across a block ends the formatting element outside the block,
//! which stays open; a formatting element a block closed implicitly opens again for the text
//! after it; and no more than three identical ones are kept. Every case was checked against a
//! browser, at a shallow depth and past the depth cap.
//!
//! A browser also moves text it has already read, so that text written before a misnested end
//! tag can turn visible afterwards. Rail writes text once, so those words keep the visibility
//! they had when read, and no case here asserts one.

use std::fmt::Write as _;
use std::time::Instant;

use super::gmail::SLOWDOWN;
use super::html::html_styled;
use super::html_scope_tests::{assert_hidden_at_both_depths, at_both_depths, style_of};

const BLUE: Option<[u8; 3]> = Some([0, 0, 255]);
const LARGE: usize = 10 * 1024 * 1024;

/// As in browsers, a formatting end tag with a block left open inside its element ends the
/// element outside the block: the block moves out of it and stays open, and a copy of the
/// element holds what the block held.
#[test]
fn a_misnested_formatting_end_tag_leaves_the_block_open_outside_it() {
    assert_hidden_at_both_depths(&[
        ("<i>a1<div hidden>b1</i>c1</div>d1", "a1", false),
        ("<i>a1<div hidden>b1</i>c1</div>d1", "b1", true),
        ("<i>a1<div hidden>b1</i>c1</div>d1", "c1", true),
        ("<i>a1<div hidden>b1</i>c1</div>d1", "d1", false),
        ("<i hidden>a1<div>b1</i>c1</div>d1", "a1", true),
        ("<i hidden>a1<div>b1</i>c1</div>d1", "b1", true),
        ("<i hidden>a1<div>b1</i>c1</div>d1", "c1", false),
        ("<i hidden>a1<div>b1</i>c1</div>d1", "d1", false),
        ("<b>a1<p hidden>b1</b>c1</p>d1", "a1", false),
        ("<b>a1<p hidden>b1</b>c1</p>d1", "b1", true),
        ("<b>a1<p hidden>b1</b>c1</p>d1", "c1", true),
        ("<b>a1<p hidden>b1</b>c1</p>d1", "d1", false),
        ("<b><span hidden><div>a1</b>b1</div>c1", "b1", false),
        ("<b><span hidden><div>a1</b>b1</div>c1", "c1", false),
        ("<b>1<div hidden><div>a1</b>b1</div>c1</div>d1", "a1", true),
        ("<b>1<div hidden><div>a1</b>b1</div>c1</div>d1", "b1", true),
        ("<b>1<div hidden><div>a1</b>b1</div>c1</div>d1", "c1", true),
        ("<b>1<div hidden><div>a1</b>b1</div>c1</div>d1", "d1", false),
    ]);
}

/// As in browsers, the formatting elements between the one ended and the block are copied
/// around the block, the three nearest the block at most, and any other element between them
/// leaves the block.
#[test]
fn formatting_elements_inside_the_one_ended_are_copied_around_the_block() {
    let clone = "<b>1<i hidden>2<div>a1</b>b1</div>c1</i>d1";
    let counter3 = "<b>0<i hidden><s><em><div>a1</b>b1</div>c1";
    let counter4 = "<b>0<i hidden><u><s><em><div>a1</b>b1</div>c1";
    let span = "<b>0<span hidden><em><div>a1</b>b1</div>c1";
    // Past eight blocks the last copy stays open, after the copy of `i` in the list, and so
    // opens again inside it once the blocks close.
    let stranded = format!(
        "<b hidden>0<i>{}a1</b>b1{}c1</i>d1",
        "<div>".repeat(9),
        "</div>".repeat(9)
    );
    assert_hidden_at_both_depths(&[
        (&stranded, "b1", true),
        (&stranded, "c1", true),
        (&stranded, "d1", true),
        (clone, "a1", true),
        (clone, "b1", true),
        (clone, "c1", true),
        (clone, "d1", false),
        (counter3, "a1", true),
        (counter3, "b1", true),
        (counter3, "c1", true),
        (counter4, "b1", false),
        (counter4, "c1", false),
        (span, "b1", false),
        (span, "c1", false),
    ]);
}

/// As in browsers, one end tag moves its element past eight blocks at most, and what is left
/// stays inside it.
#[test]
fn one_formatting_end_tag_moves_past_eight_blocks_at_most() {
    let rounds = |n| format!("<b hidden>0{}a1</b>b1", "<div>".repeat(n));
    let (seven, eight, nine) = (rounds(7), rounds(8), rounds(9));
    assert_hidden_at_both_depths(&[
        (&seven, "a1", true),
        (&seven, "b1", false),
        (&eight, "a1", true),
        (&eight, "b1", true),
        (&nine, "a1", true),
        (&nine, "b1", true),
    ]);
}

/// As in browsers, a formatting end tag cannot reach past an object, a table cell or another
/// scope boundary, nor end an element closed already; when the formatting element is the
/// innermost one it closes as any element does.
#[test]
fn a_formatting_end_tag_stops_where_browsers_stop_it() {
    let object = "<b>a1<object hidden>b1</b>c1</object>d1";
    let ark = "<b hidden><div><b hidden><b hidden><b hidden>a1</b></b></b>b1</b>c1</div>d1";
    let current = "<b hidden><b hidden><b hidden><b hidden>a1</b>b1</b></b></b>c1";
    let svg = "<b>a1<div hidden><svg><g><text>b1</b>c1</text></g></svg>d1</div>e1";
    assert_hidden_at_both_depths(&[
        (object, "a1", false),
        (object, "b1", true),
        (object, "c1", true),
        (object, "d1", false),
        (ark, "a1", true),
        (ark, "b1", true),
        (ark, "c1", true),
        (ark, "d1", true),
        ("<p><b hidden>a1</p></b>b1", "a1", true),
        ("<p><b hidden>a1</p></b>b1", "b1", false),
        (current, "a1", true),
        (current, "b1", true),
        (current, "c1", false),
        (svg, "a1", false),
        (svg, "b1", true),
        (svg, "c1", true),
        (svg, "d1", true),
        (svg, "e1", false),
    ]);
}

/// As in browsers, a link or `nobr` start tag first ends the one left open, past a block too,
/// but not one outside the table cell it stands in.
#[test]
fn a_link_or_nobr_start_tag_ends_the_one_left_open() {
    let link = "<a href=x>a1<div hidden>b1<a href=y>c1</a>d1</div>e1";
    let table =
        "<a href=x style='display:none'>a1<table><tr><td>b1<a href=y>c1</a></td></tr></table>d1";
    let nobr = "<nobr>a1<div hidden>b1<nobr>c1</div>d1";
    let current = "<a href=x hidden>a1<a href=y>b1";
    let closed = "<a href=x hidden>a1<span><a href=y>b1</a>c1</span>d1";
    let nobr_current = "<nobr hidden>a1<nobr>b1";
    assert_hidden_at_both_depths(&[
        (current, "a1", true),
        (current, "b1", false),
        (closed, "b1", false),
        (closed, "c1", false),
        (closed, "d1", false),
        (nobr_current, "a1", true),
        (nobr_current, "b1", false),
        (link, "a1", false),
        (link, "b1", true),
        (link, "c1", true),
        (link, "d1", true),
        (link, "e1", false),
        (table, "a1", true),
        (table, "b1", true),
        (table, "c1", true),
        (table, "d1", true),
        (nobr, "a1", false),
        (nobr, "b1", true),
        (nobr, "c1", true),
        (nobr, "d1", false),
    ]);
}

/// As in browsers, the formatting elements a block's end closed open again, in order, for the
/// text after it, and for an element other than a block that starts after it.
#[test]
fn text_after_a_block_reopens_the_formatting_elements_it_closed() {
    let div = "<div><font style='display:none'>a1</div>b1<p>c1</p>";
    let nested = "<div><b hidden>a1<i>b1</div>c1";
    let list = "<ul><li><b hidden>a1<li>b1</ul>c1";
    assert_hidden_at_both_depths(&[
        ("<p><b hidden>a1</p>b1", "a1", true),
        ("<p><b hidden>a1</p>b1", "b1", true),
        (div, "b1", true),
        (div, "c1", true),
        (nested, "b1", true),
        (nested, "c1", true),
        (list, "b1", true),
        (list, "c1", true),
        ("<p><b hidden>a1</p><span>b1</span>", "b1", true),
        ("<p><b hidden>a1</p><button>b1</button>", "b1", true),
        ("<p><b hidden>a1</p><xmp>b1</xmp>", "b1", true),
        ("<p><b hidden>a1</p><plaintext>b1", "b1", true),
        ("<p><b hidden>a1</p>&amp;b1", "b1", true),
        ("<p><b hidden>a1</p>< b1", "b1", true),
        (
            "<p><b hidden>a1</p>\n<table><tr><td>b1</td></tr></table>",
            "b1",
            true,
        ),
    ]);
}

/// As in browsers, nothing reopens inside a table cell, object or marquee for what was left
/// open outside it, nor for white space in a table, text in SVG, or a text area's content.
#[test]
fn formatting_elements_do_not_reopen_where_browsers_keep_them_out() {
    let cells = "<table><tr><td><b hidden>a1</td><td>b1</td></tr></table>c1";
    let table = "<p><b hidden>a1</p><table><tr><td>b1</td></tr></table>c1";
    let svg = "<svg><foreignObject><p><b hidden>a1</p></foreignObject>b1</svg>c1";
    assert_hidden_at_both_depths(&[
        (cells, "a1", true),
        (cells, "b1", false),
        (cells, "c1", false),
        (table, "b1", false),
        (table, "c1", true),
        (
            "<p><b hidden>a1</p><table>\n<tr><td>b1</td></tr></table>",
            "b1",
            false,
        ),
        (svg, "a1", true),
        (svg, "b1", false),
        (svg, "c1", true),
        ("<object><b hidden>a1</object>b1", "b1", false),
        ("<marquee><b hidden>a1</marquee>b1", "b1", false),
        ("<p><b hidden>a1</p><textarea>b1</textarea>", "b1", false),
        // In a table, a cell start tag outside the cell ends it, and nothing reopens.
        ("<div><b hidden>a1</div><td>b1", "b1", false),
    ]);
    // Outside a table a browser drops a cell start tag, and the text after it reopens.
    let bare = html_styled("<div><b hidden>a1</div><td>b1");
    assert!(style_of(&bare, "b1").hidden);
}

/// As in browsers, a fourth formatting element identical to three already kept, same name and
/// same attributes in any order, a repeated one counting once, drops the earliest of them.
#[test]
fn only_three_identical_formatting_elements_are_kept() {
    let same = "<p><b hidden><b hidden><b hidden><b hidden>a1</p>b1</b></b></b>c1";
    let other = "<p><b hidden><b hidden><b hidden><b hidden id=x>a1</p>b1</b></b></b>c1";
    let order =
        "<p><b id=x hidden><b hidden id=x><b hidden id=x><b id=x hidden>a1</p>b1</b></b></b>c1";
    let repeated = "<p><b hidden><b hidden><b hidden><b hidden hidden>a1</p>b1</b></b></b>c1";
    assert_hidden_at_both_depths(&[
        (same, "b1", true),
        (same, "c1", false),
        (other, "b1", true),
        (other, "c1", true),
        (order, "b1", true),
        (order, "c1", false),
        (repeated, "b1", true),
        (repeated, "c1", false),
    ]);
}

/// As in browsers, an element moved by a misnested end tag takes its paint from where it
/// stands then. An element opened again carries its visibility but not its paint, as
/// `paint_left_open_in_a_formatting_element_ends_with_its_block` pins.
#[test]
fn moved_elements_keep_their_paint_and_reopened_ones_only_their_visibility() {
    let order = html_styled("<p><font color=red><font color=blue>a1</p>b1");
    assert_eq!(style_of(&order, "a1").foreground, BLUE);
    assert_eq!(style_of(&order, "b1").foreground, None);
    let hidden = html_styled("<p><font color=red><font color=blue hidden>a1</p>b1");
    assert!(style_of(&hidden, "b1").hidden);
    assert_eq!(style_of(&hidden, "b1").foreground, None);
    let moved = html_styled("<font color=red><div style='color:blue'><span>a1</font>b1");
    assert_eq!(style_of(&moved, "b1").foreground, BLUE);
    let rounds = html_styled("<font color=red>0<div style='color:blue'>a1</font>b1</div>c1");
    assert_eq!(style_of(&rounds, "b1").foreground, BLUE);
    assert_eq!(style_of(&rounds, "c1").foreground, None);
}

/// As in browsers, a form end tag takes the form out from under the formatting elements opened
/// inside it, which stay open and still end at their own end tags.
#[test]
fn formatting_elements_above_a_form_taken_out_still_end_at_their_end_tags() {
    let form = "<form><b hidden>a1</form>b1</b>c1";
    let nested = "<form><i><b hidden>a1</form>b1</b>c1</i>d1";
    assert_hidden_at_both_depths(&[
        (form, "a1", true),
        (form, "b1", true),
        (form, "c1", false),
        (nested, "b1", true),
        (nested, "c1", false),
        (nested, "d1", false),
    ]);
}

/// Past sixteen formatting elements in a section of the list the earliest is dropped. If it
/// hid, the scan freezes hiding, so text a browser hides inside it, opened again, stays hidden.
#[test]
fn a_hidden_formatting_element_past_the_list_cap_keeps_hiding() {
    let mut fonts = String::new();
    for blue in 1..=16 {
        write!(fonts, "<font color=#0000{blue:02x}>").expect("a String takes any text");
    }
    let hidden = format!("<p><b hidden>{fonts}a1</p>b1");
    let shown = format!("<p><b>{fonts}a1</p>b1");
    assert_hidden_at_both_depths(&[
        (&hidden, "a1", true),
        (&hidden, "b1", true),
        (&shown, "b1", false),
    ]);
}

/// Many distinct formatting elements closed by one paragraph and reopened by the text of each
/// following one: within the work budget they open again and close at their end tags as in
/// browsers, and past it reopening stays bounded and text a browser would hide stays hidden.
#[test]
fn reopening_many_formatting_elements_scans_in_linear_time() {
    let mut prefix = String::from("<p>");
    for blue in 1..40 {
        write!(prefix, "<font color=#0000{blue:02x}>").expect("a String takes any text");
    }
    prefix.push_str("<font color=#000028 hidden>");
    let pattern = "<p>x";
    let few = html_styled(&format!(
        "{prefix}{}<p>zzend{}zzafter",
        pattern.repeat(8),
        "</font>".repeat(40)
    ));
    assert!(style_of(&few, "zzend").hidden);
    assert!(!style_of(&few, "zzafter").hidden);
    let html = format!(
        "{prefix}{}<p>zzend",
        pattern.repeat((LARGE - prefix.len()) / pattern.len())
    );
    let started = Instant::now();
    let rich = html_styled(&html);
    let took = started.elapsed();
    assert!(
        took.as_secs() < 5 * u64::from(SLOWDOWN),
        "reopening: {} bytes took {took:?}",
        html.len()
    );
    assert!(style_of(&rich, "zzend").hidden);
}

/// A formatting element below hundreds of blocks, ended again and again until it reaches the
/// top, then the blocks closed: within the work budget it ends as in browsers, and past it each
/// end tag's work stays bounded and text a browser would hide stays hidden.
#[test]
fn ending_a_formatting_element_below_many_blocks_scans_in_linear_time() {
    let blocks = 500;
    let pattern = format!(
        "<b>{}{}{}",
        "<div>".repeat(blocks),
        "</b>".repeat(blocks / 8 + 1),
        "</div>".repeat(blocks)
    );
    let tail = "<span hidden>x</span>zzend";
    let few = html_styled(&format!("{}{tail}", pattern.repeat(8)));
    assert!(style_of(&few, "x").hidden);
    assert!(!style_of(&few, "zzend").hidden);
    let html = format!("{}{tail}", pattern.repeat(LARGE / pattern.len()));
    let started = Instant::now();
    let rich = html_styled(&html);
    let took = started.elapsed();
    assert!(
        took.as_secs() < 5 * u64::from(SLOWDOWN),
        "adoption: {} bytes took {took:?}",
        html.len()
    );
    assert!(style_of(&rich, "x").hidden);
}

/// Past the depth cap or the work budget the scan freezes, and opens nothing again. A browser
/// still opens again a hidden formatting element a block closed, before the next text, even one
/// a table cell's marker holds back until the table ends, or one closed after the freeze; so
/// the text after it stays hidden, and with that element shown it shows.
#[test]
fn a_frozen_scan_keeps_hiding_what_a_hidden_formatting_element_left_closed_would_hide() {
    let blocks = 500;
    let adoption = format!(
        "<b>{}{}{}",
        "<div>".repeat(blocks),
        "</b>".repeat(blocks / 8 + 1),
        "</div>".repeat(blocks)
    );
    let mut fonts = String::from("<p>");
    for blue in 1..17 {
        write!(fonts, "<font color=#0000{blue:02x}>").expect("a String takes any text");
    }
    let shapes = [
        ("depth", "<div>".repeat(1000)),
        (
            "adoption",
            format!("<table><tr><td>{}</td></tr></table>", adoption.repeat(60)),
        ),
        (
            "reopening",
            format!(
                "<table><tr><td>{fonts}{}</td></tr></table>",
                "<p>x".repeat(80_000)
            ),
        ),
    ];
    let mut cases = Vec::new();
    for (shape, html) in &shapes {
        for (open, hidden) in [("<i hidden>", true), ("<i>", false)] {
            let closed = format!("<p>{open}h</p>");
            cases.push((
                shape,
                open,
                "before",
                format!("{closed}{html}zzend"),
                hidden,
            ));
            cases.push((shape, open, "after", format!("{html}{closed}zzend"), hidden));
        }
    }
    let wrong: Vec<String> = cases
        .iter()
        .filter(|(.., mail, hidden)| style_of(&html_styled(mail), "zzend").hidden != *hidden)
        .map(|(shape, open, order, _, hidden)| {
            format!("{shape}: zzend hidden {} with {open} {order} it", !hidden)
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// As in browsers, text or an element standing directly in a table, outside its cells, goes
/// before the table, into the hidden formatting element a block closed, which opens again
/// there; a row or cell after it leaves it, and shows.
#[test]
fn text_directly_in_a_table_goes_into_the_hidden_formatting_element_reopened_before_it() {
    let closed = "<p><b hidden>x</p>";
    let table = format!("{closed}<table>SECRET</table>z");
    let row = format!("{closed}<table><tr>SECRET<td>y</td></tr></table>z");
    let body = format!("{closed}<table><tbody>SECRET<tr><td>y</td></tr></tbody></table>z");
    let reference = format!("{closed}<table>&amp;SECRET<tr><td>y</td></tr></table>z");
    let bold = format!("{closed}<table><b>S1</b>S2<tr><td>y</td></tr></table>z");
    let nested = format!("{closed}<table><i>S1<u>S3</u></i>S2<tr><td>y</td></tr></table>z");
    let span = format!("{closed}<table><span>S1<tr><td>y</td></tr></table>z");
    let font = format!("{closed}<table><font color=red><tr><td>y</td></tr></font></table>");
    let shown = "<p><b>x</p><table>SECRET<tr><td>y</td></tr></table>z";
    assert_hidden_at_both_depths(&[
        (&table, "SECRET", true),
        (&table, "z", true),
        (&row, "SECRET", true),
        (&row, "y", false),
        (&row, "z", true),
        (&body, "SECRET", true),
        (&body, "y", false),
        (&reference, "SECRET", true),
        (&reference, "y", false),
        (&bold, "S1", true),
        (&bold, "S2", true),
        (&bold, "y", false),
        (&bold, "z", true),
        (&nested, "S1", true),
        (&nested, "S3", true),
        (&nested, "S2", true),
        (&nested, "y", false),
        (&span, "S1", true),
        (&span, "y", false),
        (&font, "y", false),
        (shown, "SECRET", false),
        (shown, "y", false),
        (shown, "z", false),
    ]);
}

/// As in browsers, a formatting element differing from three identical later ones stays in the
/// list, and opens again. The attributes here were chosen so that their hashes under a key fixed
/// in advance, which a sender can compute too, sum to the same: the comparison must not be one
/// a mail can make come out equal.
#[test]
fn a_formatting_element_differing_from_three_later_ones_is_kept_even_with_crafted_attributes() {
    let twin = "<b d=1514536 e=659080 f=0>";
    let body = format!("<p><b hidden a=95023 c=3754130>{}</p>zzend", twin.repeat(3));
    assert_hidden_at_both_depths(&[(&body, "zzend", true)]);
}

/// As in browsers, a caption opens nothing closed before it, even after text a browser moved
/// before the table, while text in a column group is moved before the table like text directly
/// in it.
#[test]
fn a_caption_shows_its_text_and_text_in_a_column_group_goes_where_table_text_goes() {
    let closed = "<p><b hidden>x</p>";
    let caption = format!("{closed}<table><caption>cc</caption><tr><td>y</td></tr></table>z");
    let after = format!("{closed}<table>SECRET<caption>cc</caption><tr><td>y</td></tr></table>");
    let span = format!("{closed}<table><span>S1<caption>cc</caption><tr><td>y</td></tr></table>");
    let group = format!("{closed}<table><colgroup>S1<col></colgroup><tr><td>y</td></tr></table>");
    let later = format!("{closed}<table>SECRET<colgroup><col></colgroup>S2<tr><td>y</td></table>");
    assert_hidden_at_both_depths(&[
        (&caption, "cc", false),
        (&caption, "y", false),
        (&caption, "z", true),
        (&after, "SECRET", true),
        (&after, "cc", false),
        (&span, "S1", true),
        (&span, "cc", false),
        (&span, "y", false),
        (&group, "S1", true),
        (&group, "y", false),
        (&later, "SECRET", true),
        (&later, "S2", true),
        (&later, "y", false),
    ]);
}

/// As in browsers, a picture directly in a table, in an element moved before it, or in a row
/// outside the cells goes into the hidden formatting element opened again before the table, so
/// it is not shown; one in a cell is.
#[test]
fn a_picture_directly_in_a_table_goes_into_the_hidden_formatting_element_reopened_before_it() {
    let closed = "<p><b hidden>x</p>";
    let picture = |alt: &str| format!("<img alt={alt} src=cid:{alt}>");
    let (moved, kept) = (picture("moved"), picture("kept"));
    let cases = [
        (
            format!("{closed}<table>{moved}<tr><td>y{kept}</td></tr></table>"),
            ["kept"].as_slice(),
        ),
        (
            format!("{closed}<table><span>{moved}</span><tr><td>y{kept}</td></tr></table>"),
            &["kept"],
        ),
        (
            format!("{closed}<table><tr>{moved}<td>y{kept}</td></tr></table>"),
            &["kept"],
        ),
        (
            format!("<p><b>x</p><table>{moved}<tr><td>y{kept}</td></tr></table>"),
            &["moved", "kept"],
        ),
    ];
    let mut wrong = Vec::new();
    for (body, shown) in &cases {
        for (depth, rich) in at_both_depths(body) {
            let alts: Vec<&str> = rich.images.iter().map(|image| image.alt.as_str()).collect();
            if alts != *shown {
                wrong.push(format!("{depth}: pictures {alts:?}: {body}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
