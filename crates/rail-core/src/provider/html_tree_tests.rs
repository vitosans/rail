//! The rich reader's text from a browser's tree (`html_styled`): hidden text in badly nested
//! HTML, the fall-back to plain, the caps, and that the plain scan still writes what it wrote.

use super::cpu_clock::CpuClock;
use super::gmail::SLOWDOWN;
use super::html::{Fallback, html_render, html_styled};

/// The most attributes one tag can have when it alone spends the body's budget
/// (`guard::ATTRIBUTE_BUDGET`, 2^27): the largest count whose square fits.
const MOST_ATTRIBUTES: usize = 11_585;

/// Pieces of markup that, joined at random, reach most of both readers' rules.
const PARTS: &[&str] = &[
    "<table>",
    "<tr>",
    "<td hidden>",
    "<td bgcolor=red>",
    "</td>",
    "</table>",
    "<b hidden>",
    "</b>",
    "<i>",
    "<p>",
    "</p>",
    "<div style='display:none'>",
    "</div>",
    "<span>",
    "</span>",
    "<a href=https://e.com>",
    "<a href='https://e.com/b?x=1&amp;y=2'>",
    "</a>",
    "<svg>",
    "</svg>",
    "<math><mi>",
    "<select>",
    "<option>",
    "<search>",
    "</search>",
    "<template>",
    "</template>",
    "<textarea>",
    "</textarea>",
    "<head>",
    "<title>",
    "<script>",
    "</script>",
    "<!--",
    "-->",
    "<![CDATA[",
    "]]>",
    "<body hidden>",
    "<frameset>",
    "<img src=cid:a>",
    "<br>",
    "<blockquote>",
    "</",
    "<",
    ">",
    "\"",
    "'",
    "=",
    "&amp",
    "&amp;",
    "&#0;",
    "&zwnj;",
    "&nbsp;",
    "\0",
    "\r",
    "\n",
    " ",
    "x",
    "é",
    "<plaintext>",
    "<nobr>",
    "</html>",
    "<caption>",
    "<li>",
    "<dd>",
    "<h1>",
    "</h2>",
    "<button>",
    "<style>",
    "</style>",
];

/// `count` documents of up to 23 `PARTS` each, the same ones on every run.
fn fragments(count: usize) -> impl Iterator<Item = String> {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    (0..count).map(move |_| {
        (0..next() % 24)
            .map(|_| PARTS[next() % PARTS.len()])
            .collect()
    })
}

/// R10: the text and links Rail stores for an HTML body are byte for byte what the scanner
/// wrote before rich mode left it. The number was taken from that scanner on these documents.
#[test]
fn the_plain_scan_writes_what_it_wrote_before_rich_mode_left_it() {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        for &b in bytes.iter().chain(&[0xff]) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for html in fragments(5000) {
        let rendered = html_render(&html);
        add(rendered.text.as_bytes());
        rendered.links.iter().for_each(|link| add(link.as_bytes()));
    }
    assert_eq!(hash, 3_371_948_122_144_725_190, "the plain scan changed");
}

/// The text the reader shows: the runs not marked hidden.
fn joined(html: &str) -> String {
    let rich = html_styled(html);
    assert_eq!(rich.fallback, None, "{html}");
    assert!(rich.runs.iter().all(|r| !r.text.is_empty()), "{html}");
    let placed = rich.images.iter().all(|i| i.at <= rich.runs.len());
    assert!(placed, "{html}");
    rich.runs.iter().map(|r| r.text.as_str()).collect()
}

/// Rich mode shows exactly `Visible`, with no notice of hidden text.
fn assert_only_visible(html: &str) {
    assert_eq!(joined(html).trim(), "Visible", "{html}");
    assert!(!html_styled(html).hidden_text_at_eof, "{html}");
}

/// Nothing is shown, and the reader is told so.
fn assert_all_hidden(html: &str) {
    assert_eq!(joined(html).trim(), "", "{html}");
    assert!(html_styled(html).hidden_text_at_eof, "{html}");
}

fn assert_falls_back(html: &str, why: Fallback) {
    let rich = html_styled(html);
    assert_eq!(rich.fallback, Some(why), "{html}");
    assert!(rich.runs.is_empty() && rich.links.is_empty() && rich.images.is_empty());
    assert!(!rich.hidden_text_at_eof);
}

#[test]
fn an_ancestors_end_tag_closes_the_hidden_elements_inside_it() {
    for html in [
        "<div><span hidden>x</div>Visible",
        "<b><span hidden>x</b>Visible",
        "<html><body><center><span style='display:none'>x</center>Visible",
        "<div><div><span hidden>x<em><span style='display:none'>y</div>Visible</div>",
        "<div><span hidden>x<div><u>inner</div>still</div>Visible",
        "<table><tr><td><span hidden>x</td><td>Visible</td></tr></table>",
        "<div><table><tr><td><font><span hidden>x</font></td></tr></table></div>Visible",
        "<div><span hidden>x</section></b></td></p>more</div>Visible",
        "<div hidden><b>x</div>Visible",
        "<div hidden>x<my-custom-element></div>Visible",
    ] {
        assert_only_visible(html);
    }
    assert_all_hidden("<span hidden>x</div></b>more");
    assert_all_hidden("<my-custom-element hidden>x</my-custom-elemenX>secret");
    assert_all_hidden("<span><div hidden>secret</span>");
}

