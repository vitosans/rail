//! Solid colors and explicit hiding on one capped HTML tag.

use super::{attribute, decode_value, lookup_attribute};

type Rgb = [u8; 3];

/// The element's background, text color and hidden state, before inheritance.
pub(super) fn properties(attributes: &[u8]) -> (Option<Rgb>, Option<Rgb>, bool) {
    let (background, foreground, display_none) = styled_properties(attributes);
    let hidden = display_none || lookup_attribute(attributes, b"hidden", true).is_some();
    (background, foreground, hidden)
}

/// The element's background, text color and whether its style hides it, before inheritance:
/// what an SVG or `MathML` element declares, as a `hidden` attribute hides HTML elements only.
pub(super) fn styled_properties(attributes: &[u8]) -> (Option<Rgb>, Option<Rgb>, bool) {
    // Legacy `bgcolor`/`color` attributes also take `rrggbb` without `#`, as browsers do.
    let attribute_color = |name| {
        attribute(attributes, name)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|value| solid(value).or_else(|| hex6(value.trim())))
    };
    let mut background = (attribute_color(b"bgcolor"), false);
    let mut foreground = (attribute_color(b"color"), false);
    let mut display = (None, false);
    if let Some(style) = attribute(attributes, b"style").and_then(decode_value) {
        let mut rest = style.as_str();
        while !rest.is_empty() {
            let Some(end) = declaration_end(rest.as_bytes()) else {
                break;
            };
            if let Some((name, value)) = rest[..end].split_once(':') {
                let name = name.trim();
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
    (background.0, foreground.0, display.0 == Some(true))
}

fn set_property<T>(property: &mut (Option<T>, bool), value: &str, parse: fn(&str) -> Option<T>) {
    let (value, important) = match value.rsplit_once('!') {
        Some((value, suffix)) if suffix.trim().eq_ignore_ascii_case("important") => (value, true),
        _ => (value, false),
    };
    if (important || !property.1)
        && let Some(parsed) = parse(value.trim())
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
/// Unbalanced or excessively nested CSS ends the scan at the last complete declaration.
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
                    at += 3 + tail.windows(2).position(|s| s == b"*/")?;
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
            6 => hex6(hex),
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

/// Six hex digits as `rrggbb`.
fn hex6(hex: &str) -> Option<Rgb> {
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some([
        u8::from_str_radix(&hex[..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..], 16).ok()?,
    ])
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
    fn legacy_color_attributes_take_six_hex_digits_without_a_hash() {
        assert_eq!(
            properties(br#" bgcolor="003366" color=" FFFFFF " >"#),
            (Some([0x00, 0x33, 0x66]), Some([255; 3]), false)
        );
        // Without `#`, a browser reads three digits as one per channel, not as `#rgb`.
        assert_ne!(properties(b" bgcolor=fff >").0, Some([255; 3]));
        for attrs in [
            b" bgcolor=12345g color=1234567 >".as_slice(),
            br#" style="background:003366; color:ffffff" >"#,
        ] {
            assert_eq!(properties(attrs), (None, None, false));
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
