//! Split resolution and cached memberships share the caller's snapshot or writer transaction.
//! The caller owns commits and rule/view revisions. The resolver owns the membership decision.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, ToSql, Transaction, params, params_from_iter};

use super::common::runtime;
use super::{RuleChange, RuntimeState, SplitStoreError};
use crate::splits::{
    ConfigRevision, InputCompleteness, ResolutionKind, ResolutionSource, ResolveInput,
    RuleDecision, RuntimeGeneration, SplitId, SplitResolution, SplitScope,
    resolve_with_filter_mode,
};
use crate::store::filter;
use crate::store::snoozes::HELD;
use crate::store::view::{IN_INBOX, ids_json};

pub(crate) mod count_projection;
mod counts;
mod route;
mod selected;

pub use counts::counts;
pub(crate) use route::route_effects;
pub(super) use selected::SelectedThread;

type Result<T> = std::result::Result<T, SplitStoreError>;

/// Provider inbox eligibility over `threads t`, independent of split readiness or consent.
/// `EXISTS` retains one conversation even if several messages/folders place it in Inbox.
pub(crate) fn inbox_eligible_sql() -> String {
    format!("({IN_INBOX}) AND NOT ({HELD})")
}

pub(super) fn inbox_eligible_point_sql() -> String {
    format!(
        "({IN_INBOX}) AND NOT ({})",
        crate::store::snoozes::HELD_POINT
    )
}

// A Jev result needs current semantic provenance. Manual winners and local filter
// matches are maintained in the writer transaction and need no prepared message body.
const CURRENT_INCLUDED: &str = "JOIN split_definitions d ON d.id=m.split_id
    JOIN split_thread_state s ON s.thread_id=m.thread_id
    JOIN split_runtime r ON r.singleton=1
    LEFT JOIN split_predictions p ON p.thread_id=m.thread_id AND p.split_id=m.split_id
    LEFT JOIN split_personal_examples pc ON m.personal_revision IS NOT NULL
      AND pc.account_id=(SELECT account_id FROM threads WHERE id=m.thread_id)
      AND pc.split_id=m.split_id AND pc.ordinal=abs(m.personal_revision)
      AND (m.reward_version IS NULL OR EXISTS(SELECT 1 FROM split_reward_models rm
        WHERE rm.account_id=pc.account_id AND rm.split_id=pc.split_id AND rm.active=m.reward_version))
      AND pc.decision=CASE WHEN m.personal_revision>0 THEN 1 ELSE -1 END
      AND m.personal_opposition=(SELECT CASE pc.decision WHEN 1 THEN last_exclude ELSE last_include END
        FROM split_personal_scopes WHERE account_id=pc.account_id AND split_id=pc.split_id)
      AND s.personal_input_revision=s.dirty_revision AND m.source IN ('none','jev') AND d.question_hash<>''
    WHERE r.enabled=1 AND r.ready=1 AND d.enabled=1 AND m.definition_hash=d.definition_hash
      AND CASE WHEN pc.ordinal IS NOT NULL THEN m.personal_revision>0
      ELSE m.kind='included' AND (m.source IN ('conversation','sender','domain') OR
        (m.source='filter' AND d.question_hash='') OR
        (m.source='jev' AND d.question_hash<>'' AND s.prepared_revision=s.dirty_revision
          AND m.input_hash=s.input_hash AND p.input_hash=s.input_hash
          AND p.question_hash=d.question_hash AND p.requested_model=r.model
          AND p.returned_model=r.model AND p.probability=m.probability)) END";

const CONSENTED: &str = "EXISTS(SELECT 1 FROM split_accounts a WHERE a.account_id=t.account_id)";
const BASE_INCLUDED: &str = "JOIN split_definitions d ON d.id=m.split_id
    JOIN split_thread_state s ON s.thread_id=m.thread_id JOIN split_runtime r ON r.singleton=1
    LEFT JOIN split_predictions p ON p.thread_id=m.thread_id AND p.split_id=m.split_id
    WHERE r.enabled=1 AND r.ready=1 AND d.enabled=1 AND m.kind='included'
      AND m.definition_hash=d.definition_hash AND (m.source IN ('conversation','sender','domain')
        OR (m.source='filter' AND d.question_hash='')
        OR (m.source='jev' AND d.question_hash<>'' AND s.prepared_revision=s.dirty_revision
          AND m.input_hash=s.input_hash AND p.input_hash=s.input_hash AND p.question_hash=d.question_hash
          AND p.requested_model=r.model AND p.returned_model=r.model AND p.probability=m.probability))";
