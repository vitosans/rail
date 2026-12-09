//! Presentation metadata for the reader. Keep every open element as a scope, with its
//! presentation up to a depth cap and as plain text for `MAX_PLAIN` more, and a capped row
//! index.
//! The plain scan never enters this module's tag handler.

mod elements;
mod foreign;
mod formatting;
mod root;
mod rows;

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher, RandomState};

use super::{HIDDEN, Image, NAME_BYTES, Style, paint, self_closing};
use elements::{
    BARRIERS, ENDED_BY_OPTION, FORMATTING, HEADINGS, IMPLIED_ENDS, VOID, implied_ends,
    reopens_formatting,
};
use foreign::{Namespace, Point};
use formatting::Entry;
use root::Root;
use rows::{Row, RowShape};

/// Open elements kept as scopes above the leading wrappers; deeper ones fall back to text.
/// Unpainted wrappers inside a table or a painted or hidden element count, so a cell keeps its
/// layout and paint under 79 of them inside its table, and 82 is the most that still sends a
/// cell nested 80 divs deep (83 scopes, pinned by
/// `overflow_falls_back_to_text_and_restores_visibility_and_outer_paint`) to text.
/// A tag's work does not grow with the cap: each scope carries what a search would find below.
pub(crate) const MAX_DEPTH: usize = 82;
/// Unpainted, visible wrappers below the first table, painted or hidden element (a mail's
/// `html`, `body` and outer `div`s) kept as scopes without counting toward `MAX_DEPTH`, so
/// their end tags close what was left open inside; further ones count. The stack holds at
/// most `MAX_LEADING + MAX_DEPTH` scopes.
pub(crate) const MAX_LEADING: usize = MAX_DEPTH;
/// Open elements kept past the cap as plain scopes: their text falls back to plain, and only
/// visibility carries on, but end tags and implied ends close what they close at a shallow
/// depth. A start tag past them freezes the scan's view of the markup (see `Layout::frozen`).
pub(crate) const MAX_PLAIN: usize = 512;

/// The background, text color and hidden state a start tag declares, before inheritance.
type Declared = (Option<[u8; 3]>, Option<[u8; 3]>, bool);

/// A scope's style, and what its start tag declared.
type Look = (Style, Declared);

/// A whole lower-cased tag name, kept inline when it is at most `NAME_BYTES` bytes long. It
/// hashes and compares as its bytes, so a map keyed by it is searched by a name's bytes.
#[derive(Clone)]
enum Key {
    Short(u8, [u8; NAME_BYTES]),
    Long(Box<[u8]>),
}

impl Key {
    fn new(tag: &[u8]) -> Self {
        let mut bytes = [0; NAME_BYTES];
        match (bytes.get_mut(..tag.len()), u8::try_from(tag.len())) {
            (Some(short), Ok(len)) => {
                short.copy_from_slice(tag);
                Self::Short(len, bytes)
            }
            _ => Self::Long(tag.into()),
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Short(len, bytes) => &bytes[..usize::from(*len)],
            Self::Long(bytes) => bytes,
        }
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bytes().hash(state);
    }
}

impl Borrow<[u8]> for Key {
    fn borrow(&self) -> &[u8] {
        self.bytes()
    }
}

/// An open element. Its last four fields, by index into `Layout::scopes`, answer the searches
/// an end tag or a cell makes from it, so none of them walks the stack.
struct Scope {
    key: Key,
    style: Style,
    /// What its start tag declares, from which it opens again (`formatting`).
    declared: Declared,
    row: Option<Row>,
    namespace: Namespace,
    /// Which start tags it reads as HTML, if it is SVG or `MathML` (`foreign`).
    point: Point,
    /// Whether this is the form the form element pointer is set to (`Layout::form_set`).
    form_pointer: bool,
    /// Whether it put a marker in the list of formatting elements (`formatting`).
    marker: bool,
    /// Whether it is a formatting element the list holds (`formatting`).
    formatting: bool,
    /// Whether a browser moves it before the table it opened directly in, into a hidden
    /// formatting element opened again there: what it holds hides (`Layout::fostered`).
    fostered: bool,
    /// The next open scope down with the same name.
    below: Option<usize>,
    /// For each of `BARRIERS`, the innermost scope at or below this one that is one.
    barriers: [Option<usize>; BARRIERS.len()],
    /// The innermost scope at or below this one holding a row, unless a table comes first.
    row_at: Option<usize>,
    /// The innermost HTML element's scope at or below this one.
    html_at: Option<usize>,
}

