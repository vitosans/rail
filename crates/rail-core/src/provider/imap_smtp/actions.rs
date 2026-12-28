//! Mail actions for generic IMAP accounts.
//!
//! Applies `Change` (Read, Star, Archive, Trash, Move, Unsnooze) to messages
//! selected by the single-folder scope rule (`actions::scope::touched`).
//! Flag changes execute via `UID STORE`. Moves use the IMAP `MOVE` extension when available;
//! without it they use `UID COPY` followed by `UID STORE +FLAGS (\Deleted)` and `UID EXPUNGE`,
//! which needs UIDPLUS. A plain EXPUNGE could remove another client's deleted mail.
//! Only the originals a `COPYUID` names are removed; without one the tagged `OK` confirms all.
//!
//! Every function here answers with an `Applied`: the ids that changed and whether the change
//! finished. A move that was made is reported even when a later step fails.
//! A `UID COPY` that got no tagged answer may have been made, so it fails for good: sent again
//! it would leave a second copy.

use std::collections::{BTreeMap, BTreeSet};

use async_imap::Session;
use async_imap::imap_proto::rfc4315::UidSetMember;
use async_imap::imap_proto::{Response, ResponseCode, Status};

use super::client::{
    ImapCapabilities, ImapStream, classify_imap_error, delete_uids, quoted, run_checked,
};
use super::folders::DiscoveredFolders;
use super::identity::ImapMessageId;
use crate::actions::scope::touched;
use crate::provider::{Applied, Change, FolderKind, ProviderError, RemoteId, ThreadTarget};

type MoveMap = Vec<(RemoteId, RemoteId)>;

/// What a copy's or a move's answer said of the UIDs it made.
enum CopyUid {
    /// No `COPYUID` at all: the destination keeps no stable UIDs, say.
    Absent,
    /// One Rail cannot read: sets of different sizes, or more UIDs than it asked to move.
    Unusable,
    /// The destination's UIDVALIDITY and each (old UID, new UID).
    Pairs(u32, Vec<(u32, u32)>),
}

impl CopyUid {
    /// This answer, or `earlier` when this one is no answer. One that cannot be read is kept
    /// whatever the other says.
    fn or(self, earlier: Self) -> Self {
        match (self, earlier) {
            (Self::Absent, said) | (said, Self::Absent) => said,
            (Self::Unusable, _) | (_, Self::Unusable) => Self::Unusable,
            (said, _) => said,
        }
    }

    fn pairs(self) -> Option<(u32, Vec<(u32, u32)>)> {
        match self {
            Self::Pairs(uidvalidity, pairs) => Some((uidvalidity, pairs)),
            Self::Absent | Self::Unusable => None,
        }
    }
}

/// The messages one command acts on: UIDs of one mailbox, selected and checked.
struct Source<'a> {
    mailbox: &'a str,
    uidvalidity: u32,
    /// The UIDs, and the same as a sequence set (`4,7,9`).
    wanted: &'a BTreeSet<u32>,
    uids: String,
}

/// Executes a mail action on threads belonging to an IMAP account. Mailboxes are taken in
/// name order and the first failure stops the rest; the moves made up to there are reported
/// with it.
pub async fn apply_change(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    folders: &DiscoveredFolders,
    threads: &[ThreadTarget],
    change: &Change,
) -> Applied {
    if matches!(change, Change::Labels { .. }) {
        return Applied::failed(labels_unsupported());
    }
    let mut moves = Vec::new();
    for ((mailbox, uidvalidity), uids) in by_mailbox(threads, change) {
        let source = Source {
            mailbox: &mailbox,
            uidvalidity,
            wanted: &uids,
            uids: sequence_set(&uids),
        };
        let step = apply_to_mailbox(session, caps, folders, &source, change).await;
        moves.extend(step.moves);
        if step.result.is_err() {
            return Applied {
                moves,
                result: step.result,
            };
        }
    }
    Applied::moved(moves)
}

/// The UIDs the change touches, by mailbox and UIDVALIDITY, in a fixed order.
fn by_mailbox(threads: &[ThreadTarget], change: &Change) -> BTreeMap<(String, u32), BTreeSet<u32>> {
    let mut grouped: BTreeMap<(String, u32), BTreeSet<u32>> = BTreeMap::new();
    for thread in threads {
        for idx in touched(change, &thread.messages) {
            if let Some(parsed) = ImapMessageId::parse(thread.messages[idx].id.as_str()) {
                grouped
                    .entry((parsed.mailbox, parsed.uidvalidity))
                    .or_default()
                    .insert(parsed.uid);
            }
        }
    }
    grouped
}