const BASE_REMOVES: &str = "d.remove_from_unsorted=1 AND m.removal_safe=1
    AND (m.source IN ('conversation','sender','domain','filter') OR s.completeness='complete')";

fn count_clauses(conn: &Connection) -> Result<(&'static str, &'static str)> {
    Ok(if super::personal::has_examples(conn)? {
        (CURRENT_INCLUDED, REMOVES)
    } else {
        (BASE_INCLUDED, BASE_REMOVES)
    })
}
const REMOVES: &str = "d.remove_from_unsorted=1 AND ((pc.ordinal IS NOT NULL AND m.personal_revision>0)
    OR (m.removal_safe=1 AND (m.source IN ('conversation','sender','domain','filter') OR s.completeness='complete')))";

fn inbox_scope_sql() -> String {
    format!(
        "+t.account_id IN (SELECT value FROM json_each(?)) AND {}",
        inbox_eligible_sql()
    )
}

/// Shared membership condition over `threads t`; `None` selects Unsorted.
///
/// Accounts are the caller's validated current configuration IDs. Empty means no rows.
/// Parameters are anonymous and ordered for composition with the mail reader's filters/paging.
/// This reads only persisted projection/provenance; it never prepares input or resolves models.
#[must_use]
pub fn scope_predicate(accounts: &[i64], split: Option<SplitId>) -> (String, Vec<Value>) {
    let base = inbox_scope_sql();
    let mut values = vec![Value::Text(ids_json(accounts))];
    let predicate = match split {
        Some(split) => {
            values.push(Value::Text(split.to_string()));
            values.push(Value::Text(split.to_string()));
            format!(
                "{base} AND {CONSENTED} AND CASE WHEN EXISTS(SELECT 1 FROM split_personal_scopes) THEN t.id IN
                 (SELECT m.thread_id FROM split_memberships m
                  {CURRENT_INCLUDED} AND m.split_id=?) ELSE t.id IN
                 (SELECT m.thread_id FROM split_memberships m {BASE_INCLUDED} AND m.split_id=?) END"
            )
        }
        // Preserve the original safe-remover index when the profile has no lessons.
        None => format!(
            "{base} AND NOT ({CONSENTED} AND CASE WHEN EXISTS(SELECT 1 FROM split_personal_scopes)
             THEN EXISTS(SELECT m.thread_id
             FROM split_memberships m {CURRENT_INCLUDED}
             AND m.thread_id=t.id AND {REMOVES}) ELSE EXISTS(SELECT m.thread_id
             FROM split_memberships m INDEXED BY split_memberships_safe_removers {BASE_INCLUDED}
             AND m.thread_id=t.id AND {BASE_REMOVES}) END)"
        ),
    };
    (predicate, values)
}

/// Current custom-split eligibility. Retained mail alone cannot recreate removed split state.
///
/// # Errors
/// Returns a store error when the current eligibility snapshot cannot be read.
pub fn eligible_thread(conn: &Connection, thread_id: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(&eligibility_sql("t.id=?1"))?
        .exists(params![thread_id, true])?)
}

fn eligibility_sql(ids: &str) -> String {
    format!(
        "SELECT t.id FROM threads t
         CROSS JOIN split_thread_state s ON s.thread_id=t.id
         CROSS JOIN split_accounts a ON a.account_id=t.account_id
         CROSS JOIN split_runtime r ON r.singleton=1
         WHERE {ids} AND r.enabled=1 AND (r.ready=1 OR NOT ?2) AND {}",
        inbox_eligible_point_sql()
    )
}

fn check_rebuilding(
    conn: &Connection,
    expected_generation: RuntimeGeneration,
    expected_revision: &ConfigRevision,
) -> Result<RuntimeState> {
    let state = runtime(conn)?;
    if state.ready
        || state.generation != expected_generation
        || &state.revision != expected_revision
    {
        return Err(SplitStoreError::Conflict);
    }
    Ok(state)
}

