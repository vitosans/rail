use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::StoreError;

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

/// Apply every migration newer than the database's `user_version`, each in its own transaction.
pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    migrate_up_to(conn, LATEST_VERSION)
}

/// `migrate`, stopping after version `target`. Each migration and its `user_version` bump
/// commit together, so a reader sees one version or the next, never a half-applied one.
pub(crate) fn migrate_up_to(conn: &mut Connection, target: i64) -> Result<(), StoreError> {
    apply(conn, MIGRATIONS, target)
}

/// Run `migrations` (in version order) up to `target`, following SQLite's procedure for schema
/// changes: foreign-key enforcement is turned off before each transaction, because the pragma
/// is ignored inside one, so a migration can rebuild a parent table (create, copy, drop,
/// rename) without the drop cascading into its children. Before committing, the runner checks
/// that every reference still resolves; if one does not, the migration is rolled back. The
/// connection's enforcement setting is restored afterwards, whether or not the run succeeded.
pub(super) fn apply(
    conn: &mut Connection,
    migrations: &[(i64, &str)],
    target: i64,
) -> Result<(), StoreError> {
    let latest = migrations.last().map_or(0, |(version, _)| *version);
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > latest {
        return Err(StoreError::TooNew {
            found: current,
            supported: latest,
        });
    }
    if current >= target.min(latest) {
        return Ok(());
    }
    let enforced: bool = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
    if enforced {
        conn.pragma_update(None, "foreign_keys", "OFF")?;
    }
    let applied = apply_each(conn, migrations, target, latest);
    if enforced {
        let restored = conn.pragma_update(None, "foreign_keys", "ON");
        applied?;
        restored?;
        return Ok(());
    }
    applied
}

fn apply_each(
    conn: &mut Connection,
    migrations: &[(i64, &str)],
    target: i64,
    latest: i64,
) -> Result<(), StoreError> {
    for (version, sql) in migrations {
        if *version > target {
            break;
        }
        // Take the write lock before reading `user_version`, so a concurrent opener
        // waits here and then sees the version we committed instead of re-applying.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if current > latest {
            return Err(StoreError::TooNew {
                found: current,
                supported: latest,
            });
        }
        if *version <= current {
            continue;
        }
        tracing::info!(version, "applying store migration");
        tx.execute_batch(sql)?;
        check_references(&tx, *version)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// The first row a migration left pointing at a missing parent row, as an error. Returning it
/// drops the transaction, which rolls the migration back.
fn check_references(tx: &Transaction<'_>, version: i64) -> Result<(), StoreError> {
    let broken: Option<(String, String)> = tx
        .query_row(
            "SELECT \"table\", parent FROM pragma_foreign_key_check LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match broken {
        Some((table, parent)) => Err(StoreError::BrokenReference {
            version,
            table,
            parent,
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "migrations_tests.rs"]
mod tests;