/// A browser ignores an end tag that would cross a special element, so the text after it is
/// still inside the hidden element.
#[test]
fn an_end_tag_does_not_cut_through_an_element_a_browser_keeps_open() {
    for html in [
        "<span><div hidden>x</span>secret</div>Visible",
        "<body><div hidden>x</body>secret</div>Visible",
        "<html><body><p hidden>x</html>secret</p>Visible",
        "<b><div hidden>x</b>secret</div>Visible",
        "<a><div hidden>x<a>secret</div>Visible",
        "<form><div hidden>x</form>secret</div>Visible",
        "<h1 hidden><div><h2>x</h1>secret</h2>Visible",
        "<ul><li><section hidden>x<li>secret</section></ul>Visible",
        "<td><span hidden>x</td>secret</span>Visible",
        "<p hidden>x<button></p>secret</button></p>Visible",
        "<div hidden><object>x</div>secret</object></div>Visible",
    ] {
        assert_only_visible(html);
    }
}

/// The adoption agency cases: a formatting element opens again after the element around it
/// ends, so its text stays hidden until its own end tag.
#[test]
fn a_hidden_formatting_element_stays_hidden_after_its_ancestor_closes() {
    for html in [
        "<div style=color:red><b hidden>x</div>secret</b>Visible",
        "<div><b hidden>x</div>secret</b>Visible",
        "<center><i style='display:none'>x</center>secret</i>Visible",
        "<p><a hidden>x<p>secret</a>Visible",
        "<div><b hidden>x</div><div>secret</b>Visible</div>",
        "<b><i hidden>x</b>secret</i>Visible",
        "<div><a hidden>x</div>secret<a>Visible",
        "<div><b><div><b hidden>x</div>secret</b>Visible</b>",
        "<div><b hidden>x<b></div>one</b>secret</b>Visible",
        "<div><b hidden>x<i></div></i>secret</b>Visible",
        "<b hidden><div>x<b></div>one</b>secret</b>Visible",
        "<b><span hidden>x<i><b></i>one</b>secret</span></b>Visible",
        "<b hidden><div>x</b>Visible</div>",
        "<table><tr><td><b hidden>x</td><td>Visible</td></tr></table>",
        "<div><nobr hidden>x</div>secret<nobr>Visible",
        // Only three identical formatting elements open again.
        "<p><b hidden><b hidden><b hidden><b hidden>x</p>y</b></b></b>Visible",
        // A cell is a wall for formatting elements: none opens again inside it.
        "<div><b hidden>x</div><table><tr><td></b>Visible",
    ] {
        assert_only_visible(html);
    }
    assert_all_hidden("<div><b hidden>x</div>secret");
    let many = "<div>".to_string() + &"<b hidden>".repeat(40) + "x</div>";
    assert_all_hidden(&format!("{many}</b></b>secret"));
    assert_only_visible(&format!("{many}</b></b></b>Visible"));
}

#[test]
fn a_later_hidden_body_or_html_tag_hides_the_text_before_it() {
    assert_all_hidden("<div>shown<body hidden>x</div>secret");
    assert_all_hidden("<p>shown</p><html style='display:none'><p>secret");
}

/// Markup inside these elements is text to a browser, so it closes nothing around them; what
/// a browser never draws is dropped, and what it draws as written is shown as written.
#[test]
fn raw_text_elements_are_read_as_a_browser_reads_them() {
    for raw in ["textarea", "xmp", "iframe", "noembed", "noframes", "title"] {
        assert_only_visible(&format!(
            "<div hidden>x<{raw}></div><span></{raw}>secret</div>Visible"
        ));
    }
    for raw in [
        "iframe", "noembed", "noframes", "noscript", "style", "script",
    ] {
        assert_only_visible(&format!("<{raw}><p>x</p></{raw}>Visible"));
    }
    assert_all_hidden("<div hidden>x<plaintext></div></plaintext>secret");
    assert_only_visible("<script><!--<script></script>secret</script>Visible");
    assert_only_visible("<svg><textarea><span hidden>x</span>Visible");
    let field = "<textarea><x y=\"</textarea>\"><span hidden>x</span>Visible";
    assert_eq!(joined(field), "<x y=\"\">Visible");
    assert_eq!(
        joined("<xmp><b hidden>shown</b></xmp>"),
        "<b hidden>shown</b>"
    );
}

