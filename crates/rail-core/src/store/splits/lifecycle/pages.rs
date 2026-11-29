//! Bounded cursor, cleanup and projection work for a single reconciliation page.

use rusqlite::{Connection, Transaction, params, params_from_iter};

use super::{CONFIGURED_THREAD, Rebuild, checked, dirty_exists, progress};
use crate::store::splits::common::{atomic, runtime};
use crate::store::splits::schema::{ensure_state, refresh_job_with_eligibility};
use crate::store::splits::types::StoreResult;
use crate::store::splits::{
    ReconcilePhase, ReconcileProgress, ReconcileToken, SplitStoreError, personal, view,
};

fn physical_page(conn: &Connection, table: &str, cursor: Option<i64>) -> StoreResult<Vec<i64>> {
    // Callers supply only static table names. A keyset seek bounds examined rows, not matches.
    let filter = if cursor.is_some() {
        "WHERE rowid>?1"
    } else {
        ""
    };
    Ok(conn
        .prepare(&format!(
            "SELECT rowid FROM {table} {filter} ORDER BY rowid LIMIT 100"
        ))?
        .query_map(params_from_iter(cursor), |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?)
}

fn cleanup_source(
    phase: ReconcilePhase,
) -> StoreResult<(&'static str, &'static str, &'static str)> {
    Ok(match phase {
        ReconcilePhase::Rules => (
            "split_rules",
            "",
            "c.account_id NOT IN active OR c.account_id IN retired_accounts OR c.split_id NOT IN definitions OR c.split_id IN retired_definitions",
        ),
        ReconcilePhase::Predictions => (
            "split_predictions",
            "JOIN threads t ON t.id=c.thread_id",
            "t.account_id NOT IN active OR t.account_id IN retired_accounts OR c.split_id NOT IN definitions OR c.split_id IN retired_definitions",
        ),
        ReconcilePhase::Memberships => (
            "split_memberships",
            "JOIN threads t ON t.id=c.thread_id",
            "t.account_id NOT IN active OR t.account_id IN retired_accounts OR c.split_id NOT IN definitions OR c.split_id IN retired_definitions",
        ),
        ReconcilePhase::Jobs => (
            "split_jobs",
            "JOIN threads t ON t.id=c.thread_id",
            "t.account_id NOT IN active OR t.account_id IN retired_accounts",
        ),
        ReconcilePhase::Threads => (
            "split_thread_state",
            "JOIN threads t ON t.id=c.thread_id",
            "t.account_id NOT IN active OR t.account_id IN retired_accounts",
        ),
        ReconcilePhase::Definitions => ("split_definitions", "", "c.id NOT IN definitions"),
        _ => return Err(SplitStoreError::InvalidInput),
    })
}

fn cleanup(tx: &Transaction<'_>, state: &mut Rebuild) -> StoreResult<usize> {
    let (table, join, obsolete) = cleanup_source(state.phase)?;
    let ids = physical_page(tx, table, state.cursor)?;
    // All child rows are inspected before parent cleanup; predicates apply only to this page.
    let sql = format!("WITH active AS (SELECT value FROM json_each(?1)),definitions AS (SELECT value FROM json_each(?2)),
        retired_accounts AS (SELECT value FROM json_each(?3)),retired_definitions AS (SELECT value FROM json_each(?4))
        DELETE FROM {table} WHERE rowid IN (SELECT c.rowid FROM {table} c {join}
        WHERE c.rowid IN (SELECT value FROM json_each(?5)) AND ({obsolete}))");
    tx.execute(
        &sql,
        params![
            state.active,
            state.definitions,
            state.retired_accounts,
            state.retired_definitions,
            serde_json::to_string(&ids)?
        ],
    )?;
    if let Some(last) = ids.last() {
        state.cursor = Some(*last);
    }
    Ok(ids.len())
}

fn ensure_page_states(tx: &Transaction<'_>, page: &str) -> StoreResult<()> {
    let missing = tx
        .prepare_cached(
            "SELECT value FROM json_each(?1) ids WHERE NOT EXISTS(
        SELECT 1 FROM split_thread_state s WHERE s.thread_id=ids.value)",
        )?
        .query_map([page], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in missing {
        ensure_state(tx, id)?;
    }
    Ok(())
}

fn project_page(tx: &Transaction<'_>, state: &Rebuild, ids: &[i64]) -> StoreResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let page = serde_json::to_string(ids)?;
    ensure_page_states(tx, &page)?;
    // A newer semantic/question batch receives a fresh allowance. Budgets are never refunded.
    tx.execute("UPDATE split_jobs NOT INDEXED SET state='queued',attempts=0,question_hashes_json='{}',
            lease_id=NULL,lease_until=NULL,request_reserved=0,next_attempt_at=0,error_code=NULL
            WHERE thread_id IN (SELECT value FROM json_each(?1)) AND EXISTS(SELECT 1 FROM json_each(split_jobs.question_hashes_json) q
              LEFT JOIN split_definitions d ON d.id=q.key WHERE d.id IS NULL OR d.enabled=0 OR d.question_hash<>q.value)", [&page])?;
    tx.execute("UPDATE split_jobs NOT INDEXED SET state='queued',next_attempt_at=CASE WHEN ?2 THEN max(next_attempt_at,lease_until) ELSE 0 END,
            lease_id=NULL,lease_until=NULL,request_reserved=0 WHERE thread_id IN (SELECT value FROM json_each(?1)) AND state='leased'", params![page,state.preserve_cooldown])?;
    if state.limit_raised {
        tx.execute(
            "UPDATE split_jobs NOT INDEXED SET state='queued',next_attempt_at=0,error_code=NULL
            WHERE thread_id IN (SELECT value FROM json_each(?1)) AND state='budget_paused'",
            [&page],
        )?;
    }
    // Definition cleanup has finished before Scan. With no definitions there are no
    // memberships to resolve and every retained job must be suspended.
    let dormant = if state.definitions == "[]" {
        page
    } else {
        let (eligible, ineligible) =
            view::reproject_rebuilding(tx, ids, state.token.generation, &state.token.revision)?;
        personal::prepare_rebuilding(tx, &eligible, &state.token)?;
        for id in eligible {
            refresh_job_with_eligibility(tx, id, true)?;
        }
        serde_json::to_string(&ineligible)?
    };
    // All page leases were fenced above. Keep attempts, deadlines and error state intact.
    tx.execute(
        "UPDATE split_jobs SET suspended=1,lease_id=NULL,lease_until=NULL,request_reserved=0
        WHERE thread_id IN (SELECT value FROM json_each(?1))",
        [dormant],
    )?;
    Ok(())
}

pub fn reconcile_page(
    tx: &Transaction<'_>,
    token: &ReconcileToken,
) -> StoreResult<ReconcileProgress> {
    atomic(tx, || {
        let mut state = checked(tx, token)?;
        if state.published || runtime(tx)?.ready {
            return Err(SplitStoreError::Conflict);
        }
        let processed = match state.phase {
            ReconcilePhase::Scan => scan_page(tx, &mut state)?,
            ReconcilePhase::Dirty | ReconcilePhase::Complete => dirty_page(tx, &mut state)?,
            _ => cleanup_page(tx, &mut state)?,
        };
        tx.execute(
            "UPDATE split_reconcile_state SET phase=?1,cursor=?2 WHERE singleton=1",
            params![state.phase.word(), state.cursor],
        )?;
        progress(tx, &state, processed)
    })
}

fn scan_page(tx: &Transaction<'_>, state: &mut Rebuild) -> StoreResult<usize> {
    let ids = physical_page(tx, "threads", state.cursor)?;
    let sql = format!(
        "SELECT t.id FROM threads t NOT INDEXED WHERE t.id IN (SELECT value FROM json_each(?1))
        AND t.account_id IN (SELECT value FROM json_each(?2)) AND
        (EXISTS(SELECT 1 FROM split_thread_state s WHERE s.thread_id=t.id) OR {})",
        view::inbox_eligible_point_sql()
    );
    let active = tx
        .prepare_cached(&sql)?
        .query_map(params![serde_json::to_string(&ids)?, state.active], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    super::super::mail_tracking::revalidate_page(tx, &active)?;
    project_page(tx, state, &active)?;
    // Only these identities received a complete projection. A later writer can enqueue them again.
    tx.execute(
        "DELETE FROM split_reconcile_dirty WHERE thread_id IN (SELECT value FROM json_each(?1))",
        [serde_json::to_string(&active)?],
    )?;
    if let Some(last) = ids.last() {
        state.cursor = Some(*last);
    }
    if ids.len() < 100 {
        state.phase = ReconcilePhase::Dirty;
    }
    Ok(ids.len())
}

fn dirty_page(tx: &Transaction<'_>, state: &mut Rebuild) -> StoreResult<usize> {
    let ids = tx
        .prepare("SELECT thread_id FROM split_reconcile_dirty ORDER BY thread_id LIMIT 100")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<i64>, _>>()?;
    let page = serde_json::to_string(&ids)?;
    let sql = format!(
        "SELECT t.id FROM threads t NOT INDEXED
        WHERE t.id IN (SELECT value FROM json_each(?1)) AND {CONFIGURED_THREAD}"
    );
    let active = tx
        .prepare_cached(&sql)?
        .query_map([&page], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    project_page(tx, state, &active)?;
    tx.execute(
        "DELETE FROM split_reconcile_dirty WHERE thread_id IN (SELECT value FROM json_each(?1))",
        [&page],
    )?;
    state.phase = if dirty_exists(tx)? {
        ReconcilePhase::Dirty
    } else {
        ReconcilePhase::Complete
    };
    Ok(ids.len())
}

fn cleanup_page(tx: &Transaction<'_>, state: &mut Rebuild) -> StoreResult<usize> {
    let count = cleanup(tx, state)?;
    if count < 100 {
        state.phase = state.phase.next();
        state.cursor = None;
        if state.phase == ReconcilePhase::Scan {
            // All authority for retired identities has been removed, including state incarnations.
            tx.execute("UPDATE split_reconcile_state SET retired_accounts_json='[]',retired_definitions_json='[]' WHERE singleton=1", [])?;
        }
    }
    Ok(count)
}
