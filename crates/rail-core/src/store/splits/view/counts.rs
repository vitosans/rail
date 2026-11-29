//! Sidebar counts over a consistent snapshot of the split projection.

use std::collections::BTreeMap;

use rusqlite::Connection;

#[cfg(test)]
use super::{CURRENT_INCLUDED, REMOVES};
use super::{Result, consented_sql, count_clauses, count_projection, inbox_scope_sql};
use crate::ops::splits::SplitCounts;
use crate::store::snoozes::HELD;
use crate::store::splits::SplitStoreError;
use crate::store::splits::common::{runtime, snapshot_read};
use crate::store::view::ids_json;

/// Total distinct conversation counts over the same relation used by split mail lists.
///
/// Reuses an outer snapshot, or opens one read transaction for every count in this response.
/// Custom counts are unknown before publication; Unsorted's inbox fallback remains countable.
/// Saved/live list filters deliberately do not narrow sidebar totals.
///
/// # Errors
/// Returns a classified storage error or invalid persisted split identity.
pub fn counts(conn: &Connection, accounts: &[i64]) -> Result<SplitCounts> {
    counts_with_phase(conn, accounts, |_, _| Ok(()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CountPhase {
    HeaderRead,
    IdsRead,
    BeforeAggregate,
    FirstAggregateRow,
}

// Per-call checkpoints keep tests on the same transaction-owning body as the public API.
pub(super) fn counts_with_phase(
    conn: &Connection,
    accounts: &[i64],
    mut checkpoint: impl FnMut(&Connection, CountPhase) -> Result<()>,
) -> Result<SplitCounts> {
    snapshot_read(conn, |conn| {
        if !crate::store::migrations::splits_installed(conn)? {
            return counts_without_splits(conn, accounts, &mut checkpoint);
        }
        let (ready, enabled) = match runtime(conn) {
            Ok(state) => (state.ready, state.enabled),
            Err(SplitStoreError::NotReady) => (false, false),
            Err(error) => return Err(error),
        };
        checkpoint(conn, CountPhase::HeaderRead)?;
        let ids: Vec<String> = conn
            .prepare("SELECT id FROM split_definitions ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        checkpoint(conn, CountPhase::IdsRead)?;
        let mut splits = BTreeMap::new();
        let mut aliases = false;
        for id in ids {
            let id = id.parse().map_err(|_| SplitStoreError::InvalidInput)?;
            aliases |= splits.insert(id, ready.then_some(0)).is_some();
        }
        let mut result = SplitCounts {
            unsorted: Some(0),
            splits,
        };
        aggregate_into(
            conn,
            accounts,
            &mut result,
            &mut checkpoint,
            ready && enabled,
            aliases,
        )?;
        Ok(result)
    })
}

fn counts_without_splits(
    conn: &Connection,
    accounts: &[i64],
    checkpoint: &mut impl FnMut(&Connection, CountPhase) -> Result<()>,
) -> Result<SplitCounts> {
    checkpoint(conn, CountPhase::HeaderRead)?;
    checkpoint(conn, CountPhase::IdsRead)?;
    let mut result = SplitCounts {
        unsorted: Some(0),
        splits: BTreeMap::new(),
    };
    let sql = inbox_counts_sql();
    #[cfg(any(test, feature = "test-gates"))]
    log_count_path(Some(&sql), false, true);
    read_counts(conn, accounts, &mut result, checkpoint, &sql)?;
    Ok(result)
}

fn aggregate_into(
    conn: &Connection,
    accounts: &[i64],
    result: &mut SplitCounts,
    checkpoint: &mut impl FnMut(&Connection, CountPhase) -> Result<()>,
    published: bool,
    aliases: bool,
) -> Result<()> {
    let clauses = count_clauses(conn)?;
    let sql = aggregate_counts_sql(&inbox_scope_sql(), clauses);
    let projected = if published && !aliases {
        count_projection::read_sql(conn)
    } else {
        None
    };
    let fallback = if !published {
        Some(inbox_counts_sql())
    } else if projected.is_none()
        && !aliases
        && (count_projection::repairing_inbox(conn) || sparse_inbox(conn)?)
    {
        Some(aggregate_counts_sql(&folder_scope_sql(), clauses))
    } else {
        None
    };
    let chosen = projected.or(fallback.as_deref());
    if chosen.is_some() {
        conn.prepare(&sql)?;
    }
    #[cfg(any(test, feature = "test-gates"))]
    log_count_path(chosen, published, fallback.is_some());
    read_counts(conn, accounts, result, checkpoint, chosen.unwrap_or(&sql))
}

#[cfg(any(test, feature = "test-gates"))]
fn log_count_path(chosen: Option<&str>, published: bool, fallback: bool) {
    if std::env::var_os("RAIL_TEST_COUNT_METRICS").is_some() {
        let path = match chosen {
            None => "canonical",
            Some(_) if !published => "inbox",
            Some(_) if fallback => "sparse",
            Some(query) if query.starts_with("/* pending */") => "pending",
            Some(query) if query.contains("rail_count_v1_total ") => "totals",
            Some(_) => "ledger",
        };
        eprintln!("rail_count_read path={path}");
    }
}

fn inbox_counts_sql() -> String {
    format!(
        "SELECT NULL,count(*) FROM threads t WHERE {}",
        folder_scope_sql()
    )
}

// Start at Inbox folders so archived mail does not add a probe per conversation. Scope the
// thread itself and deduplicate message/folder links, as the canonical eligibility test does.
fn folder_scope_sql() -> String {
    format!(
        "t.id IN (
            SELECT m.thread_id FROM folders f
            CROSS JOIN message_folders mf ON mf.folder_id=f.id
            CROSS JOIN messages m ON m.id=mf.message_id WHERE f.kind='inbox')
         AND +t.account_id IN (SELECT value FROM json_each(?)) AND NOT ({HELD})"
    )
}

#[cfg(test)]
pub(super) fn counts_sql() -> String {
    aggregate_counts_sql(&inbox_scope_sql(), (CURRENT_INCLUDED, REMOVES))
}

// Only on a projection miss: stop at the 513th link so a dense Inbox retains its bulk plan.
pub(super) fn sparse_inbox(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM folders f CROSS JOIN message_folders mf
         ON mf.folder_id=f.id WHERE f.kind='inbox' LIMIT 1 OFFSET 512)",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn aggregate_counts_sql(scope: &str, (included, removes): (&str, &str)) -> String {
    let consented = consented_sql();
    // Evaluate provider eligibility once for all splits. The primary key of memberships makes
    // each (thread, split) unique; Unsorted subtracts each safely removed thread just once.
    // Aggregate with snapshot-local integer keys; return canonical split IDs after grouping.
    format!(
        "WITH inbox AS MATERIALIZED (
           SELECT t.id,t.account_id FROM threads t WHERE {scope}
         ), current AS MATERIALIZED (
           SELECT m.thread_id,d.rowid AS definition_key,({removes}) AS removes
           FROM split_memberships m {included}
           AND m.thread_id IN (SELECT t.id FROM inbox t WHERE {consented})
         )
         SELECT NULL,(SELECT count(*) FROM inbox)-
           (SELECT count(DISTINCT thread_id) FROM current WHERE removes)
         UNION ALL SELECT d.id,c.total FROM
           (SELECT definition_key,count(*) AS total FROM current GROUP BY definition_key) c
           JOIN split_definitions d ON d.rowid=c.definition_key"
    )
}

fn read_counts(
    conn: &Connection,
    accounts: &[i64],
    result: &mut SplitCounts,
    checkpoint: &mut impl FnMut(&Connection, CountPhase) -> Result<()>,
    sql: &str,
) -> Result<()> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([ids_json(accounts)])?;
    checkpoint(conn, CountPhase::BeforeAggregate)?;
    let mut first = true;
    while let Some(row) = rows.next()? {
        if first {
            checkpoint(conn, CountPhase::FirstAggregateRow)?;
            first = false;
        }
        let id: Option<String> = row.get(0)?;
        let total: i64 = row.get(1)?;
        let total = u64::try_from(total).map_err(|_| SplitStoreError::InvalidInput)?;
        if let Some(id) = id {
            let id = id.parse().map_err(|_| SplitStoreError::InvalidInput)?;
            result.splits.insert(id, Some(total));
        } else {
            result.unsorted = Some(total);
        }
    }
    Ok(())
}
