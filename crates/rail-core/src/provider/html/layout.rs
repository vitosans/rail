//! Presentation metadata for the reader. Keep bounded open scopes and a capped row index.
//! The plain scan never enters this module's tag handler.
//!
//! Mail is hostile and the reader's text is what the user (and later an agent) trusts, so the
//! open scopes err one way only: an end tag closes a hidden element here only where a
//! browser's tree builder would close it too. Where that cannot be told, the element stays
//! open and its text stays hidden; the cost is some visible text hidden in malformed mail.

use super::{HIDDEN, Image, Name, Style, paint};

/// Scopes that carry paint and cells; deeper ones are plain text and keep only visibility.
const MAX_DEPTH: usize = 64;
/// Open elements tracked by name. Past it no end tag can be matched, so none is believed.
const MAX_OPEN: usize = 128;
/// Hidden formatting elements remembered after an ancestor closed; more hide to the end.
const MAX_REOPENED: usize = 16;
const SLOTS: usize = 64;
/// Later rows still expose their own cells, without collapsing single-column wrappers.
const MAX_WRAPPER_ROWS: usize = 4096;
const VOID: &[&[u8]] = &[
    b"area", b"base", b"br", b"col", b"embed", b"hr", b"img", b"input", b"link", b"meta", b"param",
    b"source", b"track", b"wbr",
];
/// Common block starts which close an open paragraph before inheriting presentation.
const ENDS_PARAGRAPH: &[&[u8]] = &[
    b"address",
    b"article",
    b"aside",
    b"blockquote",
    b"details",
    b"div",
    b"dl",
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
    b"main",
    b"menu",
    b"nav",
    b"ol",
    b"p",
    b"pre",
    b"search",
    b"section",
    b"table",
    b"ul",
];

/// Table parts a browser drops outside a table, end tags included.
const TABLE_PARTS: &[&[u8]] = &[
    b"caption",
    b"colgroup",
    b"tbody",
    b"td",
    b"tfoot",
    b"th",
    b"thead",
    b"tr",
];
/// Elements whose end makes a browser forget the formatting elements opened inside them.
const MARKERS: &[&[u8]] = &[b"td", b"th", b"caption", b"object", b"marquee", b"applet"];
/// Elements whose content a browser reads as text: no tag inside one opens or closes anything.
const RAW_TEXT: &[&[u8]] = &[
    b"iframe",
    b"noembed",
    b"noframes",
    b"plaintext",
    b"textarea",
    b"xmp",
];
const HEADINGS: &[&[u8]] = &[b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];

/// The HTML standard's two element classes that decide what an end tag may close.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Formatting,
    Special,
    Other,
}

/// The standard's lists, without the empty elements and those whose content is dropped.
fn kind(tag: &[u8]) -> Kind {
    match tag {
        b"a" | b"b" | b"big" | b"code" | b"em" | b"font" | b"i" | b"nobr" | b"s" | b"small"
        | b"strike" | b"strong" | b"tt" | b"u" => Kind::Formatting,
        b"address" | b"applet" | b"article" | b"aside" | b"blockquote" | b"body" | b"button"
        | b"caption" | b"center" | b"colgroup" | b"dd" | b"details" | b"dir" | b"div" | b"dl"
        | b"dt" | b"fieldset" | b"figcaption" | b"figure" | b"footer" | b"form" | b"frameset"
        | b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" | b"header" | b"hgroup" | b"html"
        | b"iframe" | b"li" | b"listing" | b"main" | b"marquee" | b"menu" | b"nav" | b"noembed"
        | b"noframes" | b"object" | b"ol" | b"p" | b"plaintext" | b"pre" | b"search"
        | b"section" | b"select" | b"summary" | b"table" | b"tbody" | b"td" | b"textarea"
        | b"tfoot" | b"th" | b"thead" | b"tr" | b"ul" | b"xmp" => Kind::Special,
        _ => Kind::Other,
    }
}

/// How far up the open elements a start or end tag looks for the element it closes.
#[derive(Clone, Copy)]
enum Reach {
    /// An end tag of a special or formatting element: up to the walls of its scope.
    Scope,
    /// Any other end tag: up to the first special element.
    Generic,
    /// A new `li`: up to the first special element other than `address`, `div` and `p`.
    Item,
    /// `</svg>` and `</math>`: an HTML element inside has already closed them in a browser.
    Foreign,
}

