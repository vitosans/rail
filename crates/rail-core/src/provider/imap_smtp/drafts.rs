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
        match delete_draft(session, caps, &existing.draft_id).await {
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

/// Deletes a draft message by remote ID from the server Drafts mailbox. A draft saved under
/// a placeholder id is looked up by its Message-ID first: `NotFound` only when that search
/// succeeds and finds nothing, and a search that fails is the error.
pub async fn delete_draft(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    draft_id: &str,
) -> Result<(), ProviderError> {
    let parsed = ImapMessageId::parse(draft_id);
    let mailbox = match (&parsed, placeholder_parts(draft_id)) {
        (Some(id), _) => id.mailbox.as_str(),
        (None, Some((mailbox, _))) => mailbox,
        (None, None) => return Err(ProviderError::NotFound),
    };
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

    // The search tells "gone" from "refused"; `delete_uids` reports a refusal. A placeholder
    // names every copy with its Message-ID, so copies an earlier Rail piled up go too.
    let criteria = match &parsed {
        Some(id) => format!("UID {}", id.uid),
        None => message_id_criteria(placeholder_parts(draft_id).map_or("", |(_, id)| id)),
    };
    let present = checked::uid_search(session, &criteria).await?;
    if present.is_empty() {
        return Err(ProviderError::NotFound);
    }
    let uid_set: Vec<String> = present.iter().map(u32::to_string).collect();
    delete_uids(session, &uid_set.join(",")).await
}

/// The id of a draft that was saved but whose UID could not be read back:
/// `{mailbox}:0:{message-id}`. No UID parses from it; `delete_draft` resolves it.
fn placeholder_id(mailbox: &str, message_id: &str) -> String {
    format!("{mailbox}:0:{message_id}")
}

/// The mailbox and Message-ID of a placeholder id (`new_message_id` writes `<uuid@domain>`,
/// so the last `:0:<` is where the Message-ID starts, whatever the mailbox is called).
fn placeholder_parts(draft_id: &str) -> Option<(&str, &str)> {
    let at = draft_id.rfind(":0:<")?;
    Some((&draft_id[..at], &draft_id[at + 3..])).filter(|(mailbox, _)| !mailbox.is_empty())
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
