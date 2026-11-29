//! Thread rollups, recomputed only for the threads a batch touched: counts,
//! flags, the newest receive time, the earliest message's subject and the distinct senders.

use std::collections::BTreeSet;

use rusqlite::{Statement, Transaction, params};

use super::StoreError;
use crate::provider::Mailbox;

const MAX_PARTICIPANTS: usize = 10;

const ROLLUP: &str = "UPDATE threads SET
    message_count = (SELECT count(*) FROM messages WHERE thread_id = ?1),
    unread_count = (SELECT count(*) FROM messages WHERE thread_id = ?1 AND is_read = 0),
    is_starred = EXISTS (SELECT 1 FROM messages WHERE thread_id = ?1 AND is_starred = 1),
    has_attachments = EXISTS (SELECT 1 FROM attachments a JOIN messages m ON m.id = a.message_id
                              WHERE m.thread_id = ?1),
    last_date = max(COALESCE((SELECT max(internal_date) FROM messages WHERE thread_id = ?1), 0) / 1000,
                    COALESCE((SELECT s.woken_at FROM snoozes s JOIN threads w
                              ON w.account_id = s.account_id AND w.remote_id = s.thread_remote
                              WHERE w.id = ?1 AND s.woken_at IS NOT NULL), 0)),
    subject = COALESCE((SELECT subject FROM messages WHERE thread_id = ?1
                        ORDER BY internal_date LIMIT 1), ''),
    participants = ?2
  WHERE id = ?1";

pub(super) fn refresh(tx: &Transaction, threads: &BTreeSet<i64>) -> Result<(), StoreError> {
    if threads.is_empty() {
        return Ok(());
    }
    let mut senders = tx.prepare_cached(
        "SELECT from_json FROM messages WHERE thread_id = ?1 ORDER BY internal_date",
    )?;
    let mut update = tx.prepare_cached(ROLLUP)?;
    // Remove a mail-less thread's snooze before the provider's thread id can be reused.
    let mut delete_snooze = tx.prepare_cached(
        "DELETE FROM snoozes WHERE (account_id, thread_remote) IN
           (SELECT account_id, remote_id FROM threads WHERE id = ?1 AND message_count = 0)",
    )?;
    let mut delete_thread =
        tx.prepare_cached("DELETE FROM threads WHERE id = ?1 AND message_count = 0")?;
    for &thread in threads {
        let participants = participants(&mut senders, thread)?;
        update.execute(params![thread, participants])?;
        delete_snooze.execute([thread])?;
        delete_thread.execute([thread])?;
    }
    Ok(())
}

/// The distinct senders of a thread in date order, at most `MAX_PARTICIPANTS`, as JSON.
fn participants(stmt: &mut Statement<'_>, thread: i64) -> Result<String, StoreError> {
    let mut seen: Vec<Mailbox> = Vec::new();
    for row in stmt.query_map(params![thread], |r| r.get::<_, String>(0))? {
        // Rows the writer wrote from `Mailbox` lists; an unreadable one adds no one.
        let senders: Vec<Mailbox> = serde_json::from_str(&row?).unwrap_or_default();
        for sender in senders {
            let known = seen
                .iter()
                .any(|p| p.address.eq_ignore_ascii_case(&sender.address));
            if !known && seen.len() < MAX_PARTICIPANTS {
                seen.push(sender);
            }
        }
    }
    Ok(serde_json::to_string(&seen).unwrap_or_else(|_| "[]".to_string()))
}