struct ThreadState {
    id: i64,
    account_id: i64,
    account_name: String,
    remote_id: String,
    sender: Option<String>,
    domain: Option<String>,
    dirty_revision: i64,
    prepared_revision: i64,
    input_hash: Option<String>,
    complete: bool,
    selected_messages: bool,
}

fn thread_state(conn: &Connection, id: i64) -> Result<Option<ThreadState>> {
    Ok(conn
        .prepare_cached(
            "SELECT t.account_id,a.name,t.remote_id,s.anchor_sender,s.anchor_domain,
         s.dirty_revision,s.prepared_revision,s.input_hash,s.completeness='complete'
         FROM threads t JOIN accounts a ON a.id=t.account_id
         JOIN split_thread_state s ON s.thread_id=t.id WHERE t.id=?1",
        )?
        .query_row([id], |row| {
            Ok(ThreadState {
                id,
                account_id: row.get(0)?,
                account_name: row.get(1)?,
                remote_id: row.get(2)?,
                sender: row.get(3)?,
                domain: row.get(4)?,
                dirty_revision: row.get(5)?,
                prepared_revision: row.get(6)?,
                input_hash: row.get(7)?,
                complete: row.get(8)?,
                selected_messages: false,
            })
        })
        .optional()?)
}

struct DefinitionState {
    id: SplitId,
    personal: Option<RuleDecision>,
    filter: String,
    filter_only: bool,
    enabled: bool,
    lower: f64,
    upper: f64,
    probability: Option<f64>,
    conversation: Option<String>,
    sender: Option<String>,
    domain: Option<String>,
    remove_from_unsorted: bool,
}

// Keep both prepared SQL shapes static: the published resolver also runs once per scan row.
macro_rules! personal_column {
    () => {
        "(SELECT pc.decision FROM split_memberships m JOIN split_personal_examples pc
      ON pc.account_id=?2 AND pc.split_id=m.split_id AND pc.ordinal=abs(m.personal_revision)
      AND (m.reward_version IS NULL OR EXISTS(SELECT 1 FROM split_reward_models rm
        WHERE rm.account_id=pc.account_id AND rm.split_id=pc.split_id AND rm.active=m.reward_version))
      AND pc.decision=CASE WHEN m.personal_revision>0 THEN 1 ELSE -1 END
      AND m.personal_opposition=(SELECT CASE pc.decision WHEN 1 THEN last_exclude ELSE last_include END
        FROM split_personal_scopes WHERE account_id=pc.account_id AND split_id=pc.split_id)
      JOIN split_thread_state local ON local.thread_id=m.thread_id AND local.personal_input_revision=local.dirty_revision
      WHERE m.thread_id=?1 AND m.split_id=d.id AND m.definition_hash=d.definition_hash)"
    };
}

