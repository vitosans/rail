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
            b'\\' => end += 1,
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
mod tests {
    use super::*;

    /// `read` of a style every browser reads alike.
    fn decoded(
        bgcolor: Option<&str>,
        color: Option<&str>,
        style: Option<&str>,
        hidden: bool,
    ) -> (Option<Rgb>, Option<Rgb>, bool) {
        read(bgcolor, color, style, hidden).expect("a readable style")
    }

    fn unescaped(text: &str) -> String {
        unescape(text).into_owned()
    }

    #[test]
    fn solid_colors_obey_priority_and_only_match_whole_values() {
        let attrs = br##" bgcolor="#123456" color=Teal style="background:#AbC; color:RGB(1, 23, 255)!IMPORTANT; color:red" >"##;
        assert_eq!(
            properties(attrs),
            (Some([170, 187, 204]), Some([1, 23, 255]), false)
        );
        for invalid in [
            "#12",
            "#12345678",
            "rgb(0,0,256)",
            "rgb(0,0,1,0)",
            "url(red)",
            "#fff url(x)",
            "transparent",
            "#é",
        ] {
            assert_eq!(solid(invalid), None);
        }
    }

    #[test]
    fn punctuation_in_css_data_cannot_insert_declarations() {
        let attrs = br#" style="font-family:&quot;x;color:red;&quot;; background:url(data:a;color:blue;); /* ;color:lime; */ x:0; color:white" >"#;
        assert_eq!(properties(attrs), (None, Some([255; 3]), false));
        for style in [
            br#" style="font-family:'abc;color:red;" "#.as_slice(),
            br#" style="background:url(test;color:red;" "#,
            br#" style="x:([)];color:red;" "#,
            br#" style="x:/*;color:red;" "#,
            br#" style="x:a\;color:red;" "#,
        ] {
            assert_eq!(properties(style), (None, None, false));
        }
    }

