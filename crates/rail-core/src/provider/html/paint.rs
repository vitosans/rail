//! Solid colors and explicit hiding on one element.
//!
//! An inline `style` is parted into declarations as CSS parts them (`pieces`): comments are
//! nothing between two tokens, an unquoted `url(` is one token to its `)`, a string ends at
//! a line break, and a closing bracket that matches nothing is only a bad token. Names and
//! values are trimmed of CSS white space as written, then their escapes are decoded, then
//! compared whole: `d\69splay: none` hides, `display: none foo` and `display:&nbsp;none` do
//! not. Browsers disagree on one shape, a declaration right after a `{}` block; where that
//! would matter there is no reading at all (`read` gives `None`). Nor is there one for an
//! element displayed as a table column, which is drawn or not by rules Rail does not read.

#[cfg(test)]
use super::{attribute, decode_value, lookup_attribute};

use std::borrow::Cow;

type Rgb = [u8; 3];

/// The element's background, text color and hidden state, before inheritance, read from a
/// tag as written.
#[cfg(test)]
pub(super) fn properties(attributes: &[u8]) -> (Option<Rgb>, Option<Rgb>, bool) {
    let text = |name| attribute(attributes, name).and_then(|bytes| std::str::from_utf8(bytes).ok());
    let style = attribute(attributes, b"style").and_then(decode_value);
    let hidden = lookup_attribute(attributes, b"hidden", true).is_some();
    read(text(b"bgcolor"), text(b"color"), style.as_deref(), hidden).expect("a readable style")
}

/// The same from attribute values already decoded: `bgcolor`, `color`, `style`, and whether
/// there is a `hidden` attribute. `None` when Rail cannot say what a browser draws: browsers
/// do not agree on what the style says (`Piece::after_brace`), or its display is a column's
/// (`Display::Column`).
pub(super) fn read(
    bgcolor: Option<&str>,
    color: Option<&str>,
    style: Option<&str>,
    hidden: bool,
) -> Option<(Option<Rgb>, Option<Rgb>, bool)> {
    let mut background = (bgcolor.and_then(solid), false);
    let mut foreground = (color.and_then(solid), false);
    let mut display = (None, false);
    for piece in pieces(&line_breaks(style.unwrap_or_default())) {
        let Some(at) = colon(&piece.text).filter(|_| !piece.braced) else {
            continue;
        };
        let before = (background, foreground, display);
        // Trimmed as written, then decoded: what an escape gives is part of the name.
        let name = unescape(css_trim(&piece.text[..at]));
        let value = &piece.text[at + 1..];
        if name.eq_ignore_ascii_case("background-color") || name.eq_ignore_ascii_case("background")
        {
            set_property(&mut background, value, solid);
        } else if name.eq_ignore_ascii_case("color") {
            set_property(&mut foreground, value, solid);
        } else if name.eq_ignore_ascii_case("display") {
            set_property(&mut display, value, shown);
        }
        if piece.after_brace && before != (background, foreground, display) {
            return None;
        }
    }
    if !hidden && display.0 == Some(Display::Column) {
        return None;
    }
    let hidden = hidden || display.0 == Some(Display::None);
    Some((background.0, foreground.0, hidden))
}

/// `style` with every line break a line feed, as CSS reads its input: CR LF is one, and a
/// lone CR or a form feed is one too.
fn line_breaks(style: &str) -> Cow<'_, str> {
    if !style.contains(['\r', '\x0c']) {
        return Cow::Borrowed(style);
    }
    Cow::Owned(style.replace("\r\n", "\n").replace(['\r', '\x0c'], "\n"))
}

/// How many bytes after the backslash at `at` its escape takes: up to six hex digits and one
/// white-space character after them, or else the next byte (the rest of a longer character
/// follows as part of the same word). `bytes` has line feeds only (`line_breaks`).
fn escape_len(bytes: &[u8], at: usize) -> usize {
    let after = bytes.get(at + 1..).unwrap_or_default();
    let hex = after
        .iter()
        .take(6)
        .take_while(|b| b.is_ascii_hexdigit())
        .count();
    match after.get(hex) {
        Some(b' ' | b'\t' | b'\n') if hex > 0 => hex + 1,
        _ => hex.max(1),
    }
}

