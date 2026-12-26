//! UID range backfill, delta sync loops, and IDLE/bounded polling for IMAP.

use std::collections::HashSet;
use std::time::Duration;

use async_imap::Session;
use async_imap::types::Flag;
use futures_util::StreamExt;

use super::client::{ImapStream, classify_imap_error};
use super::identity::ImapMessageId;
use super::read::fetch_envelopes;
use crate::provider::{ChangeSet, ProviderError, Relabel, RemoteId, SyncCursor};

/// Parsed representation of an IMAP sync cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapSyncCursor {
    pub mailbox: String,
    pub uidvalidity: u32,
    pub last_uid: u32,
}

impl ImapSyncCursor {
    pub fn new(mailbox: impl Into<String>, uidvalidity: u32, last_uid: u32) -> Self {
        Self {
            mailbox: mailbox.into(),
            uidvalidity,
            last_uid,
        }
    }

    /// Formats as standard `SyncCursor`: `{mailbox}:{uidvalidity}:{last_uid}`.
    pub fn to_sync_cursor(&self) -> SyncCursor {
        SyncCursor(format!(
            "{}:{}:{}",
            self.mailbox, self.uidvalidity, self.last_uid
        ))
    }

    /// Parses a `SyncCursor` into its mailbox, uidvalidity, and last seen UID.
    pub fn parse(cursor: &SyncCursor) -> Option<Self> {
        let mut parts = cursor.0.rsplitn(3, ':');
        let last_uid = parts.next()?.parse().ok()?;
        let uidvalidity = parts.next()?.parse().ok()?;
        let mailbox = parts.next()?;
        if mailbox.is_empty() {
            return None;
        }
        Some(Self {
            mailbox: mailbox.to_string(),
            uidvalidity,
            last_uid,
        })
    }
}

/// Discovers changes in a mailbox since the provided sync cursor.
pub async fn sync_changes(
    session: &mut Session<ImapStream>,
    cursor: &SyncCursor,
    page_size: usize,
) -> Result<ChangeSet, ProviderError> {
    let parsed = ImapSyncCursor::parse(cursor).ok_or(ProviderError::CursorExpired)?;
    let examine_status = session
        .examine(&parsed.mailbox)
        .await
        .map_err(|e| classify_imap_error(&e))?;

    let current_uidvalidity = examine_status.uid_validity.unwrap_or(0);
    if current_uidvalidity != parsed.uidvalidity {
        return Err(ProviderError::CursorExpired);
    }

    let (added, next_uid, more) = fetch_new_messages(session, &parsed, page_size).await?;
    let relabeled = fetch_flag_updates(session, &parsed).await?;

    let next_cursor = ImapSyncCursor::new(&parsed.mailbox, parsed.uidvalidity, next_uid);

    Ok(ChangeSet {
        added: added.envelopes,
        deleted: Vec::new(),
        relabeled,
        skipped: added.skipped,
        cursor: next_cursor.to_sync_cursor(),
        more,
    })
}

/// The UIDs above the cursor, ascending. (`UID n:*` always names the last message, even
/// when its UID is below `n`, hence the filter.)
async fn uids_after_cursor(
    session: &mut Session<ImapStream>,
    parsed: &ImapSyncCursor,
) -> Result<Vec<u32>, ProviderError> {
    let query = if parsed.last_uid > 0 {
        format!("UID {}:*", parsed.last_uid.saturating_add(1))
    } else {
        "ALL".to_string()
    };
    let found = session
        .uid_search(&query)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    let mut uids: Vec<u32> = (found.into_iter())
        .filter(|&uid| uid > parsed.last_uid)
        .collect();
    uids.sort_unstable();
    Ok(uids)
}