fn sequence_set<'a>(uids: impl IntoIterator<Item = &'a u32>) -> String {
    let uids: Vec<String> = uids.into_iter().map(u32::to_string).collect();
    uids.join(",")
}

fn labels_unsupported() -> ProviderError {
    ProviderError::permanent(
        "IMAP accounts do not support arbitrary label assignment; use folders instead",
    )
}

async fn apply_to_mailbox(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    folders: &DiscoveredFolders,
    source: &Source<'_>,
    change: &Change,
) -> Applied {
    let status = match super::checked::select(session, source.mailbox).await {
        Ok(status) => status,
        Err(error) => return Applied::failed(error),
    };
    match super::checked::uidvalidity(&status) {
        Ok(now) if now == source.uidvalidity => {}
        Ok(_) => return Applied::failed(ProviderError::CursorExpired),
        Err(error) => return Applied::failed(error),
    }
    match change {
        Change::Read { on } => Applied::unmoved(store_flag(session, source, "\\Seen", *on).await),
        Change::Star { on } => {
            Applied::unmoved(store_flag(session, source, "\\Flagged", *on).await)
        }
        Change::Move { to } => move_uids(session, caps, source, to.as_str()).await,
        Change::Archive => match folders.find_by_kind(FolderKind::Archive) {
            Some(folder) => move_uids(session, caps, source, &folder.remote_id).await,
            None => Applied::failed(ProviderError::permanent(
                "This mailbox has no Archive folder; press m to move.",
            )),
        },
        Change::Trash => match folders.trash_mailbox_name() {
            Some(trash) => move_uids(session, caps, source, trash).await,
            None => Applied::failed(ProviderError::permanent(
                "This mailbox has no Trash folder, so Rail will not delete the mail permanently.",
            )),
        },
        Change::Unsnooze { .. } => move_uids(session, caps, source, "INBOX").await,
        Change::Labels { .. } => Applied::failed(labels_unsupported()),
    }
}

/// Set or clear one flag. The command is status-checked: async-imap's `uid_store` stream
/// stops at the tagged reply without reading it, so a `NO` would pass for success.
async fn store_flag(
    session: &mut Session<ImapStream>,
    source: &Source<'_>,
    flag: &str,
    on: bool,
) -> Result<(), ProviderError> {
    let sign = if on { '+' } else { '-' };
    let command = format!("UID STORE {} {sign}FLAGS.SILENT ({flag})", source.uids);
    run_checked(session, &command).await
}

/// Move the source's messages to `destination`. Mail already there is left alone: a retry
/// after a recorded copy lands here, and copying a mailbox into itself would duplicate it.
async fn move_uids(
    session: &mut Session<ImapStream>,
    caps: &ImapCapabilities,
    source: &Source<'_>,
    destination: &str,
) -> Applied {
    if destination == source.mailbox {
        return Applied::moved(Vec::new());
    }
    let to = match quoted(destination) {
        Ok(to) => to,
        Err(error) => return Applied::failed(error),
    };
    if caps.move_support {
        let command = format!("UID MOVE {} {to}", source.uids);
        return match command_copyuid(session, &command, source.wanted.len()).await {
            Ok(copyuid) => Applied::moved(moves_from_copyuid(source, destination, copyuid.pairs())),
            // Sent again, a move that was made finds its mail gone from the source: no harm.
            Err(Unfinished::Refused(error) | Unfinished::Unknown(error)) => Applied::failed(error),
        };
    }
    if !caps.uidplus_support {
        return Applied::failed(ProviderError::permanent(
            "this IMAP server supports neither MOVE nor UIDPLUS, so Rail cannot move mail safely",
        ));
    }
    copy_then_delete(session, source, destination, &to).await
}

