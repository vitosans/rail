//! The outgoing message as RFC 5322 bytes, built with `mail-builder`.

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address;

use crate::provider::{Mailbox, Outgoing, ProviderError};

/// Gmail's limit for a message and its attachments.
pub const MAX_MESSAGE_BYTES: usize = 25 * 1024 * 1024;
/// The longest one file name may be, in bytes: what `sanitize_filename` caps a sender's name
/// at, and the limit a saved or opened attachment's own name has to stay inside.
pub(crate) const MAX_FILENAME_BYTES: usize = 255;
/// RFC 5322 specials an address-list parser reads as structure (`.` and the one `@` are
/// fine): one of these inside an address could end it and start another recipient.
const ADDRESS_SPECIALS: [char; 11] = ['(', ')', '<', '>', '[', ']', ':', ';', '\\', ',', '"'];
const MIB: usize = 1024 * 1024;
const DEFAULT_FILENAME: &str = "attachment";
/// Base64 grows data by 4/3; this is the per-part allowance for headers and boundaries.
const PART_OVERHEAD_BYTES: usize = 200;

/// The size `build` checks before building: the body, and each attachment as base64 plus
/// its headers and boundary. `draft.save`, `draft.send` and the composer check the same
/// figure, so what they accept the worker does not refuse on it.
pub fn estimated_raw_size(body_bytes: usize, attachments: &[usize]) -> usize {
    attachments.iter().fold(body_bytes, |total, &bytes| {
        total
            .saturating_add(bytes.div_ceil(3).saturating_mul(4))
            .saturating_add(PART_OVERHEAD_BYTES)
    })
}

/// The refusal for a message of `bytes` on `provider`: "the message is 26.6 MiB, larger than
/// Gmail's 25 MiB limit".
pub fn too_large_text(bytes: usize, provider: &str) -> String {
    let tenths = bytes.saturating_mul(10) / MIB;
    format!(
        "the message is {}.{} MiB, larger than {provider}'s 25 MiB limit",
        tenths / 10,
        tenths % 10
    )
}

/// Build `outgoing`; refuses a result over `MAX_MESSAGE_BYTES`.
pub fn build(outgoing: &Outgoing) -> Result<Vec<u8>, ProviderError> {
    validate(outgoing)?;
    let sizes: Vec<usize> = outgoing.attachments.iter().map(|a| a.bytes.len()).collect();
    let estimated = estimated_raw_size(outgoing.body.len(), &sizes);
    if estimated > MAX_MESSAGE_BYTES {
        return Err(too_large(estimated));
    }
    let mut builder = MessageBuilder::new()
        .from(address(outgoing.from_name.as_deref(), &outgoing.from))
        .subject(strip_controls(&outgoing.subject))
        .message_id(outgoing.message_id.trim_matches(['<', '>']))
        .text_body(crlf(&outgoing.body));
    if !outgoing.to.is_empty() {
        builder = builder.to(list(&outgoing.to));
    }
    if !outgoing.cc.is_empty() {
        builder = builder.cc(list(&outgoing.cc));
    }
    if !outgoing.bcc.is_empty() {
        builder = builder.bcc(list(&outgoing.bcc));
    }
    if let Some(parent) = &outgoing.in_reply_to {
        builder = builder.in_reply_to(parent.trim_matches(['<', '>']));
    }
    if !outgoing.references.is_empty() {
        let refs: Vec<&str> = outgoing
            .references
            .iter()
            .map(|r| r.trim_matches(['<', '>']))
            .collect();
        builder = builder.references(refs);
    }
    for attachment in &outgoing.attachments {
        builder = builder.attachment(
            attachment.mime.as_str(),
            sanitize_filename(&attachment.name),
            attachment.bytes.as_slice(),
        );
    }
    let raw = builder.write_to_vec().map_err(|e| {
        ProviderError::permanent("Rail could not build the message").with_detail(e.to_string())
    })?;
    if raw.len() > MAX_MESSAGE_BYTES {
        return Err(too_large(raw.len()));
    }
    Ok(raw)
}

