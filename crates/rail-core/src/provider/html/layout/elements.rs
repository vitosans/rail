//! The HTML elements the layout scan treats specially: which are void, which end an open
//! paragraph or sibling, and which bound the search for an element to close.

/// Elements that hold nothing. Besides today's void elements, the ones browsers still parse as
/// void (`basefont`, `bgsound`, `frame`, `keygen`), and `image`, which a browser reads as `img`.
pub(super) const VOID: &[&[u8]] = &[
    b"area",
    b"base",
    b"basefont",
    b"bgsound",
    b"br",
    b"col",
    b"embed",
    b"frame",
    b"hr",
    b"image",
    b"img",
    b"input",
    b"keygen",
    b"link",
    b"meta",
    b"param",
    b"source",
    b"track",
    b"wbr",
];
/// The start tags which, as in browsers, close an open paragraph before inheriting presentation.
pub(super) const ENDS_PARAGRAPH: &[&[u8]] = &[
    b"address",
    b"article",
    b"aside",
    b"blockquote",
    b"center",
    b"dd",
    b"details",
    b"dialog",
    b"dir",
    b"div",
    b"dl",
    b"dt",
    b"fieldset",
    b"figcaption",
    b"figure",
    b"footer",
    b"form",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"header",
    b"hgroup",
    b"hr",
    b"li",
    b"listing",
    b"main",
    b"menu",
    b"nav",
    b"ol",
    b"p",
    b"plaintext",
    b"pre",
    b"search",
    b"section",
    b"summary",
    b"table",
    b"ul",
    b"xmp",
];

/// Open elements that stop the search for one to close, and the searches each one stops: an
/// implied or stray end tag inside a cell, list, select or other scope boundary cannot close
/// what stands outside.
pub(super) struct Barrier {
    /// Whether an element of this name is one.
    pub(super) holds: fn(&[u8]) -> bool,
    pub(super) stops: fn(&[u8]) -> bool,
    /// Whether it stops an end tag's search too, not only a start tag's implied end.
    pub(super) ends: bool,
    /// Whether an SVG or `MathML` integration point is one too (`foreign::Point`): as in the
    /// HTML standard, those are special and bound an element's scope.
    pub(super) foreign: bool,
}

/// The elements a list item, term or description start tag cannot end an open one beyond: the
/// HTML special elements that can hold text here, but address, div and p, which browsers look
/// past, the table parts a table bounds already, body and html, which a browser never opens
/// twice, and caption, which it never opens outside a table. An end tag for an item, term or
/// description still closes through them, as in browsers.
pub(super) const ITEM_STOPS: &[&[u8]] = &[
    b"applet",
    b"article",
    b"aside",
    b"blockquote",
    b"button",
    b"center",
    b"dd",
    b"details",
    b"dir",
    b"dl",
    b"dt",
    b"fieldset",
    b"figcaption",
    b"figure",
    b"footer",
    b"form",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"header",
    b"hgroup",
    b"iframe",
    b"li",
    b"listing",
    b"main",
    b"marquee",
    b"menu",
    b"nav",
    b"noembed",
    b"noframes",
    b"object",
    b"ol",
    b"plaintext",
    b"pre",
    b"search",
    b"section",
    b"select",
    b"summary",
    b"textarea",
    b"ul",
    b"xmp",
];

/// The formatting elements, which a browser keeps in its list of active formatting elements and
/// whose end tag it runs through the adoption agency (`formatting`): it ends the element even
/// past a special element left open, which stays open outside it, so no barrier but a scope's
/// bound stops the search for one.
pub(super) const FORMATTING: &[&[u8]] = &[
    b"a", b"b", b"big", b"code", b"em", b"font", b"i", b"nobr", b"s", b"small", b"strike",
    b"strong", b"tt", b"u",
];

/// The names neither special here nor formatting whose end tag has a rule of its own in the HTML
/// standard, so a block left open does not stop it: a caption's and a column group's, which
/// only their table bounds, and a dialog's, which closes like a block's.
pub(super) const OWN_END_RULE: &[&[u8]] = &[b"caption", b"colgroup", b"dialog"];

/// Whether an element named `name` is one of the HTML special elements that can hold text
/// here (see `ITEM_STOPS`).
pub(super) fn is_special(name: &[u8]) -> bool {
    ITEM_STOPS.contains(&name) || matches!(name, b"address" | b"div" | b"p") || is_table_part(name)
}

/// Whether `target` is part of a table's structure, which only the table bounds.
pub(super) fn is_table_part(target: &[u8]) -> bool {
    matches!(
        target,
        b"table" | b"tbody" | b"thead" | b"tfoot" | b"tr" | b"td" | b"th"
    )
}