#[derive(Default)]
pub(super) struct Layout {
    scopes: Vec<Scope>,
    /// How many scopes at the bottom of the stack are leading wrappers (`MAX_LEADING`).
    leading: usize,
    /// The innermost open HTML element of each name, which the HTML rules search.
    innermost: HashMap<Key, usize>,
    /// The innermost open SVG or `MathML` element of each name, which an end tag read in SVG or
    /// `MathML` searches (`foreign`).
    innermost_foreign: HashMap<Key, usize>,
    rows: u32,
    shapes: Vec<RowShape>,
    /// Whether the mail is read in quirks mode (`doctype`).
    quirks: bool,
    /// Whether a browser's form element pointer is set: from a form start tag that sets it up
    /// to the next form end tag (`start_form`, `end_form`).
    form_set: bool,
    /// The `html` and `body` elements, which open once (`root`).
    html: Root,
    body: Root,
    /// A browser's list of active formatting elements (`formatting`).
    entries: Vec<Entry>,
    /// The scopes opened again for formatting elements so far (`formatting::MAX_REOPENED`).
    reopened: usize,
    /// The key Noah's ark hashes attributes under, drawn for each scan (`formatting`).
    ark_keys: RandomState,
    /// Set when a start tag found every scope taken, cap and plain ones, or formatting elements
    /// spent the reopening budget (`formatting`): from then on the scan follows no structure,
    /// and tags change nothing but this flag, whether what follows hides. Nothing closes, so the
    /// text keeps the visibility it had, and turns hidden for good at the first hidden element,
    /// or at once if the list of formatting elements holds a hidden one (`Layout::freeze`): it
    /// fails closed, since an end tag can no longer tell which element it closes.
    frozen: Option<bool>,
    /// Where the text ended when it last turned hidden (`note_hidden`): the start of the hidden
    /// content still open, if the mail ends inside it.
    hidden_start: usize,
    /// Whether the text was hidden when `note_hidden` last looked.
    was_hidden: bool,
}

/// Paint and visibility a start tag's attributes declare for an element in `namespace`.
fn declared(attrs: &[u8], namespace: Namespace) -> Declared {
    if attrs.len() <= 1 {
        (None, None, false)
    } else if namespace == Namespace::Html {
        paint::properties(attrs)
    } else {
        paint::styled_properties(attrs)
    }
}

/// For each of `BARRIERS`, the innermost scope that is one, once an element named `tag`, of
/// the namespace and integration point `kind`, opens at `index` inside `parent`. As in
/// browsers, an SVG or `MathML` element is one only as an integration point, whatever its name.
fn barriers(
    parent: Option<&Scope>,
    tag: &[u8],
    kind: (Namespace, Point),
    index: usize,
) -> [Option<usize>; BARRIERS.len()] {
    let mut barriers = parent.map_or([None; BARRIERS.len()], |s| s.barriers);
    for (barrier, at) in BARRIERS.iter().zip(&mut barriers) {
        let holds = match kind {
            (Namespace::Html, _) => (barrier.holds)(tag),
            (_, point) => barrier.foreign && point != Point::None,
        };
        if holds {
            *at = Some(index);
        }
    }
    barriers
}

impl Layout {
    /// The layout of a mail a browser reads in quirks mode when `quirks`.
    pub(super) fn new(quirks: bool) -> Self {
        Self {
            quirks,
            ..Self::default()
        }
    }

    /// The style of text here: hidden too where a browser moves it before a table, into a
    /// hidden formatting element it opens again there (`fostered`).
    pub(super) fn style(&self) -> Style {
        let style = self.inherited();
        Style {
            hidden: style.hidden || self.fostered(),
            ..style
        }
    }

