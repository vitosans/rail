//! Producer metadata belongs to the current prediction. Historical rows use the original
//! wording, including rows written by v17 executables after a same-profile rollback.

use std::collections::BTreeMap;

use rusqlite::{Connection, Result};

use super::{SplitStoreError, types::StoreResult};
use crate::splits::input::BASELINE_QUESTION_TEMPLATE;
use crate::splits::{ResolutionSource, SplitId, SplitResolution};

const ADD_VERSION: &str =
    "ALTER TABLE split_predictions ADD COLUMN question_template_version INTEGER NOT NULL DEFAULT 1";
const RESET_TRIGGER: &str = "CREATE TRIGGER split_predictions_legacy_question_version
    AFTER UPDATE OF input_hash,question_hash,requested_model,returned_model,probability,computed_at ON split_predictions
    WHEN NEW.question_template_version <> 1
    BEGIN
        UPDATE split_predictions SET question_template_version=1
        WHERE thread_id=NEW.thread_id AND split_id=NEW.split_id;
    END";

#[derive(PartialEq, Eq)]
enum Layout {
    Legacy,
    Versioned,
    Unverified,
}

fn layout(conn: &Connection) -> Result<Layout> {
    let mut statement = conn.prepare_cached(
        "SELECT (SELECT type='INTEGER' AND [notnull]=1 AND dflt_value='1' AND hidden=0
            FROM pragma_table_xinfo('split_predictions','main') WHERE name='question_template_version'),
         (SELECT type='trigger' AND tbl_name='split_predictions' AND sql=?1 FROM main.sqlite_schema
            WHERE name='split_predictions_legacy_question_version')",
    )?;
    let shape: (Option<bool>, Option<bool>) =
        statement.query_row([RESET_TRIGGER], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(match shape {
        (None, None) => Layout::Legacy,
        (Some(true), Some(true)) => Layout::Versioned,
        _ => Layout::Unverified,
    })
}

pub(crate) fn installed(conn: &Connection) -> Result<bool> {
    Ok(layout(conn)? == Layout::Versioned)
}

pub(crate) fn install_objects(conn: &Connection) -> Result<()> {
    conn.execute_batch(ADD_VERSION)?;
    conn.execute_batch(RESET_TRIGGER)
}

/// Called inside the writer transaction and only for a non-baseline result. SQLite adds a
/// constant default without visiting old rows. The original executable still sees schema 17.
pub(super) fn ensure_installed(conn: &Connection) -> Result<()> {
    match layout(conn)? {
        Layout::Versioned => return Ok(()),
        Layout::Unverified => return Err(rusqlite::Error::InvalidQuery),
        Layout::Legacy => {}
    }
    let shape = super::view::count_projection::budget_migration_shape(conn)?;
    install_objects(conn)?;
    if let Some(shape) = shape {
        super::view::count_projection::finish_budget_migration(conn, &shape)?;
    }
    Ok(())
}

pub(super) fn for_resolutions(
    conn: &Connection,
    thread_id: i64,
    resolutions: &BTreeMap<SplitId, SplitResolution>,
) -> StoreResult<BTreeMap<SplitId, u32>> {
    let mut versions: BTreeMap<_, _> = resolutions
        .iter()
        .filter(|(_, result)| result.source == ResolutionSource::Jev)
        .map(|(id, _)| (*id, BASELINE_QUESTION_TEMPLATE.version()))
        .collect();
    if versions.is_empty() {
        return Ok(versions);
    }
    match layout(conn)? {
        Layout::Legacy => return Ok(versions),
        // A missing or replaced reset trigger makes intervening legacy writes unknowable.
        // Keep the actual decisions and their correction controls available.
        Layout::Unverified => return Ok(BTreeMap::new()),
        Layout::Versioned => {}
    }
    let mut stmt = conn.prepare_cached(
        "SELECT split_id,CASE WHEN typeof(question_template_version)='integer'
         AND question_template_version BETWEEN 1 AND ?2 THEN question_template_version END
         FROM split_predictions WHERE thread_id=?1 AND question_template_version<>1
         AND split_id IN (SELECT value FROM json_each(?3))",
    )?;
    let ids = serde_json::to_string(&versions.keys().collect::<Vec<_>>())?;
    let mut rows = stmt.query(rusqlite::params![thread_id, u32::MAX, ids])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let id: SplitId = id.parse().map_err(|_| SplitStoreError::InvalidInput)?;
        if let std::collections::btree_map::Entry::Occupied(mut entry) = versions.entry(id) {
            if let Some(version) = row.get(1)? {
                entry.insert(version);
            } else {
                entry.remove();
            }
        }
    }
    Ok(versions)
}
