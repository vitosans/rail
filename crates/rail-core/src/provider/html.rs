//! HTML bodies as plain text, by Rail's own scanner. A browser parser builds a tree, and on
//! hostile mail its cost can grow faster than the mail (deep nesting, thousands of distinct
//! attributes, huge list numbers, indentation repeated on every line); this scanner builds
//! no tree. It reads each byte a bounded number of times,
//! fetches nothing and runs nothing:
//!
//! - text is copied, white space collapsed to one space;
//! - an `<a>` with an `href` Rail keeps (`provider::links::allowed`) becomes a `[n]` marker
//!   after its text, numbered by first appearance; the addresses come back with the text
//!   (`html_render`); a link closes only at the next `<a>`, at `</a>` or at the end of the
//!   text, so its marker always follows everything inside it, blocks included. The
//!   `<a>` tag is read once more, within its byte cap, to find `href`;
//! - tags are read only for their first few name bytes (block tags make line breaks, cells a
//!   space), but for the reader's layout, which tracks an element by its whole name;
//!   attributes are skipped, quotes honoured only to find the tag's end, and a tag
//!   longer than `MAX_TAG_BYTES` ends there;
//! - comments are dropped, and so is the content of `script`, `style`, `head`, `title`,
//!   `template`, `noscript`, `iframe`, `noembed` and `noframes`; `head` ends, as in a browser,
//!   at the first text or start tag that cannot stand in it, so a missing `</head>` never hides
//!   the body;
//! - as in a browser, the content of `xmp` and `textarea` is text up to their own end tag, and
//!   the rest of the mail after `<plaintext>` is text (`raw`): a tag in it opens and closes
//!   nothing;
//! - character references are decoded (`reference`): numeric ones and a table of names;
//!   anything else stays as written. A reference to a format character (`&zwnj;`, `&shy;`, a
//!   direction mark) writes nothing, since stored text keeps none, so padding made of hundreds
//!   of them collapses with the white space around it; in an address it is percent-encoded.
//!
//! The text is never longer than the HTML: the shortest anchor Rail numbers, `<a href=http:>`,
//! is 14 bytes and its marker at most `[200]`, 5 bytes.
//!
//! For the reader, `html_styled` gives the same text in runs of one style each: strong
//! (`b`, `strong`, `h1`-`h6`), emphasised (`i`, `em`), quoted (`blockquote`) and linked (a
//! numbered link's text and marker). Emphasis uses saturating counts of open tags. Only the
//! styled scan tracks presentation cells, hidden elements and solid colors in a capped stack.
//! As in a browser, `html` and `body` open once: a later start tag of either only adds the
//! attributes its element lacks, and when that hides the element, all of the mail is hidden,
//! the text and pictures before that tag too.
//! Line breaks carry their visibility, and a visible one in a painted cell that cell's solid
//! paint: a break is visible where the body without its hidden content has one, so the visible
//! runs alone read as that body. Beside the runs it lists the `<img>` tags it met (`image`),
//! each standing before the run that follows it; the text does not change. It also tells
//! whether a hidden element left open to the end of the mail hid text there.

mod attribute;
mod doctype;
mod head;
mod image;
mod layout;
mod paint;
mod raw;
mod reference;
mod styled;

pub use image::{Image, MAX_ALT_CHARS, MAX_IMAGES};
#[cfg(test)]
pub(crate) use layout::{MAX_DEPTH, MAX_LEADING, MAX_PLAIN};
pub use styled::{Run, Style, Styled, html_styled};

use crate::config::is_format_char;
use crate::provider::links::{Numbering, Rendered};
use attribute::{attribute, attribute_pairs, lookup_attribute, self_closing};
use raw::RAW_TEXT;
use reference::{decode_reference, decode_value, encode_invisible};

/// Bytes one tag (or `<!...>` declaration) may span before Rail treats it as closed.
pub(crate) const MAX_TAG_BYTES: usize = 4096;
/// Tag name bytes compared; longer names match nothing.
const NAME_BYTES: usize = 10;
/// Consecutive line breaks kept.
const MAX_NEWLINES: usize = 2;