    /// The style an element opened here inherits: the innermost scope's, hidden for good once
    /// the scan froze hidden or `html` or `body` hides. A part of a table opened here does not
    /// go where a browser moves text, so it inherits none of that.
    fn inherited(&self) -> Style {
        let style = self.scopes.last().map_or(Style::PLAIN, |s| s.style);
        Style {
            hidden: style.hidden || self.frozen == Some(true) || self.hides_all(),
            ..style
        }
    }

    /// Whether `html` or `body` hides, and with it all of the mail, what came before the start
    /// tag that hid it too (`root`).
    pub(super) fn hides_all(&self) -> bool {
        self.html.hides() || self.body.hides()
    }

    /// A start or end tag, by its whole lower-cased name `tag`, with its attributes `attrs`,
    /// met where the text so far ends at `offset`.
    pub(super) fn tag(&mut self, tag: &[u8], closing: bool, attrs: &[u8], offset: usize) {
        self.read_tag(tag, closing, attrs, offset);
        self.note_hidden(offset);
    }

    /// `tag`'s work on the open elements.
    fn read_tag(&mut self, tag: &[u8], closing: bool, attrs: &[u8], offset: usize) {
        if self.frozen.is_none() && self.foreign_tag(tag, closing, attrs) {
            return;
        }
        // A later start tag of `html` or `body` only adds attributes to the open element.
        let repeated = !closing
            && match tag {
                b"html" => !self.html.add(attrs),
                b"body" => !self.body.add(attrs),
                _ => false,
            };
        if repeated {
            return;
        }
        // As in browsers, `/>` ends no HTML element, but it ends an `svg` or `math`.
        let opens = !(closing
            || HIDDEN.contains(&tag)
            || VOID.contains(&tag)
            || (matches!(tag, b"svg" | b"math") && self_closing(attrs)));
        if self.frozen.is_some() {
            if opens && declared(attrs, Namespace::Html).2 {
                self.frozen = Some(true);
            }
            return;
        }
        if closing {
            self.end(tag);
        } else if self.start(tag) {
            // What the start tag ended may have shown the text again, before it hides anew.
            self.note_hidden(offset);
            // The list check first: it is cheaper than the name lookups, and mostly false.
            if self.has_closed_formatting() && reopens_formatting(tag) {
                self.reopen_formatting();
            }
            // `add_formatting` keeps only a formatting element.
            if opens && self.open(tag, attrs, Namespace::opened_by(tag)) {
                self.add_formatting(tag, attrs);
            }
        }
    }

    /// Note whether the text at `offset` is hidden. Where it turns hidden is where the hidden
    /// content begins that a mail ending inside it leaves open (`hidden_text_at_eof`).
    fn note_hidden(&mut self, offset: usize) {
        let hidden = self.style().hidden;
        if hidden && !self.was_hidden {
            self.hidden_start = offset;
        }
        self.was_hidden = hidden;
    }

    /// Whether hidden content still open at the end of the mail hid text that would draw, in
    /// `output`, the scan's text: what followed its start, or all of it once `html` or `body`
    /// hides. White space, control and format characters draw nothing.
    pub(super) fn hidden_text_at_eof(&self, output: &[u8]) -> bool {
        let from = if self.hides_all() {
            0
        } else {
            self.hidden_start
        };
        self.style().hidden
            && output.get(from..).is_some_and(|hidden| {
                String::from_utf8_lossy(hidden).chars().any(|c| {
                    !c.is_whitespace() && !c.is_control() && !crate::config::is_format_char(c)
                })
            })
    }

    /// Close what an end tag `tag` ends.
    fn end(&mut self, tag: &[u8]) {
        if tag == b"form" {
            self.end_form();
        } else if HEADINGS.contains(&tag) {
            self.pop_matching(HEADINGS, tag, false);
        } else if FORMATTING.contains(&tag) {
            self.end_formatting(tag);
        } else if !HIDDEN.contains(&tag)
            && !VOID.contains(&tag)
            && !matches!(tag, b"body" | b"html")
        {
            // As in browsers, `</body>` and `</html>` close nothing: what follows them stays
            // inside every element left open.
            self.pop_matching(&[tag], tag, false);
        }
    }

