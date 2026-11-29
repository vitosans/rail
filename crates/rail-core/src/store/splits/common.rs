use rusqlite::{Connection, OptionalExtension, Transaction, params};
use uuid::Uuid;

use super::types::StoreResult;
use super::{RuntimeState, SplitStoreError};
use crate::splits::{
    ConfigRevision, RulesRevision, RuntimeGeneration, SplitViewRevision, ThreadRef,
};

pub fn runtime(conn: &Connection) -> StoreResult<RuntimeState> {
    let row = conn
        .query_row(
            "SELECT config_revision,generation,view_revision,next_rule_revision,
        enabled,ready,model,daily_request_limit FROM split_runtime WHERE singleton=1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, bool>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, u32>(7)?,
                ))
            },
        )
        .optional()?
        .ok_or(SplitStoreError::NotReady)?;
    Ok(RuntimeState {
        revision: row
            .0
            .parse::<ConfigRevision>()
            .map_err(|_| SplitStoreError::InvalidInput)?,
        generation: RuntimeGeneration(row.1),
        view_revision: SplitViewRevision(row.2),
        rules_revision: RulesRevision(row.3 - 1),
        enabled: row.4,
        ready: row.5,
        model: row.6,
        daily_request_limit: row.7,
    })
}

pub fn thread_ref(conn: &Connection, thread_id: i64) -> StoreResult<Option<ThreadRef>> {
    let row = conn
        .query_row(
            "SELECT t.account_id,a.address,t.remote_id,s.incarnation
        FROM threads t JOIN accounts a ON a.id=t.account_id
        JOIN split_thread_state s ON s.thread_id=t.id WHERE t.id=?1",
            [thread_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(
        |(account_id, account_address, remote_thread_id, incarnation)| {
            Ok(ThreadRef {
                account_id,
                account_address,
                thread_id,
                remote_thread_id,
                incarnation: Uuid::parse_str(&incarnation)
                    .map_err(|_| SplitStoreError::InvalidInput)?,
            })
        },
    )
    .transpose()
}

pub(super) fn check_thread(conn: &Connection, expected: &ThreadRef) -> StoreResult<()> {
    if thread_ref(conn, expected.thread_id)?.as_ref() != Some(expected) {
        return Err(SplitStoreError::Conflict);
    }
    Ok(())
}

/// A failed command rolls back its own writes even if its outer writer commits other work.
pub(super) fn atomic<T>(
    tx: &Transaction<'_>,
    operation: impl FnOnce() -> StoreResult<T>,
) -> StoreResult<T> {
    tx.execute_batch("SAVEPOINT rail_split_command")?;
    match operation() {
        Ok(value) => {
            tx.execute_batch("RELEASE rail_split_command")?;
            Ok(value)
        }
        Err(error) => {
            tx.execute_batch("ROLLBACK TO rail_split_command; RELEASE rail_split_command")?;
            Err(error)
        }
    }
}

/// Reuse a caller's snapshot, or open a deferred read transaction on an autocommit reader.
pub(super) fn snapshot_read<T>(
    conn: &Connection,
    read: impl FnOnce(&Connection) -> StoreResult<T>,
) -> StoreResult<T> {
    if !conn.is_autocommit() {
        return read(conn);
    }
    let tx = conn.unchecked_transaction()?;
    let value = read(&tx)?;
    tx.commit()?;
    Ok(value)
}

pub(super) fn bump_view(conn: &Connection) -> StoreResult<()> {
    if conn.execute(
        "UPDATE split_runtime SET view_revision=view_revision+1
        WHERE singleton=1 AND view_revision<9223372036854775807",
        [],
    )? != 1
    {
        return Err(SplitStoreError::InvalidInput);
    }
    Ok(())
}

pub(super) fn next_rule_revision(conn: &Connection) -> StoreResult<i64> {
    conn.query_row(
        "UPDATE split_runtime SET next_rule_revision=next_rule_revision+1
        WHERE singleton=1 AND next_rule_revision<9223372036854775807
        RETURNING next_rule_revision-1",
        [],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

pub(super) fn consented(conn: &Connection, account_id: i64) -> StoreResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM split_accounts WHERE account_id=?1)",
        [account_id],
        |row| row.get(0),
    )?)
}

pub(super) fn current_input(
    conn: &Connection,
    thread_id: i64,
) -> StoreResult<Option<(i64, i64, Option<String>)>> {
    Ok(conn
        .query_row(
            "SELECT dirty_revision,prepared_revision,input_hash FROM split_thread_state
        WHERE thread_id=?1",
            params![thread_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?)
}