impl Reach {
    /// Whether open element `tag` keeps a tag for `target` from closing anything below it.
    fn stops(self, kind: Kind, tag: &[u8], target: &[u8]) -> bool {
        // Inside these a browser reads tags by other rules, and some of their elements
        // (`foreignObject`, `mi`, `desc`) wall a scope off: nothing reaches out of them.
        if matches!(tag, b"svg" | b"math") {
            return true;
        }
        let special = kind == Kind::Special;
        match self {
            Self::Scope => walls(tag, target),
            Self::Generic => special,
            Self::Item => special && !matches!(tag, b"address" | b"div" | b"p"),
            Self::Foreign => {
                kind != Kind::Other || matches!(tag, b"ruby" | b"span" | b"sub" | b"sup" | b"var")
            }
        }
    }
}

/// A stray end tag inside a cell cannot close an outer table's cell or paint, nor can one
/// inside a list close an outer item, nor one inside a button an outer paragraph.
fn walls(tag: &[u8], target: &[u8]) -> bool {
    let section = matches!(target, b"table" | b"tbody" | b"thead" | b"tfoot");
    match tag {
        b"table" => true,
        b"tr" => !section,
        b"td" | b"th" | b"caption" | b"object" | b"marquee" | b"applet" | b"select" => {
            !section && target != b"tr"
        }
        b"ul" | b"ol" | b"menu" => target == b"li",
        b"button" => target == b"p",
        _ => false,
    }
}

/// Where a name is counted in `Layout::open`. Any heading's end tag closes any heading.
fn slot(tag: &[u8]) -> usize {
    if HEADINGS.contains(&tag) {
        return 0;
    }
    let sum = |hash: usize, &byte: &u8| hash.wrapping_mul(31).wrapping_add(usize::from(byte));
    tag.iter().fold(tag.len(), sum) % SLOTS
}

struct Row {
    id: u32,
    next_column: Option<u8>,
}

struct RowShape {
    parent: Option<(u32, u8, Option<[u8; 3]>)>,
    has_siblings: bool,
}

/// A formatting element an ancestor's end tag closed over. A browser opens it again around
/// the text that follows, until an end tag of its name.
struct Reopened {
    name: Name,
    /// How many scopes were open before it: scopes from there up are newer than it.
    since: usize,
    hides: bool,
}

struct Scope {
    name: Name,
    style: Style,
    row: Option<Row>,
    kind: Kind,
    /// Hidden by its own attributes, not only by an ancestor's.
    hides: bool,
    /// A browser reads what follows as text, up to this element's own end tag.
    raw: bool,
    /// A browser took it off its stack while elements inside it stayed open (a formatting
    /// end tag across a block, `</form>`): it ends when the last of them does.
    ended: bool,
}

pub(super) struct Layout {
    scopes: Vec<Scope>,
    rows: u32,
    shapes: Vec<RowShape>,
    /// Open scopes per name slot: a tag whose slot is empty has nothing to close.
    open: [u16; SLOTS],
    tables: usize,
    /// Oldest first. Kept only while text is hidden, by one of them or by an open scope: an
    /// end tag ends the newest element of its name, and that must not be mistaken for an
    /// older one that hides text.
    reopened: Vec<Reopened>,
    /// More than `MAX_OPEN` elements were open: the scopes are frozen and tags unmatched.
    lost: bool,
    /// Hidden to the end of the body.
    sealed: bool,
    /// Output byte offset where the current outermost hidden element opened.
    hidden_start: usize,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            scopes: Vec::new(),
            rows: 0,
            shapes: Vec::new(),
            open: [0; SLOTS],
            tables: 0,
            reopened: Vec::new(),
            lost: false,
            sealed: false,
            hidden_start: 0,
        }
    }
}

impl Layout {
    pub(super) fn style(&self) -> Style {
        let style = self.top();
        Style {
            hidden: style.hidden || self.sealed || self.reopened.iter().any(|entry| entry.hides),
            ..style
        }
    }

    /// The innermost scope's own style, without what hides text from outside the scopes.
    fn top(&self) -> Style {
        self.scopes.last().map_or(Style::PLAIN, |s| s.style)
    }