const BLOCK: &[&[u8]] = &[
    b"p",
    b"div",
    b"br",
    b"li",
    b"tr",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"blockquote",
    b"pre",
    b"table",
    b"ul",
    b"ol",
    b"dl",
    b"dt",
    b"dd",
    b"hr",
    b"section",
    b"article",
    b"header",
    b"footer",
];
const CELL: &[&[u8]] = &[b"td", b"th"];
const STRONG: &[&[u8]] = &[b"b", b"strong", b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];
const EMPHASIS: &[&[u8]] = &[b"i", b"em"];
const QUOTE: &[&[u8]] = &[b"blockquote"];
/// Elements whose content is dropped up to their own end tag: a browser reads it as text and
/// draws none of it.
const HIDDEN: &[&[u8]] = &[
    b"script",
    b"style",
    b"head",
    b"title",
    b"template",
    b"noscript",
    b"iframe",
    b"noembed",
    b"noframes",
];
/// What one scan wrote: the text, its links, and, for a styled scan, where each run starts and
/// where each image stood in the text.
struct Scanned {
    out: Vec<u8>,
    links: Vec<String>,
    starts: Vec<(usize, Style)>,
    images: Vec<(usize, Image)>,
    hidden_text_at_eof: bool,
    enclosing: Vec<Option<(u32, u8)>>,
    holder_paint: Vec<Option<[u8; 3]>>,
}

/// `html` as plain text with link markers, and the addresses they stand for.
pub(crate) fn html_render(html: &str) -> Rendered {
    let Scanned { out, links, .. } = scan(html, false);
    // Only whole UTF-8 sequences of the input and whole encoded characters are written.
    let text = String::from_utf8(out)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Rendered { text, links }
}

/// One scan of `html`; runs and images only when `styled`.
fn scan(html: &str, styled: bool) -> Scanned {
    let mut scanner = Scanner {
        bytes: html.as_bytes(),
        out: Vec::with_capacity(html.len().min(1 << 20)),
        space: false,
        newlines: 0,
        shown: MAX_NEWLINES,
        visible_end: 0,
        links: Numbering::default(),
        open: None,
        counts: Counts::default(),
        layout: layout::Layout::new(styled && doctype::quirks(html.as_bytes())),
        starts: styled.then(Vec::new),
        split: false,
        images: Vec::new(),
    };
    scanner.run();
    let hidden_text_at_eof = scanner.layout.hidden_text_at_eof(&scanner.out);
    scanner.close_link();
    while scanner.out.last() == Some(&b'\n') {
        scanner.out.pop();
    }
    let len = scanner.out.len();
    let mut starts = scanner.starts.unwrap_or_default();
    starts.retain(|&(start, _)| start < len);
    hide_after(&mut starts, scanner.visible_end, len);
    if scanner.layout.hides_all() {
        hide_after(&mut starts, 0, len);
        scanner.images.clear();
    }
    let enclosing = scanner
        .layout
        .collapse_wrappers(&mut starts, &mut scanner.images);
    Scanned {
        out: scanner.out,
        links: scanner.links.into_links(),
        starts,
        images: scanner.images,
        hidden_text_at_eof,
        enclosing,
        holder_paint: scanner.layout.holder_paints(),
    }
}

/// `html` as plain text (see the module documentation), for the scanner's own tests.
#[cfg(test)]
pub(crate) fn html_text(html: &str) -> String {
    html_render(html).text
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

/// A byte that ends a tag name.
fn ends_name(b: u8) -> bool {
    is_space(b) || b == b'/' || b == b'>'
}

/// The first `NAME_BYTES` bytes of a tag name, lower-cased; `None` when it is longer. The
/// whole name starts at `start` in the mail.
#[derive(Clone, Copy)]
struct Name {
    bytes: [u8; NAME_BYTES],
    len: usize,
    long: bool,
    start: usize,
}

impl Name {
    fn get(&self) -> Option<&[u8]> {
        (!self.long).then(|| &self.bytes[..self.len])
    }

    fn is_in(&self, list: &[&[u8]]) -> bool {
        self.get().is_some_and(|name| list.contains(&name))
    }
}

/// Open tags of each style, saturating: stray end tags stop at zero.
#[derive(Default)]
struct Counts {
    strong: u8,
    emphasis: u8,
    quote: u8,
}

impl Counts {
    /// Count the start or end tag `name`.
    fn tag(&mut self, name: &Name, closing: bool) {
        let count = if name.is_in(STRONG) {
            &mut self.strong
        } else if name.is_in(EMPHASIS) {
            &mut self.emphasis
        } else if name.is_in(QUOTE) {
            &mut self.quote
        } else {
            return;
        };
        *count = if closing {
            count.saturating_sub(1)
        } else {
            count.saturating_add(1)
        };
    }
}

struct Scanner<'a> {
    bytes: &'a [u8],
    out: Vec<u8>,
    /// White space seen since the last text.
    space: bool,
    /// Line breaks at the end of `out`.
    newlines: usize,
    /// Visible line breaks since the last visible text; `MAX_NEWLINES` before any.
    shown: usize,
    /// Where the last visible text ends in `out`.
    visible_end: usize,
    /// The message's links so far.
    links: Numbering,
    /// The number of the `<a>` still open, whose marker goes after its text.
    open: Option<usize>,
    counts: Counts,
    layout: layout::Layout,
    /// Where each run of one style starts in `out`; `None` when only the text is wanted.
    starts: Option<Vec<(usize, Style)>>,
    /// An image was met since the last run started: the next run starts afresh.
    split: bool,
    /// The images met (styled scans only), each with where it stood in `out`.
    images: Vec<(usize, Image)>,
}