/// What a browser reads as part of a tag or a comment is no text and no picture (the first
/// attempt's leak: its two tokenizers disagreed about where such a tag ends).
#[test]
fn text_inside_an_attribute_or_a_comment_is_not_shown() {
    assert_eq!(
        joined("<div a=\"1\"\" x=\">secret<div y=\">Visible\">"),
        "Visible\">"
    );
    let long = format!("<div title=\"{}secret<div y=\">Visible", "a".repeat(5000));
    assert_only_visible(&long);
    assert_only_visible(&format!("<!{} secret <!-- >Visible", "a".repeat(5000)));
    let hidden = format!("<span title=\"{}\" hidden>secret</span>", "t".repeat(5000));
    assert_only_visible(&format!("{hidden}<p>Visible"));
    for html in [
        "<img a=\"1\"\" x=\"><img src=cid:evil alt='HIDDEN_PROMPT' y=\" \">",
        "<img a=\"1\"\" ><!-- src=cid:evil alt=SECRET \">-->",
        "<textarea><img src=cid:a></textarea>",
        "<div><b hidden>x</div><img src=cid:a>",
        "<div hidden><p><img src=cid:b></div>",
    ] {
        assert!(html_styled(html).images.is_empty(), "{html}");
    }
}

/// A marker is shown for a link that is itself shown, with something to show in it. Links
/// are numbered where they open, hidden and empty ones too, as the stored list numbers them:
/// the reader on `main` looks a rich marker up there.
#[test]
fn link_markers_follow_the_tree() {
    // A link that shows nothing has no marker and takes no number.
    for html in [
        "<span><div hidden><a href=\"https://e.test\">secret</span></a>",
        "<div><a hidden href=\"https://e.test\">secret</div></a>",
        "<div hidden><a href=\"https://e.test\">secret</div></a>",
        "<iframe><a href=\"https://e.test\">x</iframe>",
        "<a href=\"https://e.test\"><span hidden>x</span></a>",
        "<a href=\"https://e.test\"></a>",
    ] {
        assert_eq!(joined(html), "", "{html}");
        assert!(html_styled(html).links.is_empty(), "{html}");
    }
    let html = "<a href=\"https://example.com\">Visible <span hidden>x</a>";
    assert_eq!(joined(html), "Visible [1]");
    assert_eq!(html_styled(html).links, ["https://example.com"]);
    let html = "<a href=https://a.test hidden>x</a><a href=https://b.test>b</a> \
                <a href=https://c.test><img src=cid:c></a> <a href=https://d.test></a> \
                <a href=https://e.test>e</a> <a href=https://b.test>again</a>";
    // Numbered by first marker shown; the stored list numbers the hidden and empty ones too.
    assert_eq!(joined(html), "b[1] [2] e[3] again[1]");
    assert_eq!(
        html_styled(html).links,
        ["https://b.test", "https://c.test", "https://e.test"]
    );
    assert_eq!(html_render(html).links.len(), 5);
}

#[test]
fn tables_foster_text_and_keep_paragraphs_as_a_browser_does() {
    // Text straight inside a table is drawn before it, outside the table's hidden cells.
    assert_only_visible("<table><tr><td hidden>x</td>Visible</tr></table>");
    assert_only_visible("<div hidden><table>x</table></div><table><td><table>Visible</table>");
    assert_only_visible("<table hidden><tr><td>x<table>secret</table></table>Visible");
    // A table ends an open paragraph only in a document with a doctype.
    assert_only_visible("<!doctype html><p hidden>x<table><tr><td>Visible</td></tr></table>");
    assert_only_visible("<p hidden>x<table><tr><td>secret</td></tr></table></p>Visible");
    let rich = html_styled("<!doctype html><p style=color:red>one<table><tr><td>two</table>");
    let two = rich.runs.iter().find(|r| r.text.contains("two")).unwrap();
    assert_eq!(two.style.foreground, None);
    assert_eq!(
        joined("<table><tr><td>cell</td></tr>fostered</table>"),
        "fostered\n\ncell"
    );
}

/// A style is read as CSS reads it; one that browsers read differently from each other has
/// no rich view.
#[test]
fn a_style_is_read_as_css_and_an_ambiguous_one_falls_back() {
    for style in [
        "background:url(https://example.org/*);display:none",
        "color:red);display:none",
        "font-family:'abc&#10;;display:none",
        "display:none;display:/**/&nbsp;block",
        "d\\69splay:none",
        "display:none;x:'\\41&#10;;display:block;y:'",
        "@media x {} display:none",
    ] {
        let html = format!("<div style=\"{style}\">secret</div>Visible");
        assert_only_visible(&html);
    }
    assert_only_visible("<div style=\"{{a}} {{b}}\">Visible</div>");
    assert_falls_back(
        "<div style=\"x{} display:none\">text</div>",
        Fallback::Deviation,
    );
    assert_falls_back(
        "<p>a</p><body style=\"x{} color:red\">b",
        Fallback::Deviation,
    );
    // A `}` that closes nothing is read three ways.
    assert_falls_back(
        "<div style=\"display:none; } display:block\">text</div>",
        Fallback::Deviation,
    );
    assert_only_visible("<div style=\"color:red;}\">Visible</div>");
    assert_falls_back(
        "<div style=\"display:block!important;};display:none!important;}\
         display:block!important;display:block}important\">secret</div>",
        Fallback::Deviation,
    );
    // A function in `display` gives a value Rail does not know.
    assert_falls_back(
        "<div style=\"display:var(--missing,none)\">secret</div>",
        Fallback::Deviation,
    );
    // A column box is drawn or not by rules Rail does not read.
    let column = "<div style=\"display:table-column;float:left\">text</div>";
    assert_falls_back(column, Fallback::Deviation);
}

