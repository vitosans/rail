use rusqlite::{Connection, TransactionBehavior};

use super::StoreError;

mod foundation;
mod remove_splits;
mod split_schema;
pub(crate) use remove_splits::count_triggers;
pub(super) use split_schema::{SplitLayout, split_layout};
pub use split_schema::{install_split_schema, splits_installed, uninstall_split_schema};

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

/// Either supported layout may contain grants the daemon needs to withdraw.
pub(crate) fn has_split_storage(conn: &Connection) -> Result<bool, StoreError> {
    Ok(split_layout(conn)?.is_some())
}

/// Require the supported storage-only foundation before deleting its grants.
pub(super) fn validate_foundation_cleanup(conn: &Connection) -> Result<(), StoreError> {
    foundation::validate_foundation_cleanup(conn)
}

#[cfg(test)]
pub(crate) fn install_foundation_for_test(
    tx: &rusqlite::Transaction<'_>,
) -> Result<(), StoreError> {
    split_schema::install_objects(tx, SplitLayout::Foundation)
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
    if current >= target {
        return Ok(());
    }
    for (version, sql) in MIGRATIONS {
        if *version > target {
            break;
        }
        apply_migration(conn, *version, sql, LATEST_VERSION)?;
    }
    Ok(())
}

fn apply_migration(
    conn: &mut Connection,
    version: i64,
    sql: &str,
    supported: i64,
) -> Result<(), StoreError> {
    // Lock before reading the version so concurrent openers cannot apply a migration twice.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > supported {
        return Err(StoreError::TooNew {
            found: current,
            supported,
        });
    }
    if version > current {
        tracing::info!(version, "applying store migration");
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}
