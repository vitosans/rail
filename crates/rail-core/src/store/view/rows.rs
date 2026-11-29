//! Decode thread-list rows and the optional split identity carried by list and detail queries.

use std::sync::LazyLock;

use super::{StoreError, ThreadKey, ThreadRow, mailboxes};

// A definition rebuild changes memberships, not the identity of an existing thread.
// The action's separate read transaction checks readiness and eligibility before use.
static THREAD_REFERENCE: LazyLock<String> = LazyLock::new(|| {
    let current = crate::store::splits::current_sql("active");
    format!(
        "(SELECT CASE WHEN typeof(a.address)='text' AND typeof(t.remote_id)='text'
        AND typeof(s.incarnation)='text' THEN
        json_object('account_id',t.account_id,'account_address',a.address,
        'thread_id',t.id,'remote_thread_id',t.remote_id,'incarnation',s.incarnation) END
     FROM split_thread_state s JOIN split_accounts active ON active.account_id=t.account_id
     JOIN accounts a ON a.id=active.account_id
     JOIN split_runtime r ON r.singleton=1
     WHERE s.thread_id=t.id AND r.enabled=1 AND {current})"
    )
});

/// Select the columns for this read snapshot before preparing its statement.
/// SQLite resolves table names at prepare time, including those in unused CASE arms.
pub(in crate::store) fn thread_reference(
    conn: &rusqlite::Connection,
) -> Result<&'static str, StoreError> {
    Ok(if split_reads_enabled(conn)? {
        &THREAD_REFERENCE
    } else {
        "NULL"
    })
}

pub(super) fn split_reads_enabled(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    Ok(crate::store::migrations::splits_installed(conn)?
        && conn
            .prepare_cached("SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1")?
            .exists([])?)
}

pub(super) fn thread_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadRow> {
    let participants: String = r.get(4)?;
    Ok(ThreadRow {
        split_ref: read_thread_reference(r, 9)?,
        key: ThreadKey {
            thread_id: r.get(0)?,
            last_date: r.get(1)?,
        },
        account_id: r.get(2)?,
        subject: r.get(3)?,
        participants: mailboxes(&participants),
        message_count: u32::try_from(r.get::<_, i64>(5)?).unwrap_or(u32::MAX),
        unread_count: u32::try_from(r.get::<_, i64>(6)?).unwrap_or(u32::MAX),
        starred: r.get(7)?,
        has_attachments: r.get(8)?,
    })
}

pub(in crate::store) fn read_thread_reference(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<crate::splits::ThreadRef>> {
    // Optional split metadata cannot hide ordinary mail. Keep actual SQL failures,
    // but make a malformed identity unavailable to actions instead of recreating it.
    Ok(match row.get_ref(column)? {
        rusqlite::types::ValueRef::Text(bytes) => serde_json::from_slice(bytes).ok(),
        _ => None,
    })
}
