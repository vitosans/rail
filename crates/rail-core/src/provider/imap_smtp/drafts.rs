//! Server-side draft storage, retrieval, and deletion in the IMAP Drafts mailbox.

use async_imap::Session;

use super::checked;
use super::client::{ImapCapabilities, ImapStream, classify_imap_error, delete_uids};
use super::identity::ImapMessageId;
use crate::provider::gmail::mime::build;
use crate::provider::{DraftIds, OutgoingMail, ProviderError, RemoteId, SavedDraft};

/// Why a draft, or a moved message's old copy, cannot be removed on this server.
pub(super) const NEEDS_UIDPLUS: &str =
    "this IMAP server does not support UIDPLUS, so Rail cannot safely expunge one message";

/// Appends or updates an RFC 5322 draft message in the configured Drafts mailbox. An update
/// removes the old copy first and appends only once that is done: if the old copy cannot be
/// removed (no UIDPLUS, or the server refused), the error is returned and nothing is appended,
/// so repeated saves never pile up drafts. An old copy that is already gone is no obstacle.
pub async fn save_draft(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    drafts_mailbox: &str,
    mail: &OutgoingMail,
) -> Result<SavedDraft, ProviderError> {
    if let Some(existing) = &mail.remote {
        if !caps.uidplus_support {
            return Err(ProviderError::permanent(NEEDS_UIDPLUS));
        }
        match delete_draft(session, caps, drafts_mailbox, &existing.draft_id).await {
            Ok(()) | Err(ProviderError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }

    let raw_bytes = build(&mail.outgoing)?;

    session
        .append(drafts_mailbox, Some("(\\Draft \\Seen)"), None, &raw_bytes)
        .await
        .map_err(|e| classify_imap_error(&e))?;

    // The draft is saved by now. A lookup that fails must not fail the save (the next attempt
    // would append the draft again), so the draft keeps the placeholder id of one not found,
    // which `delete_draft` resolves by Message-ID when the draft is next updated or deleted.
    let found_id = find_draft(session, drafts_mailbox, &mail.outgoing.message_id)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "the saved draft could not be looked up on the IMAP server");
            None
        });
    let id_str =
        found_id.unwrap_or_else(|| placeholder_id(drafts_mailbox, &mail.outgoing.message_id));

    Ok(SavedDraft {
        ids: DraftIds {
            draft_id: id_str.clone(),
            message_id: id_str,
        },
        listed: Vec::new(),
    })
}

/// Deletes one draft from the server. A real id (`Drafts:999:50`) names its UID. A draft
/// saved under a placeholder id is the one message in the Drafts mailbox whose Message-ID is
/// exactly the placeholder's: none is `NotFound` (only after every candidate's header came),
/// and of several none is removed (`SEVERAL_COPIES`). A lookup that fails, a candidate whose
/// header did not come and one whose Message-ID is ambiguous are errors: nothing is removed.
pub async fn delete_draft(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    drafts_mailbox: &str,
    draft_id: &str,
) -> Result<(), ProviderError> {
    let parsed = ImapMessageId::parse(draft_id);
    let message_id = match &parsed {
        Some(_) => None,
        None => Some(placeholder_message_id(drafts_mailbox, draft_id)?),
    };
    let mailbox = parsed.as_ref().map_or(drafts_mailbox, |id| &id.mailbox);
    let status = session
        .select(mailbox)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    if parsed
        .as_ref()
        .is_some_and(|id| status.uid_validity.unwrap_or(0) != id.uidvalidity)
    {
        return Err(ProviderError::NotFound);
    }
    if !caps.uidplus_support {
        return Err(ProviderError::permanent(NEEDS_UIDPLUS));
    }

    // The search tells "gone" from "refused"; `delete_uids` reports a refusal.
    let mut uids = match (&parsed, message_id) {
        (Some(id), _) => checked::uid_search(session, &format!("UID {}", id.uid)).await?,
        (None, wanted) => exact_matches(session, wanted.unwrap_or_default()).await?,
    };
    uids.sort_unstable();
    uids.dedup();
    uids.retain(|uid| parsed.as_ref().is_none_or(|id| id.uid == *uid));
    match uids.as_slice() {
        [] => Err(ProviderError::NotFound),
        [uid] => delete_uids(session, &uid.to_string()).await,
        _ => Err(ProviderError::permanent(SEVERAL_COPIES)),
    }
}