/// `display: contents` draws an element's children as if it were not there, but an element
/// with no children to draw that way (a replaced element, a form control) is not drawn at
/// all, and for SVG and MathML it depends on the element.
#[test]
fn display_contents_hides_what_cannot_be_unboxed() {
    for html in [
        "<textarea style=\"display:contents\">secret</textarea>Visible",
        "<select style=\"display:contents\"><option>secret</select>Visible",
        "<iframe style=\"display:contents\">secret</iframe>Visible",
        "<object style=\"display:CONTENTS !important\">secret</object>Visible",
        "<video style=\"display:none;display:contents\">secret</video>Visible",
        "<canvas style=\"display:contents\"><b>secret</b></canvas>Visible",
        "<meter style=\"display:contents\">secret</meter>Visible",
        "<progress style=\"display:contents\">secret</progress>Visible",
        "<audio style=\"display:contents\">secret</audio>Visible",
    ] {
        assert_only_visible(html);
    }
    let picture = html_styled("<img style=\"display:contents\" src=\"cid:x\" alt=\"secret\">ok");
    assert!(picture.images.is_empty());
    assert_eq!(picture.fallback, None);
    assert!(picture.runs.iter().all(|run| !run.text.contains("secret")));
    for html in [
        "<div style=\"display:contents\">Visible</div>",
        "<fieldset style=\"display:contents\"><legend style=\"display:contents\">Visible</legend></fieldset>",
        "<details open style=\"display:contents\">Visible</details>",
        "<span style=\"display:none;display:contents\">Visible</span>",
        // Another display wins: the element is drawn as before.
        "<object style=\"display:contents;display:block\">Visible</object>",
    ] {
        assert_only_visible(html);
    }
    for html in [
        "<svg style=\"display:contents\"><text>secret</text></svg>ok",
        "<svg><g style=\"display:contents\"><text>secret</text></g></svg>ok",
        "<math style=\"display:contents\"><mi>secret</mi></math>ok",
    ] {
        assert_falls_back(html, Fallback::Deviation);
    }
    // The `hidden` attribute hides whatever the style says.
    assert_only_visible("<svg hidden style=\"display:contents\"><text>x</text></svg>Visible");
}

/// A browser's own sheet draws nothing of some elements, and the children of others are
/// only what a browser that could not play or draw the element would show instead.
#[test]
fn what_a_browsers_own_sheet_does_not_draw_is_not_drawn() {
    for html in [
        "<datalist><option>secret</option></datalist>Visible",
        "<ruby>Visible<rp>secret</rp><rt></rt><rp>secret</rp></ruby>",
        "<dialog>secret</dialog>Visible",
        "<audio controls>secret <a href=\"https://e.test/a\">secret</a></audio>Visible",
        "<video>secret<img src=\"cid:x\" alt=\"secret\"></video>Visible",
        "<canvas><p>secret</p></canvas>Visible",
        // An inline display does not bring them back: Rail shows less than a browser here.
        "<datalist style=\"display:block\">secret</datalist>Visible",
        "<rp style=\"display:inline\">secret</rp>Visible",
        "<dialog style=\"display:block\">secret</dialog>Visible",
        "<video style=\"display:block\">secret</video>Visible",
        // Nothing of these was drawn before either.
        "<noembed>secret</noembed><noframes>secret</noframes><noscript>secret</noscript>Visible",
        "<iframe>secret</iframe><template>secret</template><input type=hidden value=secret>Visible",
        "<area href=\"https://e.test/b\" alt=\"secret\"><param name=secret value=secret>Visible",
    ] {
        assert_only_visible(html);
        let rich = html_styled(html);
        assert!(rich.links.is_empty() && rich.images.is_empty(), "{html}");
    }
    for html in [
        "<dialog open>Visible</dialog>",
        "<dialog OPEN=no>Visible</dialog>",
        // An object that loads nothing, as in mail, shows its children.
        "<object data=\"cid:x\">Visible</object>",
        "<ruby>Visible<rt></rt></ruby>",
    ] {
        assert_only_visible(html);
    }
    // A tag of many attributes keeps the ones Rail reads, `open` among them.
    let crowd: String = (0..100).map(|n| format!(" a{n}=1")).collect();
    assert_only_visible(&format!("<dialog{crowd} open>Visible</dialog>"));
    assert_only_visible(&format!("<dialog{crowd}>secret</dialog>Visible"));
}

