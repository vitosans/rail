//! Thread rollups, recomputed only for the threads a batch touched: counts,
//! flags, the newest receive time, the earliest message's subject and the distinct senders.

use std::collections::BTreeSet;

use rusqlite::{Statement, Transaction, params};

use super::StoreError;
use crate::provider::Mailbox;

const MAX_PARTICIPANTS: usize = 10;

const THREAD_MESSAGES: &str = "SELECT m.from_json, m.is_read, m.is_starred, m.internal_date,
    m.subject, EXISTS (SELECT 1 FROM attachments a WHERE a.message_id = m.id)
  FROM messages m WHERE m.thread_id = ?1 ORDER BY m.internal_date";

const UPDATE_ROLLUP: &str = "UPDATE threads SET
    message_count = ?2,
    unread_count = ?3,
    is_starred = ?4,
    has_attachments = ?5,
    last_date = max(?6, COALESCE((SELECT s.woken_at FROM snoozes s JOIN threads w
                                  ON w.account_id = s.account_id AND w.remote_id = s.thread_remote
                                  WHERE w.id = ?1 AND s.woken_at IS NOT NULL), 0)),
    subject = ?7,
    participants = ?8
  WHERE id = ?1";

struct ThreadRollup {
    message_count: i64,
    unread_count: i64,
    is_starred: bool,
    has_attachments: bool,
    last_date: i64,
    subject: String,
    participants: String,
}

/// Recompute rollups for every thread in `threads`, deleting those left with zero messages
/// (along with their snoozes). Returns the deleted thread ids.
pub(super) fn refresh(
    tx: &Transaction,
    threads: &BTreeSet<i64>,
) -> Result<BTreeSet<i64>, StoreError> {
    if threads.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut query = tx.prepare_cached(THREAD_MESSAGES)?;
    let mut update = tx.prepare_cached(UPDATE_ROLLUP)?;
    // Remove a mail-less thread's snooze before the provider's thread id can be reused.
    let mut delete_snooze = tx.prepare_cached(
        "DELETE FROM snoozes WHERE (account_id, thread_remote) IN
           (SELECT account_id, remote_id FROM threads WHERE id = ?1)",
    )?;
    let mut delete_thread = tx.prepare_cached("DELETE FROM threads WHERE id = ?1")?;
    let mut deleted = BTreeSet::new();
    for &thread in threads {
        match summarize(&mut query, thread)? {
            Some(r) => {
                update.execute(params![
                    thread,
                    r.message_count,
                    r.unread_count,
                    r.is_starred,
                    r.has_attachments,
                    r.last_date,
                    r.subject,
                    r.participants,
                ])?;
            }
            None => {
                delete_snooze.execute([thread])?;
                delete_thread.execute([thread])?;
                deleted.insert(thread);
            }
        }
    }
    Ok(deleted)
}

/// Read every message of `thread` once and compute its rollup; `None` when none remain.
fn summarize(stmt: &mut Statement<'_>, thread: i64) -> Result<Option<ThreadRollup>, StoreError> {
    let mut count = 0_i64;
    let mut unread = 0_i64;
    let mut starred = false;
    let mut has_attachments = false;
    let mut max_internal: Option<i64> = None;
    let mut subject: Option<String> = None;
    let mut seen: Vec<Mailbox> = Vec::new();
    let rows = stmt.query_map(params![thread], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, bool>(1)?,
            r.get::<_, bool>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, bool>(5)?,
        ))
    })?;
    for row in rows {
        let (from_json, is_read, is_starred, internal_date, msg_subject, has_att) = row?;
        count += 1;
        if !is_read {
            unread += 1;
        }
        starred |= is_starred;
        has_attachments |= has_att;
        max_internal = Some(max_internal.map_or(internal_date, |m| m.max(internal_date)));
        if subject.is_none() {
            subject = Some(msg_subject);
        }
        collect_senders(&from_json, &mut seen);
    }
    if count == 0 {
        return Ok(None);
    }
    Ok(Some(ThreadRollup {
        message_count: count,
        unread_count: unread,
        is_starred: starred,
        has_attachments,
        last_date: max_internal.unwrap_or(0) / 1000,
        subject: subject.unwrap_or_default(),
        participants: serde_json::to_string(&seen).unwrap_or_else(|_| "[]".to_string()),
    }))
}

fn collect_senders(from_json: &str, seen: &mut Vec<Mailbox>) {
    if seen.len() >= MAX_PARTICIPANTS {
        return;
    }
    // Rows the writer wrote from `Mailbox` lists; an unreadable one adds no one.
    let senders: Vec<Mailbox> = serde_json::from_str(from_json).unwrap_or_default();
    for sender in senders {
        if seen.len() >= MAX_PARTICIPANTS {
            break;
        }
        let known = seen
            .iter()
            .any(|p| p.address.eq_ignore_ascii_case(&sender.address));
        if !known {
            seen.push(sender);
        }
    }
}