/// One page of new mail: its envelopes, the UID the cursor may move to, and whether to ask
/// again at once.
async fn fetch_new_messages(
    session: &mut Session<ImapStream>,
    parsed: &ImapSyncCursor,
    page_size: usize,
) -> Result<(crate::provider::EnvelopePage, u32, bool), ProviderError> {
    let new_uids = uids_after_cursor(session, parsed).await?;
    let truncated = new_uids.len() > page_size;
    let page_uids = &new_uids[..new_uids.len().min(page_size)];
    if page_uids.is_empty() {
        let nothing = crate::provider::EnvelopePage::default();
        return Ok((nothing, parsed.last_uid, false));
    }
    let ids: Vec<RemoteId> = page_uids
        .iter()
        .map(|&uid| ImapMessageId::new(&parsed.mailbox, parsed.uidvalidity, uid).to_remote_id())
        .collect();

    let envelopes = fetch_envelopes(session, &ids).await?;
    let received: HashSet<u32> = (envelopes.envelopes.iter())
        .filter_map(|e| ImapMessageId::parse(&e.remote_id).map(|id| id.uid))
        .collect();
    let next_uid = contiguous_through(parsed.last_uid, page_uids, &received);
    let missing = page_uids
        .iter()
        .filter(|uid| !received.contains(uid))
        .count();
    if missing > 0 {
        tracing::warn!(
            asked = page_uids.len(),
            missing,
            "an IMAP fetch did not return every message asked for; the cursor stops before the first missing one"
        );
    }
    // More is owed when the page was cut short or has a hole, but only ask at once after
    // progress: a message the server lists and never sends must not be asked for in a loop.
    let more = (truncated || missing > 0) && next_uid > parsed.last_uid;
    Ok((envelopes, next_uid, more))
}

/// The UID the cursor may move to after a page: the last one such that it and every UID
/// asked for before it arrived. A UID missing from the middle keeps the cursor before it, so
/// the next pass asks again (and no longer lists it, if it was expunged meanwhile). Moving to
/// the highest UID received would skip the missing one for good.
fn contiguous_through(last_uid: u32, asked: &[u32], received: &HashSet<u32>) -> u32 {
    asked
        .iter()
        .take_while(|uid| received.contains(uid))
        .last()
        .copied()
        .unwrap_or(last_uid)
}

async fn fetch_flag_updates(
    session: &mut Session<ImapStream>,
    parsed: &ImapSyncCursor,
) -> Result<Vec<Relabel>, ProviderError> {
    if parsed.last_uid == 0 {
        return Ok(Vec::new());
    }

    let start_uid = parsed.last_uid.saturating_sub(500).max(1);
    let query = format!("{start_uid}:{}", parsed.last_uid);

    let mut relabels = Vec::new();
    let mut stream = session
        .uid_fetch(&query, "(FLAGS)")
        .await
        .map_err(|e| classify_imap_error(&e))?;

    while let Some(fetch_result) = stream.next().await {
        let fetch = fetch_result.map_err(|e| classify_imap_error(&e))?;
        let Some(uid) = fetch.uid else { continue };
        if uid > parsed.last_uid {
            continue;
        }

        let mut is_read = false;
        let mut is_starred = false;
        for flag in fetch.flags() {
            match flag {
                Flag::Seen => is_read = true,
                Flag::Flagged => is_starred = true,
                _ => {}
            }
        }

        let remote_id = ImapMessageId::new(&parsed.mailbox, parsed.uidvalidity, uid).to_remote_id();
        relabels.push(Relabel {
            remote_id,
            read: Some(is_read),
            starred: Some(is_starred),
            ..Relabel::default()
        });
    }

    Ok(relabels)
}

/// Waits for mailbox updates using IMAP IDLE when supported, or sleeps for `poll_interval`.
pub async fn idle_wait(
    session: Session<ImapStream>,
    idle_supported: bool,
    poll_interval: Duration,
) -> Result<Session<ImapStream>, ProviderError> {
    if !idle_supported {
        tokio::time::sleep(poll_interval).await;
        return Ok(session);
    }

    let mut idle = session.idle();
    let (fut, _stop) = idle.wait_with_timeout(poll_interval);
    let _ = fut.await;
    let session = idle.done().await.map_err(|e| classify_imap_error(&e))?;
    Ok(session)
}