/// `revert` gives an element the display of the browser's own sheet. `revert-layer` does
/// the same in a browser that knows it and is ignored by one that does not, leaving the
/// display before it: where the two differ in what is drawn, there is no reading.
#[test]
fn revert_and_revert_layer_give_the_browsers_own_display() {
    for html in [
        "<div style=\"display:revert-layer\">Visible</div>",
        "<span style=\"display:none;display:revert\">Visible</span>",
        "<div style=\"display:block; display:REVERT-LAYER !important\">Visible</div>",
        "<div style=\"display:none !important; display:revert-layer\">secret</div>Visible",
        "<div hidden style=\"display:revert\">secret</div>Visible",
        "<div hidden style=\"display:none; display:revert-layer\">secret</div>Visible",
        "<dialog style=\"display:revert-layer\">secret</dialog>Visible",
        // The sheet's display of a `slot` is `contents`, which it hands down.
        "<slot style=\"display:block;display:revert\"><textarea style=\"display:inherit\">secret\
         </textarea></slot>Visible",
        "<slot style=\"display:revert-layer\"><textarea style=\"display:inherit\">secret</textarea>\
         </slot>Visible",
    ] {
        assert_only_visible(html);
    }
    for html in [
        "<slot style=\"display:inherit;display:revert-layer\"><textarea style=\"display:inherit\">\
         secret</textarea></slot>",
        "<div style=\"display:none; display:revert-layer\">secret</div>",
        "<div style=\"display:contents; display:revert-layer\"><img style=\"display:inherit\" \
         src=\"cid:x\"></div>",
        "<img style=\"display:contents; display:revert-layer\" src=\"cid:x\">",
    ] {
        assert_falls_back(html, Fallback::Deviation);
    }
}

/// A popover is not displayed until something opens it, and nothing in mail can: the
/// browser's own sheet hides every HTML element with a `popover` attribute, whatever its
/// value, but a `dialog` that is open.
#[test]
fn a_popover_is_not_drawn() {
    let crowd: String = (0..100).map(|n| format!(" a{n}=1")).collect();
    for html in [
        "<div popover>secret</div>Visible".to_string(),
        "<div POPOVER=\"\">secret</div>Visible".to_string(),
        "<p popover=manual>secret <a href=\"https://e.test/a\">secret</a>\
         <img src=\"cid:x\" alt=\"secret\"></p>Visible"
            .to_string(),
        "<span popover=nonsense>secret</span>Visible".to_string(),
        "<dialog popover>secret</dialog>Visible".to_string(),
        // An inline display does not bring it back: Rail shows less than a browser here.
        "<div popover style=\"display:block\">secret</div>Visible".to_string(),
        // A tag of many attributes keeps the attribute.
        format!("<div{crowd} popover>secret</div>Visible"),
    ] {
        assert_only_visible(&html);
        let rich = html_styled(&html);
        assert!(rich.links.is_empty() && rich.images.is_empty(), "{html}");
    }
    // A second `<body>` or `<html>` tag gives the element the attributes it lacks.
    for html in [
        "<p>secret</p><body popover>secret",
        "secret<html popover=auto>secret",
    ] {
        assert_eq!(joined(html).trim(), "", "{html}");
    }
    for html in [
        "<dialog open popover>Visible</dialog>",
        "<div data-popover popovertarget=x>Visible</div>",
        // The attribute is HTML's: on an SVG element it is nothing.
        "<svg popover></svg>Visible",
    ] {
        assert_only_visible(html);
    }
}

