//! A retained projection can miss ordinary writes between grants. The singleton records
//! whether its checkpoint is reusable, or a bounded scan must recheck the prepared inputs.

use rusqlite::{Connection, Transaction};

use super::types::StoreResult;

const UNTRACKED: i64 = 0;
const TRACKED: i64 = 1;
const REVALIDATING: i64 = 2;

fn tracking(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    // Historical test fixtures predate the optional schema and its marker.
    if !conn
        .prepare_cached(
            "SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='rail_split_schema'",
        )?
        .exists([])?
    {
        return Ok(None);
    }
    conn.query_row(
        "SELECT tracking FROM rail_split_schema WHERE version=1",
        [],
        |row| row.get(0),
    )
    .map(Some)
}

pub(crate) fn mail_tracking_observed(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(matches!(tracking(conn)?, Some(TRACKED | REVALIDATING)))
}

/// Called once, in the same transaction as the first unwatched mail edit.
pub(crate) fn invalidate_mail_tracking(conn: &Connection) -> rusqlite::Result<()> {
    if mail_tracking_observed(conn)? {
        conn.execute(
            "UPDATE rail_split_schema SET tracking=?1 WHERE version=1",
            [UNTRACKED],
        )?;
    }
    Ok(())
}

/// A new grant can resume an untouched interrupted rebuild. Unobserved edits require
/// restarting even a matching rebuild: its cursor may have passed the changed thread.
pub(crate) fn resume_mail_tracking(tx: &Transaction<'_>) -> StoreResult<()> {
    if tracking(tx)? == Some(UNTRACKED) {
        start_revalidation(tx)?;
    }
    Ok(())
}

pub(super) fn include_new_accounts(tx: &Transaction<'_>, accounts: &[i64]) -> StoreResult<()> {
    if tracking(tx)?.is_some()
        && tx
            .prepare_cached(
                "SELECT 1 FROM json_each(?1) p WHERE NOT EXISTS
         (SELECT 1 FROM split_accounts a WHERE a.account_id=p.value) LIMIT 1",
            )?
            .exists([serde_json::to_string(accounts)?])?
    {
        // While other accounts were tracked, these may have changed without an input revision.
        start_revalidation(tx)?;
    }
    Ok(())
}

fn start_revalidation(tx: &Transaction<'_>) -> StoreResult<()> {
    super::lifecycle::suspend_projection(tx)?;
    tx.execute(
        "UPDATE rail_split_schema SET tracking=?1 WHERE version=1",
        [REVALIDATING],
    )?;
    Ok(())
}

pub(super) fn finish(conn: &Connection, ready: bool) -> rusqlite::Result<()> {
    if let Some(previous) = tracking(conn)? {
        let next = if ready { TRACKED } else { UNTRACKED };
        if previous != next {
            conn.execute(
                "UPDATE rail_split_schema SET tracking=?1 WHERE version=1",
                [next],
            )?;
        }
    }
    Ok(())
}

pub(super) fn revalidate_page(tx: &Transaction<'_>, ids: &[i64]) -> StoreResult<()> {
    if ids.is_empty() || tracking(tx)? != Some(REVALIDATING) {
        return Ok(());
    }
    // Keep the old hash and predictions. Local preparation compares the canonical bytes
    // and can reuse an existing answer without reserving another hosted request.
    let page = serde_json::to_string(ids)?;
    let consented = "SELECT t.id FROM json_each(?1) p JOIN threads t ON t.id=p.value
              JOIN split_accounts a ON a.account_id=t.account_id";
    tx.execute(
        &format!(
            "UPDATE split_thread_state SET dirty_revision=dirty_revision+1
        WHERE thread_id IN ({consented})
          AND (prepared_revision=dirty_revision OR personal_input_revision=dirty_revision)"
        ),
        [&page],
    )?;
    // A local preparation error has no canonical hash to compare. Retry preparation once.
    tx.execute(
        &format!(
            "UPDATE split_jobs SET state='queued',error_code=NULL
        WHERE thread_id IN ({consented}) AND state='error' AND error_code='input_limited'"
        ),
        [&page],
    )?;
    Ok(())
}