    /// Close what a start tag `tag` ends implicitly; whether it opens an element then. As in
    /// browsers, a select start tag with one in scope ends that one and opens none, a form
    /// start tag opens one only as `start_form` allows, and a link or `nobr` start tag first
    /// ends the one left open (`formatting`).
    fn start(&mut self, tag: &[u8]) -> bool {
        let opens = match tag {
            b"form" => self.start_form(),
            b"a" => {
                self.start_link();
                true
            }
            b"nobr" => {
                self.start_nobr();
                true
            }
            b"select" => {
                let open = self.find(&[b"select"], b"select", false);
                if let Some(at) = open {
                    self.truncate(at);
                }
                open.is_none()
            }
            _ => true,
        };
        if opens && !self.scopes.is_empty() {
            self.close_sibling(tag);
        }
        opens
    }

    /// Whether a form start tag opens a form. As in browsers, it sets the form element pointer,
    /// and opens none while the pointer is already set, from the start tag of the last form
    /// opened up to a form end tag, even if that form has closed since; nor directly in a table,
    /// where a browser closes the form at once.
    fn start_form(&mut self) -> bool {
        if std::mem::replace(&mut self.form_set, true) {
            return false;
        }
        !self.scopes.last().is_some_and(|s| {
            matches!(
                s.key.bytes(),
                b"table" | b"tbody" | b"thead" | b"tfoot" | b"tr"
            )
        })
    }

    /// As in browsers, a form end tag clears the form element pointer and ends the form it was
    /// set to, if that is still open and in scope: what ends implicitly on top of the form
    /// closes, and the form leaves the stack from under anything else, which stays open with
    /// the presentation it had, as in the DOM it stays inside the form.
    fn end_form(&mut self) {
        if !std::mem::take(&mut self.form_set) {
            return;
        }
        // While the pointer is set no other form opens, so its form, if open, is the innermost.
        let Some(&at) = self.innermost.get(b"form".as_slice()) else {
            return;
        };
        if !std::mem::take(&mut self.scopes[at].form_pointer)
            || self.find(&[b"form"], b"form", false) != Some(at)
        {
            return;
        }
        while self.pop_top(IMPLIED_ENDS) {}
        self.remove(at);
    }

    /// Open an element named `tag` in `namespace`, with attributes `attrs`, inside the
    /// innermost scope; whether it opened, the scan not freezing.
    fn open(&mut self, tag: &[u8], attrs: &[u8], namespace: Namespace) -> bool {
        let kind = (namespace, Point::of(namespace, tag, attrs));
        self.open_declared(tag, declared(attrs, namespace), kind)
    }

    /// Open an element named `tag`, of the namespace and integration point `kind`, declaring
    /// `declared`, inside the innermost scope; whether it opened, the scan not freezing.
    fn open_declared(&mut self, tag: &[u8], declared: Declared, kind: (Namespace, Point)) -> bool {
        let (bg, fg, hidden) = declared;
        if self.scopes.len() == self.leading + MAX_DEPTH + MAX_PLAIN {
            self.freeze(hidden);
            return false;
        }
        let parent = self.inherited();
        if self.scopes.len() >= self.leading + MAX_DEPTH {
            // Past the cap the element falls back to text: only visibility carries on.
            let style = Style {
                hidden: parent.hidden || hidden,
                ..Style::PLAIN
            };
            self.push(tag, (style, declared), false, kind);
            return true;
        }
        let is_leading = self.extends_leading(tag, bg.is_some() || fg.is_some() || hidden);
        // Unpainted ancestors are kept too, so their end tags close what was left open inside.
        let style = Style {
            background: bg.or(parent.background),
            foreground: fg.or(parent.foreground),
            hidden: parent.hidden || hidden,
            ..parent
        };
        self.push(tag, (style, declared), true, kind);
        self.leading += usize::from(is_leading);
        true
    }