    pub(super) fn tag(&mut self, name: &Name, closing: bool, attrs: &[u8], offset: usize) {
        // Past the cap, and for a name too long to keep whole, no end tag can be matched:
        // such an element is not tracked, and one that hides text hides the rest.
        let Some(tag) = name.get().filter(|_| !self.lost) else {
            self.seal_if_hiding(closing, attrs, offset);
            return;
        };
        // A browser may end raw text sooner than this scan does (an end tag inside a quoted
        // attribute, or inside `svg`): a hidden element met there may be a real one.
        if let Some(top) = self.scopes.last()
            && top.raw
            && !(closing && top.name == *name && tag != b"plaintext")
        {
            self.seal_if_hiding(closing, attrs, offset);
            return;
        }
        // The cheap answer for a flood of stray end tags: no open element can have that name.
        if closing && self.open[slot(tag)] == 0 && self.reopened.is_empty() {
            return;
        }
        let stray = self.tables == 0 && TABLE_PARTS.contains(&tag);
        if !closing && !stray {
            self.close_sibling(tag);
        }
        if stray || HIDDEN.contains(&tag) || VOID.contains(&tag) {
            return;
        }
        if closing {
            self.close(tag);
        } else {
            self.open(name, tag, attrs, offset);
        }
    }

    fn open(&mut self, name: &Name, tag: &[u8], attrs: &[u8], offset: usize) {
        let (bg, fg, hidden) = if attrs.len() <= 1 {
            (None, None, false)
        } else {
            paint::properties(attrs)
        };
        if hidden {
            self.hide_from(offset);
            // A browser copies a later `body` or `html` tag's attributes onto the page's own.
            self.sealed |= matches!(tag, b"body" | b"html");
        }
        if self.scopes.len() == MAX_OPEN {
            self.lost = true;
            self.sealed |= hidden;
            return;
        }
        let parent = self.top();
        let mut style = Style {
            hidden: parent.hidden || hidden,
            ..Style::PLAIN
        };
        if self.scopes.len() < MAX_DEPTH {
            style = Style {
                background: bg.or(parent.background),
                foreground: fg.or(parent.foreground),
                hidden: style.hidden,
                ..parent
            };
        }
        self.push(*name, style, hidden);
    }

    /// A start tag that hides text, where no end tag can be matched to it: hide the rest.
    fn seal_if_hiding(&mut self, closing: bool, attrs: &[u8], offset: usize) {
        if !closing && attrs.len() > 1 && paint::properties(attrs).2 {
            self.hide_from(offset);
            self.sealed = true;
        }
    }

    fn hide_from(&mut self, offset: usize) {
        if !self.style().hidden {
            self.hidden_start = offset;
        }
    }

    fn close(&mut self, tag: &[u8]) {
        match kind(tag) {
            // A browser reads on after these two and closes nothing.
            Kind::Special if matches!(tag, b"body" | b"html") => {}
            Kind::Special if tag == b"form" => {
                if let Ok(at) = self.find(&[tag], tag, Reach::Scope) {
                    self.end(at, at + 1 < self.scopes.len());
                }
            }
            Kind::Special if HEADINGS.contains(&tag) => self.pop(HEADINGS, tag, Reach::Scope),
            Kind::Special => self.pop(&[tag], tag, Reach::Scope),
            Kind::Formatting => self.close_formatting(tag),
            Kind::Other if matches!(tag, b"svg" | b"math") => {
                self.pop(&[tag], tag, Reach::Foreign);
            }
            Kind::Other => self.pop(&[tag], tag, Reach::Generic),
        }
    }

    /// Whether an unclosed hidden element suppressed any displayable text through EOF.
    pub(super) fn hidden_text_at_eof(&self, output: &[u8]) -> bool {
        self.style().hidden
            && String::from_utf8_lossy(&output[self.hidden_start..])
                .chars()
                .any(|c| !c.is_whitespace() && !c.is_control() && !crate::config::is_format_char(c))
    }