/// [`delete_draft`] for an account: the Drafts mailbox is discovered (a `LIST`) only for a
/// placeholder id. A real id names its own mailbox, so its delete does not depend on `LIST`.
pub async fn delete_draft_in_account(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    sent_mailbox: Option<&str>,
    draft_id: &str,
) -> Result<(), ProviderError> {
    let drafts_mailbox = match ImapMessageId::parse(draft_id) {
        Some(id) => id.mailbox,
        None => {
            let discovered = super::folders::discover_folders(session, sent_mailbox).await?;
            discovered.drafts_mailbox_name().to_string()
        }
    };
    delete_draft(session, caps, &drafts_mailbox, draft_id).await
}

/// Why Rail removes none of several drafts that carry one Message-ID.
const SEVERAL_COPIES: &str = "several drafts on the server carry this draft's Message-ID, and Rail will not choose between them; remove the extra copies in another mail client";

/// The id of a draft that was saved but whose UID could not be read back:
/// `{mailbox}:0:{message-id}`. No UID parses from it; `delete_draft` resolves it.
fn placeholder_id(mailbox: &str, message_id: &str) -> String {
    format!("{mailbox}:0:{message_id}")
}

/// The Message-ID of a placeholder id (`new_message_id` writes `<uuid@domain>`). One that
/// names another mailbox than the account's Drafts, or no well-formed Message-ID, is refused:
/// what it would search for and remove is not the draft Rail saved.
fn placeholder_message_id<'a>(mailbox: &str, draft_id: &'a str) -> Result<&'a str, ProviderError> {
    let rest = draft_id.strip_prefix(mailbox);
    let message_id = rest.and_then(|rest| rest.strip_prefix(":0:"));
    let inner = message_id.and_then(|id| id.strip_prefix('<')?.strip_suffix('>'));
    let odd = |c: char| c.is_whitespace() || c.is_control() || "<>\"\\".contains(c);
    let parts = inner
        .filter(|id| !id.contains(odd))
        .and_then(|id| id.split_once('@'));
    match (message_id, parts) {
        (Some(id), Some((left, right))) if !left.is_empty() && !right.is_empty() => Ok(id),
        _ => Err(ProviderError::permanent(
            "this draft's id does not name a draft in this account's Drafts mailbox",
        )),
    }
}

/// The UIDs in the selected mailbox whose Message-ID is exactly `message_id`. The server's
/// `HEADER` search matches any part of a header in any letter case, so it only names
/// candidates; the header of each one decides, and every one must answer: a candidate whose
/// header did not come, or does not settle it, could be the draft or a second copy of it.
async fn exact_matches(
    session: &mut Session<ImapStream>,
    message_id: &str,
) -> Result<Vec<u32>, ProviderError> {
    let candidates = checked::uid_search(session, &message_id_criteria(message_id)).await?;
    if candidates.is_empty() {
        return Ok(candidates);
    }
    let set: Vec<String> = candidates.iter().map(u32::to_string).collect();
    let items = "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])";
    let mut verdicts = std::collections::BTreeMap::new();
    checked::uid_fetch(session, &set.join(","), items, |record| {
        let verdict = record
            .header()
            .and_then(|h| carries_message_id(h, message_id));
        if let (Some(uid), Some(verdict)) = (record.uid(), verdict)
            && candidates.contains(&uid)
            && *verdicts.entry(uid).or_insert(verdict) != verdict
        {
            verdicts.insert(uid, Carries::Ambiguous);
        }
    })
    .await?;
    if verdicts.values().any(|v| *v == Carries::Ambiguous) {
        return Err(ProviderError::permanent(AMBIGUOUS));
    }
    if candidates.iter().any(|uid| !verdicts.contains_key(uid)) {
        return Err(ProviderError::transient(
            "the IMAP server did not return the header of every candidate draft",
        ));
    }
    verdicts.retain(|_, verdict| *verdict == Carries::Exact);
    Ok(verdicts.into_keys().collect())
}

