//! Solid colors and explicit hiding on one element.
//!
//! An inline `style` is read declaration by declaration. A CSS comment is nothing between
//! two tokens, as in a browser: `/* x */ display: none` hides, `display: no/**/ne` does not,
//! and a comment never closed swallows the rest of the attribute but not what stands before
//! it. CSS escapes are decoded before a name or a value is compared: `d\69splay: none`
//! hides, and `ba\ckground-repeat` (`\c` is a form feed) is no property Rail reads.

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
    decoded(text(b"bgcolor"), text(b"color"), style.as_deref(), hidden)
}

/// The same from attribute values already decoded: `bgcolor`, `color`, `style`, and whether
/// there is a `hidden` attribute.
pub(super) fn decoded(
    bgcolor: Option<&str>,
    color: Option<&str>,
    style: Option<&str>,
    hidden: bool,
) -> (Option<Rgb>, Option<Rgb>, bool) {
    let mut background = (bgcolor.and_then(solid), false);
    let mut foreground = (color.and_then(solid), false);
    let mut display = (None, false);
    if let Some(style) = style {
        let mut rest = style;
        while !rest.is_empty() {
            let Some(end) = declaration_end(rest.as_bytes()) else {
                break;
            };
            let declaration = without_comments(&rest[..end]);
            if let Some(at) = colon(&declaration) {
                // Trimmed as written, then decoded: what an escape gives is part of the name.
                let name = unescape(css_trim(&declaration[..at]));
                let value = &declaration[at + 1..];
                if name.eq_ignore_ascii_case("background-color")
                    || name.eq_ignore_ascii_case("background")
                {
                    set_property(&mut background, value, solid);
                } else if name.eq_ignore_ascii_case("color") {
                    set_property(&mut foreground, value, solid);
                } else if name.eq_ignore_ascii_case("display") {
                    set_property(&mut display, value, display_none);
                }
            }
            rest = rest.get(end + 1..).unwrap_or_default();
        }
    }
    let hidden = hidden || display.0 == Some(true);
    (background.0, foreground.0, hidden)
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

/// `declaration` with every comment outside a string replaced by a space: a comment parts
/// two tokens and is otherwise nothing. Its comments are closed (`declaration_end`).
fn without_comments(declaration: &str) -> Cow<'_, str> {
    if !declaration.contains("/*") {
        return Cow::Borrowed(declaration);
    }
    let bytes = declaration.as_bytes();
    let mut out = String::with_capacity(declaration.len());
    let (mut at, mut copied, mut quote) = (0, 0, None);
    while let Some(&b) = bytes.get(at) {
        match (quote, b) {
            (_, b'\\') => at += 1,
            (Some(q), _) if b == q => quote = None,
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'/') if bytes.get(at + 1) == Some(&b'*') => {
                let tail = &bytes[at + 2..];
                let close = tail.windows(2).position(|s| s == b"*/");
                let after = close.map_or(bytes.len(), |close| at + 4 + close);
                out.push_str(&declaration[copied..at]);
                out.push(' ');
                (copied, at) = (after, after);
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    out.push_str(declaration.get(copied..).unwrap_or_default());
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

/// Honor literal display keywords in source order. Unknown declarations leave the
/// last recognized value in force.
fn display_none(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("none") {
        return Some(true);
    }
    const VISIBLE: &[&str] = &[
        "block",
        "inline",
        "inline-block",
        "flow",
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
        "table-column",
        "table-caption",
        "table-row-group",
        "table-header-group",
        "table-footer-group",
        "table-column-group",
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
    ];
    VISIBLE
        .iter()
        .any(|s| value.eq_ignore_ascii_case(s))
        .then_some(false)
}

/// A semicolon separates declarations only outside strings, comments and balanced blocks.
/// Unbalanced or excessively nested CSS ends the scan at the last complete declaration; a
/// comment never closed ends the last declaration where the comment starts.
fn declaration_end(bytes: &[u8]) -> Option<usize> {
    let mut closing = [0; 16];
    let mut depth = 0;
    let mut quote = None;
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        if b == b'\\' {
            at += 2;
            continue;
        }
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b';' if depth == 0 => return Some(at),
                b'\'' | b'"' => quote = Some(b),
                b'/' if bytes.get(at + 1) == Some(&b'*') => {
                    let tail = &bytes[at + 2..];
                    let Some(close) = tail.windows(2).position(|s| s == b"*/") else {
                        // The comment runs to the end: what stands before it is a whole
                        // declaration, unless a block is still open.
                        return (depth == 0).then_some(bytes.len());
                    };
                    at += 3 + close;
                }
                b'(' | b'[' | b'{' => {
                    *closing.get_mut(depth)? = if b == b'(' { b')' } else { b + 2 };
                    depth += 1;
                }
                b')' | b']' | b'}' => {
                    depth = depth.checked_sub(1)?;
                    if closing[depth] != b {
                        return None;
                    }
                }
                _ => {}
            }
        }
        at += 1;
    }
    (quote.is_none() && depth == 0).then_some(bytes.len())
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
