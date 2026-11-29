//! Report the question template that produced each current model decision.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};

use super::{SplitStoreError, types::StoreResult};
use crate::splits::{ResolutionSource, SplitId, SplitResolution};

pub(super) fn for_resolutions(
    conn: &Connection,
    thread_id: i64,
    resolutions: &BTreeMap<SplitId, SplitResolution>,
) -> StoreResult<BTreeMap<SplitId, u32>> {
    let ids: Vec<_> = resolutions
        .iter()
        .filter(|(_, result)| result.source == ResolutionSource::Model)
        .map(|(id, _)| *id)
        .collect();
    let mut versions = BTreeMap::new();
    if ids.is_empty() {
        return Ok(versions);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT split_id,question_template_version FROM split_predictions
         WHERE thread_id=?1 AND split_id IN (SELECT value FROM json_each(?2))",
    )?;
    let mut rows = stmt.query(params![thread_id, serde_json::to_string(&ids)?])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        versions.insert(
            id.parse().map_err(|_| SplitStoreError::InvalidInput)?,
            row.get(1)?,
        );
    }
    Ok(versions)
}
