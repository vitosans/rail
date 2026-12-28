//! Reads whose tagged reply is checked. async-imap 0.12's `uid_search`, `uid_fetch` and `list`
//! stop at the tagged reply without reading its status, so a `NO` or `BAD` there looks like an
//! empty answer: nothing new, no such message, no mailboxes. Every read of this provider goes
//! through `read_checked` instead (`SELECT`, `EXAMINE` and `APPEND` check their own reply;
//! `select` and `examine` here give the first two the same time limit).

use std::time::Duration;

use async_imap::Session;
use async_imap::error::Error as ImapError;
use async_imap::imap_proto::{
    AttributeValue, MailboxDatum, MessageSection, NameAttribute, Response, ResponseCode,
    SectionPath, Status,
};
use async_imap::types::{Flag, Mailbox};

use super::client::{
    IMAP_COMMAND_BUDGET, IMAP_MIN_BYTES_PER_SECOND, ImapStream, classify_imap_error,
    sanitize_detail, tagged_refusal,
};
use crate::provider::ProviderError;
use crate::provider::gmail::mime::MAX_MESSAGE_BYTES;

/// Send `command`, hand each untagged response to `each`, and read the tagged reply: `NO`
/// and `BAD` are the errors `run_checked` gives, and a connection that ends first is an
/// error too. Nothing `each` saw counts unless this returns `Ok`. The whole command, its
/// write included, has `budget` and no more: replies to something else (new mail, a flag
/// change) buy no time. After a timeout, a `BYE` or a continuation request the session is in
/// no known state and must not be used again (every provider call opens its own and drops it).
async fn read_checked(
    session: &mut Session<ImapStream>,
    command: &str,
    budget: Duration,
    each: impl FnMut(&Response<'_>) + Send,
) -> Result<(), ProviderError> {
    tokio::time::timeout(budget, exchange(session, command, each))
        .await
        .map_err(|_| ProviderError::transient("the IMAP server stopped answering"))?
}

/// The time a fetch of `bytes` of message may take: the fixed budget, and the time that
/// size takes on the slowest link allowed for, up to the largest message Rail reads.
fn budget_for(bytes: u32) -> Duration {
    let bytes = u64::from(bytes).min(MAX_MESSAGE_BYTES as u64);
    IMAP_COMMAND_BUDGET + Duration::from_secs(bytes / IMAP_MIN_BYTES_PER_SECOND)
}

/// `read_checked` without its deadline.
async fn exchange(
    session: &mut Session<ImapStream>,
    command: &str,
    mut each: impl FnMut(&Response<'_>) + Send,
) -> Result<(), ProviderError> {
    let sent = session.run_command(command).await;
    let tag = sent.map_err(|e| classify_imap_error(&e))?;
    loop {
        let response = (session.read_response().await)
            .map_err(|e| classify_imap_error(&ImapError::Io(e)))?
            .ok_or_else(|| classify_imap_error(&ImapError::ConnectionLost))?;
        match response.parsed() {
            Response::Done {
                tag: done,
                status,
                outcome,
            } if *done == tag => {
                return match status {
                    Status::Ok => Ok(()),
                    refused => Err(tagged_refusal(refused, outcome)),
                };
            }
            Response::Data {
                status: Status::Bye,
                outcome,
            } => {
                let said = sanitize_detail(outcome.information.as_deref().unwrap_or_default());
                let closed = ProviderError::transient("the IMAP server closed the connection");
                return Err(closed.with_detail(said));
            }
            Response::Continue { .. } => {
                let odd = "the IMAP server gave an answer Rail did not ask for";
                return Err(ProviderError::transient(odd));
            }
            untagged => each(untagged),
        }
    }
}

/// `SELECT mailbox`, within the command budget. async-imap checks the tagged reply itself
/// but sets no limit, so a server that stops answering would hold the outbox worker.
pub(super) async fn select(
    session: &mut Session<ImapStream>,
    mailbox: &str,
) -> Result<Mailbox, ProviderError> {
    opened(session.select(mailbox)).await
}

/// `EXAMINE mailbox`, within the command budget, like `select`.
pub(super) async fn examine(
    session: &mut Session<ImapStream>,
    mailbox: &str,
) -> Result<Mailbox, ProviderError> {
    opened(session.examine(mailbox)).await
}

/// The UIDVALIDITY a `SELECT` or `EXAMINE` answer gave. A UID means nothing without it, and
/// reading its absence as 0 would match an id or a cursor that says 0; so a mailbox that
/// reports none is an error, for good: the same answer comes next time.
pub(super) fn uidvalidity(opened: &Mailbox) -> Result<u32, ProviderError> {
    opened.uid_validity.ok_or_else(|| {
        ProviderError::permanent("the IMAP server gave no UIDVALIDITY for this mailbox")
    })
}

async fn opened(
    opening: impl Future<Output = Result<Mailbox, ImapError>>,
) -> Result<Mailbox, ProviderError> {
    tokio::time::timeout(IMAP_COMMAND_BUDGET, opening)
        .await
        .map_err(|_| ProviderError::transient("the IMAP server stopped answering"))?
        .map_err(|e| classify_imap_error(&e))
}

/// `UID SEARCH criteria`: the UIDs found, in no order.
pub(super) async fn uid_search(
    session: &mut Session<ImapStream>,
    criteria: &str,
) -> Result<Vec<u32>, ProviderError> {
    let mut uids = Vec::new();
    let command = format!("UID SEARCH {criteria}");
    read_checked(session, &command, IMAP_COMMAND_BUDGET, |response| {
        if let Response::MailboxData(MailboxDatum::Search(found)) = response {
            uids.extend(found.iter().copied());
        }
    })
    .await?;
    Ok(uids)
}

/// True when `response` announces a UIDVALIDITY other than `expected`: the mailbox was reset
/// under the command, and the UIDs the command heard may be the new mailbox's.
fn resets(response: &Response<'_>, expected: u32) -> bool {
    let code = match response {
        Response::Data { outcome, .. } => outcome.code.as_ref(),
        _ => None,
    };
    matches!(code, Some(ResponseCode::UidValidity(now)) if *now != expected)
}

/// `UID SEARCH UID uid_set` in a mailbox of `uidvalidity`: the UIDs of the set the server
/// has. For a caller that acts on a UID's absence, so unlike `uid_search` a tagged `OK`
/// without a `SEARCH` response is `None`, no answer, and not "none of them". A UIDVALIDITY
/// announced meanwhile that is not `uidvalidity` is `CursorExpired`.
pub(super) async fn uids_present(
    session: &mut Session<ImapStream>,
    uidvalidity: u32,
    uid_set: &str,
) -> Result<Option<Vec<u32>>, ProviderError> {
    let (mut answer, mut reset) = (None, false);
    let command = format!("UID SEARCH UID {uid_set}");
    read_checked(session, &command, IMAP_COMMAND_BUDGET, |response| {
        reset |= resets(response, uidvalidity);
        if let Response::MailboxData(MailboxDatum::Search(found)) = response {
            answer.get_or_insert_with(Vec::new).extend(found.iter());
        }
    })
    .await?;
    if reset {
        return Err(ProviderError::CursorExpired);
    }
    Ok(answer)
}

/// `UID FETCH uid_set items`: `each` gets every record the server sent. For items that are
/// small (flags, sizes, headers).
pub(super) async fn uid_fetch(
    session: &mut Session<ImapStream>,
    uid_set: &str,
    items: &str,
    each: impl FnMut(Record<'_>) + Send,
) -> Result<(), ProviderError> {
    uid_fetch_sized(session, uid_set, items, 0, each).await
}

/// `uid_fetch` of message content: `bytes` is the size the server gave for what is asked,
/// and the fetch is given the time that much takes (`budget_for`).
pub(super) async fn uid_fetch_sized(
    session: &mut Session<ImapStream>,
    uid_set: &str,
    items: &str,
    bytes: u32,
    mut each: impl FnMut(Record<'_>) + Send,
) -> Result<(), ProviderError> {
    let command = format!("UID FETCH {uid_set} {items}");
    read_checked(session, &command, budget_for(bytes), |response| {
        if let Response::Fetch(_, attributes) = response {
            each(Record(attributes));
        }
    })
    .await
}

/// `UID FETCH low:high (UID)`: the sequence number and UID of every message in that UID
/// range of a mailbox of `uidvalidity`. A record without a UID, or with one outside the
/// range, is a flag change the server reports meanwhile and not part of the answer. A
/// UIDVALIDITY announced meanwhile that is not `uidvalidity` is `CursorExpired`.
pub(super) async fn uid_listing(
    session: &mut Session<ImapStream>,
    uidvalidity: u32,
    low: u32,
    high: u32,
) -> Result<Vec<(u32, u32)>, ProviderError> {
    let (mut listed, mut reset) = (Vec::new(), false);
    let command = format!("UID FETCH {low}:{high} (UID)");
    read_checked(session, &command, IMAP_COMMAND_BUDGET, |response| {
        reset |= resets(response, uidvalidity);
        if let Response::Fetch(sequence, attributes) = response
            && let Some(uid) = Record(attributes).uid()
            && (low..=high).contains(&uid)
        {
            listed.push((*sequence, uid));
        }
    })
    .await?;
    if reset {
        return Err(ProviderError::CursorExpired);
    }
    Ok(listed)
}

/// `LIST "" "*"`: `each` gets every mailbox's name, attributes and hierarchy delimiter.
pub(super) async fn list_all(
    session: &mut Session<ImapStream>,
    mut each: impl FnMut(&str, &[NameAttribute<'_>], Option<&str>) + Send,
) -> Result<(), ProviderError> {
    let all = "LIST \"\" \"*\"";
    read_checked(session, all, IMAP_COMMAND_BUDGET, |response| {
        if let Response::MailboxData(MailboxDatum::List(listed)) = response {
            let delimiter = listed.delimiter.as_deref();
            each(&listed.name, &listed.name_attributes, delimiter);
        }
    })
    .await
}

/// One `FETCH` record: the items the server sent for one message.
pub(super) struct Record<'a>(&'a [AttributeValue<'a>]);

impl<'a> Record<'a> {
    fn first<T>(&self, pick: impl Fn(&'a AttributeValue<'a>) -> Option<T>) -> Option<T> {
        self.0.iter().find_map(pick)
    }

    pub(super) fn uid(&self) -> Option<u32> {
        self.first(|item| match item {
            AttributeValue::Uid(uid) => Some(*uid),
            _ => None,
        })
    }

    /// `RFC822.SIZE`.
    pub(super) fn size(&self) -> Option<u32> {
        self.first(|item| match item {
            AttributeValue::Rfc822Size(size) => Some(*size),
            _ => None,
        })
    }

    pub(super) fn flags(&self) -> impl Iterator<Item = Flag<'a>> {
        let lists = self.0.iter().filter_map(|item| match item {
            AttributeValue::Flags(flags) => Some(flags.iter()),
            _ => None,
        });
        lists.flatten().map(|flag| Flag::from(flag.as_ref()))
    }

    /// `INTERNALDATE` (`01-Jan-2026 10:00:00 +0000`) in Unix milliseconds.
    pub(super) fn internal_date_ms(&self) -> Option<i64> {
        let raw = self.first(|item| match item {
            AttributeValue::InternalDate(date) => Some(date.as_ref()),
            _ => None,
        })?;
        let mut parts = raw.trim().splitn(3, '-');
        let spaced = format!("{} {} {}", parts.next()?, parts.next()?, parts.next()?);
        let parsed = mail_parser::DateTime::parse_rfc822(&spaced)?;
        Some(parsed.to_timestamp().saturating_mul(1000))
    }

    /// The bytes of `BODY[HEADER]`.
    pub(super) fn header(&self) -> Option<&'a [u8]> {
        self.first(|item| match item {
            AttributeValue::BodySection {
                section: Some(SectionPath::Full(MessageSection::Header)),
                data: Some(header),
                ..
            }
            | AttributeValue::Rfc822Header(Some(header)) => Some(header.as_ref()),
            _ => None,
        })
    }

    /// The bytes of `BODY[]`, the whole message.
    pub(super) fn body(&self) -> Option<&'a [u8]> {
        self.first(|item| match item {
            AttributeValue::BodySection {
                section: None,
                data: Some(body),
                ..
            }
            | AttributeValue::Rfc822(Some(body)) => Some(body.as_ref()),
            _ => None,
        })
    }
}
