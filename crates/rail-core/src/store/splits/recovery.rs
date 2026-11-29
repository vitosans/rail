//! A failed endpoint shares one recovery call across the profile. Its ordinary
//! job lease frees the probe after a crash, and also fences late responses.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::types::StoreResult;
use crate::splits::LeaseToken;

pub(super) struct Recovery {
    pub retry_at: i64,
    pub probe_until: Option<i64>,
    probe: Option<String>,
    delay_seconds: i64,
}

pub(super) fn current(conn: &Connection) -> StoreResult<Option<Recovery>> {
    Ok(conn.query_row(
        "SELECT retry_at, probe_until, probe_lease_id, delay_seconds FROM split_provider_recovery WHERE singleton=1",
        [], |row| Ok(Recovery {
            retry_at: row.get(0)?,
            probe_until: row.get(1)?,
            probe: row.get(2)?,
            delay_seconds: row.get(3)?,
        }),
    ).optional()?)
}

pub(super) fn hold(
    conn: &Connection,
    now: i64,
    own: Option<&LeaseToken>,
) -> StoreResult<Option<i64>> {
    Ok(current(conn)?
        .map(|state| {
            if own.is_some_and(|lease| state.is_probe(lease)) {
                state.retry_at
            } else {
                state.deadline()
            }
        })
        .filter(|deadline| *deadline > now))
}

impl Recovery {
    pub fn deadline(&self) -> i64 {
        self.probe_until
            .map_or(self.retry_at, |until| self.retry_at.max(until))
    }

    fn is_probe(&self, lease: &LeaseToken) -> bool {
        self.probe
            .as_deref()
            .is_some_and(|id| id == lease.storage_id())
    }
}

pub(super) fn reserve(tx: &Transaction<'_>, lease: &LeaseToken, expires: i64) -> StoreResult<()> {
    tx.execute(
        "UPDATE split_provider_recovery SET probe_lease_id=?1,probe_until=?2 WHERE singleton=1",
        params![lease.storage_id(), expires],
    )?;
    Ok(())
}

pub(super) fn responded(tx: &Transaction<'_>, lease: &LeaseToken, now: i64) -> StoreResult<()> {
    let id = lease.storage_id();
    // An older in-flight request may have reported a longer Retry-After since admission.
    if tx.execute(
        "UPDATE split_provider_recovery SET probe_lease_id=NULL,probe_until=NULL
         WHERE singleton=1 AND probe_lease_id=?1 AND retry_at>?2",
        params![id, now],
    )? == 0
    {
        tx.execute(
            "DELETE FROM split_provider_recovery WHERE singleton=1 AND probe_lease_id=?1",
            [id],
        )?;
    }
    Ok(())
}

pub(super) fn unavailable(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    retry_at: Option<i64>,
    now: i64,
) -> StoreResult<()> {
    let delay = match current(tx)? {
        None => retry_at.map_or(2, |deadline| deadline.saturating_sub(now).clamp(1, 2)),
        Some(state) if state.is_probe(lease) => (state.delay_seconds * 4).min(300),
        Some(_) => {
            // A sibling sent before the outage can extend the wait. It cannot
            // consume another backoff step or replace the designated probe.
            if let Some(deadline) = retry_at {
                tx.execute("UPDATE split_provider_recovery SET retry_at=max(retry_at,?1) WHERE singleton=1", [deadline])?;
            }
            return Ok(());
        }
    };
    let deadline = now.saturating_add(delay).max(retry_at.unwrap_or(now));
    tx.execute("INSERT INTO split_provider_recovery(singleton,delay_seconds,retry_at) VALUES(1,?1,?2)
        ON CONFLICT(singleton) DO UPDATE SET delay_seconds=excluded.delay_seconds,
            retry_at=max(split_provider_recovery.retry_at,excluded.retry_at),probe_lease_id=NULL,probe_until=NULL",
        params![delay, deadline])?;
    Ok(())
}
