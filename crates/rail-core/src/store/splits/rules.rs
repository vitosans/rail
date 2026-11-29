use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, ToSql, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::common::{atomic, bump_view, check_thread, next_rule_revision, runtime, snapshot_read};
use super::schema::refresh_job;
use super::types::StoreResult;
use super::{RuleChange, RuntimeState, SplitStoreError, view};
use crate::ops::splits::{
    SplitRoutePreviewResponse, SplitRouteRequest, SplitRouteResponse, SplitRulesListResponse,
    SplitRulesResetRequest, SplitRulesResetResponse, SplitUndoResponse,
};
use crate::splits::{
    ApplicableRule, ConfigRevision, RouteOutcome, RoutingSender, RuleDecision, RuleRevision,
    RulesRevision, SplitId, SplitScope, ThreadRef, UndoToken,
};

mod teach;
pub use teach::bulk::{BulkAdmission, BulkUndoAdmission, teach_bulk_read};
pub(crate) use teach::bulk::{bulk_undo_deadline, expire_bulk_undo};
#[cfg(test)]
pub(crate) use teach::bulk::{prepare_bulk_feedback, prepare_bulk_undo};
pub(super) use teach::bulk::{teach_bulk_apply, teach_bulk_undo};
#[cfg(test)]
pub(crate) use teach::prepare_feedback;
pub use teach::teach_read;
pub(super) use teach::{teach_apply, teach_feedback, teach_undo};

struct RouteAnalysis {
    state: RuntimeState,
    changes: Vec<RuleChange>,
    affected: Vec<i64>,
    count: u64,
    selected: Vec<RouteOutcome>,
}

#[derive(Serialize, Deserialize)]
struct BeforeImage {
    change: RuleChange,
    previous: Option<RuleDecision>,
}
#[derive(Serialize, Deserialize)]
struct AfterImage {
    change: RuleChange,
    revision: i64,
}

pub fn preview_route(
    conn: &Connection,
    request: &SplitRouteRequest,
) -> StoreResult<SplitRoutePreviewResponse> {
    snapshot_read(conn, |conn| {
        let analysis = analyze_route(conn, request)?;
        Ok(SplitRoutePreviewResponse {
            revision: analysis.state.revision,
            view_revision: analysis.state.view_revision,
            rules_revision: analysis.state.rules_revision,
            affected_conversations: analysis.count,
            selected_outcomes: analysis.selected,
        })
    })
}

pub fn route(
    tx: &Transaction<'_>,
    request: &SplitRouteRequest,
    now: i64,
) -> StoreResult<SplitRouteResponse> {
    atomic(tx, || {
        let analysis = analyze_route(tx, request)?;
        let token = write_action(tx, &analysis.changes, now)?;
        reproject_action(tx, &analysis.affected)?;
        let state = runtime(tx)?;
        Ok(SplitRouteResponse {
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
            undo_token: token,
            affected_conversations: analysis.count,
            selected_outcomes: analysis.selected,
        })
    })
}

fn analyze_route(conn: &Connection, request: &SplitRouteRequest) -> StoreResult<RouteAnalysis> {
    let state = check_revisions(
        conn,
        &request.expected_revision,
        request.expected_rules_revision,
    )?;
    if request.threads.is_empty()
        || request.threads.len() > 100
        || (request.source_split_id.is_none() && request.destination_split_id.is_none())
        || request.source_split_id == request.destination_split_id
        || (request.scope != SplitScope::Conversation && request.threads.len() != 1)
    {
        return Err(SplitStoreError::InvalidInput);
    }
    for id in [request.source_split_id, request.destination_split_id]
        .into_iter()
        .flatten()
    {
        check_split(conn, id, true)?;
    }
    let changes = route_changes(conn, request)?;
    let affected = affected_threads(conn, &changes)?;
    let (count, selected) = view::route_effects(
        conn,
        &affected,
        &request.threads,
        request.source_split_id,
        request.destination_split_id,
        &changes,
    )?;
    Ok(RouteAnalysis {
        state,
        changes,
        affected,
        count,
        selected,
    })
}

fn route_changes(conn: &Connection, request: &SplitRouteRequest) -> StoreResult<Vec<RuleChange>> {
    let mut seen = BTreeSet::new();
    let mut changes = Vec::new();
    for thread in &request.threads {
        check_thread(conn, thread)?;
        if !seen.insert(thread.thread_id) || !view::eligible_thread(conn, thread.thread_id)? {
            return Err(SplitStoreError::Conflict);
        }
        let subject = subject(conn, thread, request.scope)?;
        for (id, decision) in [
            (request.source_split_id, RuleDecision::Exclude),
            (request.destination_split_id, RuleDecision::Include),
        ] {
            if let Some(split_id) = id {
                changes.push(RuleChange {
                    account_id: thread.account_id,
                    split_id,
                    scope: request.scope,
                    subject: subject.clone(),
                    thread_id: (request.scope == SplitScope::Conversation)
                        .then_some(thread.thread_id),
                    decision: Some(decision),
                });
            }
        }
    }
    Ok(changes)
}

