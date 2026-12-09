use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::common::{atomic, bump_view, runtime, snapshot_read};
use super::types::StoreResult;
use super::{DispatchPause, DispatchStatus, RepairContext, SplitStoreError, view};

pub(super) fn pause(conn: &Connection) -> StoreResult<Option<DispatchPause>> {
    let value: Option<String> = conn.query_row(
        "SELECT dispatch_pause FROM split_runtime WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    match value.as_deref() {
        None => Ok(None),
        Some("auth_failed") => Ok(Some(DispatchPause::AuthFailed)),
        Some(_) => Err(SplitStoreError::InvalidInput),
    }
}

pub fn repair_context(conn: &Connection) -> StoreResult<RepairContext> {
    snapshot_read(conn, |conn| {
        let state = runtime(conn)?;
        let (binding, epoch): (String, i64) = conn.query_row(
            "SELECT credential_binding_hash,pause_epoch FROM split_runtime WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(RepairContext {
            revision: state.revision,
            generation: state.generation,
            credential_binding_hash: binding.parse().map_err(|_| SplitStoreError::NotReady)?,
            pause_epoch: epoch,
        })
    })
}

/// Only explicit successful verification of this captured context may call this command.
pub fn repair_verified(tx: &Transaction<'_>, expected: &RepairContext) -> StoreResult<bool> {
    atomic(tx, || {
        let current = repair_context(tx)?;
        let state = runtime(tx)?;
        let published: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM split_reconcile_state WHERE published=1)",
            [],
            |row| row.get(0),
        )?;
        if current != *expected
            || !state.enabled
            || !state.ready
            || !published
            || pause(tx)?.is_none()
        {
            return Ok(false);
        }
        let generation = state
            .generation
            .0
            .checked_add(1)
            .ok_or(SplitStoreError::InvalidInput)?;
        let epoch = current
            .pause_epoch
            .checked_add(1)
            .ok_or(SplitStoreError::InvalidInput)?;
        let affected = tx
            .prepare("SELECT thread_id FROM split_jobs WHERE error_code='auth_failed'")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        tx.execute("UPDATE split_runtime SET dispatch_pause=NULL,pause_epoch=?1,generation=?2 WHERE singleton=1",params![epoch,generation])?;
        // Completed rebuild token is retired too; old Finish must not overwrite the repaired generation.
        tx.execute(
            "UPDATE split_jobs SET state='queued',attempts=0,next_attempt_at=0,error_code=NULL,
            lease_id=NULL,lease_until=NULL,request_reserved=0 WHERE error_code='auth_failed'",
            [],
        )?;
        for ids in affected.chunks(100) {
            view::reproject(tx, ids)?;
        }
        bump_view(tx)?;
        Ok(true)
    })
}

pub(super) fn provider_retry_after(conn: &Connection, now: i64) -> StoreResult<Option<i64>> {
    let deadline: Option<i64> = conn.query_row(
        "SELECT provider_retry_after FROM split_runtime WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    Ok(deadline.filter(|until| *until > now))
}

pub fn dispatch_status(conn: &Connection, now: i64) -> StoreResult<DispatchStatus> {
    snapshot_read(conn, |conn| {
        let runtime = runtime(conn)?;
        let pause = pause(conn)?;
        let provider_retry_after = provider_retry_after(conn, now)?;
        let (utc_day, requests_started, budget_reset_at) = budget_window(conn, now)?;
        let (pending, errors, inflight, next) = job_counts(conn, now, runtime.generation.0)?;
        let dispatchable = runtime.enabled && runtime.ready && pause.is_none();
        let recovery = super::recovery::current(conn)?
            .filter(|_| dispatchable && pending > 0)
            .map(|state| super::types::ProviderRecoveryStatus {
                deadline: state.deadline(),
                checking: state.retry_at <= now && state.probe_until.is_some_and(|end| end > now),
            });
        let hold_until = provider_retry_after.max(recovery.as_ref().map(|wait| wait.deadline));
        Ok(DispatchStatus {
            runtime,
            pause,
            provider_retry_after,
            recovery,
            pending: u64::try_from(pending).map_err(|_| SplitStoreError::InvalidInput)?,
            errors: u64::try_from(errors).map_err(|_| SplitStoreError::InvalidInput)?,
            inflight: if dispatchable {
                u64::try_from(inflight).map_err(|_| SplitStoreError::InvalidInput)?
            } else {
                0
            },
            next_wake_at: if dispatchable {
                match (next, hold_until) {
                    (Some(due), hold) => Some(due.max(now).max(hold.unwrap_or(now))),
                    (None, hold) => hold,
                }
            } else {
                None
            },
            computed_at: now,
            utc_day,
            requests_started,
            budget_reset_at,
        })
    })
}

fn job_counts(
    conn: &Connection,
    now: i64,
    generation: i64,
) -> StoreResult<(i64, i64, i64, Option<i64>)> {
    // Drive the aggregate from jobs. SQLite can otherwise probe Inbox eligibility on
    // every archived thread before testing whether that conversation even has a job.
    let current = super::consent::current_sql("a");
    let sql = format!("SELECT
            count(CASE WHEN j.suspended=0 AND j.state<>'error' THEN 1 END),count(CASE WHEN j.suspended=0 AND j.state='error' THEN 1 END),
            count(CASE WHEN j.state='leased' AND j.lease_until>?1 AND j.generation=?2 THEN 1 END),
            min(CASE WHEN j.suspended=0 AND j.state='leased' THEN j.lease_until
                WHEN j.suspended=0 AND j.state IN ('queued','retry','budget_paused') THEN j.next_attempt_at END)
            FROM split_jobs j CROSS JOIN threads t ON t.id=j.thread_id
            CROSS JOIN split_accounts a ON a.account_id=t.account_id
            WHERE {current} AND {}", view::inbox_eligible_sql());
    Ok(conn.query_row(&sql, params![now, generation], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?)
}

fn budget_window(conn: &Connection, now: i64) -> StoreResult<(String, u32, i64)> {
    let utc_day = effective_day(conn, now)?;
    let requests_started = requests_started(conn, &utc_day)?;
    let reset: Option<i64> =
        conn.query_row("SELECT unixepoch(?1,'+1 day')", [&utc_day], |row| {
            row.get(0)
        })?;
    Ok((
        utc_day,
        requests_started,
        reset.ok_or(SplitStoreError::InvalidInput)?,
    ))
}

pub(super) fn requests_started(conn: &Connection, utc_day: &str) -> StoreResult<u32> {
    let requests_started: Option<u32> = conn
        .query_row(
            "SELECT requests_started FROM split_budget WHERE utc_day=?1",
            [utc_day],
            |row| row.get(0),
        )
        .optional()?;
    Ok(requests_started.unwrap_or(0))
}

pub(super) fn effective_day(conn: &Connection, now: i64) -> StoreResult<String> {
    let clock_day: Option<String> =
        conn.query_row("SELECT strftime('%Y-%m-%d',?1,'unixepoch')", [now], |row| {
            row.get(0)
        })?;
    let clock_day = clock_day.ok_or(SplitStoreError::InvalidInput)?;
    let last: Option<String> =
        conn.query_row("SELECT max(utc_day) FROM split_budget", [], |row| {
            row.get(0)
        })?;
    Ok(last.filter(|last| last > &clock_day).unwrap_or(clock_day))
}