    fn push(&mut self, name: Name, mut style: Style, hides: bool) {
        let mut row = None;
        let tag = name.get().unwrap_or_default();
        match tag {
            b"tr" if self.scopes.len() < MAX_DEPTH => {
                row = self.start_row(style);
                style.cell = None;
                style.cell_background = None;
                style.column_background = None;
            }
            b"th" | b"td" if self.scopes.len() < MAX_DEPTH => {
                style.cell = self.next_cell();
                style.cell_background = style.cell.and(style.background);
                style.column_background = style.cell_background;
            }
            _ => {}
        }
        self.open[slot(tag)] += 1;
        self.tables += usize::from(tag == b"table");
        self.scopes.push(Scope {
            name,
            style,
            row,
            kind: kind(tag),
            hides,
            raw: RAW_TEXT.contains(&tag),
            ended: false,
        });
    }

    fn start_row(&mut self, parent: Style) -> Option<Row> {
        self.rows = self.rows.checked_add(1)?;
        if self.shapes.len() < MAX_WRAPPER_ROWS {
            self.shapes.push(RowShape {
                parent: parent
                    .cell
                    .map(|(row, col)| (row, col, parent.cell_background)),
                has_siblings: false,
            });
        }
        Some(Row {
            id: self.rows,
            next_column: Some(0),
        })
    }

    fn next_cell(&mut self) -> Option<(u32, u8)> {
        let row = self
            .scopes
            .iter_mut()
            .rev()
            .take_while(|s| s.name.get() != Some(b"table"))
            .find_map(|s| s.row.as_mut())?;
        let column = row.next_column?;
        row.next_column = column.checked_add(1);
        if column == 1
            && let Some(shape) = self.shapes.get_mut(row.id as usize - 1)
        {
            shape.has_siblings = true;
        }
        Some((row.id, column))
    }

    /// A single-cell wrapper in one column of a wider table shares that column's layout.
    /// Row IDs follow document order, so each parent's own effective column is already known.
    pub(super) fn collapse_wrappers(
        &mut self,
        runs: &mut [(usize, Style)],
        images: &mut [(usize, Image)],
    ) {
        if !self.shapes.iter().any(|s| s.parent.is_some()) {
            return;
        }
        for index in 0..self.shapes.len() {
            let shape = &self.shapes[index];
            self.shapes[index].parent = if shape.has_siblings {
                None
            } else {
                shape.parent.and_then(|parent @ (row, _, _)| {
                    let outer = &self.shapes[row as usize - 1];
                    if outer.has_siblings {
                        Some(parent)
                    } else {
                        outer.parent
                    }
                })
            };
        }
        let parent = |(row, _)| self.shapes.get(row as usize - 1).and_then(|s| s.parent);
        for (_, style) in runs {
            if let Some((row, col, background)) = style.cell.and_then(parent) {
                style.cell = Some((row, col));
                style.column_background = background;
            }
        }
        for (_, image) in images {
            if let Some((row, col, background)) = image.cell.and_then(parent) {
                image.cell = Some((row, col));
                image.column_background = background;
            }
        }
    }

    /// A blank line inside a painted cell belongs to that cell. Between nested rows the
    /// nearest open cell is the enclosing one, even while the row itself has no address.
    pub(super) fn line_break(&self) -> Style {
        let style = self.style();
        let plain = Style {
            hidden: style.hidden,
            ..Style::PLAIN
        };
        if style.hidden || style.background.is_none() {
            return plain;
        }
        match self
            .scopes
            .iter()
            .rev()
            .map(|scope| scope.style)
            .find(|s| s.cell.is_some())
        {
            Some(cell) if cell.cell_background.is_some() => Style {
                cell: cell.cell,
                cell_background: cell.cell_background,
                column_background: cell.column_background,
                ..plain
            },
            _ => plain,
        }
    }

    // A following block or sibling can implicitly end an HTML element.
    fn close_sibling(&mut self, tag: &[u8]) {
        // Without a doctype a browser keeps a table inside the open paragraph, so a hidden
        // paragraph may hide it.
        let stays_inside = tag == b"table" && self.top().hidden;
        if ENDS_PARAGRAPH.contains(&tag) && !stays_inside {
            self.pop(&[b"p"], b"p", Reach::Scope);
        }
        match tag {
            b"td" | b"th" => self.pop(&[b"td", b"th"], tag, Reach::Scope),
            b"tr" => self.pop(&[b"tr"], tag, Reach::Scope),
            b"a" => self.close_formatting(tag),
            b"li" => self.pop(&[b"li"], tag, Reach::Item),
            _ => {}
        }
    }