fn check_revisions(
    conn: &Connection,
    revision: &ConfigRevision,
    rules: RulesRevision,
) -> StoreResult<RuntimeState> {
    let state = runtime(conn)?;
    if !state.enabled || !state.ready {
        return Err(SplitStoreError::NotReady);
    }
    if &state.revision != revision || state.rules_revision != rules {
        return Err(SplitStoreError::Conflict);
    }
    Ok(state)
}

fn check_split(conn: &Connection, id: SplitId, require_enabled: bool) -> StoreResult<()> {
    let enabled: Option<bool> = conn
        .query_row(
            "SELECT enabled FROM split_definitions WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    if enabled.is_none() {
        return Err(SplitStoreError::NotFound);
    }
    if require_enabled && enabled == Some(false) {
        return Err(SplitStoreError::Conflict);
    }
    Ok(())
}

fn subject(conn: &Connection, thread: &ThreadRef, scope: SplitScope) -> StoreResult<String> {
    match scope {
        SplitScope::Conversation => Ok(thread.remote_thread_id.clone()),
        SplitScope::Sender | SplitScope::Domain => {
            let anchor = anchor(conn, thread.thread_id)?.ok_or(SplitStoreError::InvalidInput)?;
            Ok(if scope == SplitScope::Sender {
                anchor.address
            } else {
                anchor.domain
            })
        }
    }
}

fn anchor(conn: &Connection, id: i64) -> StoreResult<Option<RoutingSender>> {
    let (sender, domain): (Option<String>, Option<String>) = conn.query_row(
        "SELECT anchor_sender,anchor_domain FROM split_thread_state WHERE thread_id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    match (sender, domain) {
        (Some(address), Some(domain)) => Ok(Some(RoutingSender { address, domain })),
        (None, None) => Ok(None),
        _ => Err(SplitStoreError::InvalidInput),
    }
}

pub(super) const fn scope_word(scope: SplitScope) -> &'static str {
    match scope {
        SplitScope::Conversation => "conversation",
        SplitScope::Sender => "sender",
        SplitScope::Domain => "domain",
    }
}

fn decision_word(decision: Option<RuleDecision>) -> &'static str {
    match decision {
        Some(RuleDecision::Include) => "include",
        Some(RuleDecision::Exclude) => "exclude",
        None => "cleared",
    }
}

fn parse_decision(value: &str) -> StoreResult<Option<RuleDecision>> {
    match value {
        "include" => Ok(Some(RuleDecision::Include)),
        "exclude" => Ok(Some(RuleDecision::Exclude)),
        "cleared" => Ok(None),
        _ => Err(SplitStoreError::InvalidInput),
    }
}

fn existing_rule(
    conn: &Connection,
    change: &RuleChange,
) -> StoreResult<Option<(Option<RuleDecision>, i64)>> {
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT decision,revision FROM split_rules
        WHERE account_id=?1 AND split_id=?2 AND scope=?3 AND subject=?4",
            params![
                change.account_id,
                change.split_id.to_string(),
                scope_word(change.scope),
                change.subject
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(decision, revision)| Ok((parse_decision(&decision)?, revision)))
        .transpose()
}

