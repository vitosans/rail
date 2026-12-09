//! SVG and `MathML` in HTML mail, read as browsers read them: which elements a self-closing
//! slash ends, which start tags leave the SVG or `MathML` for HTML, where HTML elements open
//! inside it, and how end tags close it. Every case was checked against a browser, at a
//! shallow depth and past the depth cap.

use std::time::Instant;

use super::gmail::SLOWDOWN;
use super::html::html_styled;
use super::html_scope_tests::{assert_hidden_at_both_depths, style_of};

/// As in browsers, `/>` ends an SVG or `MathML` element, `svg` and `math` themselves included,
/// but no HTML element, and only when the slash stands outside an attribute value.
#[test]
fn a_self_closing_slash_ends_svg_and_mathml_elements_but_no_html_one() {
    assert_hidden_at_both_depths(&[
        (
            "<svg><g style='display:none'/><text>a1</text></svg>b1",
            "a1",
            false,
        ),
        ("<div><svg style='display:none'/>a1</div>b1", "a1", false),
        ("<div><math style='display:none'/>a1</div>b1", "a1", false),
        ("<span hidden/>a1</span>b1", "a1", true),
        (
            "<math><mi style='display:none'/><mn>a1</mn></math>b1",
            "a1",
            false,
        ),
        (
            "<svg><g style=display:none/><text>a1</text></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg><g style=display:none /><text>a1</text></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg><g style='display:none' / ><text>a1</text></g></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><g / style='display:none'><text>a1</text></g></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><g title='/>' style='display:none'><text>a1</text></g></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><g style='display:none' a=/><text>a1</text></g></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><g style='display:none' a= /><text>a1</text></g></svg>b1",
            "b1",
            false,
        ),
        (
            "<svg><g style='display:none' a/><text>a1</text></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg><image style='display:none'><text>a1</text></image><text>b1</text></svg>c1",
            "a1",
            true,
        ),
        (
            "<svg><image style='display:none'><text>a1</text></image><text>b1</text></svg>c1",
            "b1",
            false,
        ),
        (
            "<svg><image style='display:none'/><text>a1</text></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg><foreignObject><g style='display:none'/>a1</foreignObject></svg>b1",
            "b1",
            true,
        ),
        (
            "<svg><foreignObject><svg style='display:none'/>a1</foreignObject></svg>b1",
            "a1",
            false,
        ),
    ]);
}

/// As in browsers, an HTML start tag that cannot stand in SVG or `MathML` (`p`, `div`, `span`,
/// `img`, a `font` with a color, face or size, ...) closes every SVG and `MathML` element up to
/// an HTML element or integration point, and opens as HTML there; any other opens inside.
#[test]
fn html_start_tags_break_out_of_svg_and_mathml() {
    assert_hidden_at_both_depths(&[
        ("<svg style='display:none'><p>a1</p></svg>b1", "a1", false),
        (
            "<svg style='display:none'><g><span>a1</span></g></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><g><g><div>a1</div></g></g></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><font color=red>a1</font></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><font FACE=x>a1</font></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><font color>a1</font></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><font size=3>a1</font></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><font>a1</font></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg style='display:none'><font title=x>a1</font></svg>b1",
            "a1",
            true,
        ),
        ("<svg style='display:none'><a>a1</a></svg>b1", "a1", true),
        (
            "<svg style='display:none'><section>a1</section></svg>b1",
            "a1",
            true,
        ),
        ("<svg style='display:none'><td>a1</td></svg>b1", "a1", true),
        (
            "<svg style='display:none'><img src=x.png>a1</svg>b1",
            "a1",
            false,
        ),
        ("<svg style='display:none'><br>a1</svg>b1", "a1", false),
        (
            "<svg style='display:none'><g></p>a1</g></svg>b1",
            "a1",
            false,
        ),
        ("<svg style='display:none'></br>a1</svg>b1", "a1", false),
        (
            "<math style='display:none'><mrow><b>a1</b></mrow></math>b1",
            "a1",
            false,
        ),
        (
            "<div style='display:none'><svg><p>a1</p></svg></div>b1",
            "a1",
            true,
        ),
        (
            "<ul><li style='display:none'><svg><li>a1</li></svg></ul>b1",
            "a1",
            false,
        ),
        (
            "<p style='display:none'><svg><p>a1</p></svg>b1",
            "a1",
            false,
        ),
        (
            "<svg style='display:none'><math><mi>a1</mi></math></svg>b1",
            "a1",
            true,
        ),
    ]);
}

