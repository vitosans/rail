//! Only the daemon's explicit approval operation creates account grants.

use std::collections::BTreeSet;

use rusqlite::{Connection, Transaction, params};

use super::common::{atomic, bump_view, snapshot_read};
use super::types::{SplitStoreError, StoreResult};
use crate::splits::hosted_consent::{CONSENT_VERSION, PAYLOAD_VERSION};
use crate::splits::normalize_sender;
use crate::store::migrations;

pub(in crate::store) fn current_sql(alias: &str) -> String {
    format!(
        "{alias}.consent_version={CONSENT_VERSION} AND {alias}.payload_version={PAYLOAD_VERSION}
         AND typeof({alias}.approved_at)='integer' AND {alias}.approved_at>0"
    )
}

fn account_ids(conn: &Connection, addresses: &[String]) -> StoreResult<Option<BTreeSet<i64>>> {
    let mut wanted = BTreeSet::new();
    for raw in addresses {
        let address = normalize_sender(raw)
            .map_err(|_| SplitStoreError::InvalidInput)?
            .address;
        if !wanted.insert(address) {
            return Ok(None);
        }
    }
    let mut ids = BTreeSet::new();
    let mut matched = BTreeSet::new();
    let mut stmt = conn.prepare_cached("SELECT id,address FROM accounts")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let address: String = row.get(1)?;
        if let Ok(mailbox) = normalize_sender(&address)
            && wanted.contains(&mailbox.address)
        {
            if !matched.insert(mailbox.address) {
                return Ok(None);
            }
            ids.insert(row.get(0)?);
        }
    }
    Ok((!wanted.is_empty() && matched == wanted).then_some(ids))
}

fn exact_ids(
    conn: &Connection,
    ids: &BTreeSet<i64>,
    approved_at: Option<i64>,
) -> StoreResult<bool> {
    let mut statement = conn.prepare_cached(
        "SELECT account_id, consent_version, payload_version, approved_at FROM split_accounts",
    )?;
    let mut rows = statement.query([])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let stamp: i64 = row.get(3)?;
        if !ids.contains(&row.get::<_, i64>(0)?)
            || row.get::<_, u32>(1)? != CONSENT_VERSION
            || row.get::<_, u32>(2)? != PAYLOAD_VERSION
            || stamp <= 0
            || approved_at.is_some_and(|expected| expected != stamp)
        {
            return Ok(false);
        }
        count += 1;
    }
    Ok(count == ids.len())
}

pub(super) fn covers_ids(conn: &Connection, ids: &[i64]) -> StoreResult<bool> {
    exact_ids(conn, &ids.iter().copied().collect(), None)
}

/// Check the daemon receipt against every grant in a consistent mail-store snapshot.
pub fn consent_covers(
    conn: &Connection,
    accounts: &[String],
    consent_version: u32,
    payload_version: u32,
    approved_at: i64,
) -> StoreResult<bool> {
    snapshot_read(conn, |db| {
        if consent_version != CONSENT_VERSION
            || payload_version != PAYLOAD_VERSION
            || approved_at <= 0
            || !migrations::splits_installed(db)?
        {
            return Ok(false);
        }
        let Some(ids) = account_ids(db, accounts)? else {
            return Ok(false);
        };
        exact_ids(db, &ids, Some(approved_at))
    })
}

pub(super) fn record(
    tx: &Transaction<'_>,
    accounts: &[String],
    consent_version: u32,
    payload_version: u32,
    approved_at: i64,
) -> StoreResult<bool> {
    if consent_version != CONSENT_VERSION || payload_version != PAYLOAD_VERSION || approved_at <= 0
    {
        return Err(SplitStoreError::InvalidInput);
    }
    let ids = account_ids(tx, accounts)?.ok_or(SplitStoreError::Conflict)?;
    atomic(tx, || {
        migrations::install_split_schema(tx)?;
        if exact_ids(tx, &ids, Some(approved_at))? {
            return Ok(false);
        }
        let ordered: Vec<_> = ids.into_iter().collect();
        if super::mail_tracking::mail_tracking_observed(tx)? {
            super::mail_tracking::include_new_accounts(tx, &ordered)?;
        }
        tx.execute(
            "DELETE FROM split_accounts WHERE account_id NOT IN (SELECT value FROM json_each(?1))",
            [serde_json::to_string(&ordered)?],
        )?;
        for id in ordered {
            tx.execute(
                "INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
                VALUES(?1,?2,?3,?4) ON CONFLICT(account_id) DO UPDATE SET
                consent_version=excluded.consent_version,approved_at=excluded.approved_at,
                payload_version=excluded.payload_version",
                params![id, consent_version, approved_at, payload_version],
            )?;
        }
        if tx.execute(
            "UPDATE split_runtime SET ready=0,generation=generation+1 WHERE singleton=1",
            [],
        )? != 0
        {
            bump_view(tx)?;
        }
        Ok(true)
    })
}

pub(super) fn forget_withdrawn_examples(conn: &Connection) -> StoreResult<()> {
    conn.execute("DELETE FROM split_personal_examples WHERE account_id NOT IN (SELECT account_id FROM split_accounts)", [])?;
    conn.execute("DELETE FROM split_personal_undo WHERE account_id NOT IN (SELECT account_id FROM split_accounts)", [])?;
    Ok(())
}

pub(super) fn revoke(tx: &Transaction<'_>) -> StoreResult<()> {
    let Some(layout) = migrations::split_layout(tx)? else {
        return Ok(());
    };
    atomic(tx, || {
        if layout == migrations::SplitLayout::Foundation {
            // The foundation has account grants but no product projection. A withdrawal
            // must work before a user upgrades or enables the feature.
            migrations::validate_foundation_cleanup(tx)?;
            tx.execute(
                "UPDATE split_runtime SET enabled=0,ready=0 WHERE singleton=1",
                [],
            )?;
        } else {
            super::lifecycle::deactivate(tx)?;
        }
        tx.execute("DELETE FROM split_accounts", [])?;
        Ok(())
    })
}

#[cfg(test)]
mod tests;
