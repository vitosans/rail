//! The IMAP half of a two-phase send: filing the Sent copy after the SMTP relay accepted the
//! message, and looking a message up in Sent before it is sent again. The relay half is
//! `smtp.rs`; the provider (`mod.rs`) and the outbox worker put the two together.

use async_imap::Session;

use super::client::{ImapStream, classify_imap_error};
use super::drafts::find_draft;
use crate::provider::gmail::mime::build;
use crate::provider::{OutgoingMail, ProviderError, RemoteId};

/// Appends the outgoing message bytes into the configured Sent mailbox with the `\Seen` flag.
pub async fn append_to_sent(
    session: &mut Session<ImapStream>,
    sent_mailbox: &str,
    mail: &OutgoingMail,
) -> Result<Option<RemoteId>, ProviderError> {
    let raw_bytes = build(&mail.outgoing)?;

    session
        .append(sent_mailbox, Some("(\\Seen)"), None, &raw_bytes)
        .await
        .map_err(|e| classify_imap_error(&e))?;

    let found_id = find_draft(session, sent_mailbox, &mail.outgoing.message_id)
        .await
        .ok()
        .flatten();

    Ok(found_id)
}

/// Checks whether the provider's Sent mailbox already contains the message by its Message-ID.
pub async fn check_sent_already(
    session: &mut Session<ImapStream>,
    sent_mailbox: &str,
    message_id: &str,
) -> Result<bool, ProviderError> {
    match find_draft(session, sent_mailbox, message_id).await? {
        Some(_) => Ok(true),
        None => Ok(false),
    }
}

/// How long the one Sent lookup after an unconfirmed submission may take, from connecting to
/// the search's answer.
pub(super) const SENT_LOOKUP_TIMEOUT: std::time::Duration = super::client::IMAP_TIMEOUT;

/// True only when `lookup` found the message within `limit`. A lookup that fails, or a
/// server that stops answering part-way, confirms nothing.
pub(super) async fn confirmed_in_sent(
    lookup: impl Future<Output = Result<bool, ProviderError>>,
    limit: std::time::Duration,
) -> bool {
    matches!(tokio::time::timeout(limit, lookup).await, Ok(Ok(true)))
}