/// `text` with CRLF line ends: a CRLF already there is kept and a bare LF gains its CR, so the
/// text part decodes to CRLF whichever transfer encoding mail-builder picks (RFC 2045; its
/// 7bit path leaves an existing CRLF alone).
pub(crate) fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn too_large(bytes: usize) -> ProviderError {
    ProviderError::permanent(&too_large_text(bytes, "Gmail"))
}

pub(crate) fn strip_controls(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

pub(crate) fn address<'a>(name: Option<&'a str>, mailbox: &'a str) -> Address<'a> {
    let name = name.map(strip_controls).filter(|n| !n.trim().is_empty());
    Address::new_address(name, mailbox)
}

/// Refuse, before anything is built, every field the library writes onto the wire as given:
/// addresses, message ids and MIME types. A line break in one would add a header. Messages
/// name the field, never the value.
pub(crate) fn validate(outgoing: &Outgoing) -> Result<(), ProviderError> {
    let addresses = std::iter::once(outgoing.from.as_str())
        .chain(outgoing.to.iter().map(|m| m.address.as_str()))
        .chain(outgoing.cc.iter().map(|m| m.address.as_str()))
        .chain(outgoing.bcc.iter().map(|m| m.address.as_str()));
    for mailbox in addresses {
        if !valid_address(mailbox) {
            return Err(ProviderError::permanent(
                "an address is not a plain address",
            ));
        }
    }
    let ids = std::iter::once(outgoing.message_id.as_str())
        .chain(outgoing.in_reply_to.as_deref())
        .chain(outgoing.references.iter().map(String::as_str));
    for id in ids {
        if !valid_message_id(id) {
            return Err(ProviderError::permanent("a message id is not a plain id"));
        }
    }
    if outgoing.attachments.iter().any(|a| !valid_mime(&a.mime)) {
        return Err(ProviderError::permanent(
            "an attachment's type is not valid",
        ));
    }
    Ok(())
}

fn plain_text(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub(crate) fn valid_address(address: &str) -> bool {
    let mut parts = address.split('@');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(local), Some(domain), None) if !local.is_empty() && !domain.is_empty()
    ) && plain_text(address)
        && !address.contains(ADDRESS_SPECIALS)
}

pub(crate) fn valid_message_id(id: &str) -> bool {
    let inner = id.strip_prefix('<').unwrap_or(id);
    let inner = inner.strip_suffix('>').unwrap_or(inner);
    valid_message_id_inner(inner)
}

/// The rule for a message id without its angle brackets: one `@` with text on both sides, no
/// whitespace or control character, none of the RFC 5322 specials. Shared with `draft.save`,
/// which keeps only ids this accepts, so a saved reply's headers always build.
pub(crate) fn valid_message_id_inner(inner: &str) -> bool {
    plain_text(inner) && !inner.contains(['<', '>']) && valid_address(inner)
}

/// `token/token` (RFC 2045): printable ASCII but for `()<>@,;:\"/[]?=`.
fn valid_mime(mime: &str) -> bool {
    let token = |t: &str| {
        !t.is_empty()
            && t.bytes()
                .all(|b| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&b))
    };
    matches!(mime.split_once('/'), Some((kind, sub)) if token(kind) && token(sub))
}

fn list(mailboxes: &[Mailbox]) -> Address<'_> {
    Address::new_list(
        mailboxes
            .iter()
            .map(|m| address(m.name.as_deref(), &m.address))
            .collect(),
    )
}

/// A file name safe in a MIME header: the last path segment, no control, format or bidi
/// characters, whitespace collapsed to single spaces, at most 255 bytes, never empty.
pub fn sanitize_filename(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = last
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !crate::config::is_format_char(*c))
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = if trimmed.is_empty() {
        DEFAULT_FILENAME.to_string()
    } else {
        trimmed
    };
    while out.len() > MAX_FILENAME_BYTES {
        out.pop();
    }
    out
}
