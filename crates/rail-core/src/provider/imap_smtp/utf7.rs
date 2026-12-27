//! A mailbox's name as a person reads it. `LIST` gives names in RFC 3501's modified UTF-7
//! (section 5.1.3): printable ASCII stands for itself, `&-` is an ampersand, and anything
//! else is UTF-16BE in base64 between `&` and `-`, with `,` where base64 has `/` and no
//! padding. Only the name Rail **shows** is decoded here: the wire text stays the id Rail
//! sends back to the server (#313).

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;

/// The name to show for the mailbox the server calls `wire`: decoded, or `wire` itself when
/// it does not decode cleanly.
pub(super) fn shown_name(wire: &str) -> String {
    decoded(wire).unwrap_or_else(|| wire.to_string())
}

/// `wire` decoded. `None` when it is not modified UTF-7 Rail can show: a byte outside
/// printable ASCII (this server sends names some other way), a shift that never ends or is
/// not whole UTF-16, or a decoded control character. `None` too when it is not the one
/// spelling RFC 3501 allows for its name, so that two listed mailboxes never read alike: a
/// shift that holds printable ASCII, or a shift straight after another.
pub(super) fn decoded(wire: &str) -> Option<String> {
    if !wire.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
        return None;
    }
    let mut name = String::with_capacity(wire.len());
    let mut rest = wire;
    let mut after_shift = false;
    while let Some((plain, shifted)) = rest.split_once('&') {
        name.push_str(plain);
        let (encoded, after) = shifted.split_once('-')?;
        if encoded.is_empty() {
            name.push('&');
        } else if after_shift && plain.is_empty() {
            return None;
        } else {
            name.push_str(&utf16(encoded)?);
        }
        after_shift = !encoded.is_empty();
        rest = after;
    }
    name.push_str(rest);
    (!name.chars().any(char::is_control)).then_some(name)
}

/// One shifted run: modified base64 of whole UTF-16BE units, surrogates in pairs, none of
/// them printable ASCII (which stands for itself, and `&-` for the ampersand).
fn utf16(encoded: &str) -> Option<String> {
    if encoded.contains('/') {
        return None;
    }
    let bytes = STANDARD_NO_PAD.decode(encoded.replace(',', "/")).ok()?;
    let (pairs, odd) = bytes.as_chunks::<2>();
    if !odd.is_empty() {
        return None;
    }
    let units = pairs.iter().map(|pair| u16::from_be_bytes(*pair));
    let shifted: String = char::decode_utf16(units).collect::<Result<_, _>>().ok()?;
    (!shifted.chars().any(|c| c == ' ' || c.is_ascii_graphic())).then_some(shifted)
}
