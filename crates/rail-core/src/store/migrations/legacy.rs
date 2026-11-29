//! Compatibility with the published split-inbox preview builds. Fresh stores never
//! replay this history. Each preview wrote its version into the mail database header.

use rusqlite::{Connection, TransactionBehavior};

use crate::store::StoreError;
use crate::store::splits::{prediction_version, view::count_projection};

const MAIL_VERSION: i64 = 12;
const LAST_PREVIEW: i64 = 21;
const PREVIEWS: &[(i64, &str)] = &[
    (13, include_str!("legacy/0013_splits.sql")),
    (14, include_str!("legacy/0014_split_lifecycle.sql")),
    (15, include_str!("legacy/0015_split_body_completeness.sql")),
    (16, include_str!("legacy/0016_split_unlimited_budget.sql")),
    (17, include_str!("legacy/0017_split_provider_recovery.sql")),
    (18, include_str!("legacy/0018_split_personal_lessons.sql")),
    (19, include_str!("legacy/0019_split_mail_evidence.sql")),
    (20, include_str!("legacy/0020_split_reward_policy.sql")),
    (21, include_str!("legacy/0021_split_bulk_teach_undo.sql")),
];

/// Adopt only a recognized preview. The immediate transaction covers identification,
/// data upgrades, the feature marker, and the change back to the shipped mail version.
pub(crate) fn adopt(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found <= MAIL_VERSION {
        // Another writer may already have adopted this database.
        return Ok(());
    }
    if found > LAST_PREVIEW || !matches_preview(&tx, found)? {
        return Err(StoreError::TooNew {
            found,
            supported: MAIL_VERSION,
        });
    }
    apply_steps(&tx, found, LAST_PREVIEW)?;
    let shape = count_projection::budget_migration_shape(&tx)?;
    tx.execute_batch(
        "CREATE TABLE rail_split_schema (
    version INTEGER PRIMARY KEY CHECK (version > 0),
    tracking INTEGER NOT NULL DEFAULT 0 CHECK (tracking IN (0,1,2)),
    recheck_accounts TEXT
);
         INSERT INTO rail_split_schema(version) VALUES (1);",
    )?;
    tx.execute_batch(super::VERIFIED_BODY_SCHEMA)?;
    tx.pragma_update(None, "user_version", MAIL_VERSION)?;
    if let Some(shape) = shape {
        count_projection::finish_budget_migration(&tx, &shape)?;
    }
    tx.commit()?;
    Ok(())
}

/// A fresh reference uses the same SQLite engine that opened the candidate,
/// including SQLite's schema-SQL rewriting after ALTER TABLE.
fn matches_preview(conn: &Connection, version: i64) -> Result<bool, StoreError> {
    let mut reference = Connection::open_in_memory()?;
    migrate_up_to(&mut reference, version)?;
    if prediction_version::installed(conn)? {
        prediction_version::install_objects(&reference)?;
    }
    Ok(definitions(conn)? == definitions(&reference)?)
}

fn definitions(conn: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    // Count projections are optional in every preview and validated separately
    // before carrying their publication across schema changes.
    let mut stmt = conn.prepare(
        "SELECT name, sql FROM main.sqlite_schema WHERE sql IS NOT NULL
         AND name NOT GLOB 'sqlite_*' AND name NOT GLOB 'rail_count_v1_*'
         ORDER BY type, name",
    )?;
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Build an exact legacy schema for recognition and count-source verification.
/// Tests can also advance a preview that already contains mail and split state.
pub(crate) fn migrate_up_to(conn: &mut Connection, target: i64) -> Result<(), StoreError> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if current < MAIL_VERSION {
        super::migrate_up_to(conn, target.min(MAIL_VERSION))?;
    }
    if target <= MAIL_VERSION {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    apply_steps(&tx, found, target)?;
    tx.commit()?;
    Ok(())
}

fn apply_steps(conn: &Connection, found: i64, target: i64) -> rusqlite::Result<()> {
    for &(version, sql) in PREVIEWS {
        if version <= found || version > target {
            continue;
        }
        let update_fences = matches!(version, 18 | 20);
        if update_fences {
            count_projection::restore_before_fence_migration(conn)?;
        }
        let shape = if version >= 16 {
            count_projection::budget_migration_shape(conn)?
        } else {
            None
        };
        conn.execute_batch(sql)?;
        conn.pragma_update(None, "user_version", version)?;
        if let Some(shape) = shape {
            if update_fences {
                count_projection::finish_fence_migration(conn, &shape, version)?;
            } else {
                count_projection::finish_budget_migration(conn, &shape)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
