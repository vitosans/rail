//! IMAP message listing, envelope parsing, and body/attachment reading.

use std::collections::{BTreeMap, HashMap, HashSet};

use async_imap::Session;
use async_imap::types::{Fetch, Flag};
use futures_util::StreamExt;
use mail_parser::{Address, HeaderValue, Message, MessageParser, MimeHeaders};

use super::client::{ImapStream, classify_imap_error};
use super::identity::{ImapMessageId, compute_thread_id};
use crate::provider::gmail::body::{MAX_BODY_BYTES, TRUNCATED_MARKER};
use crate::provider::gmail::mime::MAX_MESSAGE_BYTES;
use crate::provider::html::html_render;
use crate::provider::limits::{MAX_ATTACHMENTS, MAX_FILENAME_CHARS};
use crate::provider::links::plain_links;
use crate::provider::types::content_id;
use crate::provider::{
    AttachmentMeta, Body, Envelope, EnvelopePage, IdPage, Mailbox, PageToken, ProviderError,
    RemoteId, Window,
};

pub const MAX_SUBJECT_CHARS: usize = 998;
pub const MAX_ADDRESSES: usize = 100;
pub const MAX_SNIPPET_CHARS: usize = 300;
const MAX_NAME_CHARS: usize = 200;
const MAX_ADDRESS_CHARS: usize = 254;
const MAX_ID_CHARS: usize = 998;
const MAX_REFERENCES: usize = 50;

/// Formats a Unix timestamp (seconds) into IMAP date format `DD-Mon-YYYY` (e.g. `01-Jan-2024`).
pub fn unix_to_imap_date(secs: i64) -> String {
    let days = (secs.div_euclid(86400)) + 719468;
    let era = (if days >= 0 { days } else { days - 146096 }) / 146097;
    let doe = (days - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month_str = months.get((m as usize).saturating_sub(1)).unwrap_or(&"Jan");
    format!("{d:02}-{month_str}-{y:04}")
}

/// Builds an IMAP search query string for the given receive-time window.
pub fn build_search_query(window: &Window) -> String {
    let mut criteria = Vec::new();
    if let Some(after) = window.after_ms {
        criteria.push(format!(
            "SINCE {}",
            unix_to_imap_date(after.div_euclid(1000))
        ));
    }
    if let Some(before) = window.before_ms {
        criteria.push(format!(
            "BEFORE {}",
            unix_to_imap_date(before.div_euclid(1000))
        ));
    }
    if criteria.is_empty() {
        "ALL".to_string()
    } else {
        criteria.join(" ")
    }
}

/// What a `FETCH` record says about a message besides its header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fetched {
    pub uid: u32,
    pub internal_date_ms: i64,
    pub size: i64,
    pub is_read: bool,
    pub is_starred: bool,
    pub is_draft: bool,
}

/// Parses an RFC 5322 header block into an Envelope. A header that does not parse still
/// gives an envelope, with the facts the server reported and nothing else.
pub fn parse_envelope(
    mailbox: &str,
    uidvalidity: u32,
    fetched: &Fetched,
    raw_header: &[u8],
) -> Option<Envelope> {
    let remote_id = ImapMessageId::new(mailbox, uidvalidity, fetched.uid).to_remote_id();
    let parsed = MessageParser::default().parse(raw_header);
    let msg = parsed.as_ref();

    let msg_id = msg.and_then(|p| p.message_id()).map(capped_id);
    let in_reply_to = msg.and_then(|p| texts(p.in_reply_to()).into_iter().next());
    let references = msg.map(|p| texts(p.references())).unwrap_or_default();
    let thread_id = compute_thread_id(
        msg_id.as_deref().unwrap_or(remote_id.as_str()),
        in_reply_to.as_deref(),
        &references,
    );
    let subject = (msg.and_then(|p| p.subject()))
        .map(|s| one_line_capped(s, MAX_SUBJECT_CHARS))
        .unwrap_or_default();
    let date = (msg.and_then(|p| p.date()))
        .map(|d| d.to_timestamp())
        .unwrap_or_else(|| fetched.internal_date_ms.div_euclid(1000));

    Some(Envelope {
        remote_id,
        thread_id,
        message_id: msg_id,
        in_reply_to,
        references,
        snippet: subject.chars().take(MAX_SNIPPET_CHARS).collect(),
        subject,
        from: msg.map(|p| mailboxes(p.from())).unwrap_or_default(),
        to: msg.map(|p| mailboxes(p.to())).unwrap_or_default(),
        cc: msg.map(|p| mailboxes(p.cc())).unwrap_or_default(),
        reply_to: msg.map(|p| mailboxes(p.reply_to())).unwrap_or_default(),
        bcc: msg.map(|p| mailboxes(p.bcc())).unwrap_or_default(),
        date,
        internal_date: fetched.internal_date_ms,
        folders: vec![mailbox.to_string()],
        is_read: fetched.is_read,
        is_starred: fetched.is_starred,
        is_draft: fetched.is_draft,
        size: fetched.size.max(0),
    })
}