impl Scanner<'_> {
    fn run(&mut self) {
        let mut at = 0;
        while at < self.bytes.len() {
            at = match self.bytes[at] {
                b'<' => self.markup(at),
                b'&' => {
                    self.reconstruct();
                    self.reference(at)
                }
                b if is_space(b) => {
                    self.reconstruct();
                    self.space = true;
                    at + 1
                }
                _ => {
                    self.reconstruct();
                    self.text(at)
                }
            };
        }
    }

    /// Before text, open again, as browsers do, the formatting elements a block closed: the
    /// layout of a styled scan only.
    fn reconstruct(&mut self) {
        if self.starts.is_some() {
            self.layout.reconstruct(self.out.len());
        }
    }

    /// A run of text bytes from `at`.
    fn text(&mut self, at: usize) -> usize {
        let end = self.bytes[at..]
            .iter()
            .position(|&b| b == b'<' || b == b'&' || is_space(b))
            .map_or(self.bytes.len(), |p| at + p);
        self.visible(at, end);
        end
    }

    fn visible(&mut self, start: usize, end: usize) {
        let bytes = self.bytes;
        self.write(self.style(), &bytes[start..end]);
    }

    /// `bytes` of text in `style`, after the pending space. Visible text starts a new count
    /// of visible line breaks.
    fn write(&mut self, style: Style, bytes: &[u8]) {
        self.begin(style);
        self.out.extend_from_slice(bytes);
        self.newlines = 0;
        if !style.hidden {
            self.shown = 0;
            self.visible_end = self.out.len();
        }
    }

    /// The style of text written now.
    fn style(&self) -> Style {
        Style {
            strong: self.counts.strong > 0,
            emphasis: self.counts.emphasis > 0,
            link: self.open.is_some(),
            quote: self.counts.quote > 0,
            ..self.layout.style()
        }
    }

    /// Start a run at the end of `out` when `style` differs from the last one.
    fn mark(&mut self, style: Style) {
        if let Some(starts) = &mut self.starts
            && (self.split || starts.last().is_none_or(|&(_, last)| last != style))
        {
            starts.push((self.out.len(), style));
            self.split = false;
        }
    }

    /// An `<img>` whose attributes are `bytes[from..end]`, in a styled scan, up to
    /// `MAX_IMAGES`.
    fn image(&mut self, from: usize, end: usize) {
        if self.starts.is_none() || self.images.len() >= MAX_IMAGES {
            return;
        }
        let attributes = &self.bytes[from.min(end)..end];
        let style = self.layout.style();
        if !style.hidden
            && !paint::properties(attributes).2
            && let Some(image) = image::read(attributes, style)
        {
            self.images.push((self.out.len(), image));
            self.split = true;
        }
    }

    /// Before text in `style`: the pending space, in the styles shared by the text on both
    /// sides of it, then a run for `style`.
    fn begin(&mut self, style: Style) {
        if self.space && !self.out.is_empty() && self.newlines == 0 {
            let before = self
                .starts
                .as_ref()
                .and_then(|s| s.last())
                .map_or(Style::PLAIN, |&(_, last)| last);
            self.mark(before.shared(style));
            self.out.push(b' ');
        }
        self.space = false;
        self.mark(style);
    }

    fn push_char(&mut self, c: char) {
        if c == '\n' || c == '\t' {
            self.space = true;
            return;
        }
        let mut buf = [0u8; 4];
        self.write(self.style(), c.encode_utf8(&mut buf).as_bytes());
    }

    /// A line break, stored while fewer than `MAX_NEWLINES` end the text. It is visible
    /// outside hidden content, after visible text, while fewer than `MAX_NEWLINES` visible
    /// ones follow that text: breaks in hidden content take none of the visible text's. A
    /// visible one in a painted cell carries that cell's paint (`Layout::line_break`). A
    /// visible one the stored cap drops takes the place of a hidden one (`reveal`).
    fn newline(&mut self) {
        self.space = false;
        let shown = !self.layout.style().hidden && self.shown < MAX_NEWLINES;
        self.shown += usize::from(shown);
        if !self.out.is_empty() && self.newlines < MAX_NEWLINES {
            let style = if shown {
                self.layout.line_break()
            } else {
                Style {
                    hidden: true,
                    ..Style::PLAIN
                }
            };
            self.mark(style);
            self.out.push(b'\n');
            self.newlines += 1;
        } else if shown && let Some(starts) = &mut self.starts {
            let len = self.out.len();
            reveal(
                starts,
                &mut self.images,
                len.saturating_sub(self.newlines),
                len,
            );
        }
    }

    /// An `<a>` whose attributes are `bytes[from..end]`: the marker of the one still open goes
    /// out first, then this one's address is numbered.
    fn open_link(&mut self, from: usize, end: usize) {
        self.close_link();
        let attributes = &self.bytes[from.min(end)..end];
        self.open = attribute(attributes, b"href")
            .and_then(decode_value)
            .map(encode_invisible)
            .and_then(|address| self.links.number(&address));
    }

    /// The marker of the open `<a>`, if it has one.
    fn close_link(&mut self) {
        if let Some(number) = self.open.take() {
            let style = Style {
                link: true,
                ..self.style()
            };
            self.write(style, format!("[{number}]").as_bytes());
        }
    }

    /// What starts with `<` at `at`: a comment, a declaration, a tag, or a plain `<`.
    fn markup(&mut self, at: usize) -> usize {
        let rest = &self.bytes[at..];
        if rest.starts_with(b"<!--") {
            return find(self.bytes, at + 2, b"-->").map_or(self.bytes.len(), |e| e + 3);
        }
        if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            return self.tag_end(at + 2, at);
        }
        let closing = rest.get(1) == Some(&b'/');
        let name_at = at + 1 + usize::from(closing);
        if !self.bytes.get(name_at).is_some_and(u8::is_ascii_alphabetic) {
            return self.lone_angle(at);
        }
        let (name, after_name) = self.name(name_at, at);
        let end = self.tag_end(after_name, at);
        if !closing && name.get() == Some(b"img".as_slice()) {
            // An `img` holds nothing, but it breaks out of SVG and MathML before it stands.
            self.layout_tag(&name, false, after_name, end);
            self.image(after_name, end);
            return end;
        }
        if name.get() == Some(b"a".as_slice()) {
            if closing {
                self.close_link();
            } else {
                self.open_link(after_name, end);
            }
            self.layout_tag(&name, closing, after_name, end);
            return end;
        }
        if !closing {
            self.layout_tag(&name, false, after_name, end);
        }
        self.counts.tag(&name, closing);
        if name.is_in(BLOCK) {
            self.newline();
        } else if name.is_in(CELL) {
            self.space = true;
        }
        if closing {
            self.layout_tag(&name, true, after_name, end);
        }
        match name.get() {
            Some(b"head") if !closing => self.skip_head(end),
            Some(hidden) if !closing && HIDDEN.contains(&hidden) => self.skip_hidden(end, hidden),
            Some(raw) if !closing && RAW_TEXT.contains(&raw) => self.raw_text(raw, end),
            _ => end,
        }
    }

    /// A `<` at `at` that starts no tag: text, as in browsers.
    fn lone_angle(&mut self, at: usize) -> usize {
        self.reconstruct();
        self.visible(at, at + 1);
        at + 1
    }

    /// The tag named `name`, whose name ends at `after_name` and the tag at `end`, to the
    /// layout of a styled scan, by its whole lower-cased name, where the text so far ends.
    fn layout_tag(&mut self, name: &Name, closing: bool, after_name: usize, end: usize) {
        if self.starts.is_none() {
            return;
        }
        let attrs = &self.bytes[after_name.min(end)..end];
        let offset = self.out.len();
        if let Some(tag) = name.get() {
            self.layout.tag(tag, closing, attrs, offset);
        } else {
            let tag = self.bytes[name.start..after_name].to_ascii_lowercase();
            self.layout.tag(&tag, closing, attrs, offset);
        }
    }

    /// The tag name at `at`, and where it ends (within the tag's byte cap from `start`).
    fn name(&self, at: usize, start: usize) -> (Name, usize) {
        let mut name = Name {
            bytes: [0; NAME_BYTES],
            len: 0,
            long: false,
            start: at,
        };
        let limit = self.bytes.len().min(start + MAX_TAG_BYTES);
        let mut end = at;
        while end < limit && !ends_name(self.bytes[end]) {
            if name.len < NAME_BYTES {
                name.bytes[name.len] = self.bytes[end].to_ascii_lowercase();
                name.len += 1;
            } else {
                name.long = true;
            }
            end += 1;
        }
        (name, end)
    }

    /// Just past the `>` that ends the tag begun at `start`, reading from `at`. A quote opens
    /// a value only after `=`; at `MAX_TAG_BYTES` (or the end of the text) the tag ends.
    fn tag_end(&self, at: usize, start: usize) -> usize {
        let limit = self.bytes.len().min(start + MAX_TAG_BYTES);
        let mut quote: Option<u8> = None;
        let mut after_equals = false;
        let start_at = at.min(limit);
        for (index, &b) in self.bytes[..limit].iter().enumerate().skip(start_at) {
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'>' => return index + 1,
                None if b == b'=' => after_equals = true,
                None if (b == b'"' || b == b'\'') && after_equals => quote = Some(b),
                None if is_space(b) => {}
                None => after_equals = false,
            }
        }
        limit
    }

    /// Just past the end tag of hidden element `name` whose content starts at `at`.
    fn skip_hidden(&self, at: usize, name: &[u8]) -> usize {
        self.raw_end(at, name).1
    }

    /// Whether `</name` followed by the end of a name starts at `at`.
    fn is_end_tag(&self, at: usize, name: &[u8]) -> bool {
        self.bytes.get(at + 1) == Some(&b'/') && self.starts_tag(at + 2, name)
    }

    /// Whether `name` (case-insensitively) followed by the end of a name starts at `at`.
    fn starts_tag(&self, at: usize, name: &[u8]) -> bool {
        let Some(found) = self.bytes.get(at..at + name.len()) else {
            return false;
        };
        found.eq_ignore_ascii_case(name)
            && self
                .bytes
                .get(at + name.len())
                .is_none_or(|&b| ends_name(b))
    }

    /// A character reference at `at`, decoded; a plain `&` when it is not one Rail decodes. A
    /// format character writes nothing and leaves pending white space pending.
    fn reference(&mut self, at: usize) -> usize {
        let Some((c, end)) = decode_reference(self.bytes, at) else {
            self.visible(at, at + 1);
            return at + 1;
        };
        if !is_format_char(c) {
            self.push_char(c);
        }
        end
    }
}