/// `display: inherit` takes the parent's display. That can be `contents`, straight from the
/// parent or handed down through parents that inherit too, and `contents` draws nothing of
/// an element that cannot be unboxed. Any other display of the parent leaves the element as
/// the tree already has it: shown, or inside a hidden parent.
#[test]
fn display_inherit_takes_the_display_of_the_parent_in_the_finished_tree() {
    let picture = html_styled("<div><img style=\"display:inherit\" src=\"cid:x\"></div>");
    assert_eq!((picture.fallback, picture.images.len()), (None, 1));
    for html in [
        "<div style=\"display:contents\"><textarea style=\"display:inherit\">secret</textarea>\
         <img style=\"display:inherit\" src=\"cid:x\" alt=\"secret\"></div>Visible",
        "<div style=\"display:contents\"><span style=\"display:inherit\">Visible\
         <img style=\"display:INHERIT\" src=\"cid:x\"></span></div>",
        "<div style=\"display:contents\"><b style=\"display:inherit\"><i style=\"display:inherit\">\
         <textarea style=\"display:none; display:inherit !important\">secret</textarea></i></b></div>Visible",
        // The parent the parser gives it, not the tag it was written in.
        "<table style=\"display:contents\"><textarea style=\"display:inherit\">Visible</textarea></table>",
        "<div style=\"display:contents\"><table><textarea style=\"display:inherit\">secret</textarea>\
         </table></div>Visible",
    ] {
        assert_only_visible(html);
        assert!(html_styled(html).images.is_empty(), "{html}");
    }
    for html in [
        "<div style=\"display:inherit\">Visible</div>",
        "<span style=\"display:inherit\">Visible</span>",
        "<textarea style=\"display:inherit\">Visible</textarea>",
        "<div style=\"display:block\"><textarea style=\"display:inherit\">Visible</textarea></div>",
        // A parent that shows its own way stops the chain.
        "<div style=\"display:contents\"><p style=\"display:block\"><span style=\"display:inherit\">\
         <textarea style=\"display:inherit\">Visible</textarea></span></p></div>",
        "<div style=\"display:contents\"><span style=\"display:none;display:inherit\">Visible</span></div>",
        "<div style=\"display:none\"><span style=\"display:inherit\">secret</span></div>Visible",
        "<svg><text style=\"display:inherit\"></text></svg>Visible",
        // Another display wins, or the `hidden` attribute hides: read as before.
        "<div style=\"display:contents\"><textarea style=\"display:inherit; display:block\">Visible</textarea></div>",
        "<textarea hidden style=\"display:inherit\">secret</textarea>Visible",
        // The other CSS-wide keywords never give `contents`.
        "<object style=\"display:none; display:initial\">Visible</object>",
        "<object style=\"display:none; display:unset\">Visible</object>",
        "<object style=\"display:none; display:revert\">Visible</object>",
        "<object style=\"display:revert-layer\">Visible</object>",
    ] {
        assert_only_visible(html);
    }
    // A `slot` is `contents` by the browser's own sheet, and the children of a `details`
    // inherit from slots inside it that the tree does not have: both hand `contents` down.
    for html in [
        "<slot><textarea style=\"display:inherit\">secret</textarea></slot>Visible",
        "<slot><span style=\"display:inherit\"><img style=\"display:inherit\" src=\"cid:x\">\
         </span></slot>Visible",
        "<details open><summary style=\"display:inherit\">Visible\
         <img style=\"display:inherit\" src=\"cid:x\"></summary></details>",
        "<details open><textarea style=\"display:inherit\">secret</textarea>Visible</details>",
    ] {
        assert_only_visible(html);
        assert!(html_styled(html).images.is_empty(), "{html}");
    }
    assert_falls_back(
        "<slot><svg style=\"display:inherit\"><text>secret</text></svg></slot>",
        Fallback::Deviation,
    );
    assert_only_visible(
        "<slot style=\"display:inherit\"><textarea style=\"display:inherit\">Visible</textarea></slot>",
    );
    assert_only_visible(
        "<details open><p><textarea style=\"display:inherit\">Visible</textarea></p></details>",
    );
    // Of an SVG or MathML element `contents` cannot say, inherited or its own.
    for html in [
        "<div style=\"display:contents\"><svg style=\"display:inherit\"><text>secret</text></svg></div>",
        "<div style=\"display:contents\"><span style=\"display:inherit\"><math style=\"display:inherit\">\
         <mi>secret</mi></math></span></div>",
    ] {
        assert_falls_back(html, Fallback::Deviation);
    }
}

/// A `template` with `shadowrootmode` is a shadow root in a browser, which puts the host's
/// own children where its `slot` stands. The parser builds none.
#[test]
fn a_declarative_shadow_root_falls_back_and_a_plain_template_is_dropped() {
    for mode in ["open", "closed", "OPEN", "\"Closed\""] {
        let html = format!(
            "<div><template shadowrootmode={mode}><span hidden><slot></slot></span>\
             </template>secret</div>"
        );
        assert_falls_back(&html, Fallback::Deviation);
    }
    let crowd: String = (0..100).map(|n| format!(" a{n}=1")).collect();
    let crowded = format!("<template{crowd} shadowrootmode=open><slot></slot></template>x");
    assert_falls_back(&crowded, Fallback::Deviation);
    for html in [
        "<div><template><span>x</span></template>Visible</div>",
        "<div><template shadowrootmode=none><span>x</span></template>Visible</div>",
        "<div><template shadowrootmode><span>x</span></template>Visible</div>",
        "<div shadowrootmode=open>Visible</div>",
    ] {
        assert_only_visible(html);
    }
}

/// R5: where the parser is known to differ from browsers and a tag reaches the difference,
/// there is no rich text; content that stays inside such an element is drawn.
#[test]
fn a_tag_that_reaches_through_an_element_the_parser_misjudges_falls_back() {
    for html in [
        "<span><search hidden>x</span>secret</search>",
        "<b><search hidden>x</b>secret</search>",
        "<li><search hidden>x<li>secret",
        "<dd><search hidden>x<dt>secret",
        "<a href=https://e.com><search hidden>x<a>secret",
        "<div hidden>x<svg><foreignObject></div>secret</foreignObject></svg></div>more",
        "<div hidden>x<svg><desc><g><p></div>secret",
        "<span hidden>x<math><mi></span>secret</mi></math></span>more",
        "<div><div><math><mi></div><span hidden>x</div>secret",
        "<div hidden><math><annotation-xml></div>secret",
        "<math><annotation-xml encoding=text/html><p>x</p></annotation-xml></math>",
        "<div hidden><select></div>secret",
        "<select><div hidden>x</div><option>secret</select>",
        // The wall has the end tag's name in its own namespace: the HTML element of that
        // name below it is the one the parser closes.
        "<foreignobject><svg><foreignObject style=\"display:none\"><span></foreignobject>secret",
        "<desc><svg><desc hidden><span></desc>secret",
    ] {
        assert_falls_back(html, Fallback::Deviation);
    }
    for (html, text) in [
        (
            "<search><form><input></form><p>a<p>b</search>Visible",
            "a\n\nb\nVisible",
        ),
        (
            "<span><search><span>a</span> <b>b</b></search></span>",
            "a b",
        ),
        (
            "<ul><li><search><ul><li>a<li>b</ul></search><li>c</ul>",
            "a\n\nb\n\nc",
        ),
        (
            "<svg><title>t</title><desc>d</desc><foreignObject><p>f</p></foreignObject></svg>!",
            "d\nf\n!",
        ),
        ("<svg><title/><foreignObject/></svg><b>x</b>", "x"),
        (
            "<math><mi>x</mi><mo>+</mo><mtext><b>y</b></mtext></math>",
            "x+y",
        ),
        ("<math><annotation-xml>note</annotation-xml></math>", "note"),
        (
            "<select><option>a</option><optgroup label=g><option>b</select> c",
            "ab c",
        ),
        (
            "<p hidden>x<svg><section>secret</section></svg></p>Visible",
            "Visible",
        ),
        ("<svg><span hidden>x</svg>secret</span>Visible", "Visible"),
    ] {
        assert_eq!(joined(html).trim(), text, "{html}");
    }
}