/// Why Rail removes nothing when a candidate's Message-ID header does not name one id.
const AMBIGUOUS: &str = "Rail cannot tell which draft on the server this is: one that may be it has a Message-ID header that does not name exactly one id; remove or fix it in another mail client";

/// What a candidate's header says about a Message-ID.
#[derive(Clone, Copy, PartialEq)]
enum Carries {
    /// Its one Message-ID field names exactly this id.
    Exact,
    /// Its one Message-ID field names one other id.
    Different,
    /// Several Message-ID fields, or one with more than an id and comments in it.
    Ambiguous,
}

/// What a header block's `Message-ID` field (its name in any letter case, its value folded or
/// not, whitespace and comments around the id left out) says about `message_id`, compared
/// letter for letter. `None` when the block has no such field: it settles nothing.
fn carries_message_id(header: &[u8], message_id: &str) -> Option<Carries> {
    let text = String::from_utf8_lossy(header);
    let mut values: Vec<String> = Vec::new();
    let mut in_field = false;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if let (true, Some(value)) = (in_field, values.last_mut()) {
                value.push_str(line);
            }
            continue;
        }
        let field = line.split_once(':');
        let value = field.filter(|(name, _)| name.trim().eq_ignore_ascii_case("message-id"));
        in_field = value.is_some();
        values.extend(value.map(|(_, value)| value.to_string()));
    }
    let [value] = values.as_slice() else {
        return (!values.is_empty()).then_some(Carries::Ambiguous);
    };
    let id = without_comments(value);
    let inner = id.strip_prefix('<').and_then(|id| id.strip_suffix('>'));
    let one_id =
        inner.is_some_and(|id| !id.contains(|c: char| c.is_whitespace() || "<>".contains(c)));
    Some(match one_id {
        true if id == message_id.trim() => Carries::Exact,
        true => Carries::Different,
        false => Carries::Ambiguous,
    })
}

/// A Message-ID field's value without the RFC 5322 comments (in parentheses, nested or not)
/// and the whitespace around its id. A comment left open stays in, as text that is no id.
fn without_comments(value: &str) -> String {
    let (mut kept, mut depth, mut in_id, mut escaped) = (String::new(), 0_u32, false, false);
    for c in value.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if depth > 0 => escaped = true,
            '(' if !in_id => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            _ => {
                in_id = (in_id || c == '<') && c != '>';
                kept.push(c);
            }
        }
    }
    if depth > 0 {
        kept.push('(');
    }
    kept.trim().to_string()
}

/// The search for a message by its Message-ID header.
fn message_id_criteria(message_id: &str) -> String {
    let clean = message_id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .replace(['\\', '"', '\r', '\n'], "");
    format!("HEADER Message-ID \"{clean}\"")
}

/// Looks up an existing draft in the Drafts mailbox by RFC 5322 Message-ID header.
pub async fn find_draft(
    session: &mut Session<ImapStream>,
    drafts_mailbox: &str,
    message_id: &str,
) -> Result<Option<RemoteId>, ProviderError> {
    let examine_status = session
        .examine(drafts_mailbox)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    let uidvalidity = examine_status.uid_validity.unwrap_or(0);

    let uids = checked::uid_search(session, &message_id_criteria(message_id)).await?;
    let newest = uids.into_iter().max();
    Ok(newest.map(|uid| ImapMessageId::new(drafts_mailbox, uidvalidity, uid).to_remote_id()))
}