    /// A browser reads a CSS comment as nothing between two tokens, wherever it stands.
    #[test]
    fn css_comments_are_read_as_a_browser_reads_them() {
        for style in [
            "/* preheader */ display:none",
            "display/* x */:none",
            "display:/* x */none",
            "display:none/* x */",
            "display: /* a */ none /* b */ !/* c */important; display:block",
            "color:red;/* x */display:none;/* y */",
            "display:none; /* never closed",
            // A comment the attribute ends in is still only a comment.
            "display:none/* x",
            "display:none /*",
            "color:red; display : none !important /* x",
        ] {
            assert!(decoded(None, None, Some(style), false).2, "{style}");
        }
        for style in [
            // An unclosed comment swallows the rest of the attribute.
            "/* never closed display:none",
            "color:red; /* display:none",
            // A comment separates two tokens: these are no `display: none`.
            "dis/**/play:none",
            "display:no/**/ne",
            "/* display:none */",
            "font-family:'/*'; display:block; x:'*/'",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style}");
        }
        let paint = decoded(
            None,
            None,
            Some("/* a */color/* b */:/* c */#fff/* d */"),
            false,
        );
        assert_eq!(paint, (None, Some([255; 3]), false));
        let paint = decoded(
            None,
            None,
            Some("background:/**/red; color:bl/**/ue"),
            false,
        );
        assert_eq!(paint, (Some([255, 0, 0]), None, false));
    }

    /// A CSS escape is decoded before a name or a value is compared, as a browser does:
    /// it can spell `display`, and it can make a name that only looks like one Rail reads.
    #[test]
    fn css_escapes_are_decoded_before_names_and_values_are_compared() {
        for style in [
            "d\\69splay:none",
            "d\\000069splay:none",
            "d\\69 splay:none",
            "display:n\\6fne",
            "display:\\6e one",
            "displa\\y:none",
            "d\\69splay:none/*",
            "D\\49SPLAY : N\\4f NE !\\69mportant; display:block",
        ] {
            assert!(decoded(None, None, Some(style), false).2, "{style}");
        }
        for style in [
            // `\c` is a form feed: an unknown property, which a browser ignores.
            "ba\\ckground-repeat:no-repeat",
            "ba\\ckground-repeat:no-repeat; d\\isplay:block",
            "displa\\0y:none",
            "d\\D800splay:none",
            "d\\110000splay:none",
            "display\\:none",
            "display:none\\",
            "font-family:'\\5FAE'; color:red",
            "x:a\\;color:red;",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style}");
        }
        let paint = decoded(
            None,
            None,
            Some("ba\\ckground:red; c\\6flor:\\72 ed"),
            false,
        );
        assert_eq!(paint, (None, Some([255, 0, 0]), false));
        assert_eq!(unescaped("a\\"), "a\u{fffd}");
        assert_eq!(
            unescaped("\\0 \\d800 \\110000 x"),
            "\u{fffd}\u{fffd}\u{fffd}x"
        );
        assert_eq!(unescaped("\\41\r\nb\\42\tc\\1F600!"), "AbBc\u{1f600}!");
        assert_eq!(unescaped("\\0000410"), "A0");
    }

    /// Only CSS white space is trimmed (a no-break space is part of a keyword), and what an
    /// escape decodes to is never trimmed and never the `!` of `!important`. Each second
    /// declaration here is invalid in a browser, so the first one stands.
    #[test]
    fn only_css_white_space_is_trimmed_and_never_what_an_escape_decoded_to() {
        for second in [
            "display:/**/\u{a0}block",
            "display:block\u{a0}",
            "\u{a0}display:block",
            "display\u{2003}:block",
            "display:block !important\u{a0}",
            "display:block !\u{a0}important",
            "\\20 display:block",
            "display\\20 :block",
            "display:block\\20 ",
            "display:\\20 block",
            "display:block\\!important",
            "display:block \\!important",
            "display:block !important\\20 ",
        ] {
            let style = format!("display:none;{second}");
            assert!(decoded(None, None, Some(&style), false).2, "{style:?}");
        }
        for style in [
            "display:none;\t\n\r\x0c display \x0c:\n block \t! \r important \n",
            "\u{a0}display:none",
            "display:none\u{a0}",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style:?}");
        }
    }

    /// What `!important` and a keyword with something after it do in a browser.
    #[test]
    fn priority_and_whole_values_decide_which_display_stands() {
        for style in [
            "display:none !important; display:block",
            "display:block; display:none",
            "display:none; display:block foo",
            "display:none; display:block none",
            "display:none; display:block !important foo",
            "display:none; display:block !important !important",
            "display:none; display:block !",
            "display:none; display: \"block\"",
            "display:none; *display:block",
            "display:none; x display:block",
            "display:block !important; display:none !important",
        ] {
            assert!(decoded(None, None, Some(style), false).2, "{style}");
        }
        for style in [
            "display:none; display:block !important",
            "display:block !important; display:none",
            "display:block; display:none foo",
            "display:block; display:none none",
            "display:block; display:\"none\"",
            "display:block; x display:none",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style}");
        }
    }

    /// Where a declaration ends is decided as CSS decides it: an unquoted `url(` runs to its
    /// `)` with no comment or string inside, a string ends at a line break, and a closing
    /// bracket that matches nothing is only a bad token.
    #[test]
    fn declarations_end_where_css_ends_them() {
        for style in [
            "background:url(https://example.org/*);display:none",
            "background:URL( https://example.org/*x );display:none",
            "background:\\75rl(a/*b);display:none",
            "background:url(a\\)/*);display:none",
            "background:url('a/*');display:none",
            "background:url(a'b);display:none",
            "color:red);display:none",
            "color:red];display:none",
            "x:(a]b);display:none",
            "font-family:'abc\n;display:none",
            "font-family:\"abc\r;display:none",
            "x:#url(/* ) */);display:none",
            "background:my-url(/* ) */);display:none",
            // Only an identifier that is `url` starts a URL: in these the comment is one,
            // and swallows `display:block`.
            "display:none;background:my-url(/*);display:block;x:*/)",
            "display:none;background:#url(/*);display:block;x:*/)",
        ] {
            assert!(decoded(None, None, Some(style), false).2, "{style:?}");
        }
        for style in [
            "background:url(a;display:none",
            // The comment a wrong reading sees here would swallow `display:block`.
            "display:none;background:url(a/*);display:block;x:(*/)",
            "x:(;display:none",
            "x:[(;display:none]",
            "x:';display:none",
            "font-family:'a\\\n;display:none",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style:?}");
        }
        let paint = decoded(
            None,
            None,
            Some("background:url(x/*.png) #fff;color:red)"),
            false,
        );
        assert_eq!(paint, (None, None, false));
        let paint = decoded(None, None, Some("background:url(x/*.png);color:red"), false);
        assert_eq!(paint, (None, Some([255, 0, 0]), false));
    }

    /// Browsers disagree on one thing: whether what follows a `{}` block, with no `;`
    /// between, is a declaration of its own. Where that would set something Rail reads,
    /// the style cannot be read; everywhere else the block is only a bad declaration.
    #[test]
    fn a_declaration_right_after_a_brace_block_makes_the_style_unreadable() {
        for style in [
            "x{} display:none",
            "color:red{} display:none",
            "{a} color:red",
            "display:none; x{y} display:block",
            "x{}/* c */background:#fff",
        ] {
            assert_eq!(read(None, None, Some(style), false), None, "{style}");
        }
        for (style, hidden) in [
            ("{{a}} {{b}}", false),
            ("color:{c}; display:none", true),
            ("x{}; display:none", true),
            ("x{display:none}", false),
            ("x{} display:bogus", false),
            ("x{} font-size:1px", false),
            ("display:none; x{} display:none", true),
            ("x{display:none", false),
            ("x} display:none", false),
            ("x:({}) y; display:none", true),
        ] {
            let paint = read(None, None, Some(style), false);
            assert_eq!(paint.map(|p| p.2), Some(hidden), "{style}");
        }
    }

    /// A keyword only newer browsers know leaves an earlier `none` standing in the others.
    /// A column box draws none of its content unless something makes a block of it (a
    /// float, a position, a flex parent), which Rail does not read: no reading at all.
    #[test]
    fn a_display_not_known_everywhere_does_not_unhide_and_a_column_is_unreadable() {
        for style in [
            "display:none; display:flow",
            "display:none; display:revert-layer",
            "display:none; display:block flow",
            "display:none; display:-webkit-box",
            "display:table-column; display:none",
            "display:none !important; display:table-column",
        ] {
            assert!(decoded(None, None, Some(style), false).2, "{style}");
        }
        for style in [
            "display:flow",
            "display:none; display:flow-root",
            "display:contents",
            "display:table-column; display:block",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style}");
        }
        for style in [
            "display:table-column",
            "display:TABLE-COLUMN-GROUP",
            "display:none; display:table-column",
            "display:block; display:table-column; float:left",
        ] {
            assert_eq!(read(None, None, Some(style), false), None, "{style}");
        }
        // The `hidden` attribute hides whatever the style says, as before.
        let hidden = read(None, None, Some("display:table-column"), true);
        assert_eq!(hidden, Some((None, None, true)));
    }

    /// An escape is read whole wherever it stands: its hex digits and the one white space
    /// after them are part of the identifier, a backslash before a line break is no escape
    /// outside a string and a continuation inside one, and CR LF is one line break.
    #[test]
    fn escapes_and_line_breaks_are_read_whole_when_a_style_is_parted() {
        for style in [
            "background:\\75 rl(/*);display:none",
            "background:\\000075\trl(/*);display:none",
            "background:u\\72\nl(/*);display:none",
            "background:\\\nurl(/*);display:none",
            "background:\\\r\nurl(/*);display:none",
            // `aburl(` is a function, not a URL: its comment swallows `display:block`.
            "display:none;x:a\\62 url(/*);display:block;y:*/)",
            "x:'a\r\n;display:none",
        ] {
            assert!(decoded(None, None, Some(style), false).2, "{style:?}");
        }
        for style in [
            "font-family:'a\\\r\n;display:none",
            "font-family:'a\\\r;display:none",
            "font-family:'a\\\x0c;display:none",
            "display:none;display:block\r",
            "display:none;\x0c\r\ndisplay\r:\x0cblock",
        ] {
            assert!(!decoded(None, None, Some(style), false).2, "{style:?}");
        }
    }

    #[test]
    fn hiding_uses_boolean_attributes_and_the_last_valid_display_declaration() {
        for attrs in [
            b" HIDDEN >".as_slice(),
            b" hidden=hidden style='display:block'>",
            b" style='display:NoNe !IMPORTANT; display:block'>",
            b" style='display:inline; DISPLAY:none;display:bogus'>",
        ] {
            assert!(properties(attrs).2);
        }
        for attrs in [
            b" title=' hidden ' data-hidden=''>".as_slice(),
            b" style='display:none;display:block'>",
            b" style='display:none!important; display:inline!important'>",
            b" style='background:url(a;display:none;);x-display:none'>",
        ] {
            assert!(!properties(attrs).2);
        }
    }
}
