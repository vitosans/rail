//! Preview the visible effect of a proposed route in the caller's snapshot.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use super::{Result, inbox_eligible_point_sql, resolve_thread};
use crate::splits::{
    ResolutionKind, RouteOutcome, SplitDecision, SplitId, SplitResolution, ThreadRef,
    remains_unsorted,
};
use crate::store::splits::common::check_thread;
use crate::store::splits::{RuleChange, SplitStoreError};

/// Compare visible memberships before/after an overlay in the caller's consistent snapshot.
/// The caller owns selection/CAS validation and candidate selection for broad rules. Preview and
/// commit call this same read-only calculation before persisting changes. Selected order is kept.
pub(crate) fn route_effects(
    conn: &Connection,
    affected_thread_ids: &[i64],
    selected: &[ThreadRef],
    source: Option<SplitId>,
    destination: Option<SplitId>,
    overlay: &[RuleChange],
) -> Result<(u64, Vec<RouteOutcome>)> {
    for thread in selected {
        check_thread(conn, thread)?;
    }
    let removing = removing_splits(conn)?;
    let selected_ids: BTreeSet<_> = selected.iter().map(|thread| thread.thread_id).collect();
    let mut candidates: BTreeSet<_> = affected_thread_ids.iter().copied().collect();
    candidates.extend(&selected_ids);
    let mut affected = 0;
    let mut selected_resolutions = BTreeMap::new();
    for id in candidates {
        let before = resolve_thread(conn, id, &[])?;
        let after = resolve_thread(conn, id, overlay)?;
        let eligible = inbox_eligible(conn, id)?;
        if visible_memberships(&before, &removing, eligible)
            != visible_memberships(&after, &removing, eligible)
        {
            affected += 1;
        }
        if selected_ids.contains(&id) {
            selected_resolutions.insert(id, after);
        }
    }
    let outcomes = selected
        .iter()
        .map(|thread| {
            let resolutions = selected_resolutions
                .get(&thread.thread_id)
                .ok_or(SplitStoreError::NotFound)?;
            route_outcome(thread, resolutions, source, destination)
        })
        .collect::<Result<_>>()?;
    Ok((affected, outcomes))
}

fn inbox_eligible(conn: &Connection, id: i64) -> Result<bool> {
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM threads t WHERE t.id=?1 AND {})",
        inbox_eligible_point_sql()
    );
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([id], |row| row.get(0))?)
}

fn removing_splits(conn: &Connection) -> Result<BTreeSet<SplitId>> {
    let mut statement = conn.prepare(
        "SELECT id FROM split_definitions
        WHERE enabled=1 AND remove_from_unsorted=1",
    )?;
    statement
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|row| row?.parse().map_err(|_| SplitStoreError::InvalidInput))
        .collect()
}

pub(super) fn visible_memberships(
    resolutions: &BTreeMap<SplitId, SplitResolution>,
    removing: &BTreeSet<SplitId>,
    eligible: bool,
) -> (BTreeSet<SplitId>, bool) {
    let included = resolutions
        .iter()
        .filter_map(|(id, resolution)| (resolution.kind == ResolutionKind::Included).then_some(*id))
        .collect();
    let decisions: Vec<_> = resolutions
        .iter()
        .map(|(id, resolution)| SplitDecision {
            enabled: removing.contains(id),
            remove_from_unsorted: removing.contains(id),
            resolution: resolution.clone(),
        })
        .collect();
    (included, remains_unsorted(eligible, &decisions))
}

pub(super) fn route_outcome(
    thread: &ThreadRef,
    resolutions: &BTreeMap<SplitId, SplitResolution>,
    source: Option<SplitId>,
    destination: Option<SplitId>,
) -> Result<RouteOutcome> {
    let lookup = |id: SplitId| {
        resolutions
            .get(&id)
            .cloned()
            .ok_or(SplitStoreError::NotFound)
    };
    let source_resolution = source.map(lookup).transpose()?;
    let destination_resolution = destination.map(lookup).transpose()?;
    let requested_effect_applied = source_resolution
        .as_ref()
        .is_none_or(|resolution| resolution.kind == ResolutionKind::Excluded)
        && destination_resolution
            .as_ref()
            .is_none_or(|resolution| resolution.kind == ResolutionKind::Included);
    Ok(RouteOutcome {
        thread: thread.clone(),
        source_resolution,
        destination_resolution,
        requested_effect_applied,
    })
}
