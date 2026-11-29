//! Character references, in text and in attribute values: numeric ones (never to a control
//! character other than a line break or tab) and the names in `ENTITIES`. Anything else stays
//! as written. A referenced format character is the caller's to place: the scanner writes
//! none, and an address carries it percent-encoded (`encode_invisible`).

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::config::is_format_char;
use crate::provider::links::MAX_LINK_BYTES;

/// The longest character reference name Rail looks up.
const MAX_ENTITY_NAME: usize = 32;
/// Digits of a numeric character reference (more cannot be a code point).
const MAX_DIGITS: usize = 8;

/// The character references Rail decodes by name: common ones, and the others found in real
/// mail. Code points as the WHATWG named character reference table gives them.
const ENTITIES: &[(&[u8], char)] = &[
    (b"amp", '&'),
    (b"AMP", '&'),
    (b"lt", '<'),
    (b"gt", '>'),
    (b"quot", '"'),
    (b"apos", '\''),
    (b"nbsp", '\u{a0}'),
    (b"ensp", '\u{2002}'),
    (b"emsp", '\u{2003}'),
    (b"thinsp", '\u{2009}'),
    (b"hairsp", '\u{200a}'),
    // Format characters, which marketing mail repeats by the hundred as invisible padding.
    (b"shy", '\u{ad}'),
    (b"zwnj", '\u{200c}'),
    (b"zwj", '\u{200d}'),
    (b"lrm", '\u{200e}'),
    (b"rlm", '\u{200f}'),
    (b"copy", '©'),
    (b"reg", '®'),
    (b"trade", '™'),
    (b"hellip", '…'),
    (b"mdash", '—'),
    (b"ndash", '–'),
    (b"lsquo", '‘'),
    (b"rsquo", '’'),
    (b"sbquo", '‚'),
    (b"ldquo", '“'),
    (b"rdquo", '”'),
    (b"bdquo", '„'),
    (b"laquo", '«'),
    (b"raquo", '»'),
    (b"lsaquo", '‹'),
    (b"rsaquo", '›'),
    (b"bull", '•'),
    (b"middot", '·'),
    (b"dagger", '†'),
    (b"Dagger", '‡'),
    (b"check", '✓'),
    (b"larr", '←'),
    (b"uarr", '↑'),
    (b"rarr", '→'),
    (b"darr", '↓'),
    (b"deg", '°'),
    (b"euro", '€'),
    (b"pound", '£'),
    (b"yen", '¥'),
    (b"cent", '¢'),
    (b"sect", '§'),
    (b"para", '¶'),
    (b"times", '×'),
    (b"divide", '÷'),
    (b"plusmn", '±'),
    (b"frac12", '½'),
    (b"sup1", '¹'),
    (b"sup2", '²'),
    (b"sup3", '³'),
    (b"iexcl", '¡'),
    (b"iquest", '¿'),
    (b"aacute", 'á'),
    (b"agrave", 'à'),
    (b"acirc", 'â'),
    (b"atilde", 'ã'),
    (b"auml", 'ä'),
    (b"aring", 'å'),
    (b"ccedil", 'ç'),
    (b"eacute", 'é'),
    (b"egrave", 'è'),
    (b"ecirc", 'ê'),
    (b"euml", 'ë'),
    (b"iacute", 'í'),
    (b"icirc", 'î'),
    (b"iuml", 'ï'),
    (b"ntilde", 'ñ'),
    (b"oacute", 'ó'),
    (b"ocirc", 'ô'),
    (b"ouml", 'ö'),
    (b"oslash", 'ø'),
    (b"uacute", 'ú'),
    (b"ucirc", 'û'),
    (b"uuml", 'ü'),
    (b"szlig", 'ß'),
    (b"Aacute", 'Á'),
    (b"Agrave", 'À'),
    (b"Auml", 'Ä'),
    (b"Ccedil", 'Ç'),
    (b"Eacute", 'É'),
    (b"Egrave", 'È'),
    (b"Euml", 'Ë'),
    (b"Ntilde", 'Ñ'),
    (b"Ouml", 'Ö'),
    (b"Oslash", 'Ø'),
    (b"Uuml", 'Ü'),
];

/// An attribute value with its character references decoded and white space trimmed. A value
/// over twice `MAX_LINK_BYTES` is no address Rail keeps, so it is not decoded at all.
pub(super) fn decode_value(value: &[u8]) -> Option<String> {
    if value.len() > 2 * MAX_LINK_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(value.len());
    let mut at = 0;
    while at < value.len() {
        if value[at] == b'&'
            && let Some((c, end)) = decode_reference(value, at)
        {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            at = end;
            continue;
        }
        out.push(value[at]);
        at += 1;
    }
    Some(String::from_utf8_lossy(&out).trim().to_string())
}

/// `address` with each format character percent-encoded wherever it stands (in a path or query
/// a browser's URL parser writes the same), so no invisible character reaches a stored link.
pub(super) fn encode_invisible(address: String) -> String {
    if !address.chars().any(is_format_char) {
        return address;
    }
    let mut out = String::with_capacity(address.len() * 3);
    let mut buf = [0u8; 4];
    for c in address.chars() {
        if is_format_char(c) {
            out.extend(utf8_percent_encode(
                c.encode_utf8(&mut buf),
                NON_ALPHANUMERIC,
            ));
        } else {
            out.push(c);
        }
    }
    out
}

/// The character and the end of the reference starting with `&` at `at`.
pub(super) fn decode_reference(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    if bytes.get(at + 1) == Some(&b'#') {
        return decode_numeric(bytes, at + 2);
    }
    let start = at + 1;
    let len = bytes[start..]
        .iter()
        .take(MAX_ENTITY_NAME + 1)
        .take_while(|b| b.is_ascii_alphanumeric())
        .count();
    if len == 0 || len > MAX_ENTITY_NAME || bytes.get(start + len) != Some(&b';') {
        return None;
    }
    let name = &bytes[start..start + len];
    let (_, c) = ENTITIES.iter().find(|(n, _)| *n == name)?;
    Some((*c, start + len + 1))
}

/// `&#N;` or `&#xH;` (the `;` optional), starting just past `#`.
fn decode_numeric(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let hex = matches!(bytes.get(at), Some(b'x' | b'X'));
    let start = at + usize::from(hex);
    let radix = if hex { 16 } else { 10 };
    let len = bytes[start.min(bytes.len())..]
        .iter()
        .take(MAX_DIGITS + 1)
        .take_while(|b| char::from(**b).is_digit(radix))
        .count();
    if len == 0 || len > MAX_DIGITS {
        return None;
    }
    let digits = std::str::from_utf8(&bytes[start..start + len]).ok()?;
    let code = u32::from_str_radix(digits, radix).ok()?;
    let allowed = code == 0x09 || code == 0x0a || (code >= 0x20 && !(0x7f..=0x9f).contains(&code));
    let c = char::from_u32(code).filter(|_| allowed)?;
    let end = start + len;
    Some((c, end + usize::from(bytes.get(end) == Some(&b';'))))
}
