//! Attribute values read from one capped tag, quotes honoured.

use std::ops::Range;

use super::is_space;

/// The value of attribute `wanted` (lower case) among `attributes` (from the end of the tag
/// name to the end of the tag), as written. Quotes of other attributes are honoured, so
/// `title="href=x"` is not an `href`.
pub(super) fn attribute<'a>(attributes: &'a [u8], wanted: &[u8]) -> Option<&'a [u8]> {
    lookup_attribute(attributes, wanted, false)
}

pub(super) fn lookup_attribute<'a>(
    attributes: &'a [u8],
    wanted: &[u8],
    accept_bare: bool,
) -> Option<&'a [u8]> {
    Attributes::new(attributes).find_map(|(name, value)| {
        if !name.eq_ignore_ascii_case(wanted) {
            return None;
        }
        match value {
            Some(value) => Some(&attributes[value]),
            None => accept_bare.then_some(&[][..]),
        }
    })
}

/// Each attribute among `attributes`, in order: its name as written, and its value as
/// written, empty for an attribute without one.
pub(super) fn attribute_pairs(attributes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    Attributes::new(attributes)
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| (name, value.map_or(&[][..], |value| &attributes[value])))
}

/// Whether the tag whose attributes are `attributes` ends with `/>`, its slash outside every
/// attribute value: as in browsers, `<g style=x/>` ends nothing, its value being `x/`.
pub(super) fn self_closing(attributes: &[u8]) -> bool {
    let Some(slash) = attributes.len().checked_sub(2) else {
        return false;
    };
    attributes.ends_with(b"/>")
        && Attributes::new(attributes)
            .all(|(_, value)| value.is_none_or(|value| !value.contains(&slash)))
}

/// The attributes among `bytes`, in order: each name, and where its value stands in `bytes`,
/// `None` for an attribute without one. A `/` between attributes separates them.
struct Attributes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Attributes<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
}

impl<'a> Iterator for Attributes<'a> {
    type Item = (&'a [u8], Option<Range<usize>>);

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.bytes;
        let mut at = self.at;
        while bytes.get(at).is_some_and(|&b| is_space(b) || b == b'/') {
            at += 1;
        }
        if at >= bytes.len() {
            self.at = at;
            return None;
        }
        let start = at;
        while bytes
            .get(at)
            .is_some_and(|&b| !is_space(b) && !matches!(b, b'=' | b'>' | b'/'))
        {
            at += 1;
        }
        let name = &bytes[start..at];
        while bytes.get(at).is_some_and(|&b| is_space(b)) {
            at += 1;
        }
        if bytes.get(at) != Some(&b'=') {
            // A byte that starts no name, such as the `>` ending the tag, is passed over.
            self.at = at + usize::from(name.is_empty());
            return Some((name, None));
        }
        at += 1;
        while bytes.get(at).is_some_and(|&b| is_space(b)) {
            at += 1;
        }
        let (value, next) = attribute_value(bytes, at);
        self.at = next;
        Some((name, Some(value)))
    }
}

/// Where the value starting at `at` (quoted or bare) stands, and where scanning goes on.
fn attribute_value(attributes: &[u8], at: usize) -> (Range<usize>, usize) {
    if let Some(&quote @ (b'"' | b'\'')) = attributes.get(at) {
        let start = at + 1;
        let end = attributes[start..]
            .iter()
            .position(|&b| b == quote)
            .map_or(attributes.len(), |p| start + p);
        (start..end, end + 1)
    } else {
        let start = at.min(attributes.len());
        let end = attributes[start..]
            .iter()
            .position(|&b| is_space(b) || b == b'>')
            .map_or(attributes.len(), |p| start + p);
        (start..end, end)
    }
}
