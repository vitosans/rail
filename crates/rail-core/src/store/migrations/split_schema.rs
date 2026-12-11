use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{LATEST_VERSION, StoreError};

const SCHEMA: &str = include_str!("splits/0001_initial.sql");
const VERSION: i64 = 1;

// A replacement cached by an older writer may have a different MIME source. It is the one
// split object on a mail table, so a mail migration that rebuilds `messages` drops it, and
// `restore_body_trigger` creates it again.
const BODY_TRIGGER: &str = "split_invalidate_body";
const INVALIDATE_BODY: &str = "
    CREATE TRIGGER IF NOT EXISTS split_invalidate_body
    BEFORE UPDATE OF body_text, body_html, body_fetched_at ON messages
    WHEN EXISTS (SELECT 1 FROM split_verified_bodies WHERE message_id=OLD.id)
    BEGIN
        DELETE FROM split_verified_bodies WHERE message_id=OLD.id;
    END;";

// Drop children before parents, with the version marker last. Indexes and
// triggers attached to split tables are removed by SQLite along with their owners.
const TABLES: &[&str] = &[
    "split_predictions",
    "split_memberships",
    "split_rules",
    "split_jobs",
    "split_undo",
    "split_budget",
    "split_reconcile_state",
    "split_reconcile_dirty",
    "split_provider_recovery",
    "split_verified_bodies",
    "split_thread_state",
    "split_definitions",
    "split_runtime",
    "split_accounts",
    "rail_split_schema",
];

/// Whether this mail database contains a supported optional split schema.
pub fn splits_installed(conn: &Connection) -> Result<bool, StoreError> {
    let kind: Option<String> = conn
        .prepare_cached(
            "SELECT type FROM main.sqlite_schema WHERE name='rail_split_schema' COLLATE NOCASE",
        )?
        .query_row([], |row| row.get(0))
        .optional()?;
    match kind.as_deref() {
        None => return Ok(false),
        Some("table") => {}
        Some(_) => {
            return Err(StoreError::DamagedSplitSchema {
                reason: "the version marker is not a table",
            });
        }
    }
    let (count, version): (i64, Option<i64>) = conn.query_row(
        "SELECT count(*), CASE WHEN typeof(min(version))='integer' THEN min(version) END
         FROM main.rail_split_schema",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    match (count, version) {
        (1, Some(VERSION)) => Ok(true),
        (1, Some(found)) if found > VERSION => Err(StoreError::SplitSchemaTooNew {
            found,
            supported: VERSION,
        }),
        (1, _) => Err(StoreError::DamagedSplitSchema {
            reason: "the split version is invalid",
        }),
        _ => Err(StoreError::DamagedSplitSchema {
            reason: "the version marker must contain exactly one row",
        }),
    }
}

fn check_mail_version(conn: &Connection) -> Result<(), StoreError> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found > LATEST_VERSION {
        return Err(StoreError::TooNew {
            found,
            supported: LATEST_VERSION,
        });
    }
    if found < LATEST_VERSION {
        return Err(StoreError::NotSetUp {
            found,
            expected: LATEST_VERSION,
        });
    }
    Ok(())
}

// A lost marker must not turn a partial installation into a successful cleanup or reinstall.
fn check_absent(conn: &Connection) -> Result<(), StoreError> {
    let mut existing =
        conn.prepare("SELECT 1 FROM main.sqlite_schema WHERE name=?1 COLLATE NOCASE")?;
    for name in TABLES.iter().copied().chain([BODY_TRIGGER]) {
        if existing.exists([name])? {
            return Err(StoreError::DamagedSplitSchema {
                reason: "split objects exist without a version marker",
            });
        }
    }
    Ok(())
}

/// Install split storage in the caller's activation transaction. Roll back the
/// transaction on error. The mail schema version is independent of this layout. On
/// installed storage it only puts back a lost body trigger.
pub fn install_split_schema(tx: &Transaction<'_>) -> Result<(), StoreError> {
    check_mail_version(tx)?;
    if !splits_installed(tx)? {
        check_absent(tx)?;
        tx.execute_batch(SCHEMA)?;
    }
    tx.execute_batch(INVALIDATE_BODY)?;
    Ok(())
}

