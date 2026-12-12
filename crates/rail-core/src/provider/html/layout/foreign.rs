//! SVG and `MathML` inside HTML mail, read as browsers read them. An element's namespace
//! follows from where it opens, not from its name: inside SVG or `MathML` a start tag opens an
//! element of that namespace, which follows none of the HTML rules for its name and which
//! `/>` ends, unless it is one of the HTML start tags that break out (`BREAKS_OUT`), or the
//! innermost element is an integration point, which holds HTML elements (`Point`).

use super::super::{decode_value, lookup_attribute, self_closing};
use super::{HIDDEN, Layout, Scope};

/// The namespace an element opens in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Namespace {
    Html,
    Svg,
    MathMl,
}

impl Namespace {
    /// The namespace of the element an HTML start tag `tag` opens: `svg` and `math` open SVG
    /// and `MathML`.
    pub(super) fn opened_by(tag: &[u8]) -> Self {
        match tag {
            b"svg" => Self::Svg,
            b"math" => Self::MathMl,
            _ => Self::Html,
        }
    }
}

/// Which start tags an SVG or `MathML` element reads as HTML: the HTML standard's integration
/// points.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Point {
    /// None: an HTML element, or an SVG or `MathML` one holding only SVG or `MathML`.
    None,
    /// Every one: an SVG `foreignObject`, `desc` or `title`, or a `MathML` `annotation-xml`
    /// declaring HTML.
    Html,
    /// Every one but `mglyph` and `malignmark`: a `MathML` `mi`, `mo`, `mn`, `ms` or `mtext`.
    Text,
    /// Only `svg`: a `MathML` `annotation-xml` declaring no HTML.
    Annotation,
}

impl Point {
    /// What an element named `tag` in `namespace`, with attributes `attrs`, is.
    pub(super) fn of(namespace: Namespace, tag: &[u8], attrs: &[u8]) -> Self {
        match (namespace, tag) {
            (Namespace::Svg, b"foreignobject" | b"desc" | b"title") => Self::Html,
            (Namespace::MathMl, b"mi" | b"mo" | b"mn" | b"ms" | b"mtext") => Self::Text,
            (Namespace::MathMl, b"annotation-xml") => {
                let encoding = lookup_attribute(attrs, b"encoding", false).and_then(decode_value);
                let html = encoding.is_some_and(|encoding| {
                    encoding.eq_ignore_ascii_case("text/html")
                        || encoding.eq_ignore_ascii_case("application/xhtml+xml")
                });
                if html { Self::Html } else { Self::Annotation }
            }
            _ => Self::None,
        }
    }

    /// Whether a start tag `tag` opens as HTML inside an element that is this point.
    fn reads_as_html(self, tag: &[u8]) -> bool {
        match self {
            Self::Html => true,
            Self::Text => !matches!(tag, b"mglyph" | b"malignmark"),
            Self::Annotation => tag == b"svg",
            Self::None => false,
        }
    }

    /// Whether a start tag that breaks out stops at an element that is this point.
    pub(super) fn holds_html(self) -> bool {
        matches!(self, Self::Html | Self::Text)
    }
}

/// The start tags that cannot stand in SVG or `MathML`: each closes the SVG and `MathML` elements
/// up to an HTML element or an integration point holding HTML, and opens as HTML there.
const BREAKS_OUT: &[&[u8]] = &[
    b"b",
    b"big",
    b"blockquote",
    b"body",
    b"br",
    b"center",
    b"code",
    b"dd",
    b"div",
    b"dl",
    b"dt",
    b"em",
    b"embed",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"head",
    b"hr",
    b"i",
    b"img",
    b"li",
    b"listing",
    b"menu",
    b"meta",
    b"nobr",
    b"ol",
    b"p",
    b"pre",
    b"ruby",
    b"s",
    b"small",
    b"span",
    b"strong",
    b"strike",
    b"sub",
    b"sup",
    b"table",
    b"tt",
    b"u",
    b"ul",
    b"var",
];

/// Whether a start tag `tag` with attributes `attrs` breaks out of SVG or `MathML`: one of
/// `BREAKS_OUT`, or a `font` with a color, face or size.
fn breaks_out(tag: &[u8], attrs: &[u8]) -> bool {
    BREAKS_OUT.contains(&tag)
        || (tag == b"font"
            && [b"color".as_slice(), b"face", b"size"]
                .iter()
                .any(|name| lookup_attribute(attrs, name, true).is_some()))
}

impl Layout {
    /// A tag read by the rules for SVG and `MathML`, while the innermost element is one;
    /// whether it is done with, or is to be read as HTML, after any SVG and `MathML` it breaks
    /// out of has closed.
    pub(super) fn foreign_tag(&mut self, tag: &[u8], closing: bool, attrs: &[u8]) -> bool {
        let Some(&Scope {
            namespace, point, ..
        }) = self.scopes.last()
        else {
            return false;
        };
        if namespace == Namespace::Html {
            return false;
        }
        if closing {
            return self.end_foreign(tag);
        }
        if point.reads_as_html(tag) {
            return false;
        }
        if breaks_out(tag, attrs) {
            self.break_out();
            return false;
        }
        // The scan drops what a hidden element holds, its end tag too, so none opens.
        if !self_closing(attrs) && !HIDDEN.contains(&tag) {
            self.open(tag, attrs, namespace);
        }
        true
    }

    /// Close the SVG and `MathML` elements up to an HTML element or an integration point
    /// holding HTML.
    fn break_out(&mut self) {
        while let Some(top) = self.scopes.len().checked_sub(1)
            && self.scopes[top].namespace != Namespace::Html
            && !self.scopes[top].point.holds_html()
        {
            self.truncate(top);
        }
    }

    /// An end tag `tag` while the innermost element is SVG or `MathML`: whether it closed the
    /// innermost SVG or `MathML` element of its name, which no HTML element stands before. A
    /// `p` or `br` end tag breaks out first, and any other is read as HTML then.
    fn end_foreign(&mut self, tag: &[u8]) -> bool {
        if matches!(tag, b"p" | b"br") {
            self.break_out();
            return false;
        }
        let html = self.scopes.last().and_then(|top| top.html_at);
        match self.innermost_foreign.get(tag) {
            Some(&at) if html.is_none_or(|html| at > html) => {
                self.truncate(at);
                true
            }
            _ => false,
        }
    }
}
