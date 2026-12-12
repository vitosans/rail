//! The meeting invitation a `format=full` message carries: its `text/calendar` part, or an
//! `application/ics` file named `.ics`. The unnamed part of a `multipart/alternative` (the
//! invitation's own body part, RFC 6047 §2.4) wins over an attached file; parts of a forwarded
//! message are never this message's. The data comes inline, or through one more GET for a large
//! part. A part over `MAX_ICS_BYTES` is left unread. One Rail cannot fetch, or one Gmail says has
//! data and sends without it, leaves the stored invitation as it is and never costs the body.
//! A part read as UTF-8 is unfolded before it is decoded, since a fold may split a character.

use super::GmailProvider;
use super::body::{MAX_PART_DEPTH, charset, decode_base64, reads_as_utf8, to_text};
use super::wire::Part;
use crate::calendar::ics::{MAX_ICS_BYTES, parse};
use crate::calendar::invitation::InvitationFacts;

/// The base64 characters that hold `MAX_ICS_BYTES`.
pub(super) const MAX_ICS_BASE64: usize = MAX_ICS_BYTES.div_ceil(3) * 4;

/// The part an invitation is read from.
pub(crate) struct CalendarPart {
    charset: Option<String>,
    data: Option<String>,
    attachment_id: Option<String>,
    /// Gmail's size of the decoded part.
    size: usize,
}

/// The parts that may hold the invitation: the first unnamed one of an alternative, and the
/// first of any kind.
#[derive(Default)]
struct Found<'a> {
    preferred: Option<&'a Part>,
    first: Option<&'a Part>,
}

/// The part of `payload` an invitation is read from, if it has one.
pub(crate) fn calendar_part(payload: &Part) -> Option<CalendarPart> {
    let mut found = Found::default();
    find(payload, false, 0, &mut found);
    let part = found.preferred.or(found.first)?;
    // The caps come before any copy: a part over them is none Rail keeps.
    let size = usize::try_from(part.body.size)
        .ok()
        .filter(|size| *size <= MAX_ICS_BYTES)?;
    let data = part.body.data.as_deref();
    if data.is_some_and(|data| data.len() > MAX_ICS_BASE64) {
        return None;
    }
    Some(CalendarPart {
        charset: charset(part),
        data: data.map(str::to_string),
        attachment_id: part.body.attachment_id.clone(),
        size,
    })
}

fn find<'a>(part: &'a Part, in_alternative: bool, depth: usize, found: &mut Found<'a>) {
    if depth > MAX_PART_DEPTH || found.preferred.is_some() {
        return;
    }
    let mime = part.mime_type.to_ascii_lowercase();
    let is_calendar = mime == "text/calendar"
        || (mime == "application/ics" && part.filename.to_ascii_lowercase().ends_with(".ics"));
    if is_calendar {
        if in_alternative && part.filename.is_empty() {
            found.preferred = Some(part);
        } else if found.first.is_none() {
            found.first = Some(part);
        }
        return;
    }
    if mime == "message/rfc822" {
        return;
    }
    let alternative = mime == "multipart/alternative";
    for child in &part.parts {
        find(child, alternative, depth + 1, found);
    }
}

impl GmailProvider {
    /// What `part` of message `id` says, when it is an invitation Rail keeps, and whether Rail
    /// could not tell: its GET failed, or Gmail said it has data and sent none. Logged by
    /// message id only.
    pub(super) async fn invitation(
        &self,
        id: &str,
        part: Option<CalendarPart>,
    ) -> (Option<InvitationFacts>, bool) {
        let Some(part) = part else {
            return (None, false);
        };
        let data = match (part.data, part.attachment_id) {
            (Some(data), _) => data,
            (None, Some(attachment)) => match self.attachment_data(id, &attachment).await {
                Ok(data) => data,
                Err(error) => {
                    tracing::warn!(
                        id = %id,
                        class = ?error.class(),
                        "skipped a meeting invitation Rail could not fetch; the stored one is kept"
                    );
                    return (None, true);
                }
            },
            (None, None) => String::new(),
        };
        if data.is_empty() && part.size > 0 {
            tracing::warn!(
                id = %id,
                "skipped a meeting invitation Gmail sent without its data; the stored one is kept"
            );
            return (None, true);
        }
        (read(&data, part.charset.as_deref()), false)
    }
}

/// The invitation in base64 `data` of `charset`.
fn read(data: &str, charset: Option<&str>) -> Option<InvitationFacts> {
    // Saves decoding work only: data this long decodes past `MAX_ICS_BYTES` anyway.
    if data.len() > MAX_ICS_BASE64 {
        return None;
    }
    let bytes = decode_base64(data).ok()?;
    // The cap that counts: in a two-byte charset the text is half the bytes.
    if bytes.len() > MAX_ICS_BYTES {
        return None;
    }
    // A fold may split a UTF-8 character (RFC 5545 3.1), so those are unfolded before decoding.
    let bytes = if reads_as_utf8(charset) {
        unfold_bytes(&bytes)
    } else {
        bytes
    };
    parse(&to_text(&bytes, charset))
}

/// `bytes` with each line break followed by a space or a tab removed with it. Only for a
/// charset read as UTF-8: in UTF-16 those bytes may be part of one character.
fn unfold_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some((&first, tail)) = rest.split_first() {
        rest = match rest {
            [b'\r', b'\n', b' ' | b'\t', after @ ..] | [b'\n', b' ' | b'\t', after @ ..] => after,
            _ => {
                out.push(first);
                tail
            }
        };
    }
    out
}