/// A stretch of a style that is one declaration, or is not one: its text with each comment
/// replaced by a space (a comment parts two tokens and is otherwise nothing).
struct Piece {
    text: String,
    /// It holds a `{}` block of its own: no declaration of a property Rail reads.
    braced: bool,
    /// It stands right after such a block, with no `;` between. Older browsers read it as
    /// the rest of the bad declaration the block is in; newer ones, which know nested
    /// rules, start afresh after the block. Read alone, it must change nothing.
    after_brace: bool,
}

/// `style` parted where CSS ends a declaration: at a `;` outside every string, comment,
/// URL and bracket, and after a `{}` block that stands outside the others.
///
/// - A string ends at its quote, at a line break (a bad string) or with the style.
/// - A comment ends at `*/` or with the style.
/// - `url(` not followed by a quote is one token to its `)`: no comment, string or bracket
///   is known inside it.
/// - `(`, `[` and `{` open a block that ends at its own closing bracket or with the style;
///   a closing bracket that matches nothing open is a token like any other.
/// - A backslash takes its escape with it (`escape_len`), and the escape is part of the
///   identifier around it. Before a line break it is no escape: a token of its own, except
///   in a string, where the two together are nothing.
///
/// `style` has line feeds only (`line_breaks`).
fn pieces(style: &str) -> Vec<Piece> {
    let bytes = style.as_bytes();
    let mut scan = Scan::default();
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        let word = scan.word.take();
        match b {
            b'\\' if bytes.get(at + 1) != Some(&b'\n') => {
                scan.word = word.or(Some(at));
                at += escape_len(bytes, at);
            }
            b'"' | b'\'' => at = string_end(bytes, at),
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                let close = bytes[at + 2..].windows(2).position(|s| s == b"*/");
                let after = close.map_or(bytes.len(), |close| at + 4 + close);
                scan.blank(style, at, after);
                at = after;
                continue;
            }
            b'(' if is_url(style, word, at) => at = url_end(bytes, at),
            b'(' => scan.open.push(b')'),
            b'[' => scan.open.push(b']'),
            b'{' => {
                scan.braced |= scan.open.is_empty();
                scan.open.push(b'}');
            }
            b')' | b']' | b'}' if scan.open.last() == Some(&b) => {
                scan.open.pop();
                if b == b'}' && scan.open.is_empty() {
                    scan.cut(style, at + 1, at + 1, true);
                }
            }
            b';' if scan.open.is_empty() => scan.cut(style, at, at + 1, false),
            _ if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') || !b.is_ascii() => {
                scan.word = word.or(Some(at));
            }
            _ => {}
        }
        at += 1;
    }
    scan.cut(style, bytes.len(), bytes.len(), false);
    scan.pieces
}

#[derive(Default)]
struct Scan {
    pieces: Vec<Piece>,
    /// The piece being read, up to `copied` of the style.
    text: String,
    copied: usize,
    /// The closing brackets of the blocks that are open.
    open: Vec<u8>,
    braced: bool,
    after_brace: bool,
    /// Where the identifier being read started.
    word: Option<usize>,
}

impl Scan {
    /// A comment from `at` to `after`: a space.
    fn blank(&mut self, style: &str, at: usize, after: usize) {
        self.text.push_str(&style[self.copied.min(at)..at]);
        self.text.push(' ');
        self.copied = after;
    }

    /// The piece ends at `end`; the next starts at `resume`, right after a block or not.
    fn cut(&mut self, style: &str, end: usize, resume: usize, brace: bool) {
        self.text.push_str(&style[self.copied.min(end)..end]);
        self.pieces.push(Piece {
            text: std::mem::take(&mut self.text),
            braced: self.braced,
            after_brace: self.after_brace,
        });
        (self.copied, self.braced, self.after_brace) = (resume, false, brace);
    }
}