    /// Whether an element named `tag` opened now, painted or hidden when `marked`, is one more
    /// leading wrapper: only leading wrappers lie below it, and the budget is not spent.
    fn extends_leading(&self, tag: &[u8], marked: bool) -> bool {
        self.leading == self.scopes.len()
            && self.leading < MAX_LEADING
            && !marked
            && !matches!(tag, b"table" | b"tr" | b"td" | b"th")
    }

    /// Open an element named `tag` as the innermost scope, in `style` and declaring what
    /// `look` holds besides, of the namespace and integration point `kind`. Unless it
    /// `lays_out`, as past the cap, or is SVG or `MathML`, a row or cell takes no row id or
    /// column. As in browsers, a table cell or caption in a table, an object, a marquee or an
    /// applet puts a marker in the list of formatting elements.
    fn push(&mut self, tag: &[u8], look: Look, lays_out: bool, kind: (Namespace, Point)) {
        let (mut style, declared) = look;
        let (namespace, point) = kind;
        let is_html = namespace == Namespace::Html;
        let lays_out = lays_out && is_html;
        let row = if lays_out {
            self.lay_out(tag, &mut style)
        } else {
            None
        };
        let fostered = self.fosters(tag, is_html);
        let index = self.scopes.len();
        let key = Key::new(tag);
        let below = self.names_mut(is_html).insert(key.clone(), index);
        let parent = self.scopes.last();
        let row_at = if row.is_some() {
            Some(index)
        } else if tag == b"table" || !lays_out {
            None
        } else {
            parent.and_then(|s| s.row_at)
        };
        let html_at = if is_html {
            Some(index)
        } else {
            parent.and_then(|s| s.html_at)
        };
        let barriers = barriers(parent, tag, kind, index);
        // `BARRIERS[0]` holds tables: a cell or caption is a marker only inside one.
        let marker = self.mark(tag, is_html, barriers[0].is_some());
        self.scopes.push(Scope {
            key,
            style,
            declared,
            row,
            namespace,
            point,
            // A form opens only while the pointer is clear (`start_form`), and then sets it.
            form_pointer: is_html && tag == b"form",
            marker,
            formatting: false,
            fostered,
            below,
            barriers,
            row_at,
            html_at,
        });
    }

    /// Take the scope at `at`, a form's or a link's, out of the stack and leave the scopes above
    /// it open: each search that found it finds what it would have found below it, and every
    /// index above it moves down by one. A form or link holds no row and bounds no row search,
    /// so the row each scope above finds stays the same.
    fn remove(&mut self, at: usize) {
        let removed = self.scopes.remove(at);
        self.entries_moved_down(at);
        let parent = at.checked_sub(1).map(|parent| &self.scopes[parent]);
        let outer = parent.map_or([None; BARRIERS.len()], |s| s.barriers);
        let outer_html = parent.and_then(|s| s.html_at);
        if self.innermost.get(removed.key.bytes()) == Some(&at) {
            match removed.below {
                Some(below) => self.innermost.insert(removed.key, below),
                None => self.innermost.remove(removed.key.bytes()),
            };
        }
        let moved = |index: usize| if index > at { index - 1 } else { index };
        for (index, scope) in self.scopes.iter_mut().enumerate().skip(at) {
            scope.below = if scope.below == Some(at) {
                removed.below
            } else {
                scope.below.map(moved)
            };
            for (barrier, outer) in scope.barriers.iter_mut().zip(outer) {
                *barrier = if *barrier == Some(at) {
                    outer
                } else {
                    barrier.map(moved)
                };
            }
            scope.row_at = scope.row_at.map(moved);
            scope.html_at = if scope.html_at == Some(at) {
                outer_html
            } else {
                scope.html_at.map(moved)
            };
            let names = if scope.namespace == Namespace::Html {
                &mut self.innermost
            } else {
                &mut self.innermost_foreign
            };
            if let Some(innermost) = names.get_mut(scope.key.bytes())
                && *innermost == index + 1
            {
                *innermost = index;
            }
        }
        if at < self.leading {
            self.leading -= 1;
        }
    }

