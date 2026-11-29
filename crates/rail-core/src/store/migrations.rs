use rusqlite::{Connection, TransactionBehavior};

use super::StoreError;

pub(crate) mod legacy;
mod remove_splits;

#[cfg(test)]
mod split_schema_tests;

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("migrations/0001_init.sql")),
    (2, include_str!("migrations/0002_sync.sql")),
    (3, include_str!("migrations/0003_backfill_token.sql")),
    (4, include_str!("migrations/0004_view.sql")),
    (5, include_str!("migrations/0005_search_text.sql")),
    (6, include_str!("migrations/0006_actions.sql")),
    (7, include_str!("migrations/0007_compose.sql")),
    (8, include_str!("migrations/0008_draft_source.sql")),
    (9, include_str!("migrations/0009_action_folders.sql")),
    (10, include_str!("migrations/0010_snoozes.sql")),
    (11, include_str!("migrations/0011_content_id.sql")),
    (12, include_str!("migrations/0012_vouched_domains.sql")),
];

pub const LATEST_VERSION: i64 = 12;
const SPLIT_SCHEMA: &str = include_str!("migrations/splits/0001_initial.sql");
// The current account provider does not prove which provider wrote a cached body.
// Only the validated body writer records provenance; any later replacement revokes it.
const VERIFIED_BODY_SCHEMA: &str = "
    CREATE TABLE split_verified_bodies (
        message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
    );
    CREATE TRIGGER split_invalidate_body
    BEFORE UPDATE OF body_text, body_html, body_fetched_at ON messages
    WHEN EXISTS (SELECT 1 FROM split_verified_bodies WHERE message_id=OLD.id)
    BEGIN
        DELETE FROM split_verified_bodies WHERE message_id=OLD.id;
    END;";

fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

/// A fresh mail database does not need any split tables. The split version is
/// independent of the mail version so shipped mail readers can open both.
pub fn splits_installed(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(split_layout_version(conn)? > LATEST_VERSION)
}

pub(crate) fn split_layout_version(conn: &Connection) -> rusqlite::Result<i64> {
    let base = user_version(conn)?;
    if !(0..=21).contains(&base) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if base != LATEST_VERSION {
        return Ok(base);
    }
    if !conn
        .prepare_cached(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='rail_split_schema'",
        )?
        .exists([])?
    {
        return Ok(base);
    }
    let version = conn.query_row(
        "SELECT min(version) FROM rail_split_schema HAVING count(*)=1",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    // The first optional layout matches the final experimental layout.
    match version {
        1 => Ok(21),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

/// Called in the same writer transaction as the first authorized reconciliation.
pub(crate) fn install_split_schema(conn: &Connection) -> rusqlite::Result<()> {
    if conn.is_autocommit() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    match split_layout_version(conn)? {
        LATEST_VERSION => {
            conn.execute_batch(SPLIT_SCHEMA)?;
            conn.execute_batch(VERIFIED_BODY_SCHEMA)
        }
        13..=21 => Ok(()),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

/// Upgrade the mail store. Older development builds that installed split tables
/// under the shared version are recognized separately, before normal migrations.
pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    if (13..=21).contains(&user_version(conn)?) {
        legacy::adopt(conn)?;
    }
    migrate_up_to(conn, LATEST_VERSION)
}

fn supported_version(conn: &Connection) -> Result<i64, StoreError> {
    let found = user_version(conn)?;
    if found > LATEST_VERSION {
        return Err(StoreError::TooNew {
            found,
            supported: LATEST_VERSION,
        });
    }
    Ok(found)
}

pub(crate) fn migrate_up_to(conn: &mut Connection, target: i64) -> Result<(), StoreError> {
    if supported_version(conn)? >= target {
        return Ok(());
    }
    for (version, sql) in MIGRATIONS
        .iter()
        .take_while(|(version, _)| *version <= target)
    {
        // Concurrent openers recheck after taking the write lock.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if *version <= supported_version(&tx)? {
            continue;
        }
        tracing::info!(version, "applying store migration");
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}