/// Create the body trigger again in a mail migration's transaction when split storage is
/// installed, because rebuilding `messages` drops it with the old table. A damaged or newer
/// split schema is left as it is: it must not stop mail from opening, and split activation
/// and removal report it.
pub(super) fn restore_body_trigger(tx: &Transaction<'_>) -> Result<(), StoreError> {
    match splits_installed(tx) {
        Ok(true) => Ok(tx.execute_batch(INVALIDATE_BODY)?),
        Ok(false) => Ok(()),
        Err(
            error @ (StoreError::DamagedSplitSchema { .. } | StoreError::SplitSchemaTooNew { .. }),
        ) => {
            tracing::warn!(%error, "left the split body trigger as it is after a mail migration");
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Remove split storage and its trigger on ordinary messages in the caller's
/// cleanup transaction. Roll back the transaction on error. A body trigger that a mail
/// migration already dropped does not stop the removal.
pub fn uninstall_split_schema(tx: &Transaction<'_>) -> Result<(), StoreError> {
    check_mail_version(tx)?;
    if !splits_installed(tx)? {
        return check_absent(tx);
    }
    check_dependents(tx)?;
    tx.execute_batch("DROP TRIGGER IF EXISTS main.split_invalidate_body")?;
    for name in TABLES {
        tx.execute_batch(&format!("DROP TABLE main.{name}"))?;
    }
    Ok(())
}

fn owns_table(name: &str) -> bool {
    TABLES.iter().any(|table| name.eq_ignore_ascii_case(table))
}

// DROP TABLE would silently delete external rows via ON DELETE CASCADE, discard
// attached indexes or triggers, and leave views or other triggers that name a split
// table broken. Only remove the objects Rail installed.
fn check_dependents(conn: &Connection) -> Result<(), StoreError> {
    check_foreign_keys(conn)?;
    check_schema_objects(conn)
}

fn check_foreign_keys(conn: &Connection) -> Result<(), StoreError> {
    let mut query = conn.prepare(
        "SELECT s.name,f.[table] FROM main.sqlite_schema AS s,
                pragma_foreign_key_list(s.name, 'main') AS f WHERE s.type='table'",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let child: String = row.get(0)?;
        let parent: String = row.get(1)?;
        if !owns_table(&child) && owns_table(&parent) {
            return Err(StoreError::SplitSchemaInUse);
        }
    }
    Ok(())
}

// An index or trigger on a split table, or a view or trigger whose SQL names one, that Rail
// did not install.
fn check_schema_objects(conn: &Connection) -> Result<(), StoreError> {
    const INSTALLED: &[&str] = &[
        BODY_TRIGGER,
        "split_mail_evidence_input_changed",
        "split_predictions_by_split",
        "split_memberships_by_view",
        "split_memberships_safe_removers",
        "split_rules_by_thread",
        "split_rules_by_split",
        "split_jobs_due",
    ];
    let mut query = conn.prepare(
        "SELECT type,name,tbl_name,sql FROM main.sqlite_schema
         WHERE type IN ('index','trigger','view') AND sql IS NOT NULL",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let object: String = row.get(1)?;
        let table: String = row.get(2)?;
        let sql: String = row.get(3)?;
        if INSTALLED
            .iter()
            .any(|known| object.eq_ignore_ascii_case(known))
        {
            continue;
        }
        if owns_table(&table) || (kind != "index" && names_split_table(&sql)) {
            return Err(StoreError::SplitSchemaInUse);
        }
    }
    Ok(())
}

// Quoting marks and qualifiers are not identifier characters, so `"split_jobs"`,
// `[split_jobs]` and `main.split_jobs` all yield the bare name.
fn names_split_table(sql: &str) -> bool {
    sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(owns_table)
}