fn affected_threads(conn: &Connection, changes: &[RuleChange]) -> StoreResult<Vec<i64>> {
    let mut ids = BTreeSet::new();
    for change in changes {
        // Separate shapes let SQLite use the primary key for a conversation correction or undo.
        let (column, key): (&str, &dyn ToSql) = match change.scope {
            SplitScope::Conversation => ("t.id", &change.thread_id),
            SplitScope::Sender => ("s.anchor_sender", &change.subject),
            SplitScope::Domain => ("s.anchor_domain", &change.subject),
        };
        let sql = format!(
            "SELECT t.id FROM threads t JOIN split_thread_state s ON s.thread_id=t.id
             WHERE t.account_id=?1 AND {column}=?2"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![change.account_id, key], |row| row.get::<_, i64>(0))?;
        for row in rows {
            ids.insert(row?);
        }
    }
    Ok(ids.into_iter().collect())
}

fn write_action(conn: &Connection, changes: &[RuleChange], now: i64) -> StoreResult<UndoToken> {
    if changes.len() > 200 {
        return Err(SplitStoreError::InvalidInput);
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    for change in changes {
        before.push(BeforeImage {
            change: change.clone(),
            previous: existing_rule(conn, change)?.and_then(|row| row.0),
        });
    }
    for change in changes {
        after.push(AfterImage {
            change: change.clone(),
            revision: write_rule(conn, change, now)?,
        });
    }
    conn.execute("DELETE FROM split_undo WHERE expires_at<=?1", [now])?;
    store_undo(conn, now, &before, &after)
}

fn store_undo(
    conn: &Connection,
    now: i64,
    before: &impl Serialize,
    after: &impl Serialize,
) -> StoreResult<UndoToken> {
    let expires = now.checked_add(600).ok_or(SplitStoreError::InvalidInput)?;
    let token = UndoToken::new();
    conn.execute(
        "INSERT INTO split_undo(token,created_at,expires_at,before_json,expected_after_json)
        VALUES(?1,?2,?3,?4,?5)",
        params![
            token.to_string(),
            now,
            expires,
            serde_json::to_string(before)?,
            serde_json::to_string(after)?
        ],
    )?;
    Ok(token)
}

fn write_rule(conn: &Connection, change: &RuleChange, now: i64) -> StoreResult<i64> {
    let revision = next_rule_revision(conn)?;
    write_rule_at(conn, change, now, revision)?;
    Ok(revision)
}

fn write_rule_at(
    conn: &Connection,
    change: &RuleChange,
    now: i64,
    revision: i64,
) -> StoreResult<()> {
    conn.execute("INSERT INTO split_rules(id,account_id,split_id,scope,subject,thread_id,decision,revision,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(account_id,split_id,scope,subject)
        DO UPDATE SET decision=excluded.decision,revision=excluded.revision,updated_at=excluded.updated_at",
        params![Uuid::new_v4().to_string(),change.account_id,change.split_id.to_string(),scope_word(change.scope),
            change.subject,change.thread_id,decision_word(change.decision),revision,now])?;
    Ok(())
}

fn reproject_action(tx: &Transaction<'_>, ids: &[i64]) -> StoreResult<()> {
    if super::lifecycle::defer_projection(tx, ids)? {
        return bump_view(tx);
    }
    for page in ids.chunks(100) {
        view::reproject(tx, page)?;
    }
    for id in ids {
        refresh_job(tx, *id)?;
    }
    bump_view(tx)
}

pub fn reset_rules(
    tx: &Transaction<'_>,
    request: &SplitRulesResetRequest,
    now: i64,
) -> StoreResult<SplitRulesResetResponse> {
    atomic(tx, || {
        check_revisions(
            tx,
            &request.expected_revision,
            request.expected_rules_revision,
        )?;
        check_thread(tx, &request.thread)?;
        if !view::eligible_thread(tx, request.thread.thread_id)? {
            return Err(SplitStoreError::Conflict);
        }
        if request.split_id.is_none() && request.scope != SplitScope::Conversation {
            return Err(SplitStoreError::InvalidInput);
        }
        if let Some(id) = request.split_id {
            check_split(tx, id, false)?;
        }
        let changes = reset_changes(tx, request)?;
        let affected = affected_threads(tx, &changes)?;
        let token = write_action(tx, &changes, now)?;
        reproject_action(tx, &affected)?;
        let state = runtime(tx)?;
        Ok(SplitRulesResetResponse {
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
            undo_token: token,
        })
    })
}

fn reset_changes(
    tx: &Transaction<'_>,
    request: &SplitRulesResetRequest,
) -> StoreResult<Vec<RuleChange>> {
    let subject = subject(tx, &request.thread, request.scope)?;
    let selected = request.split_id.map(|id| id.to_string());
    let ids = tx
        .prepare(
            "SELECT split_id FROM split_rules WHERE account_id=?1 AND scope=?2
            AND subject=?3 AND decision<>'cleared' AND (?4 IS NULL OR split_id=?4)",
        )?
        .query_map(
            params![
                request.thread.account_id,
                scope_word(request.scope),
                subject,
                selected
            ],
            |r| r.get::<_, String>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    ids.into_iter()
        .map(|id| {
            Ok(RuleChange {
                account_id: request.thread.account_id,
                split_id: id.parse().map_err(|_| SplitStoreError::InvalidInput)?,
                scope: request.scope,
                subject: subject.clone(),
                thread_id: (request.scope == SplitScope::Conversation)
                    .then_some(request.thread.thread_id),
                decision: None,
            })
        })
        .collect()
}

pub fn undo(tx: &Transaction<'_>, token: UndoToken, now: i64) -> StoreResult<SplitUndoResponse> {
    atomic(tx, || {
        let changes = undo_changes(tx, token, now)?;
        let affected = affected_threads(tx, &changes)?;
        for change in &changes {
            if !super::lifecycle::current_rule_target(tx, change.account_id, change.split_id)? {
                return Err(SplitStoreError::UndoConflict);
            }
            write_rule(tx, change, now)?;
        }
        tx.execute("DELETE FROM split_undo WHERE token=?1", [token.to_string()])?;
        reproject_action(tx, &affected)?;
        let state = runtime(tx)?;
        Ok(SplitUndoResponse {
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
        })
    })
}

fn undo_changes(tx: &Transaction<'_>, token: UndoToken, now: i64) -> StoreResult<Vec<RuleChange>> {
    let row: Option<(i64, String, String)> = tx
        .query_row(
            "SELECT expires_at,before_json,expected_after_json
            FROM split_undo WHERE token=?1",
            [token.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (expires, before, after) = row.ok_or(SplitStoreError::UndoExpired)?;
    if now >= expires {
        return Err(SplitStoreError::UndoExpired);
    }
    // An object marks a selected action whose origin and epoch must be rechecked.
    if before.trim_start().starts_with('{') {
        return Err(SplitStoreError::UndoConflict);
    }
    let before: Vec<BeforeImage> = serde_json::from_str(&before)?;
    let after: Vec<AfterImage> = serde_json::from_str(&after)?;
    if before.len() != after.len() || before.len() > 200 {
        return Err(SplitStoreError::UndoConflict);
    }
    for (original, expected) in before.iter().zip(&after) {
        if original.change != expected.change {
            return Err(SplitStoreError::UndoConflict);
        }
        if existing_rule(tx, &expected.change)?.map(|row| row.1) != Some(expected.revision) {
            return Err(SplitStoreError::UndoConflict);
        }
    }
    let changes: Vec<_> = before
        .into_iter()
        .map(|before| RuleChange {
            decision: before.previous,
            ..before.change
        })
        .collect();
    Ok(changes)
}

pub fn rules_list(conn: &Connection, thread: &ThreadRef) -> StoreResult<SplitRulesListResponse> {
    rules_list_with_versions(conn, thread, false)
}

pub fn rules_list_with_versions(
    conn: &Connection,
    thread: &ThreadRef,
    include_versions: bool,
) -> StoreResult<SplitRulesListResponse> {
    snapshot_read(conn, |conn| {
        check_thread(conn, thread)?;
        let state = runtime(conn)?;
        let anchor = anchor(conn, thread.thread_id)?;
        let applicable = applicable_rules(conn, thread, anchor.as_ref())?;
        let resolutions = view::resolve_thread(conn, thread.thread_id, &[])?;
        let question_versions = if include_versions {
            super::prediction_version::for_resolutions(conn, thread.thread_id, &resolutions)?
        } else {
            Default::default()
        };
        Ok(SplitRulesListResponse {
            revision: state.revision,
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
            routing_sender: anchor,
            applicable_rules: applicable,
            resolutions,
            question_versions,
        })
    })
}

// Use the conversation's local identity and two complete rule keys per definition. An
// account can accumulate many conversation decisions while its split count stays bounded.
pub(super) const APPLICABLE_RULES_SQL: &str = "
    WITH anchors(scope,subject) AS (VALUES ('sender',?3),('domain',?4))
    SELECT split_id,scope,subject,decision,revision
    FROM split_rules INDEXED BY split_rules_by_thread
    WHERE thread_id=?2 AND account_id=?1 AND scope='conversation' AND decision<>'cleared'
    UNION ALL
    SELECT r.split_id,r.scope,r.subject,r.decision,r.revision
    FROM split_definitions d CROSS JOIN anchors a CROSS JOIN split_rules r
    WHERE r.account_id=?1 AND r.split_id=d.id AND r.scope=a.scope AND r.subject=a.subject
      AND r.decision<>'cleared'
    ORDER BY 1,2";

fn applicable_rules(
    conn: &Connection,
    thread: &ThreadRef,
    anchor: Option<&RoutingSender>,
) -> StoreResult<Vec<ApplicableRule>> {
    let mut statement = conn.prepare_cached(APPLICABLE_RULES_SQL)?;
    let rows = statement
        .query_map(
            params![
                thread.account_id,
                thread.thread_id,
                anchor.map(|a| a.address.as_str()),
                anchor.map(|a| a.domain.as_str())
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(id, scope, subject, decision, revision)| {
            Ok(ApplicableRule {
                split_id: id.parse().map_err(|_| SplitStoreError::InvalidInput)?,
                scope: match scope.as_str() {
                    "conversation" => SplitScope::Conversation,
                    "sender" => SplitScope::Sender,
                    "domain" => SplitScope::Domain,
                    _ => return Err(SplitStoreError::InvalidInput),
                },
                subject,
                decision: parse_decision(&decision)?.ok_or(SplitStoreError::InvalidInput)?,
                revision: RuleRevision(revision),
            })
        })
        .collect()
}