macro_rules! definitions_sql {
    ($restriction:literal, $personal:expr) => {
        concat!("SELECT d.id,d.filter,d.enabled,d.lower_threshold,d.upper_threshold,
    p.probability,rc.decision,rs.decision,rd.decision,d.question_hash='',d.remove_from_unsorted,",
        $personal," FROM split_definitions d
    LEFT JOIN split_predictions p ON p.thread_id=?1 AND p.split_id=d.id
        AND ?8 AND p.input_hash=?7 AND p.question_hash=d.question_hash
        AND p.requested_model=?6 AND p.returned_model=?6
    LEFT JOIN split_rules rc ON rc.account_id=?2 AND rc.split_id=d.id
        AND rc.scope='conversation' AND rc.subject=?3 AND rc.thread_id=?1
    LEFT JOIN split_rules rs ON rs.account_id=?2 AND rs.split_id=d.id
        AND rs.scope='sender' AND rs.subject=?4 AND rs.thread_id IS NULL
    LEFT JOIN split_rules rd ON rd.account_id=?2 AND rd.split_id=d.id
        AND rd.scope='domain' AND rd.subject=?5 AND rd.thread_id IS NULL", $restriction, " ORDER BY d.id")
    };
}

fn definitions(
    conn: &Connection,
    state: &ThreadState,
    model: &str,
    selected_ids: Option<&str>,
) -> Result<Vec<DefinitionState>> {
    let current = state.prepared_revision == state.dirty_revision && state.input_hash.is_some();
    let sql = match (selected_ids.is_some(), super::personal::legacy(conn)?) {
        (true, false) => definitions_sql!(
            " WHERE d.id IN (SELECT value FROM json_each(?9))",
            personal_column!()
        ),
        (false, false) => definitions_sql!("", personal_column!()),
        (true, true) => {
            definitions_sql!(" WHERE d.id IN (SELECT value FROM json_each(?9))", "NULL")
        }
        (false, true) => definitions_sql!("", "NULL"),
    };
    let mut statement = conn.prepare_cached(sql)?;
    let bindings: [&dyn ToSql; 9] = [
        &state.id,
        &state.account_id,
        &state.remote_id,
        &state.sender,
        &state.domain,
        &model,
        &state.input_hash,
        &current,
        &selected_ids,
    ];
    let count = statement.parameter_count();
    statement
        .query_and_then(&bindings[..count], read_definition)?
        .collect()
}

fn read_definition(row: &rusqlite::Row<'_>) -> Result<DefinitionState> {
    let id: String = row.get(0)?;
    Ok(DefinitionState {
        id: id.parse().map_err(|_| SplitStoreError::InvalidInput)?,
        filter: row.get(1)?,
        enabled: row.get(2)?,
        lower: row.get(3)?,
        upper: row.get(4)?,
        probability: row.get(5)?,
        conversation: row.get(6)?,
        sender: row.get(7)?,
        domain: row.get(8)?,
        filter_only: row.get(9)?,
        remove_from_unsorted: row.get(10)?,
        personal: match row.get::<_, Option<i64>>(11)? {
            Some(1) => Some(RuleDecision::Include),
            Some(-1) => Some(RuleDecision::Exclude),
            _ => None,
        },
    })
}

fn decision(value: Option<&str>) -> Result<Option<RuleDecision>> {
    match value {
        Some("include") => Ok(Some(RuleDecision::Include)),
        Some("exclude") => Ok(Some(RuleDecision::Exclude)),
        Some("cleared") | None => Ok(None),
        Some(_) => Err(SplitStoreError::InvalidInput),
    }
}

fn manual_choice(
    state: &ThreadState,
    split: SplitId,
    scope: SplitScope,
    stored: Option<&str>,
    overlay: &[RuleChange],
) -> Result<Option<RuleDecision>> {
    let subject = match scope {
        SplitScope::Conversation => Some(state.remote_id.as_str()),
        SplitScope::Sender => state.sender.as_deref(),
        SplitScope::Domain => state.domain.as_deref(),
    };
    let thread_id = (scope == SplitScope::Conversation).then_some(state.id);
    if let Some(change) = overlay.iter().rev().find(|change| {
        change.account_id == state.account_id
            && change.split_id == split
            && change.scope == scope
            && Some(change.subject.as_str()) == subject
            && change.thread_id == thread_id
    }) {
        // An explicit None shadows a stored rule; it must not fall back to that old value.
        return Ok(change.decision);
    }
    decision(stored)
}

fn filter_matches(
    conn: &Connection,
    state: &ThreadState,
    definition: &DefinitionState,
) -> Result<bool> {
    let filter = if definition.filter_only {
        filter::parse_local(&definition.filter)
    } else {
        filter::parse(&definition.filter)
    };
    if filter
        .account
        .as_ref()
        .is_some_and(|name| !name.eq_ignore_ascii_case(&state.account_name))
    {
        return Ok(false);
    }
    let predicate = if state.selected_messages {
        filter.selected_message_sql(0)
    } else {
        filter.message_sql(0)
    };
    let Some((clause, values)) = predicate else {
        return Ok(true);
    };
    let sql = format!("SELECT EXISTS(SELECT 1 FROM threads t WHERE t.id=? AND {clause})");
    let mut params = vec![Value::Integer(state.id)];
    params.extend(values);
    Ok(conn
        .prepare_cached(&sql)?
        .query_row(params_from_iter(params), |row| row.get(0))?)
}

fn current_error(conn: &Connection, state: &ThreadState, generation: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM split_jobs WHERE thread_id=?1 AND state='error'
         AND input_hash=?2 AND generation=?3 AND ?4=?5)",
        )?
        .query_row(
            params![
                state.id,
                state.input_hash,
                generation,
                state.prepared_revision,
                state.dirty_revision
            ],
            |row| row.get(0),
        )?)
}

