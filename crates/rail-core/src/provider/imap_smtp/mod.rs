//! Generic IMAP and SMTP provider.

use async_imap::Session;

pub mod actions;
#[cfg(test)]
mod actions_tests;
mod checked;
#[cfg(test)]
mod checked_tests;
pub mod client;
#[cfg(test)]
mod client_tests;
pub mod drafts;
#[cfg(test)]
mod drafts_tests;
pub mod folders;
#[cfg(test)]
mod folders_tests;
pub mod identity;
#[cfg(test)]
mod identity_tests;
pub mod read;
#[cfg(test)]
mod read_tests;
pub mod removals;
#[cfg(test)]
mod removals_tests;
pub mod send;
#[cfg(test)]
mod send_tests;
pub mod smtp;
#[cfg(test)]
pub(crate) mod smtp_tests;
pub mod sync;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;
mod tls_errors;
#[cfg(test)]
mod tls_errors_tests;
mod utf7;
#[cfg(test)]
mod utf7_tests;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use crate::config::model::TlsMode;
use crate::ops::Secret;
use crate::provider::{
    Applied, Body, Change, ChangeSet, EnvelopePage, IdPage, OutgoingMail, PageToken, Profile,
    Provider, ProviderError, RemoteFolder, RemoteId, SavedDraft, SentReceipt, SyncCursor,
    ThreadTarget, Window,
};
use client::{ImapCapabilities, ImapStream, connect_and_login_imap};
use folders::DiscoveredFolders;
use smtp::{SmtpTransport, build_smtp_transport};

/// The error of a send whose submission the SMTP server never confirmed.
pub const UNCONFIRMED_SEND: &str = "the SMTP server did not confirm this message, so it may or may not have been sent. Check your Sent folder or ask the recipient before sending it again";

/// The refusal of a send from an account with no password its SMTP server may be given.
pub const NO_SMTP_PASSWORD: &str = "no SMTP password is stored for this account; the password stored for IMAP only is never sent to the SMTP server. Store one with `rail secrets password <account> --service smtp`";

/// A mail provider that reads via IMAP and sends via SMTP.
#[derive(Clone)]
pub struct ImapSmtpProvider {
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_tls_mode: TlsMode,
    pub username: String,
    pub password: Secret<String>,
    pub smtp_host: String,
    pub smtp_port: Option<u16>,
    pub smtp_tls_mode: TlsMode,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<Secret<String>>,
    pub sent_mailbox_name: Option<String>,
    /// Whether a sent message is appended to the Sent mailbox. False for servers such as
    /// Gmail and iCloud that file their own copy of submitted mail.
    pub append_to_sent: bool,
    pub relay_accepted: Arc<Mutex<HashSet<String>>>,
    /// What the removal check remembers between passes (`removals`).
    pub removal_checks: Arc<Mutex<removals::RemovalChecks>>,
}

impl ImapSmtpProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        imap_host: String,
        imap_port: u16,
        imap_tls_mode: TlsMode,
        username: String,
        password: Secret<String>,
        smtp_host: String,
        smtp_port: Option<u16>,
        smtp_tls_mode: TlsMode,
        smtp_username: Option<String>,
        smtp_password: Option<Secret<String>>,
        sent_mailbox_name: Option<String>,
    ) -> Self {
        Self {
            imap_host,
            imap_port,
            imap_tls_mode,
            username,
            password,
            smtp_host,
            smtp_port,
            smtp_tls_mode,
            smtp_username,
            smtp_password,
            sent_mailbox_name,
            append_to_sent: true,
            relay_accepted: Arc::new(Mutex::new(HashSet::new())),
            removal_checks: Arc::default(),
        }
    }

    pub fn is_relay_accepted(&self, message_id: &str) -> bool {
        self.relay_accepted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(message_id)
    }

    pub fn mark_relay_accepted(&self, message_id: &str) {
        self.relay_accepted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(message_id.to_string());
    }

    async fn connect_imap(&self) -> Result<(Session<ImapStream>, ImapCapabilities), ProviderError> {
        connect_and_login_imap(
            &self.imap_host,
            self.imap_port,
            self.imap_tls_mode,
            &self.username,
            &self.password,
        )
        .await
    }

    /// The SMTP server never confirmed `mail`, so it may or may not be with the recipient.
    /// Only the Sent mailbox can settle that, and only on a server that files its own copy
    /// of what it relays. Found there, the message was sent. Otherwise Rail does not submit
    /// it again by itself (that could deliver it twice): the send ends with an error that
    /// leaves the decision to the person.
    async fn unconfirmed(
        &self,
        mail: &OutgoingMail,
        cause: ProviderError,
    ) -> Result<SentReceipt, ProviderError> {
        if send::confirmed_in_sent(self.sent_already(mail), send::SENT_LOOKUP_TIMEOUT).await {
            return Ok(SentReceipt {
                message_id: Some(mail.outgoing.message_id.clone()),
                thread_id: None,
            });
        }
        let error = ProviderError::permanent(UNCONFIRMED_SEND);
        Err(match cause.detail() {
            Some(detail) => error.with_detail(detail.to_string()),
            None => error,
        })
    }

    /// The transport a send uses. An account with no password for SMTP (only an IMAP-only
    /// one is stored) is refused here: it must neither send the IMAP password to the SMTP
    /// server nor try the relay without logging in.
    fn smtp_transport(&self) -> Result<SmtpTransport, ProviderError> {
        if self.smtp_password.is_none() {
            return Err(ProviderError::permanent(NO_SMTP_PASSWORD));
        }
        build_smtp_transport(
            &self.smtp_host,
            self.smtp_port,
            self.smtp_tls_mode,
            self.smtp_username.as_deref(),
            self.smtp_password.as_ref(),
        )
    }

    async fn discover_folders(
        &self,
        session: &mut Session<ImapStream>,
    ) -> Result<DiscoveredFolders, ProviderError> {
        folders::discover_folders(session, self.sent_mailbox_name.as_deref()).await
    }
}