/// `UID COPY` to `to` (the quoted `destination`), then removal of the originals the answer
/// confirms.
async fn copy_then_delete(
    session: &mut Session<ImapStream>,
    source: &Source<'_>,
    destination: &str,
    to: &str,
) -> Applied {
    let command = format!("UID COPY {} {to}", source.uids);
    let copyuid = match command_copyuid(session, &command, source.wanted.len()).await {
        Ok(copyuid) => copyuid,
        Err(Unfinished::Refused(error)) => return Applied::failed(error),
        Err(Unfinished::Unknown(error)) => return Applied::failed(copy_unconfirmed(&error)),
    };
    // The copy exists from here on. Its ids are reported whatever the delete does: a retry
    // that still held the old ids would copy the mail a second time.
    let copied = confirmed(source, copyuid);
    let moves = moves_from_copyuid(source, destination, copied.pairs);
    // Asked before any delete, of the mailbox as the copy left it.
    let rest = rest_is_gone(session, source, &copied.originals).await;
    let mut result = match copied.originals.is_empty() {
        true => Ok(()),
        false => delete_uids(session, &sequence_set(&copied.originals)).await,
    };
    if let Err(error) = &result {
        tracing::warn!(
            code = error.code(),
            "mail was copied to its new mailbox but the original could not be removed"
        );
    }
    if let Err(unconfirmed) = rest {
        // Not retried, whatever the delete said: the server may have copied these all the same.
        tracing::warn!("the IMAP server's COPYUID did not name every message; the rest stay");
        result = Err(unconfirmed);
    }
    Applied { moves, result }
}

/// `Ok` when every original was copied or was no longer there to copy. A `UID COPY` skips a
/// UID the mailbox no longer holds (another client deleted it) and `COPYUID` names the rest,
/// so when it names some and not all, the server is asked which of them it holds. Only an
/// answer naming exactly the confirmed ones is believed: they are known to be there, so a
/// server that finds nothing, or does not answer, proves nothing about the others.
async fn rest_is_gone(
    session: &mut Session<ImapStream>,
    source: &Source<'_>,
    originals: &BTreeSet<u32>,
) -> Result<(), ProviderError> {
    if originals.len() == source.wanted.len() {
        return Ok(());
    }
    let unnamed = || ProviderError::permanent("COPYUID did not name every message of the copy");
    // When all are gone no `COPYUID` is sent at all: one that names none of them is wrong.
    if originals.is_empty() {
        return Err(copy_unconfirmed(&unnamed()));
    }
    let held = super::checked::uids_present(session, source.uidvalidity, &source.uids).await;
    let cause = match held {
        Ok(Some(held)) if BTreeSet::from_iter(held.iter().copied()) == *originals => return Ok(()),
        Ok(_) => unnamed(),
        Err(error) => error,
    };
    Err(copy_unconfirmed(&cause))
}

/// What a copy's answer lets Rail act on.
struct Copied {
    /// The originals to remove.
    originals: BTreeSet<u32>,
    /// The `COPYUID` of those, if the server sent one.
    pairs: Option<(u32, Vec<(u32, u32)>)>,
}

/// The originals a copy's answer confirms. A server with UIDPLUS says in `COPYUID` what it
/// copied; RFC 3501 makes `COPY` all or nothing, but should a server copy only part, only the
/// originals it names (and Rail asked for) are removed. Without a `COPYUID` (the destination
/// keeps no stable UIDs, say) the tagged `OK` is all there is, and it confirms every one. A
/// `COPYUID` Rail cannot read confirms none.
fn confirmed(source: &Source<'_>, copyuid: CopyUid) -> Copied {
    let (uidvalidity, pairs) = match copyuid {
        CopyUid::Pairs(uidvalidity, pairs) => (uidvalidity, pairs),
        CopyUid::Absent | CopyUid::Unusable => {
            let originals = match copyuid {
                CopyUid::Absent => source.wanted.clone(),
                _ => BTreeSet::new(),
            };
            let pairs = None;
            return Copied { originals, pairs };
        }
    };
    let pairs: Vec<(u32, u32)> = (pairs.into_iter())
        .filter(|(old, _)| source.wanted.contains(old))
        .collect();
    Copied {
        originals: pairs.iter().map(|(old, _)| *old).collect(),
        pairs: Some((uidvalidity, pairs)),
    }
}

/// Why a copy or a move gave no result.
enum Unfinished {
    /// The server's tagged answer refused it: nothing was done.
    Refused(ProviderError),
    /// No tagged answer came (silence past the deadline, a lost connection, a `BYE`): the
    /// server may have done it.
    Unknown(ProviderError),
}

/// A copy the server may have made is not sent again: the outbox would repeat it with the
/// same UIDs and leave a second copy. It fails for good and the next sync shows what is there.
fn copy_unconfirmed(cause: &ProviderError) -> ProviderError {
    let error = ProviderError::permanent(
        "the IMAP server did not confirm the copy, so Rail will not repeat it",
    );
    let cause = match cause.detail() {
        Some(detail) => format!("{cause}: {detail}"),
        None => cause.to_string(),
    };
    error.with_detail(cause)
}