    /// The innermost scope of each name, of HTML elements when `is_html`, else of SVG and
    /// `MathML` ones.
    fn names_mut(&mut self, is_html: bool) -> &mut HashMap<Key, usize> {
        if is_html {
            &mut self.innermost
        } else {
            &mut self.innermost_foreign
        }
    }

    /// Close every scope from `len` up, handing each name back to the open scope below it.
    fn truncate(&mut self, len: usize) {
        if self.scopes.len() <= len {
            return;
        }
        self.leading = self.leading.min(len);
        while self.scopes.len() > len {
            let Some(scope) = self.scopes.pop() else {
                return;
            };
            if scope.formatting {
                self.formatting_closed(self.scopes.len());
            }
            if scope.marker {
                self.clear_to_marker();
            }
            let names = self.names_mut(scope.namespace == Namespace::Html);
            match scope.below {
                Some(below) => names.insert(scope.key, below),
                None => names.remove(scope.key.bytes()),
            };
        }
    }

    // A following block or sibling can implicitly end an HTML element.
    fn close_sibling(&mut self, tag: &[u8]) {
        match tag {
            b"option" => self.close_option(ENDED_BY_OPTION),
            b"optgroup" => self.close_option(IMPLIED_ENDS),
            _ => {
                for (names, target) in implied_ends(tag, self.quirks) {
                    self.pop_matching(names, target, true);
                }
                if HEADINGS.contains(&tag) {
                    self.pop_top(HEADINGS);
                }
            }
        }
    }

    /// As in the current HTML standard, an option or option group with a select in scope first
    /// closes the elements in `ends` on top of the stack, the ones ended implicitly before it,
    /// which takes the option before it too; any other ends only an option that is the
    /// innermost element.
    fn close_option(&mut self, ends: &[&[u8]]) {
        if self.find(&[b"select"], b"select", false).is_some() {
            while self.pop_top(ends) {}
        } else {
            self.pop_top(&[b"option"]);
        }
    }

    /// Close the innermost scope if it is an HTML element named in `names`; whether it was.
    fn pop_top(&mut self, names: &[&[u8]]) -> bool {
        let Some(top) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let scope = &self.scopes[top];
        if scope.namespace != Namespace::Html || !names.contains(&scope.key.bytes()) {
            return false;
        }
        self.truncate(top);
        true
    }

    /// Close the innermost open scope named in `names`, unless a barrier stands before it:
    /// with `implied`, for a start tag's implied end, also one that stops only those.
    fn pop_matching(&mut self, names: &[&[u8]], target: &[u8], implied: bool) {
        if let Some(found) = self.find(names, target, implied) {
            self.truncate(found);
        }
    }

    /// The innermost open HTML element named in `names`, unless a barrier for `target` stands
    /// before it: with `implied`, also one that stops only a start tag's implied end.
    fn find(&self, names: &[&[u8]], target: &[u8], implied: bool) -> Option<usize> {
        let top = self.scopes.last()?;
        // Most end tags close the innermost scope, which no barrier can stand before.
        if top.namespace == Namespace::Html && names.contains(&top.key.bytes()) {
            return Some(self.scopes.len() - 1);
        }
        let found = names
            .iter()
            .filter_map(|name| self.innermost.get(*name).copied())
            .max()?;
        (!self.blocked(found, target, implied)).then_some(found)
    }

    /// Whether a barrier for `target` stands above the scope at `at`: with `implied`, also one
    /// that stops only a start tag's implied end. A stray end tag inside a cell cannot close an
    /// outer table's cell or paint. A scope that is both found and a barrier is closed, as the
    /// nearer of the two.
    fn blocked(&self, at: usize, target: &[u8], implied: bool) -> bool {
        let Some(top) = self.scopes.last() else {
            return false;
        };
        BARRIERS
            .iter()
            .zip(top.barriers)
            .filter(|(barrier, _)| (implied || barrier.ends) && (barrier.stops)(target))
            .filter_map(|(_, barrier)| barrier)
            .max()
            .is_some_and(|barrier| barrier > at)
    }
}