/// The last byte of the string whose quote stands at `at`: its closing quote, the byte
/// before a line break, or the style's last.
fn string_end(bytes: &[u8], at: usize) -> usize {
    let mut end = at + 1;
    while let Some(&b) = bytes.get(end) {
        match b {
            // Whole, as everywhere: after hex digits it takes a line break with it. Before
            // a line break alone it takes that, and the string goes on.
            b'\\' => end += escape_len(bytes, end),
            _ if b == bytes[at] => return end,
            b'\n' => return end - 1,
            _ => {}
        }
        end += 1;
    }
    bytes.len()
}

/// Whether the `(` at `at` starts a URL token: the identifier before it, from `word`, is
/// `url` (escapes decoded, any case, and no `#` or `@` in front, which make another token
/// of it), and no quote follows the white space after it.
fn is_url(style: &str, word: Option<usize>, at: usize) -> bool {
    let Some(from) = word else { return false };
    let bytes = style.as_bytes();
    let prefixed = from
        .checked_sub(1)
        .is_some_and(|before| matches!(bytes[before], b'#' | b'@'));
    // Only the white space in front is skipped: trimming the far end too would read the
    // rest of the style again for every `(`.
    let after = style[at + 1..].trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let quoted = after.starts_with(['"', '\'']);
    !prefixed && !quoted && unescape(&style[from..at]).eq_ignore_ascii_case("url")
}

/// The `)` that ends the URL token whose `(` stands at `at`, or the style's end.
fn url_end(bytes: &[u8], at: usize) -> usize {
    let mut end = at + 1;
    while let Some(&b) = bytes.get(end) {
        match b {
            b'\\' => end += 1,
            b')' => return end,
            _ => {}
        }
        end += 1;
    }
    bytes.len()
}

/// Where the colon between a declaration's name and its value stands: the first one that
/// is not escaped.
fn colon(declaration: &str) -> Option<usize> {
    bare(declaration, b':').next()
}

/// Where `wanted` stands in `text` as written, not escaped.
fn bare(text: &str, wanted: u8) -> impl Iterator<Item = usize> {
    let mut escaped = false;
    text.bytes().enumerate().filter_map(move |(at, b)| {
        let found = b == wanted && !escaped;
        escaped = b == b'\\' && !escaped;
        found.then_some(at)
    })
}

/// `text` without the white space CSS knows at its ends: space, tab, line feed, carriage
/// return and form feed. Any other space, a no-break space among them, is part of a word.
fn css_trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\x0c'])
}

/// `text` with its CSS escapes decoded: a backslash and one to six hex digits are that code
/// point (U+FFFD for zero, a surrogate or one past U+10FFFF), and one white-space character
/// after them belongs to the escape; a backslash before anything else is that character,
/// and one the text ends in is U+FFFD.
fn unescape(text: &str) -> Cow<'_, str> {
    if !text.contains('\\') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let (mut code, mut digits) = (0u32, 0);
        while let Some(digit) = chars
            .peek()
            .and_then(|c| c.to_digit(16))
            .filter(|_| digits < 6)
        {
            (code, digits) = (code * 16 + digit, digits + 1);
            chars.next();
        }
        if digits == 0 {
            out.push(chars.next().unwrap_or('\u{fffd}'));
            continue;
        }
        out.push(
            char::from_u32(code)
                .filter(|&c| c != '\0')
                .unwrap_or('\u{fffd}'),
        );
        if chars.next_if_eq(&'\r').is_some() {
            chars.next_if_eq(&'\n');
        } else {
            chars.next_if(|c| matches!(c, ' ' | '\t' | '\n' | '\x0c'));
        }
    }
    Cow::Owned(out)
}

