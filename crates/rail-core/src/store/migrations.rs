use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::StoreError;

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

// A body cached by an older client has no MIME part provenance. Even an older
// writer must invalidate the marker when it replaces a previously verified body.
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

/// Whether this mail database has the supported optional split-inbox schema.
pub fn splits_installed(conn: &Connection) -> rusqlite::Result<bool> {
    if !conn
        .prepare_cached(
            "SELECT 1 FROM main.sqlite_schema
             WHERE type='table' AND name='rail_split_schema'",
        )?
        .exists([])?
    {
        return Ok(false);
    }
    let version: i64 = conn.query_row(
        "SELECT min(version) FROM main.rail_split_schema HAVING count(*)=1",
        [],
        |row| row.get(0),
    )?;
    match version {
        1 => Ok(true),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

/// Install the optional layout in the same transaction as the first authorized
/// split reconciliation. The shipped core mail schema version stays unchanged.
pub fn install_split_schema(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let mail_version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if mail_version != LATEST_VERSION {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if !splits_installed(tx)? {
        tx.execute_batch(SPLIT_SCHEMA)?;
        tx.execute_batch(VERIFIED_BODY_SCHEMA)?;
    }
    Ok(())
}

/// Apply every migration newer than the database's `user_version`, each in its own transaction.
pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    migrate_up_to(conn, LATEST_VERSION)
}

/// `migrate`, stopping after version `target`. Each migration and its `user_version` bump
/// commit together, so a reader sees one version or the next, never a half-applied one.
pub(crate) fn migrate_up_to(conn: &mut Connection, target: i64) -> Result<(), StoreError> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > LATEST_VERSION {
        return Err(StoreError::TooNew {
            found: current,
            supported: LATEST_VERSION,
        });
    }
    for (version, sql) in MIGRATIONS {
        if *version > target {
            break;
        }
        // Take the write lock before reading `user_version`, so a concurrent opener
        // waits here and then sees the version we committed instead of re-applying.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if current > LATEST_VERSION {
            return Err(StoreError::TooNew {
                found: current,
                supported: LATEST_VERSION,
            });
        }
        if *version <= current {
            continue;
        }
        tracing::info!(version, "applying store migration");
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}