/// Parses an RFC 822 / MIME raw message into Rail's Body structure.
pub fn parse_body(raw_bytes: &[u8]) -> Result<Body, ProviderError> {
    let parsed = MessageParser::default()
        .parse(raw_bytes)
        .ok_or_else(|| ProviderError::permanent("failed to parse message structure"))?;

    let (text, html, links) = render_body(&parsed);
    let truncated = text.len() > MAX_BODY_BYTES;
    let text = if truncated {
        format!("{}{}", cut(&text, MAX_BODY_BYTES), TRUNCATED_MARKER)
    } else {
        text
    };

    Ok(Body {
        text,
        html,
        truncated,
        attachments: attachments_of(&parsed),
        attachments_unknown: false,
        links,
        // No server here stamps mail under a name Rail can trust: on a generic IMAP server an
        // `Authentication-Results` header may be the sender's own. Nothing is vouched for.
        vouched_domains: Vec::new(),
    })
}

/// The readable text, the HTML source and its links, preferring HTML when the message has it.
fn render_body(parsed: &Message<'_>) -> (String, Option<String>, Vec<String>) {
    let has_html = parsed
        .parts
        .iter()
        .any(|p| p.is_content_type("text", "html"));
    if has_html {
        if let Some(html) = parsed.body_html(0) {
            let rendered = html_render(&html);
            return (rendered.text, Some(html.to_string()), rendered.links);
        }
    } else if let Some(plain) = parsed.body_text(0) {
        let rendered = plain_links(&plain);
        return (rendered.text, None, rendered.links);
    }
    (String::new(), None, Vec::new())
}