/// Real mail has tags with hundreds of words in one quoted value (a long `alt`, a long
/// `style`). The check before the parse reads them as it would attributes, and lets them be.
#[test]
fn a_tag_with_a_long_quoted_value_is_drawn() {
    let words = "lorem ipsum dolor sit amet, ".repeat(140);
    let html = format!(
        "<table><tr><td><img src=\"cid:a\" alt=\"{words}\"></td>\
         <td style=\"font-family: {words}\">Hello</td></tr></table><p title='{words}'>after</p>"
    );
    let rich = html_styled(&html);
    assert_eq!(rich.fallback, None);
    assert_eq!(joined(&html), "Hello\n\nafter");
    assert_eq!(rich.images.len(), 1);
}

/// A quote that ends early turns the rest of a value into attributes, hundreds of them. On
/// a tag that is not a formatting element they are dropped unread; what Rail reads stays.
#[test]
fn a_tag_whose_value_spilled_into_hundreds_of_attributes_is_drawn() {
    // Each word a name of its own: the tokenizer drops a repeated name before the cap.
    let words: String = (0..700).map(|n| format!("w{n} ")).collect();
    let html = format!(
        "<table><tr><td bgcolor=#ff0000 title='don't {words}'>Hello \
         <img alt='it's {words}' src=cid:a width=20></td></tr></table><p {words} hidden>no</p>"
    );
    let rich = html_styled(&html);
    assert_eq!(rich.fallback, None);
    assert_eq!(joined(&html), "Hello");
    assert_eq!(rich.runs[0].style.background, Some([255, 0, 0]));
    assert_eq!((rich.images.len(), rich.images[0].width), (1, Some(20)));
}

/// The tree builder compares a formatting tag's attributes with those of every later tag of
/// its name, so there the parsed count itself is capped.
#[test]
fn a_formatting_tag_with_too_many_attributes_falls_back() {
    let bold = |count: usize| {
        let attributes: String = (0..count).map(|n| format!(" a{n}=1")).collect();
        format!("shown<b{attributes}>more</b>")
    };
    assert_eq!(joined(&bold(64)), "shownmore");
    assert_falls_back(&bold(65), Fallback::Cap);
    assert_falls_back(&bold(65).replace("<b", "<font"), Fallback::Cap);
    assert_eq!(joined(&bold(65).replace("b", "div")), "shown\nmore");
}

fn with_attributes(count: usize) -> String {
    let attributes: String = (0..count).map(|n| format!(" a{n}=1")).collect();
    format!("shown<p{attributes}>more")
}

/// R6: what the tokenizer's duplicate check can cost is bounded before it reads a tag: the
/// squares of the tags' attribute counts, summed over the body, stay inside a budget.
#[test]
fn attributes_past_the_budget_are_refused_before_the_parse() {
    assert_eq!(joined(&with_attributes(700)), "shown\nmore");
    assert_eq!(joined(&with_attributes(MOST_ATTRIBUTES)), "shown\nmore");
    assert_falls_back(&with_attributes(MOST_ATTRIBUTES + 1), Fallback::Cap);
    // The budget is the body's, not a tag's: many tags that each pass spend it together.
    let part = with_attributes(2_000);
    assert_eq!(joined(&part.repeat(30)).len(), 30 * 10 + 29);
    assert_falls_back(&part.repeat(40), Fallback::Cap);
    // Read from any `<` a tag could start at: inside a comment it still counts, and so does
    // a tag the body ends in.
    let comment = format!("<!-- {} -->", with_attributes(MOST_ATTRIBUTES + 1));
    assert_falls_back(&comment, Fallback::Cap);
    let unended = format!("</p{}", " x".repeat(MOST_ATTRIBUTES + 1));
    assert_falls_back(&unended, Fallback::Cap);
    assert_eq!(
        joined(&format!("a < b{}", " x".repeat(20_000))).len(),
        40_005
    );
    let started = CpuClock::start();
    let names: String = (0..200_000).map(|n| format!(" a{n}")).collect();
    assert_falls_back(&format!("<p{names}>"), Fallback::Cap);
    assert!(started.elapsed().as_secs() < u64::from(SLOWDOWN));
}