#[async_trait::async_trait]
impl Provider for ImapSmtpProvider {
    async fn folders(&self) -> Result<Vec<RemoteFolder>, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        let discovered = self.discover_folders(&mut session).await?;
        Ok(discovered.folders)
    }

    async fn profile(&self) -> Result<Profile, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        let status = session
            .examine("INBOX")
            .await
            .map_err(|e| client::classify_imap_error(&e))?;
        let uidvalidity = status.uid_validity.unwrap_or(0);
        let exists = status.exists as u64;
        let last_uid = status.uid_next.unwrap_or(1).saturating_sub(1);
        let cursor = sync::ImapSyncCursor::new("INBOX", uidvalidity, last_uid).to_sync_cursor();
        Ok(Profile {
            cursor,
            messages_total: Some(exists),
        })
    }

    async fn list(
        &self,
        window: &Window,
        page: Option<&PageToken>,
    ) -> Result<IdPage, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        read::list_messages(&mut session, "INBOX", window, page, self.list_page_size()).await
    }

    fn list_page_size(&self) -> usize {
        100
    }

    fn backfills_by_delta(&self) -> bool {
        false
    }

    async fn changes(&self, cursor: &SyncCursor) -> Result<ChangeSet, ProviderError> {
        if sync::ImapSyncCursor::parse(cursor).is_none() {
            return Err(ProviderError::CursorExpired);
        }
        let (mut session, _) = self.connect_imap().await?;
        let page_size = self.list_page_size();
        sync::sync_changes_for(&mut session, &self.removal_checks, cursor, page_size).await
    }

    fn removal_check(&self, cursor: &SyncCursor) -> Option<String> {
        let parsed = sync::ImapSyncCursor::parse(cursor)?;
        let checks = self.removal_checks.lock();
        let due = checks.unwrap_or_else(PoisonError::into_inner).due();
        due.then(|| removals::id_prefix(&parsed.mailbox, parsed.uidvalidity))
    }

    async fn removed(
        &self,
        cursor: &SyncCursor,
        held: &[RemoteId],
    ) -> Result<Vec<RemoteId>, ProviderError> {
        let parsed = sync::ImapSyncCursor::parse(cursor).ok_or(ProviderError::CursorExpired)?;
        let (mut session, _) = self.connect_imap().await?;
        removals::removed(&mut session, &self.removal_checks, &parsed, held).await
    }

    async fn body(&self, id: &str) -> Result<Body, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        read::fetch_body(&mut session, &id.to_string()).await
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<RemoteId>, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        read::search_messages(&mut session, "INBOX", query, limit).await
    }

    async fn envelopes(&self, ids: &[RemoteId]) -> Result<EnvelopePage, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        read::fetch_listed_envelopes(&mut session, ids).await
    }

    async fn apply(&self, threads: &[ThreadTarget], change: &Change) -> Result<(), ProviderError> {
        self.apply_with_moves(threads, change).await.result
    }

    async fn apply_with_moves(&self, threads: &[ThreadTarget], change: &Change) -> Applied {
        let (mut session, caps) = match self.connect_imap().await {
            Ok(connected) => connected,
            Err(error) => return Applied::failed(error),
        };
        let discovered = match self.discover_folders(&mut session).await {
            Ok(discovered) => discovered,
            Err(error) => return Applied::failed(error),
        };
        actions::apply_change(&mut session, &caps, &discovered, threads, change).await
    }

    async fn send(&self, mail: &OutgoingMail) -> Result<SentReceipt, ProviderError> {
        let receipt = if self.is_relay_accepted(&mail.outgoing.message_id) {
            SentReceipt {
                message_id: Some(mail.outgoing.message_id.clone()),
                thread_id: None,
            }
        } else {
            let receipt = self.relay_send(mail).await?;
            self.mark_relay_accepted(&mail.outgoing.message_id);
            receipt
        };
        self.finish_send(mail, receipt).await
    }

    fn two_phase_send(&self) -> bool {
        true
    }

    async fn relay_send(&self, mail: &OutgoingMail) -> Result<SentReceipt, ProviderError> {
        let msg_id = &mail.outgoing.message_id;
        if self.is_relay_accepted(msg_id) {
            return Ok(SentReceipt {
                message_id: Some(msg_id.clone()),
                thread_id: None,
            });
        }
        let transport = self.smtp_transport()?;
        let receipt = match smtp::send_smtp(&transport, mail).await {
            Ok(receipt) => receipt,
            Err(smtp::SendFailure::NotSubmitted(error)) => return Err(error),
            Err(smtp::SendFailure::Unconfirmed(cause)) => self.unconfirmed(mail, cause).await?,
        };
        self.mark_relay_accepted(msg_id);
        Ok(receipt)
    }

    async fn finish_send(
        &self,
        mail: &OutgoingMail,
        receipt: SentReceipt,
    ) -> Result<SentReceipt, ProviderError> {
        let msg_id = &mail.outgoing.message_id;
        if !self.append_to_sent {
            self.relay_accepted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(msg_id);
            return Ok(receipt);
        }
        let appended = async {
            let (mut session, _) = self.connect_imap().await?;
            let discovered = self.discover_folders(&mut session).await?;
            let sent_mailbox = discovered.sent_mailbox_name().to_string();
            send::append_to_sent(&mut session, &sent_mailbox, mail).await
        }
        .await;
        self.relay_accepted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(msg_id);
        match appended {
            Ok(sent_id) => {
                let mut final_receipt = receipt;
                if sent_id.is_some() {
                    final_receipt.message_id = sent_id;
                }
                Ok(final_receipt)
            }
            Err(err) => {
                tracing::warn!(
                    message_id = %msg_id,
                    error = %err,
                    "SMTP relay accepted message, but IMAP Sent append failed"
                );
                // SMTP has accepted: this is not a send failure. The recipient has the mail.
                Ok(receipt)
            }
        }
    }

    async fn draft_save(&self, mail: &OutgoingMail) -> Result<SavedDraft, ProviderError> {
        let (mut session, caps) = self.connect_imap().await?;
        let discovered = self.discover_folders(&mut session).await?;
        let drafts_mailbox = discovered.drafts_mailbox_name();
        drafts::save_draft(&mut session, &caps, drafts_mailbox, mail).await
    }

    async fn sent_already(&self, mail: &OutgoingMail) -> Result<bool, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        let discovered = self.discover_folders(&mut session).await?;
        let sent_mailbox = discovered.sent_mailbox_name();
        send::check_sent_already(&mut session, sent_mailbox, &mail.outgoing.message_id).await
    }

    fn send_consumes_draft(&self) -> bool {
        false
    }

    fn forward_carries_originals(&self) -> bool {
        false
    }

    async fn attachment(&self, message: &RemoteId, part: &str) -> Result<Vec<u8>, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        read::fetch_attachment(&mut session, message, part).await
    }

    async fn draft_delete(&self, draft_id: &str) -> Result<(), ProviderError> {
        let (mut session, caps) = self.connect_imap().await?;
        let sent = self.sent_mailbox_name.as_deref();
        drafts::delete_draft_in_account(&mut session, &caps, sent, draft_id).await
    }

    async fn draft_find(&self, message_id: &str) -> Result<Option<RemoteId>, ProviderError> {
        let (mut session, _) = self.connect_imap().await?;
        let discovered = self.discover_folders(&mut session).await?;
        let drafts_mailbox = discovered.drafts_mailbox_name();
        drafts::find_draft(&mut session, drafts_mailbox, message_id).await
    }
}