fn attachments_of(parsed: &Message<'_>) -> Vec<AttachmentMeta> {
    let mut attachments = Vec::new();
    for (idx, att) in parsed.attachments().take(MAX_ATTACHMENTS).enumerate() {
        let filename = att
            .attachment_name()
            .map(|n| one_line_capped(n, MAX_FILENAME_CHARS))
            .unwrap_or_else(|| format!("attachment_{idx}"));
        let mime_type = att
            .content_type()
            .map(|ct| {
                let sub = ct.c_subtype.as_deref().unwrap_or("octet-stream");
                format!("{}/{}", ct.c_type, sub)
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());
        attachments.push(AttachmentMeta {
            part_id: idx.to_string(),
            filename,
            mime_type,
            size: att.contents().len() as i64,
            plain_file: true,
            content_id: att.content_id().and_then(content_id),
        });
    }
    attachments
}

/// Extracts raw bytes of a message attachment by its part index or filename.
pub fn extract_attachment(raw_bytes: &[u8], part: &str) -> Result<Vec<u8>, ProviderError> {
    let parsed = MessageParser::default()
        .parse(raw_bytes)
        .ok_or_else(|| ProviderError::permanent("failed to parse message attachments"))?;

    if let Ok(idx) = part.parse::<usize>()
        && let Some(att) = parsed.attachments().nth(idx)
    {
        return Ok(att.contents().to_vec());
    }

    for att in parsed.attachments() {
        if att.attachment_name() == Some(part) || att.content_id() == Some(part) {
            return Ok(att.contents().to_vec());
        }
    }

    Err(ProviderError::NotFound)
}

/// Open `mailbox` read-only and return the UIDVALIDITY it has now. A UID means nothing
/// without it, so a mailbox that reports none cannot be listed or searched.
async fn examine_uidvalidity(
    session: &mut Session<ImapStream>,
    mailbox: &str,
) -> Result<u32, ProviderError> {
    let status = session
        .examine(mailbox)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    status.uid_validity.ok_or_else(|| {
        ProviderError::permanent("the IMAP server gave no UIDVALIDITY for this mailbox")
    })
}

/// A listing's page token: the UIDVALIDITY the listing started under and the lowest UID
/// already listed, as `validity.uid`. The next page is the UIDs below that one, so mail that
/// arrives or is expunged between two pages neither repeats nor skips a message.
fn list_token(uidvalidity: u32, lowest_listed: u32) -> PageToken {
    PageToken(format!("{uidvalidity}.{lowest_listed}"))
}

/// The UID a page token says to list below. A token Rail did not write, or one from another
/// UIDVALIDITY (its UIDs would name other messages now), is refused: the backfill lists the
/// window again from the top.
fn list_below(token: &PageToken, uidvalidity: u32) -> Result<u32, ProviderError> {
    let parsed = token.0.split_once('.').and_then(|(validity, uid)| {
        Some((validity.parse::<u32>().ok()?, uid.parse::<u32>().ok()?))
    });
    match parsed {
        Some((validity, uid)) if validity == uidvalidity => Ok(uid),
        _ => Err(ProviderError::PageTokenRejected),
    }
}

/// Lists message IDs in a mailbox within a receive-time window, newest first, returning a
/// paginated `IdPage`. Ids carry the UIDVALIDITY the mailbox has now.
pub async fn list_messages(
    session: &mut Session<ImapStream>,
    mailbox: &str,
    window: &Window,
    page: Option<&PageToken>,
    page_size: usize,
) -> Result<IdPage, ProviderError> {
    let uidvalidity = examine_uidvalidity(session, mailbox).await?;
    let below = match page {
        Some(token) => list_below(token, uidvalidity)?,
        None => u32::MAX,
    };

    let query = build_search_query(window);
    let uids_set = session
        .uid_search(&query)
        .await
        .map_err(|e| classify_imap_error(&e))?;

    let mut uids: Vec<u32> = (uids_set.into_iter())
        .filter(|uid| page.is_none() || *uid < below)
        .collect();
    uids.sort_unstable_by(|a, b| b.cmp(a));

    let more = uids.len() > page_size;
    uids.truncate(page_size);
    let next = match uids.last() {
        Some(lowest) if more => Some(list_token(uidvalidity, *lowest)),
        _ => None,
    };
    let ids = uids
        .iter()
        .map(|uid| ImapMessageId::new(mailbox, uidvalidity, *uid).to_remote_id())
        .collect();
    Ok(IdPage { ids, next })
}

/// Fetches envelopes for remote message IDs grouped by mailbox.
pub async fn fetch_envelopes(
    session: &mut Session<ImapStream>,
    ids: &[RemoteId],
) -> Result<EnvelopePage, ProviderError> {
    let mut by_mailbox: HashMap<(String, u32), Vec<u32>> = HashMap::new();
    let mut skipped = Vec::new();

    for id in ids {
        match ImapMessageId::parse(id.as_str()) {
            Some(parsed) => {
                by_mailbox
                    .entry((parsed.mailbox, parsed.uidvalidity))
                    .or_default()
                    .push(parsed.uid);
            }
            None => skipped.push(id.clone()),
        }
    }

    let mut envelopes = Vec::new();
    for ((mailbox, uidvalidity), mut uids) in by_mailbox {
        uids.sort_unstable();
        uids.dedup();
        envelopes.extend(fetch_mailbox_envelopes(session, &mailbox, uidvalidity, &uids).await?);
    }

    Ok(EnvelopePage {
        envelopes,
        skipped,
        next: None,
    })
}

/// `fetch_envelopes` for a caller that commits the page as complete: the backfill stores a
/// page, moves its listing on, and the delta later starts above every UID listed, so a
/// message left out here would never be fetched again. Each id that did not arrive is looked
/// up once more. Gone from the mailbox: it was expunged since the listing, and is rightly
/// left out. Still there: the fetch lost it, and the whole page is an error to ask again.
pub async fn fetch_listed_envelopes(
    session: &mut Session<ImapStream>,
    ids: &[RemoteId],
) -> Result<EnvelopePage, ProviderError> {
    let page = fetch_envelopes(session, ids).await?;
    let mut missing: BTreeMap<(String, u32), Vec<u32>> = BTreeMap::new();
    {
        let arrived: HashSet<&str> = (page.envelopes.iter())
            .map(|e| e.remote_id.as_str())
            .collect();
        let lost = ids.iter().filter(|id| !arrived.contains(id.as_str()));
        for id in lost.filter_map(|id| ImapMessageId::parse(id.as_str())) {
            let mailbox = (id.mailbox, id.uidvalidity);
            missing.entry(mailbox).or_default().push(id.uid);
        }
    }
    for ((mailbox, uidvalidity), uids) in missing {
        if examine_uidvalidity(session, &mailbox).await? != uidvalidity {
            return Err(ProviderError::CursorExpired);
        }
        let set = (uids.iter().map(u32::to_string).collect::<Vec<_>>()).join(",");
        let still_there = session
            .uid_search(format!("UID {set}"))
            .await
            .map_err(|e| classify_imap_error(&e))?;
        if uids.iter().any(|uid| still_there.contains(uid)) {
            return Err(ProviderError::transient(
                "the IMAP server did not return every message it lists; Rail will ask again",
            ));
        }
    }
    Ok(page)
}

/// UIDs per `UID FETCH`: IMAP command lines and server answers stay bounded.
const ENVELOPE_CHUNK: usize = 200;

/// Fetches and parses the envelopes of `uids` in one mailbox. Any failure is returned: the
/// caller must not advance its cursor past messages that were not received.
async fn fetch_mailbox_envelopes(
    session: &mut Session<ImapStream>,
    mailbox: &str,
    uidvalidity: u32,
    uids: &[u32],
) -> Result<Vec<Envelope>, ProviderError> {
    let status = session
        .examine(mailbox)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    if status.uid_validity.unwrap_or(0) != uidvalidity {
        return Err(ProviderError::CursorExpired);
    }

    let mut envelopes = Vec::new();
    for chunk in uids.chunks(ENVELOPE_CHUNK) {
        let uids_str = chunk
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut stream = session
            .uid_fetch(
                &uids_str,
                "(UID INTERNALDATE RFC822.SIZE FLAGS BODY.PEEK[HEADER])",
            )
            .await
            .map_err(|e| classify_imap_error(&e))?;

        while let Some(fetch_res) = stream.next().await {
            let fetch = fetch_res.map_err(|e| classify_imap_error(&e))?;
            if let Some(env) = envelope_from_fetch(mailbox, uidvalidity, &fetch) {
                envelopes.push(env);
            }
        }
    }
    Ok(envelopes)
}

/// Builds an `Envelope` from one IMAP `FETCH` record.
fn envelope_from_fetch(mailbox: &str, uidvalidity: u32, fetch: &Fetch) -> Option<Envelope> {
    let mut fetched = Fetched {
        uid: fetch.uid?,
        internal_date_ms: (fetch.internal_date()).map_or(0, |dt| dt.timestamp_millis()),
        size: i64::from(fetch.size.unwrap_or(0)),
        ..Fetched::default()
    };
    for flag in fetch.flags() {
        match flag {
            Flag::Seen => fetched.is_read = true,
            Flag::Flagged => fetched.is_starred = true,
            Flag::Draft => fetched.is_draft = true,
            _ => {}
        }
    }
    let header = fetch.header().unwrap_or_default();
    parse_envelope(mailbox, uidvalidity, &fetched, header)
}

/// Checks a message's UIDVALIDITY and RFC822.SIZE before fetching its whole body.
async fn message_size(
    session: &mut Session<ImapStream>,
    id: &ImapMessageId,
) -> Result<u32, ProviderError> {
    let status = session
        .examine(&id.mailbox)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    if status.uid_validity.unwrap_or(0) != id.uidvalidity {
        return Err(ProviderError::NotFound);
    }

    let mut stream = session
        .uid_fetch(id.uid.to_string(), "(UID RFC822.SIZE)")
        .await
        .map_err(|e| classify_imap_error(&e))?;
    let mut size = None;
    while let Some(fetch_res) = stream.next().await {
        let fetch = fetch_res.map_err(|e| classify_imap_error(&e))?;
        if fetch.uid == Some(id.uid) {
            size = fetch.size;
            break;
        }
    }
    size.ok_or(ProviderError::NotFound)
}

/// Fetches the full message body for a given remote ID.
pub async fn fetch_body(
    session: &mut Session<ImapStream>,
    id: &RemoteId,
) -> Result<Body, ProviderError> {
    let parsed_id = ImapMessageId::parse(id.as_str())
        .ok_or_else(|| ProviderError::permanent("invalid IMAP message ID"))?;
    let size = message_size(session, &parsed_id).await?;
    if usize::try_from(size).unwrap_or(usize::MAX) > MAX_MESSAGE_BYTES {
        return Err(ProviderError::permanent(
            "this message is larger than Rail reads",
        ));
    }

    let mut stream = session
        .uid_fetch(parsed_id.uid.to_string(), "(BODY.PEEK[])")
        .await
        .map_err(|e| classify_imap_error(&e))?;

    while let Some(fetch_res) = stream.next().await {
        let fetch = fetch_res.map_err(|e| classify_imap_error(&e))?;
        if fetch.uid == Some(parsed_id.uid) {
            let body_bytes = fetch.body().unwrap_or_default();
            return parse_body(body_bytes);
        }
    }

    Err(ProviderError::NotFound)
}

/// Fetches raw attachment bytes for a message ID and part identifier.
pub async fn fetch_attachment(
    session: &mut Session<ImapStream>,
    id: &RemoteId,
    part: &str,
) -> Result<Vec<u8>, ProviderError> {
    let parsed_id = ImapMessageId::parse(id.as_str())
        .ok_or_else(|| ProviderError::permanent("invalid IMAP message ID"))?;
    let size = message_size(session, &parsed_id).await?;
    if usize::try_from(size).unwrap_or(usize::MAX) > MAX_MESSAGE_BYTES {
        return Err(ProviderError::permanent(
            "this message is larger than Rail reads",
        ));
    }

    let mut stream = session
        .uid_fetch(parsed_id.uid.to_string(), "(BODY.PEEK[])")
        .await
        .map_err(|e| classify_imap_error(&e))?;

    while let Some(fetch_res) = stream.next().await {
        let fetch = fetch_res.map_err(|e| classify_imap_error(&e))?;
        if fetch.uid == Some(parsed_id.uid) {
            let body_bytes = fetch.body().unwrap_or_default();
            return extract_attachment(body_bytes, part);
        }
    }

    Err(ProviderError::NotFound)
}

/// Performs an IMAP search on the given mailbox matching text query terms. Hits carry the
/// UIDVALIDITY the mailbox has now, the one its stored messages carry.
pub async fn search_messages(
    session: &mut Session<ImapStream>,
    mailbox: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<RemoteId>, ProviderError> {
    let uidvalidity = examine_uidvalidity(session, mailbox).await?;

    let sanitized = query.replace(['\\', '"', '\r', '\n'], "");
    let criteria = format!("TEXT \"{sanitized}\"");
    let uids_set = session
        .uid_search(&criteria)
        .await
        .map_err(|e| classify_imap_error(&e))?;

    let mut uids: Vec<u32> = uids_set.into_iter().collect();
    uids.sort_unstable_by(|a, b| b.cmp(a));

    let ids = uids
        .into_iter()
        .take(limit)
        .map(|uid| ImapMessageId::new(mailbox, uidvalidity, uid).to_remote_id())
        .collect();

    Ok(ids)
}

fn mailboxes(address: Option<&Address<'_>>) -> Vec<Mailbox> {
    let Some(address) = address else {
        return Vec::new();
    };
    address
        .iter()
        .filter_map(|a| {
            let addr = a.address()?;
            Some(Mailbox {
                name: a.name().map(|n| one_line_capped(n, MAX_NAME_CHARS)),
                address: one_line_capped(addr, MAX_ADDRESS_CHARS),
            })
        })
        .take(MAX_ADDRESSES)
        .collect()
}

fn texts(value: &HeaderValue<'_>) -> Vec<String> {
    let all: Vec<String> = match (value.as_text_list(), value.as_text()) {
        (Some(list), _) => list.iter().map(|s| s.to_string()).collect(),
        (None, Some(one)) => vec![one.to_string()],
        (None, None) => Vec::new(),
    };
    all.into_iter()
        .take(MAX_REFERENCES)
        .map(|id| capped_id(&id))
        .collect()
}

fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn one_line_chars(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().map(|c| if c.is_control() { ' ' } else { c })
}

fn one_line_capped(text: &str, max: usize) -> String {
    one_line_chars(text).take(max).collect()
}

fn capped_id(id: &str) -> String {
    id.chars().take(MAX_ID_CHARS).collect()
}