/// Give `property` the value written in `value` (a declaration's, as written), if it is one
/// `parse` knows and `!important` allows it. The `!` is one that is written, not escaped;
/// both sides are trimmed as written and then decoded, so nothing an escape gives is trimmed.
fn set_property<T>(property: &mut (Option<T>, bool), value: &str, parse: fn(&str) -> Option<T>) {
    let important = |suffix: &str| unescape(css_trim(suffix)).eq_ignore_ascii_case("important");
    let (value, important) = match bare(value, b'!').last() {
        Some(at) if important(&value[at + 1..]) => (&value[..at], true),
        _ => (value, false),
    };
    if (important || !property.1)
        && let Some(parsed) = parse(&unescape(css_trim(value)))
    {
        *property = (Some(parsed), important);
    }
}

/// What a `display` Rail knows does to an element's text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Display {
    Shown,
    None,
    /// `table-column` or `table-column-group`: nothing of it is drawn, unless a float, a
    /// position or a flex or grid parent makes a block of it. Rail reads none of those.
    Column,
}

/// Honor literal display keywords in source order. Unknown declarations leave the last
/// recognized value in force. `VISIBLE` holds only keywords every browser in use knows:
/// one that some do not (`flow`, `revert-layer`, two keywords together) would leave an
/// earlier `none` standing there.
fn shown(value: &str) -> Option<Display> {
    if value.eq_ignore_ascii_case("none") {
        return Some(Display::None);
    }
    if ["table-column", "table-column-group"]
        .iter()
        .any(|s| value.eq_ignore_ascii_case(s))
    {
        return Some(Display::Column);
    }
    const VISIBLE: &[&str] = &[
        "block",
        "inline",
        "inline-block",
        "flow-root",
        "contents",
        "list-item",
        "flex",
        "inline-flex",
        "grid",
        "inline-grid",
        "table",
        "inline-table",
        "table-row",
        "table-cell",
        "table-caption",
        "table-row-group",
        "table-header-group",
        "table-footer-group",
        "initial",
        "inherit",
        "unset",
        "revert",
    ];
    VISIBLE
        .iter()
        .any(|s| value.eq_ignore_ascii_case(s))
        .then_some(Display::Shown)
}

fn solid(value: &str) -> Option<Rgb> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => Some([
                u8::from_str_radix(&hex[..1], 16).ok()? * 17,
                u8::from_str_radix(&hex[1..2], 16).ok()? * 17,
                u8::from_str_radix(&hex[2..], 16).ok()? * 17,
            ]),
            6 => Some([
                u8::from_str_radix(&hex[..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..], 16).ok()?,
            ]),
            _ => None,
        };
    }
    if value
        .get(..4)
        .is_some_and(|s| s.eq_ignore_ascii_case("rgb("))
    {
        let mut channels = value[4..].strip_suffix(')')?.split(',');
        let mut channel = || {
            let n = channels.next()?.trim();
            n.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| n.parse::<u8>().ok())?
        };
        let rgb = [channel()?, channel()?, channel()?];
        return channels.next().is_none().then_some(rgb);
    }
    NAMED
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(value))
        .map(|(_, rgb)| *rgb)
}

/// Basic CSS color keywords and the common gray spelling.
const NAMED: &[(&str, Rgb)] = &[
    ("aqua", [0, 255, 255]),
    ("black", [0, 0, 0]),
    ("blue", [0, 0, 255]),
    ("fuchsia", [255, 0, 255]),
    ("gray", [128, 128, 128]),
    ("grey", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("lime", [0, 255, 0]),
    ("maroon", [128, 0, 0]),
    ("navy", [0, 0, 128]),
    ("olive", [128, 128, 0]),
    ("purple", [128, 0, 128]),
    ("red", [255, 0, 0]),
    ("silver", [192, 192, 192]),
    ("teal", [0, 128, 128]),
    ("white", [255, 255, 255]),
    ("yellow", [255, 255, 0]),
];

#[cfg(test)]
#[path = "paint_tests.rs"]
mod tests;