/// An SVG `foreignObject`, `desc` or `title`, and a `MathML` `annotation-xml` declaring HTML,
/// hold HTML elements; a `MathML` `mi`, `mo`, `mn`, `ms` or `mtext` does too, but `mglyph` and
/// `malignmark`. As in browsers, they also bound the search an HTML start or end tag inside
/// them makes for an element to close.
#[test]
fn integration_points_hold_html_elements_and_bound_html_searches() {
    assert_hidden_at_both_depths(&[
        (
            "<svg style='display:none'><foreignObject><p>a1</p></foreignObject></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg style='display:none'><foreignobject><p>a1</p></foreignobject></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><foreignObject><div hidden>a1</div>b1</foreignObject></svg>c1",
            "a1",
            true,
        ),
        (
            "<svg><foreignObject><div hidden>a1</div>b1</foreignObject></svg>c1",
            "b1",
            false,
        ),
        (
            "<svg><foreignObject style='display:none'><div>a1</div></foreignObject><text>b1</text></svg>c1",
            "b1",
            false,
        ),
        (
            "<svg><foreignObject><svg style='display:none'><p>a1</p></svg>b1</foreignObject></svg>c1",
            "a1",
            false,
        ),
        (
            "<svg><foreignObject><g hidden>a1</g>b1</foreignObject></svg>c1",
            "a1",
            true,
        ),
        (
            "<math><annotation-xml encoding='text/html' style='display:none'><p>a1</p></annotation-xml></math>b1",
            "a1",
            true,
        ),
        (
            "<math style='display:none'><annotation-xml encoding='Application/XHTML+XML'><p>a1</p></annotation-xml></math>b1",
            "a1",
            true,
        ),
        (
            "<math style='display:none'><annotation-xml><p>a1</p></annotation-xml></math>b1",
            "a1",
            false,
        ),
        (
            "<math style='display:none'><annotation-xml><svg><text>a1</text></svg></annotation-xml></math>b1",
            "a1",
            true,
        ),
        (
            "<math style='display:none'><mi><p>a1</p></mi></math>b1",
            "a1",
            true,
        ),
        (
            "<math style='display:none'><mtext><span>a1</span></mtext></math>b1",
            "a1",
            true,
        ),
        (
            "<math style='display:none'><mi><mglyph><span>a1</span></mglyph></mi></math>b1",
            "a1",
            true,
        ),
        (
            "<math><mi style='display:none'><svg><text>a1</text></svg></mi></math>b1",
            "a1",
            true,
        ),
        (
            "<ul><li style='display:none'><math><mi><li>a1</li></mi></math></ul>b1",
            "a1",
            true,
        ),
        (
            "<p style='display:none'><svg><foreignObject><div>a1</div></foreignObject></svg>b1</p>c1",
            "b1",
            true,
        ),
        (
            "<p style='display:none'><svg><foreignObject><div>a1</div></foreignObject></svg>b1</p>c1",
            "c1",
            false,
        ),
        (
            "<table><tr><td style='display:none'><svg><td><foreignObject><td>a1</td></foreignObject></td></svg>b1</td><td>c1</td></tr></table>",
            "a1",
            false,
        ),
    ]);
}

/// The `hidden` attribute hides HTML elements only: on an SVG or `MathML` element it hides
/// nothing, as in browsers.
#[test]
fn the_hidden_attribute_hides_no_svg_or_mathml_element() {
    assert_hidden_at_both_depths(&[
        ("<svg hidden><text>a1</text></svg>b1", "a1", false),
        ("<svg><g hidden><text>a1</text></g></svg>b1", "a1", false),
        ("<math hidden><mi>a1</mi></math>b1", "a1", false),
        ("<math><mi hidden>a1</mi></math>b1", "a1", false),
        ("<div hidden><svg/></div>a1", "a1", false),
        ("<svg><html hidden>a1</html></svg>b1", "b1", false),
    ]);
}

