//! Mail that left a mailbox. IMAP keeps no log of removals, so Rail lists the UIDs the server
//! still has for the ones the store holds; the held ones it does not name are candidates. A
//! second, independent question (`UID SEARCH UID <candidates>`, with one UID the listing did
//! name) must then agree that none of them exists before any is reported gone. A refused
//! command, a connection that ends, a new UIDVALIDITY at any point, a gap in the listing, a
//! search without an answer or the two answers disagreeing is an error, and then nothing is
//! removed.
//!
//! The listing is skipped while the mailbox cannot have lost mail. A removal lowers `EXISTS`
//! unless new mail arrived too, and new mail raises `UIDNEXT`; so while both equal what they
//! were when a listing last found nothing gone, nothing has gone since.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

use async_imap::Session;
use async_imap::types::Mailbox;

use super::checked;
use super::client::ImapStream;
use super::identity::ImapMessageId;
use super::sync::ImapSyncCursor;
use crate::provider::{ProviderError, RemoteId};

/// UIDs one listing command spans at most, so no answer holds more records than this.
pub(super) const LISTING_SPAN: u32 = 1000;

/// The error of a listing that skipped a message it should have named.
pub(super) const LISTING_GAP: &str =
    "the IMAP server's listing of the mailbox had a gap, so Rail removed nothing";

/// UIDs one confirming search names at most (the one known present included), so no command
/// line grows with the mailbox.
pub(super) const CONFIRM_GROUP: usize = 200;

/// The error of a listing whose missing mail a search could not confirm as gone.
pub(super) const LISTING_UNCONFIRMED: &str = "the IMAP server gave two different answers about what left the mailbox, so Rail removed nothing";

/// What `EXAMINE` said of a mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxState {
    mailbox: String,
    pub(super) uidvalidity: u32,
    exists: u32,
    uid_next: Option<u32>,
}

impl MailboxState {
    /// An answer without a UIDVALIDITY describes no mailbox Rail can compare: an error.
    pub(super) fn of(mailbox: &str, status: &Mailbox) -> Result<Self, ProviderError> {
        Ok(Self {
            mailbox: mailbox.to_string(),
            uidvalidity: checked::uidvalidity(status)?,
            exists: status.exists,
            uid_next: status.uid_next,
        })
    }
}

/// What one account remembers between passes, in memory only (a restarted daemon lists once).
#[derive(Debug, Default)]
pub struct RemovalChecks {
    /// The mailbox as the latest delta found it.
    seen: Option<MailboxState>,
    /// The mailbox as a listing that found nothing gone found it.
    clean: Option<MailboxState>,
}

impl RemovalChecks {
    pub(super) fn saw(&mut self, state: MailboxState) {
        self.seen = Some(state);
    }

    /// False only while the mailbox is as the last clean listing found it. A server that
    /// gives no `UIDNEXT` is listed every time.
    pub(super) fn due(&self) -> bool {
        match (&self.seen, &self.clean) {
            (Some(seen), Some(clean)) => seen != clean || seen.uid_next.is_none(),
            _ => true,
        }
    }

    /// A listing in `state` ended. One that found mail gone is not remembered: the next pass
    /// lists again, since the store may not have removed all of it (an action still waits).
    fn listed(&mut self, state: MailboxState, anything_gone: bool) {
        self.clean = (!anything_gone).then_some(state);
    }
}

/// The prefix of every id of `mailbox` under `uidvalidity`.
pub(super) fn id_prefix(mailbox: &str, uidvalidity: u32) -> String {
    format!("{mailbox}:{uidvalidity}:")
}

/// The id prefix of the cursor's mailbox while a listing is due; `None` skips this pass.
pub(super) fn check_due(checks: &Mutex<RemovalChecks>, cursor: &ImapSyncCursor) -> Option<String> {
    let due = (checks.lock().unwrap_or_else(PoisonError::into_inner)).due();
    if !due {
        let mailbox = logged_kind(&cursor.mailbox);
        tracing::debug!(mailbox, "IMAP removal check: skipped, mailbox unchanged");
    }
    due.then(|| id_prefix(&cursor.mailbox, cursor.uidvalidity))
}

/// A mailbox as the debug lines name it: by kind, since a folder's name is the user's own.
fn logged_kind(mailbox: &str) -> &'static str {
    match mailbox.eq_ignore_ascii_case("INBOX") {
        true => "inbox",
        false => "other",
    }
}

