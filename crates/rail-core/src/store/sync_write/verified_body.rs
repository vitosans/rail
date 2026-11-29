use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, Transaction, params};

use crate::provider::Body;
use crate::store::StoreError;

/// A current body fetch establishes provenance for hosted sorting. Old caches
/// do not record the source MIME part or the provider that wrote each message.
pub(super) fn store_verified(
    tx: &Transaction<'_>,
    account: i64,
    remote: &str,
    body: &Body,
    now: i64,
    touched: &mut BTreeSet<i64>,
    semantic: &mut BTreeSet<i64>,
) -> Result<(), StoreError> {
    let previous: Option<(i64, i64, bool)> = tx
        .query_row(
            "SELECT m.id, m.thread_id,
                    m.body_text IS NOT ?3 OR m.body_fetched_at IS NULL OR v.message_id IS NULL
             FROM messages m LEFT JOIN split_verified_bodies v ON v.message_id = m.id
             WHERE m.account_id = ?1 AND m.remote_id = ?2",
            params![account, remote, body.text],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((id, thread, changed)) = previous else {
        return Ok(());
    };
    super::store_body(tx, account, remote, body, now, touched)?;
    // The body update invalidated the old marker. Publish its replacement in
    // the same transaction so readers always see the matching pair.
    tx.execute(
        "INSERT INTO split_verified_bodies(message_id) VALUES (?1)",
        [id],
    )?;
    if changed {
        semantic.insert(thread);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