/// Resolve against current authority, optionally replacing exact rule keys without writes.
/// The caller validates overlay subjects/targets and holds the same snapshot for all reads.
pub(crate) fn resolve_thread(
    conn: &Connection,
    thread_id: i64,
    overlay: &[RuleChange],
) -> Result<BTreeMap<SplitId, SplitResolution>> {
    let state = thread_state(conn, thread_id)?.ok_or(SplitStoreError::NotFound)?;
    resolve_thread_state(
        conn,
        &state,
        overlay,
        &runtime(conn)?,
        eligible_thread(conn, thread_id)?,
        true,
    )
}

fn resolve_thread_state(
    conn: &Connection,
    state: &ThreadState,
    overlay: &[RuleChange],
    runtime: &RuntimeState,
    eligible: bool,
    include_personal: bool,
) -> Result<BTreeMap<SplitId, SplitResolution>> {
    let error = current_error(conn, state, runtime.generation.0)?;
    definitions(conn, state, &runtime.model, None)?
        .into_iter()
        .map(|definition| {
            let resolution = resolve_definition(
                conn,
                state,
                &definition,
                overlay,
                eligible,
                error,
                include_personal,
            )?;
            Ok((definition.id, resolution))
        })
        .collect()
}

fn resolve_definition(
    conn: &Connection,
    state: &ThreadState,
    definition: &DefinitionState,
    overlay: &[RuleChange],
    eligible: bool,
    error: bool,
    include_personal: bool,
) -> Result<SplitResolution> {
    let choice = |scope, stored| manual_choice(state, definition.id, scope, stored, overlay);
    let conversation = choice(SplitScope::Conversation, definition.conversation.as_deref())?;
    let sender = choice(SplitScope::Sender, definition.sender.as_deref())?;
    let domain = choice(SplitScope::Domain, definition.domain.as_deref())?;
    let manual = conversation.is_some() || sender.is_some() || domain.is_some();
    let filter_matches =
        !eligible || !definition.enabled || manual || filter_matches(conn, state, definition)?;
    if include_personal
        && eligible
        && definition.enabled
        && !manual
        && filter_matches
        && !definition.filter_only
        && let Some(choice) = definition.personal
    {
        return Ok(personal_resolution(choice));
    }
    Ok(resolve_with_filter_mode(
        &ResolveInput {
            eligible,
            split_enabled: definition.enabled,
            conversation,
            sender,
            domain,
            filter_matches,
            probability: definition.probability,
            error,
            completeness: if state.complete {
                InputCompleteness::Complete
            } else {
                InputCompleteness::Partial {
                    reasons: BTreeSet::new(),
                }
            },
            lower: definition.lower,
            upper: definition.upper,
        },
        definition.filter_only,
    ))
}

fn personal_resolution(choice: RuleDecision) -> SplitResolution {
    let included = choice == RuleDecision::Include;
    SplitResolution {
        kind: if included {
            ResolutionKind::Included
        } else {
            ResolutionKind::Excluded
        },
        source: ResolutionSource::Personal,
        probability: None,
        removal_safe: included,
    }
}

fn kind_name(kind: ResolutionKind) -> &'static str {
    match kind {
        ResolutionKind::Included => "included",
        ResolutionKind::Excluded => "excluded",
        ResolutionKind::Uncertain => "uncertain",
        ResolutionKind::Pending => "pending",
        ResolutionKind::Error => "error",
    }
}

fn source_name(source: ResolutionSource) -> &'static str {
    match source {
        ResolutionSource::Conversation => "conversation",
        ResolutionSource::Sender => "sender",
        ResolutionSource::Domain => "domain",
        ResolutionSource::Filter => "filter",
        ResolutionSource::Personal => "personal",
        ResolutionSource::Jev => "jev",
        ResolutionSource::None => "none",
    }
}

/// Persist current resolutions inside the caller's transaction, without incrementing counters.
/// The caller's command/savepoint owns rollback if any later write fails.
pub(crate) fn reproject(tx: &Transaction<'_>, thread_ids: &[i64]) -> Result<()> {
    let local_rules = super::input::has_local_rules(tx)?;
    for id in thread_ids.iter().copied().collect::<BTreeSet<_>>() {
        if let Some(state) = thread_state(tx, id)? {
            let eligible = eligible_thread(tx, id)?;
            project_thread(tx, state, &runtime(tx)?, eligible, local_rules)?;
        }
    }
    Ok(())
}

