use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::types::StoreResult;
use crate::splits::{LeaseToken, MailEvidence, ThreadRef};

/// The caller is on an account-scoped writer or read snapshot. Schema fixtures
/// intentionally stop before this optional cache was introduced.
pub(crate) fn for_thread(conn: &Connection, thread: &ThreadRef) -> StoreResult<MailEvidence> {
    Ok(cached(conn, thread)?.unwrap_or_default())
}

pub(super) fn cached(conn: &Connection, thread: &ThreadRef) -> StoreResult<Option<MailEvidence>> {
    #[cfg(any(test, feature = "test-gates"))]
    if crate::store::migrations::split_layout_version(conn)? < 19 {
        return Ok(None);
    }
    let encoded = conn
        .prepare_cached(
            "SELECT s.mail_evidence FROM split_thread_state s JOIN threads t ON t.id=s.thread_id
         WHERE t.account_id=?1 AND s.thread_id=?2 AND s.incarnation=?3
         AND s.prepared_revision=s.dirty_revision AND s.mail_evidence IS NOT NULL",
        )?
        .query_row(
            params![
                thread.account_id,
                thread.thread_id,
                thread.incarnation.to_string()
            ],
            |r| {
                Ok(r.get_ref(0)?
                    .as_i64()
                    .ok()
                    .and_then(|n| u8::try_from(n).ok())
                    .and_then(MailEvidence::from_code)
                    .unwrap_or_default())
            },
        )
        .optional()?;
    Ok(encoded)
}

/// The split completion has already validated the live lease and the exact
/// input. A later answer for an older version cannot replace today's evidence.
pub(super) fn save(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    value: MailEvidence,
) -> StoreResult<bool> {
    Ok(tx
        .prepare_cached(
            "UPDATE split_thread_state SET mail_evidence=?1 WHERE thread_id=?2 AND incarnation=?3
         AND input_hash=?4 AND dirty_revision=?5 AND prepared_revision=dirty_revision
         AND mail_evidence IS NOT ?1",
        )?
        .execute(params![
            value.code(),
            lease.thread.thread_id,
            lease.thread.incarnation.to_string(),
            lease.input_hash.as_str(),
            lease.dirty_revision
        ])?
        != 0)
}