fn moves_from_copyuid(
    source: &Source<'_>,
    destination: &str,
    copyuid: Option<(u32, Vec<(u32, u32)>)>,
) -> MoveMap {
    let Some((destination_uidvalidity, pairs)) = copyuid else {
        // The mail moved but the server did not say where to: the stored ids are stale until
        // the next sync of both mailboxes.
        tracing::warn!("the IMAP server moved mail without a usable COPYUID; its ids are stale");
        return Vec::new();
    };
    pairs
        .into_iter()
        .map(|(old, new)| {
            (
                ImapMessageId::new(source.mailbox, source.uidvalidity, old).to_remote_id(),
                ImapMessageId::new(destination, destination_uidvalidity, new).to_remote_id(),
            )
        })
        .collect()
}

/// Runs a command and reads through to its tagged answer, keeping a COPYUID code whether the
/// server sends it on an untagged line or on the tagged one. The tagged status decides: a
/// `NO` after an untagged COPYUID is still a refusal. At most `limit` pairs are accepted.
async fn command_copyuid(
    session: &mut Session<ImapStream>,
    command: &str,
    limit: usize,
) -> Result<CopyUid, Unfinished> {
    let stopped = || {
        Unfinished::Unknown(ProviderError::transient(
            "the IMAP server stopped answering",
        ))
    };
    tokio::time::timeout(
        super::client::IMAP_COMMAND_BUDGET,
        exchange_copyuid(session, command, limit),
    )
    .await
    .map_err(|_| stopped())?
}

async fn exchange_copyuid(
    session: &mut Session<ImapStream>,
    command: &str,
    limit: usize,
) -> Result<CopyUid, Unfinished> {
    let lost = || Unfinished::Unknown(ProviderError::transient("IMAP connection lost"));
    // A write that failed may still have reached the server whole.
    let id = session
        .run_command(command)
        .await
        .map_err(|e| Unfinished::Unknown(classify_imap_error(&e)))?;
    let mut untagged = CopyUid::Absent;
    loop {
        let Some(response) = session.read_response().await.map_err(|e| {
            let error = ProviderError::transient("IMAP network error");
            Unfinished::Unknown(error.with_detail(e.to_string()))
        })?
        else {
            return Err(lost());
        };
        match response.parsed() {
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(lost()),
            Response::Data { outcome, .. } => {
                untagged = copyuid_of(outcome.code.as_ref(), limit).or(untagged);
            }
            Response::Done {
                tag,
                status,
                outcome,
            } if tag == &id => {
                if *status != Status::Ok {
                    let refused = super::client::tagged_refusal(status, outcome);
                    return Err(Unfinished::Refused(refused));
                }
                return Ok(copyuid_of(outcome.code.as_ref(), limit).or(untagged));
            }
            _ => {}
        }
    }
}

fn copyuid_of(code: Option<&ResponseCode<'_>>, limit: usize) -> CopyUid {
    let Some(ResponseCode::CopyUid(uidvalidity, source, destination)) = code else {
        return CopyUid::Absent;
    };
    match (
        expand_uid_set(source, limit),
        expand_uid_set(destination, limit),
    ) {
        (Some(source), Some(destination)) if source.len() == destination.len() => {
            CopyUid::Pairs(*uidvalidity, source.into_iter().zip(destination).collect())
        }
        _ => CopyUid::Unusable,
    }
}

/// The UIDs of a set the server sent, or `None` when it names more than `limit` (Rail asked
/// for that many; a range like `1:4294967295` must not be expanded).
fn expand_uid_set(set: &[UidSetMember], limit: usize) -> Option<Vec<u32>> {
    let mut uids = Vec::new();
    for member in set {
        match member {
            UidSetMember::Uid(uid) => uids.push(*uid),
            UidSetMember::UidRange(range) => {
                let (low, high) = (
                    *range.start().min(range.end()),
                    *range.start().max(range.end()),
                );
                let size = usize::try_from(high - low).ok()?.checked_add(1)?;
                if uids.len().checked_add(size)? > limit {
                    return None;
                }
                uids.extend(low..=high);
            }
        }
        if uids.len() > limit {
            return None;
        }
    }
    Some(uids)
}