pub(super) const BARRIERS: [Barrier; 9] = [
    Barrier {
        holds: |name| name == b"table",
        stops: |_| true,
        ends: true,
        foreign: false,
    },
    // A `ul` or `ol` bounds the search for a list item to close. As in browsers, a `menu`
    // bounds only the search a list item start tag makes (`ITEM_STOPS`), not an end tag's.
    Barrier {
        holds: |name| matches!(name, b"ul" | b"ol"),
        stops: |target| target == b"li",
        ends: true,
        foreign: false,
    },
    Barrier {
        holds: |name| ITEM_STOPS.contains(&name),
        stops: |target| matches!(target, b"li" | b"dt" | b"dd"),
        ends: false,
        foreign: true,
    },
    Barrier {
        holds: |name| name == b"select",
        stops: |target| target == b"option",
        ends: true,
        foreign: false,
    },
    Barrier {
        holds: |name| name == b"tr",
        stops: |target| !matches!(target, b"table" | b"tbody" | b"thead" | b"tfoot"),
        ends: true,
        foreign: false,
    },
    Barrier {
        holds: |name| matches!(name, b"td" | b"th"),
        stops: |target| !matches!(target, b"table" | b"tbody" | b"thead" | b"tfoot" | b"tr"),
        ends: true,
        foreign: false,
    },
    // The other bounds of an element's scope in browsers: what they hold is laid out apart.
    Barrier {
        holds: |name| matches!(name, b"applet" | b"marquee" | b"object"),
        stops: |target| !is_table_part(target),
        ends: true,
        foreign: true,
    },
    // A button bounds the search for a paragraph to close, and nothing else.
    Barrier {
        holds: |name| name == b"button",
        stops: |target| target == b"p",
        ends: true,
        foreign: false,
    },
    // As in the HTML standard, any other end tag, one of an element neither special nor
    // formatting and with no rule of its own, closes nothing past a special element. Every
    // implied end's target is special or formatting.
    Barrier {
        holds: is_special,
        stops: |target| {
            !is_special(target) && !FORMATTING.contains(&target) && !OWN_END_RULE.contains(&target)
        },
        ends: true,
        foreign: true,
    },
];

/// The elements the HTML standard ends implicitly: what a form end tag closes while one is the
/// innermost element above its form, and an option group start tag with a select in scope.
pub(super) const IMPLIED_ENDS: &[&[u8]] = &[
    b"dd",
    b"dt",
    b"li",
    b"optgroup",
    b"option",
    b"p",
    b"rb",
    b"rp",
    b"rt",
    b"rtc",
];

/// What an option start tag with a select in scope closes while one is the innermost element:
/// the elements the HTML standard ends implicitly, but optgroup.
pub(super) const ENDED_BY_OPTION: &[&[u8]] = &[
    b"dd", b"dt", b"li", b"option", b"p", b"rb", b"rp", b"rt", b"rtc",
];

/// The headings: a heading start tag ends one that is the innermost element, and a heading end
/// tag ends the innermost of any level.
pub(super) const HEADINGS: &[&[u8]] = &[b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];

/// The searches a start tag `tag` makes for the elements it ends implicitly, an open paragraph
/// and then an open sibling (a button ends an open button): the names each looks for, and the
/// target barriers judge it by. In `quirks` mode a table does not end a paragraph.
pub(super) fn implied_ends(
    tag: &[u8],
    quirks: bool,
) -> impl Iterator<Item = (&'static [&'static [u8]], &[u8])> {
    let ends_paragraph = ENDS_PARAGRAPH.contains(&tag) && !(quirks && tag == b"table");
    let paragraph: Option<(&'static [&'static [u8]], &[u8])> =
        ends_paragraph.then_some((&[b"p"], b"p"));
    let siblings: &'static [&'static [u8]] = match tag {
        b"td" | b"th" => &[b"td", b"th"],
        b"tr" => &[b"tr"],
        b"button" => &[b"button"],
        b"li" => &[b"li"],
        b"dt" | b"dd" => &[b"dt", b"dd"],
        b"thead" | b"tbody" | b"tfoot" => &[b"thead", b"tbody", b"tfoot"],
        _ => &[],
    };
    let siblings = (!siblings.is_empty()).then_some((siblings, tag));
    paragraph.into_iter().chain(siblings)
}

/// The start tags besides a block's (`ENDS_PARAGRAPH`) before which a browser opens no
/// formatting element again (`reopens_formatting`): those it reads by the head's rules or drops,
/// a table part's, a text area's and other raw text elements', and those of ruby annotations,
/// sources and tracks.
const KEEPS_FORMATTING_CLOSED: &[&[u8]] = &[
    b"base",
    b"basefont",
    b"bgsound",
    b"body",
    b"caption",
    b"col",
    b"colgroup",
    b"frame",
    b"frameset",
    b"head",
    b"html",
    b"iframe",
    b"link",
    b"meta",
    b"noembed",
    b"noframes",
    b"noscript",
    b"param",
    b"rb",
    b"rp",
    b"rt",
    b"rtc",
    b"script",
    b"source",
    b"style",
    b"tbody",
    b"td",
    b"template",
    b"textarea",
    b"tfoot",
    b"th",
    b"thead",
    b"title",
    b"tr",
    b"track",
];

/// Whether, as in browsers, a start tag `tag` first opens again the formatting elements a block
/// closed: any but a block's, a heading's, a list item's and those of `KEEPS_FORMATTING_CLOSED`.
/// An `xmp` ends a paragraph and still reopens them.
pub(super) fn reopens_formatting(tag: &[u8]) -> bool {
    tag == b"xmp" || !(ENDS_PARAGRAPH.contains(&tag) || KEEPS_FORMATTING_CLOSED.contains(&tag))
}
