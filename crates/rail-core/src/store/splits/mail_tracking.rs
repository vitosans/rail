//! A retained projection can miss ordinary writes between grants. The singleton records
//! whether its checkpoint is reusable, or a bounded scan must recheck the prepared inputs.

use rusqlite::{Connection, OptionalExtension, Transaction};

use super::types::StoreResult;

const UNTRACKED: i64 = 0;
const TRACKED: i64 = 1;
const REVALIDATING: i64 = 2;

fn tracking(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    // Ordinary mail readers can also encounter the storage-only foundation.
    if !conn
        .prepare_cached(
            "SELECT 1 FROM pragma_table_info('rail_split_schema','main') WHERE name='product_layout'",
        )?
        .exists([])?
    {
        return Ok(None);
    }
    conn.query_row(
        "SELECT tracking FROM rail_split_schema WHERE version=1 AND product_layout=1",
        [],
        |row| row.get(0),
    )
    .optional()
}

pub(crate) fn mail_tracking_observed(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(matches!(tracking(conn)?, Some(TRACKED | REVALIDATING)))
}

/// Called once, in the same transaction as the first unwatched mail edit.
pub(crate) fn invalidate_mail_tracking(conn: &Connection) -> rusqlite::Result<()> {
    if mail_tracking_observed(conn)? {
        conn.execute(
            "UPDATE rail_split_schema SET tracking=?1,recheck_accounts=NULL WHERE version=1 AND product_layout=1",
            [UNTRACKED],
        )?;
    }
    Ok(())
}

/// A new grant can resume an untouched interrupted rebuild. Unobserved edits require
/// restarting even a matching rebuild: its cursor may have passed the changed thread.
pub(super) fn resume_mail_tracking(tx: &Transaction<'_>) -> StoreResult<()> {
    if tracking(tx)? == Some(UNTRACKED) {
        let retained: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM split_reconcile_state)
             OR EXISTS(SELECT 1 FROM split_thread_state)",
            [],
            |row| row.get(0),
        )?;
        if retained {
            start_revalidation(tx, None)?;
        } else {
            tx.execute(
                "UPDATE rail_split_schema SET tracking=?1 WHERE version=1 AND product_layout=1",
                [TRACKED],
            )?;
        }
    }
    Ok(())
}

pub(super) fn include_new_accounts(tx: &Transaction<'_>, accounts: &[i64]) -> StoreResult<()> {
    if tracking(tx)?.is_none() {
        return Ok(());
    }
    let added: String = tx.query_row(
        "SELECT json_group_array(p.value) FROM json_each(?1) p WHERE NOT EXISTS
         (SELECT 1 FROM split_accounts a WHERE a.account_id=p.value)",
        [serde_json::to_string(accounts)?],
        |row| row.get(0),
    )?;
    if added != "[]" {
        // Preserve unfinished account checks across supersession. A full check after
        // unobserved writes already covers the expanded scope.
        let scope: Option<String> = tx.query_row(
            "SELECT CASE WHEN tracking=?1 AND recheck_accounts IS NULL THEN NULL
             ELSE (SELECT json_group_array(value) FROM (
                SELECT value FROM json_each(recheck_accounts) UNION SELECT value FROM json_each(?2)
             )) END FROM rail_split_schema WHERE version=1 AND product_layout=1",
            rusqlite::params![REVALIDATING, added],
            |row| row.get(0),
        )?;
        start_revalidation(tx, scope.as_deref())?;
    }
    Ok(())
}

fn start_revalidation(tx: &Transaction<'_>, scope: Option<&str>) -> StoreResult<()> {
    super::lifecycle::suspend_projection(tx)?;
    tx.execute(
        "UPDATE rail_split_schema SET tracking=?1,recheck_accounts=?2 WHERE version=1 AND product_layout=1",
        rusqlite::params![REVALIDATING, scope],
    )?;
    Ok(())
}

/// An ordinary writer can invalidate a staged page after its cursor has advanced. Resume
/// the same bounded rebuild at the first thread before exposing any of its memberships.
pub(super) fn restart_if_invalidated(tx: &Transaction<'_>) -> StoreResult<bool> {
    if tracking(tx)? != Some(UNTRACKED) {
        return Ok(false);
    }
    tx.execute("UPDATE split_runtime SET ready=0 WHERE singleton=1", [])?;
    tx.execute(
        "UPDATE split_reconcile_state SET phase='scan',cursor=NULL,published=0
        WHERE singleton=1",
        [],
    )?;
    tx.execute(
        "UPDATE rail_split_schema SET tracking=?1,recheck_accounts=NULL WHERE version=1 AND product_layout=1",
        [REVALIDATING],
    )?;
    super::common::bump_view(tx)?;
    Ok(true)
}

pub(super) fn finish(conn: &Connection, ready: bool) -> rusqlite::Result<()> {
    if let Some(previous) = tracking(conn)? {
        let next = if ready { TRACKED } else { UNTRACKED };
        if previous != next {
            conn.execute(
                "UPDATE rail_split_schema SET tracking=?1,recheck_accounts=NULL WHERE version=1 AND product_layout=1",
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
              JOIN split_accounts a ON a.account_id=t.account_id CROSS JOIN rail_split_schema s
              WHERE s.recheck_accounts IS NULL OR a.account_id IN (SELECT value FROM json_each(s.recheck_accounts))";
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