/// Stage one bounded page using the same resolver while public queries remain gated by ready=0.
/// The caller checks the full rebuild UUID token and owns page bounds, dirty-queue drain, final
/// publication and counter allocation. This helper rejects stale runtime context and never
/// changes readiness. Its transaction also owns rollback of every staged membership write.
pub(crate) fn reproject_rebuilding(
    tx: &Transaction<'_>,
    thread_ids: &[i64],
    expected_generation: RuntimeGeneration,
    expected_revision: &ConfigRevision,
) -> Result<(Vec<i64>, Vec<i64>)> {
    let runtime = check_rebuilding(tx, expected_generation, expected_revision)?;
    let eligible = tx
        .prepare_cached(&eligibility_sql(
            "t.id IN (SELECT value FROM json_each(?1))",
        ))?
        .query_map(params![ids_json(thread_ids), false], |row| {
            row.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    let ineligible: Vec<_> = thread_ids
        .iter()
        .copied()
        .filter(|id| !eligible.contains(id))
        .collect();
    if !ineligible.is_empty() {
        // The resolver's first branch always excludes ineligible threads, even with manual rules.
        // Preserve the same provenance and clear any formerly included or predicted membership.
        tx.prepare_cached("INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,probability,removal_safe)
            SELECT s.thread_id,d.id,d.definition_hash,s.input_hash,'excluded','none',NULL,0
            FROM split_thread_state s CROSS JOIN split_definitions d WHERE s.thread_id IN (SELECT value FROM json_each(?1))
            ON CONFLICT(thread_id,split_id) DO UPDATE SET definition_hash=excluded.definition_hash,input_hash=excluded.input_hash,
            kind='excluded',source='none',probability=NULL,removal_safe=0
            WHERE (split_memberships.definition_hash,split_memberships.input_hash,split_memberships.kind,
                split_memberships.source,split_memberships.probability,split_memberships.removal_safe)
                IS NOT (excluded.definition_hash,excluded.input_hash,'excluded','none',NULL,0)")?
            .execute([ids_json(&ineligible)])?;
    }
    let local_rules = !eligible.is_empty() && super::input::has_local_rules(tx)?;
    for &id in &eligible {
        let state = thread_state(tx, id)?.ok_or(SplitStoreError::NotFound)?;
        project_thread(tx, state, &runtime, true, local_rules)?;
    }
    Ok((eligible.into_iter().collect(), ineligible))
}

fn project_thread(
    tx: &Transaction<'_>,
    mut state: ThreadState,
    runtime: &RuntimeState,
    eligible: bool,
    local_rules: bool,
) -> Result<()> {
    if eligible && local_rules {
        super::input::capture_local_anchor(tx, state.id, &mut state.sender, &mut state.domain)?;
    }
    // Write the independent base decision. A signed, versioned local decision overlays
    // it on read, so retracting an example immediately reveals any current Jev result.
    for (split, resolution) in resolve_thread_state(tx, &state, &[], runtime, eligible, false)? {
        write_resolution(tx, state.id, split, &resolution)?;
    }
    Ok(())
}

// Put both keys in one row so SQLite can reuse the compiled UPSERT and its triggers across keys.
const WRITE_RESOLUTION_SQL: &str =
    "INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,
         probability,removal_safe) SELECT ?1,d.id,d.definition_hash,s.input_hash,?3,?4,?5,?6
         FROM (SELECT ?1 AS thread_id, ?2 AS split_id) AS target
         CROSS JOIN split_definitions d CROSS JOIN split_thread_state s
         WHERE d.id=target.split_id AND s.thread_id=target.thread_id
         ON CONFLICT(thread_id,split_id) DO UPDATE SET definition_hash=excluded.definition_hash,
         input_hash=excluded.input_hash,kind=excluded.kind,source=excluded.source,
         probability=excluded.probability,removal_safe=excluded.removal_safe";

fn write_resolution(
    tx: &Transaction<'_>,
    thread_id: i64,
    split: SplitId,
    resolution: &SplitResolution,
) -> Result<()> {
    tx.prepare_cached(WRITE_RESOLUTION_SQL)?.execute(params![
        thread_id,
        split.to_string(),
        kind_name(resolution.kind),
        source_name(resolution.source),
        resolution.probability,
        resolution.removal_safe
    ])?;
    Ok(())
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