    fn may_be_open(&self, names: &[&[u8]]) -> bool {
        names.iter().any(|name| self.open[slot(name)] > 0)
    }

    fn pop(&mut self, names: &[&[u8]], target: &[u8], reach: Reach) {
        if self.may_be_open(names)
            && let Ok(at) = self.find(names, target, reach)
        {
            self.truncate(at);
        }
    }

    /// The innermost open element a tag for `target` closes, or else the number of scopes
    /// below the point where the search stopped.
    fn find(&self, names: &[&[u8]], target: &[u8], reach: Reach) -> Result<usize, usize> {
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            let Some(tag) = scope.name.get() else {
                continue;
            };
            if !scope.ended && names.contains(&tag) {
                return Ok(i);
            }
            if reach.stops(scope.kind, tag, target) {
                return Err(i + 1);
            }
        }
        Err(0)
    }

    /// The end of formatting element `tag`, by its end tag or by a second `<a>`. A browser
    /// ends the one opened last, which may be one it reopened after an ancestor closed.
    fn close_formatting(&mut self, tag: &[u8]) {
        if self.reopened.is_empty() && !self.may_be_open(&[tag]) {
            return;
        }
        let found = self.find(&[tag], tag, Reach::Scope);
        let newer_from = match found {
            Ok(at) => at + 1,
            Err(floor) => floor,
        };
        let reopened = self
            .reopened
            .iter()
            .rposition(|entry| entry.name.get() == Some(tag) && entry.since >= newer_from);
        match (reopened, found) {
            (Some(entry), _) => {
                self.reopened.remove(entry);
                self.settle_reopened();
            }
            (None, Ok(at)) => {
                let across_a_block = self.scopes[at + 1..]
                    .iter()
                    .any(|scope| scope.kind == Kind::Special);
                self.end(at, across_a_block);
            }
            (None, Err(_)) => {}
        }
    }

    /// End the scope at `at`. A `detached` one leaves what it holds open, as in a browser,
    /// and its paint and visibility end with that content.
    fn end(&mut self, at: usize, detached: bool) {
        if detached {
            self.scopes[at].ended = true;
        } else {
            self.truncate(at);
        }
    }

    /// Close the scope at `at` and every scope inside it.
    fn truncate(&mut self, at: usize) {
        let marker = self.scopes[at..]
            .iter()
            .position(|scope| scope.name.is_in(MARKERS))
            .map_or(usize::MAX, |inside| at + inside);
        self.reopened.retain(|entry| entry.since <= marker);
        let first = self.reopened.len();
        while self.scopes.len() > at {
            let Some(scope) = self.scopes.pop() else {
                break;
            };
            self.forget(&scope);
            let index = self.scopes.len();
            let stays_open = index > at && index < marker && scope.kind == Kind::Formatting;
            if stays_open && !scope.ended {
                self.reopened.push(Reopened {
                    name: scope.name,
                    since: at,
                    hides: scope.hides,
                });
            }
        }
        self.reopened[first..].reverse();
        while self.scopes.last().is_some_and(|scope| scope.ended) {
            if let Some(scope) = self.scopes.pop() {
                self.forget(&scope);
            }
        }
        let open = self.scopes.len();
        for entry in &mut self.reopened {
            entry.since = entry.since.min(open);
        }
        self.settle_reopened();
    }

    /// With no hidden scope open, the reopened elements older than the oldest that hides text
    /// change nothing and are dropped. More than Rail remembers hide the rest of the body.
    fn settle_reopened(&mut self) {
        if !self.top().hidden {
            let hiding = self.reopened.iter().position(|entry| entry.hides);
            self.reopened.drain(..hiding.unwrap_or(self.reopened.len()));
        }
        if self.reopened.len() > MAX_REOPENED {
            self.reopened.clear();
            self.sealed = true;
        }
    }

    fn forget(&mut self, scope: &Scope) {
        let tag = scope.name.get().unwrap_or_default();
        self.open[slot(tag)] -= 1;
        self.tables -= usize::from(tag == b"table");
    }
}