/// In SVG or `MathML`, an end tag closes the innermost SVG or `MathML` element of its name, its
/// letter case aside, unless an HTML element stands before it; then it is read as in HTML,
/// where the SVG and `MathML` elements are no HTML element of their name.
#[test]
fn end_tags_close_svg_and_mathml_by_name_up_to_the_nearest_html_element() {
    assert_hidden_at_both_depths(&[
        (
            "<svg><g style='display:none'><g>a1</g></g><text>b1</text></svg>c1",
            "b1",
            false,
        ),
        (
            "<svg><g style='display:none'><text>a1</span>b1</text></g></svg>c1",
            "b1",
            true,
        ),
        (
            "<svg><g style='display:none'><text>a1</span>b1</text></g></svg>c1",
            "c1",
            false,
        ),
        (
            "<span><svg><g style='display:none'><text>a1</span>b1",
            "b1",
            false,
        ),
        (
            "<svg><g style='display:none'><foreignObject><div></g>a1</div></foreignObject></g></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><g style='display:none'><foreignObject><span></g>a1</span></foreignObject></g></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><g style='display:none'><foreignObject></g>a1</svg>b1",
            "a1",
            false,
        ),
        (
            "<svg><clipPath style='display:none'><text>a1</text></CLIPPATH><text>b1</text></svg>c1",
            "b1",
            false,
        ),
        (
            "<section style='display:none'><svg><section><foreignObject><span></section>a1</span></foreignObject></section></svg></section>b1",
            "a1",
            true,
        ),
        (
            "<section style='display:none'><svg><section><foreignObject><span></section>a1</span></foreignObject></section></svg></section>b1",
            "b1",
            false,
        ),
    ]);
}

/// An SVG or `MathML` element with the name of an HTML one follows none of that one's rules:
/// a `form` sets no form element pointer, a `select`, `a` or `button` ends none open, an
/// `html` adds no attribute to the HTML root. A form end tag still takes the HTML form out
/// from under SVG left open in it.
#[test]
fn svg_and_mathml_elements_with_html_names_follow_no_html_rule() {
    assert_hidden_at_both_depths(&[
        (
            "<svg style='display:none'><html>a1</html></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg style='display:none'><html>a1</html></svg>b1",
            "b1",
            false,
        ),
        (
            "<svg><form style='display:none'><text>a1</text></form><text>b1</text></svg>c1",
            "b1",
            false,
        ),
        (
            "<form><svg><form style='display:none'><text>a1</text></form></svg><form hidden>b1</form>c1",
            "a1",
            true,
        ),
        (
            "<form><svg><form style='display:none'><text>a1</text></form></svg><form hidden>b1</form>c1",
            "b1",
            false,
        ),
        (
            "<svg><select style='display:none'><select><text>a1</text></select></select></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><a style='display:none'><a><text>a1</text></a></a></svg>b1",
            "a1",
            true,
        ),
        (
            "<svg><button style='display:none'><button><text>a1</text></button></button></svg>b1",
            "a1",
            true,
        ),
        ("<form hidden><svg></form>a1</svg>b1", "a1", true),
        ("<form hidden><svg></form>a1</svg>b1", "b1", false),
        (
            "<span hidden><form><svg><g></form></span>a1</svg>b1",
            "a1",
            false,
        ),
        (
            "<form><svg style='display:none'><text>x1</form></svg>a1",
            "x1",
            true,
        ),
        (
            "<form><svg style='display:none'><text>x1</form></svg>a1",
            "a1",
            false,
        ),
    ]);
}

/// Each end tag in SVG finds what it closes without walking the open elements, and a start
/// tag that breaks out closes each SVG element once, so a mail of deep SVG with stray end
/// tags still scans in time linear in its length.
#[test]
fn deep_svg_with_stray_end_tags_scans_in_linear_time() {
    let open = "<g>".repeat(500);
    let stray = "</nope>".repeat(500);
    let pattern = format!("<svg style='display:none'>{open}{stray}x<p>y");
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
    assert!(!style_of(&rich, "y").hidden);
    assert!(!style_of(&rich, "zzend").hidden);
}