/// Which of `held` the cursor's mailbox no longer has; ids of another mailbox or UIDVALIDITY
/// are not looked at. `checks` remembers a listing that found nothing gone.
pub(super) async fn removed(
    session: &mut Session<ImapStream>,
    checks: &Mutex<RemovalChecks>,
    cursor: &ImapSyncCursor,
    held: &[RemoteId],
) -> Result<Vec<RemoteId>, ProviderError> {
    let held: BTreeSet<u32> = (held.iter())
        .filter_map(|id| ImapMessageId::parse(id))
        .filter(|id| id.mailbox == cursor.mailbox && id.uidvalidity == cursor.uidvalidity)
        .map(|id| id.uid)
        .filter(|uid| *uid > 0)
        .collect();
    let status = checked::examine(session, &cursor.mailbox).await?;
    let state = MailboxState::of(&cursor.mailbox, &status)?;
    if state.uidvalidity != cursor.uidvalidity {
        return Err(ProviderError::CursorExpired);
    }
    let mut present = BTreeSet::new();
    for (low, high) in spans(&held) {
        present.extend(listed(session, cursor.uidvalidity, low, high).await?);
    }
    let missing: Vec<u32> = held.difference(&present).copied().collect();
    let known_present = present.first().copied();
    confirm_gone(session, cursor.uidvalidity, &missing, known_present).await?;
    let gone: Vec<RemoteId> = (missing.iter())
        .map(|uid| ImapMessageId::new(&cursor.mailbox, cursor.uidvalidity, *uid).to_remote_id())
        .collect();
    (checks.lock().unwrap_or_else(PoisonError::into_inner)).listed(state, !gone.is_empty());
    // Counts only: a quiet pass can be confirmed from the log, and no id reaches it.
    tracing::debug!(
        mailbox = logged_kind(&cursor.mailbox),
        held = held.len(),
        listed = present.len(),
        gone = gone.len(),
        "IMAP removal check: listed"
    );
    Ok(gone)
}

/// The listing only names candidates: an answer that ends early with a tagged `OK` leaves
/// mail out and shows no gap. So the server is asked again, another way, whether any of
/// `missing` exists, together with `known_present`, a UID the listing named. The only answer
/// believed is a `SEARCH` response naming exactly that UID: a server that answers "nothing"
/// to everything, or about something else, fails it. When the listing named no UID there is
/// nothing to ask with, and only an explicit empty `SEARCH` response is believed. Anything
/// else means the two answers cannot both be believed, and nothing is removed this pass.
async fn confirm_gone(
    session: &mut Session<ImapStream>,
    uidvalidity: u32,
    missing: &[u32],
    known_present: Option<u32>,
) -> Result<(), ProviderError> {
    let expected: BTreeSet<u32> = known_present.into_iter().collect();
    for group in missing.chunks(CONFIRM_GROUP - expected.len()) {
        let set: Vec<String> = (expected.iter().chain(group)).map(u32::to_string).collect();
        let found = checked::uids_present(session, uidvalidity, &set.join(",")).await?;
        if found.map(BTreeSet::from_iter) != Some(expected.clone()) {
            return Err(ProviderError::transient(LISTING_UNCONFIRMED));
        }
    }
    Ok(())
}

/// The UID ranges to list: each begins and ends at a held UID and spans at most
/// `LISTING_SPAN`, so mail Rail does not hold between two held messages far apart costs
/// nothing.
fn spans(held: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut spans: Vec<(u32, u32)> = Vec::new();
    for &uid in held {
        match spans.last_mut() {
            Some((low, high)) if uid - *low < LISTING_SPAN => *high = uid,
            _ => spans.push((uid, uid)),
        }
    }
    spans
}

/// The UIDs the server has in `low..=high`. Messages of one UID range have consecutive
/// sequence numbers; an answer where they are not left a message out (or the mailbox changed
/// under it), and a UID missing from it proves nothing.
async fn listed(
    session: &mut Session<ImapStream>,
    uidvalidity: u32,
    low: u32,
    high: u32,
) -> Result<Vec<u32>, ProviderError> {
    let records = checked::uid_listing(session, uidvalidity, low, high).await?;
    let by_uid: BTreeMap<u32, u32> = (records.into_iter())
        .map(|(sequence, uid)| (uid, sequence))
        .collect();
    let sequences: Vec<u32> = by_uid.values().copied().collect();
    let consecutive = |pair: &[u32]| pair[0].checked_add(1) == Some(pair[1]);
    if !sequences.windows(2).all(consecutive) {
        return Err(ProviderError::transient(LISTING_GAP));
    }
    Ok(by_uid.into_keys().collect())
}