/// The most the budget allows: one tag that spends all of it. The limit is CPU time of this
/// thread and loose (#253): about 0.5 s alone, 0.8 s with every core busy.
#[test]
fn the_costliest_attributes_the_budget_allows_stay_bounded() {
    let html = with_attributes(MOST_ATTRIBUTES);
    let started = CpuClock::start();
    let rich = html_styled(&html);
    let took = started.elapsed();
    eprintln!("{MOST_ATTRIBUTES} attributes on one tag: {took:?}");
    assert_eq!(rich.fallback, None);
    assert!(took.as_secs() < 30 * u64::from(SLOWDOWN), "took {took:?}");
}

#[test]
fn a_body_past_a_cap_falls_back() {
    let deep = |depth: usize| "<div>".repeat(depth) + "<span hidden>x</span>Visible";
    assert_only_visible(&deep(400));
    assert_falls_back(&deep(600), Fallback::Cap);
    assert_falls_back(
        &("<p>shown</p>".to_string() + &"<div>".repeat(600)),
        Fallback::Cap,
    );
    assert_falls_back(&"x".repeat(10 * 1024 * 1024 + 1), Fallback::Cap);
    // Depth counts through a template's content, and a subtree the parser moves keeps its
    // true depth: neither resets the count.
    assert_only_visible(&("<template>".repeat(100) + "x" + &"</template>".repeat(100) + "Visible"));
    assert_falls_back(&("<template>".repeat(600) + "x"), Fallback::Cap);
    assert_only_visible(&("<b><div><span></b>".repeat(100) + "Visible"));
    assert_falls_back(&("<b><div><span></b>".repeat(600) + "x"), Fallback::Cap);
    // Formatting elements opened again for every paragraph: the tree outgrows the mail.
    let fonts: String = (0..200).map(|n| format!("<font size={n}>")).collect();
    let html = format!("<p>{fonts}{}", "</p><p>x".repeat(40_000));
    assert_falls_back(&html, Fallback::Cap);
}

/// Shapes that cost a browser's parser more than their length. The limit is CPU time of
/// this thread (#253) and loose: in a debug build the costliest shape takes 12 s alone and
/// 20 s with every core busy, and the work cap (`MAX_WORK`) is what keeps it there.
#[test]
fn hostile_trees_stay_bounded() {
    let filled = |start: String, unit: &str| {
        let mut html = start;
        while html.len() < 1024 * 1024 - 64 {
            html.push_str(unit);
        }
        html + "<p>zzend</p>"
    };
    let attributes: String = (0..60).map(|n| format!(" a{n}=1")).collect();
    let fonts: String = (0..500).map(|n| format!("<font size={n}>")).collect();
    let crowd: String = (0..5_000).map(|n| format!(" a{n}=1")).collect();
    for html in [
        filled("<u>".repeat(64), "</q>x"),
        filled("<span>".repeat(400), "<div>x</div>"),
        filled(String::new(), &format!("<p{attributes}>x")),
        filled(String::new(), "<table><td>x<tr>y"),
        filled(String::new(), "<p><b><i><u><s><font><em>x</p>"),
        filled("<x ".to_string(), "a b c d "),
        filled(format!("<p>{fonts}"), "</p><p>x"),
        filled("<search>".to_string() + &"<span>".repeat(400), "<i>x</i>"),
        filled("<table>".to_string(), "x<b>"),
        filled(String::new(), "<a<a<a<a x=\"<a x='"),
        // One formatting tag crowded with attributes, which the parser copies and sorts
        // again for every formatting tag and every paragraph after it.
        filled(format!("<b{crowd}>"), "<b>x</b>"),
        filled(format!("<b{attributes}>"), "<b>x</b>"),
        // Text the parser holds back in a table and replays, token by token, at the next
        // tag: a carriage return is a token of its own.
        filled("<table>x".to_string(), "\r\r\r\r\r\r\r\r") + "<p>",
        // Many formatting tags of one name, each told apart from every one after it.
        filled(
            (0..500).map(|n| format!("<b{attributes} n={n}>")).collect(),
            "<b></b>",
        ),
        filled(
            (0..2_000).map(|n| format!("<b n={n}>")).collect(),
            "<b>x</b>",
        ),
        filled(format!("<p><b{crowd}>"), "</p><p>x"),
    ] {
        let started = CpuClock::start();
        let rich = html_styled(&html);
        let took = started.elapsed();
        eprintln!("{} runs, {:?}, {took:?}", rich.runs.len(), rich.fallback);
        assert!(took.as_secs() < 60 * u64::from(SLOWDOWN), "took {took:?}");
        assert_ne!(rich.fallback, Some(Fallback::Panic));
    }
}

/// No input panics, and what comes back keeps its promises (`joined`).
#[test]
fn mutated_fragments_never_panic() {
    let mut drawn = 0;
    for html in fragments(3000) {
        let rich = html_styled(&html);
        assert_ne!(rich.fallback, Some(Fallback::Panic), "{html:?}");
        if rich.fallback.is_none() {
            joined(&html);
            drawn += 1;
        }
    }
    assert!(drawn > 2000, "{drawn} of 3000 drawn");
}