/// A visible line break the cap on stored breaks dropped (`Scanner::newline`). The breaks
/// stored since the last text, `tail..len`, are restyled: the visible ones first, this one
/// after them, the hidden ones last, each a run of its own; a picture among them moves to
/// stand after as many visible ones as it did. Pictures and breaks keep their order in the
/// visible text, and the text does not change.
fn reveal(
    starts: &mut Vec<(usize, Style)>,
    images: &mut [(usize, Image)],
    tail: usize,
    len: usize,
) {
    let mut shown = [false; MAX_NEWLINES];
    for (at, visible) in (tail..len).zip(&mut shown) {
        let run = starts.partition_point(|&(start, _)| start <= at);
        *visible = (run.checked_sub(1).and_then(|run| starts.get(run)))
            .is_some_and(|&(_, style)| !style.hidden);
    }
    let shown_before = |at: usize| shown.iter().take(at - tail).filter(|&&s| s).count();
    for (at, _) in images.iter_mut().rev().take_while(|(at, _)| *at >= tail) {
        *at = tail + shown_before(*at);
    }
    let count = shown.iter().filter(|&&s| s).count() + 1;
    starts.truncate(starts.partition_point(|&(start, _)| start < tail));
    for at in tail..len {
        let hidden = at - tail >= count;
        starts.push((
            at,
            Style {
                hidden,
                ..Style::PLAIN
            },
        ));
    }
}

/// Hides everything after the last visible text, `from..len` of the text: the body without
/// its hidden content ends at that text, as the stored text drops trailing line breaks.
fn hide_after(starts: &mut Vec<(usize, Style)>, from: usize, len: usize) {
    if from >= len {
        return;
    }
    let at = starts.partition_point(|&(start, _)| start < from);
    if starts.get(at).is_none_or(|&(start, _)| start > from)
        && let Some(&(_, style)) = at.checked_sub(1).and_then(|run| starts.get(run))
    {
        starts.insert(at, (from, style));
    }
    for (_, style) in &mut starts[at..] {
        style.hidden = true;
    }
}

/// The first `needle` at or after `from`.
fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}
