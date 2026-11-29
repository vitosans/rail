use std::collections::BTreeSet;

use rusqlite::{Connection, Transaction, params};
use serde_json::json;
use uuid::Uuid;

use super::common::{atomic, bump_view, check_thread, consented, current_input, runtime};
use super::types::StoreResult;
use super::{DirtyReason, RuntimeState, SplitStoreError, view};
use crate::splits::{DefinitionHash, PreparedInput, SplitSnapshot};

pub fn reconcile(tx: &Transaction<'_>, snapshot: &SplitSnapshot) -> StoreResult<RuntimeState> {
    // Compatibility for atomic offline callers. Runtime dispatch uses separate page commands.
    atomic(tx, || {
        let mut progress = super::begin_reconcile(tx, snapshot)?;
        loop {
            if progress.ready_to_finish
                && let Some(state) = super::finish_reconcile(tx, &progress.token)?
            {
                return Ok(state);
            }
            progress = super::reconcile_page(tx, &progress.token)?;
        }
    })
}

pub(super) fn validate_snapshot(conn: &Connection, snapshot: &SplitSnapshot) -> StoreResult<()> {
    if crate::config::splits::validate_request_limit(snapshot.daily_request_limit).is_err()
        || snapshot.definitions.len() > 20
        || !crate::splits::input::pinned_model(&snapshot.model)
    {
        return Err(SplitStoreError::InvalidInput);
    }
    let mut accounts = BTreeSet::new();
    for account in &snapshot.active_accounts {
        let valid: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1 AND address=?2)",
            params![account.account_id, account.address],
            |r| r.get(0),
        )?;
        if !valid || !accounts.insert(account.account_id) {
            return Err(SplitStoreError::Conflict);
        }
    }
    let mut consent = BTreeSet::new();
    if snapshot
        .consented_accounts
        .iter()
        .any(|id| !accounts.contains(id) || !consent.insert(*id))
    {
        return Err(SplitStoreError::InvalidInput);
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for definition in &snapshot.definitions {
        if !ids.insert(definition.id)
            || !names.insert(definition.name.to_lowercase())
            || definition.question.len() > 2000
            || crate::config::splits::validate_definition(definition).is_err()
        {
            return Err(SplitStoreError::InvalidInput);
        }
    }
    Ok(())
}

pub(super) fn dispatch_hash(snapshot: &SplitSnapshot) -> StoreResult<String> {
    let mut accounts: Vec<_> = snapshot
        .active_accounts
        .iter()
        .map(|a| (a.account_id, &a.address))
        .collect();
    accounts.sort();
    let mut consent = snapshot.consented_accounts.clone();
    consent.sort();
    let questions: std::collections::BTreeMap<_, _> = snapshot
        .definitions
        .iter()
        .filter(|d| d.enabled && !d.is_filter_only())
        .map(|d| {
            (
                d.id,
                crate::splits::input::question_hash(d, &snapshot.model),
            )
        })
        .collect();
    let bytes = serde_json::to_vec(&json!({"enabled":snapshot.enabled,"accounts":accounts,
        "consent":consent,"setup":snapshot.setup,"model":snapshot.model,
        "limit":snapshot.daily_request_limit,"questions":questions}))?;
    Ok(DefinitionHash::from_bytes(&bytes).to_string())
}

pub(super) fn write_runtime(
    conn: &Connection,
    snapshot: &SplitSnapshot,
    fingerprint: &str,
    generation: i64,
) -> StoreResult<()> {
    conn.execute("INSERT INTO split_runtime(singleton,config_revision,generation,enabled,ready,model,daily_request_limit,dispatch_hash)
        VALUES(1,?1,?2,?3,0,?4,?5,?6) ON CONFLICT(singleton) DO UPDATE SET
        config_revision=excluded.config_revision,generation=excluded.generation,enabled=excluded.enabled,
        ready=0,model=excluded.model,daily_request_limit=excluded.daily_request_limit,dispatch_hash=excluded.dispatch_hash",
        params![snapshot.revision.as_str(),generation,snapshot.enabled,snapshot.model,snapshot.daily_request_limit,fingerprint])?;
    Ok(())
}

pub(super) fn mirror_definitions(conn: &Connection, snapshot: &SplitSnapshot) -> StoreResult<()> {
    for (position, definition) in snapshot.definitions.iter().enumerate() {
        // The mirror's empty question hash means there is no Jev question to answer.
        // Existing count-index triggers already fence this column on older databases.
        let (criterion, question_hash) = if definition.is_filter_only() {
            ("", String::new())
        } else {
            (
                definition.question.as_str(),
                crate::splits::input::question_hash(definition, &snapshot.model).to_string(),
            )
        };
        let hash = crate::splits::input::definition_hash(definition, &snapshot.model)
            .map_err(|_| SplitStoreError::InvalidInput)?;
        conn.execute("INSERT INTO split_definitions(id,name,question,filter,definition_hash,question_hash,position,
            enabled,hide_empty,remove_from_unsorted,lower_threshold,upper_threshold)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) ON CONFLICT(id) DO UPDATE SET
            name=excluded.name,question=excluded.question,filter=excluded.filter,definition_hash=excluded.definition_hash,
            question_hash=excluded.question_hash,position=excluded.position,enabled=excluded.enabled,
            hide_empty=excluded.hide_empty,remove_from_unsorted=excluded.remove_from_unsorted,
            lower_threshold=excluded.lower_threshold,upper_threshold=excluded.upper_threshold",
            params![definition.id.to_string(),definition.name,criterion,definition.filter,hash.as_str(),
                question_hash,position as i64,definition.enabled,definition.hide_empty,definition.remove_from_unsorted,
                definition.lower,definition.upper])?;
    }
    Ok(())
}

pub(super) fn ensure_state(conn: &Connection, id: i64) -> StoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO split_thread_state(thread_id,incarnation) VALUES(?1,?2)
        ON CONFLICT(thread_id) DO NOTHING",
    )?
    .execute(params![id, Uuid::new_v4().to_string()])?;
    Ok(())
}

pub fn mark_dirty(
    tx: &Transaction<'_>,
    thread_ids: &[i64],
    reason: DirtyReason,
) -> StoreResult<()> {
    if thread_ids.is_empty() {
        return Ok(());
    }
    match runtime(tx) {
        Ok(_) => {}
        Err(SplitStoreError::NotReady) => return Ok(()),
        Err(error) => return Err(error),
    }
    atomic(tx, || {
        let changed = dirty_threads(tx, thread_ids)?;
        if changed.is_empty() {
            // Unconsented mail still contributes to Unsorted. A deleted thread's cascaded
            // membership can also change a public count after its state has disappeared.
            return bump_view(tx);
        }
        if reason == DirtyReason::Semantic {
            let ids = serde_json::to_string(&changed)?;
            tx.execute(
                "UPDATE split_thread_state SET dirty_revision=dirty_revision+1
                WHERE thread_id IN (SELECT value FROM json_each(?1))",
                [&ids],
            )?;
            tx.execute(
                "UPDATE split_jobs SET state='queued',lease_id=NULL,lease_until=NULL,
                request_reserved=0,next_attempt_at=0,error_code=NULL
                WHERE thread_id IN (SELECT value FROM json_each(?1))",
                [&ids],
            )?;
        }
        refresh_dirty_threads(tx, &changed, reason)?;
        bump_view(tx)
    })
}

fn dirty_threads(tx: &Transaction<'_>, thread_ids: &[i64]) -> StoreResult<Vec<i64>> {
    // A first archive-only sync has no projection to invalidate. Keep existing authority
    // current regardless of inbox or consent, and admit new incarnations on inbox entry.
    let sql = format!(
        "SELECT t.id,t.account_id,s.thread_id IS NULL FROM threads t NOT INDEXED
            LEFT JOIN split_thread_state s ON s.thread_id=t.id
            WHERE t.id IN (SELECT value FROM json_each(?1)) AND {}
            AND (s.thread_id IS NOT NULL OR ({})) ORDER BY t.id",
        super::lifecycle::CONFIGURED_THREAD,
        view::inbox_eligible_point_sql()
    );
    let mut statement = tx.prepare_cached(&sql)?;
    let candidates = statement
        .query_map([serde_json::to_string(thread_ids)?], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut changed = Vec::new();
    for (id, account, missing) in candidates {
        if missing {
            if !consented(tx, account)? {
                continue;
            }
            ensure_state(tx, id)?;
        }
        changed.push(id);
    }
    Ok(changed)
}

fn refresh_dirty_threads(
    tx: &Transaction<'_>,
    changed: &[i64],
    reason: DirtyReason,
) -> StoreResult<()> {
    let personal_arrivals =
        reason != DirtyReason::LocalFilter && super::personal::has_unsigned(tx)?;
    if reason != DirtyReason::LocalFilter
        && !super::reward::legacy(tx)?
        && tx
            .prepare_cached("SELECT 1 FROM split_reward_models LIMIT 1")?
            .exists([])?
    {
        for &id in changed {
            if let Some(thread) = super::thread_ref(tx, id)? {
                super::reward::evidence_available(tx, &thread)?;
            }
        }
    }
    if super::lifecycle::defer_projection(tx, changed)? {
        if personal_arrivals {
            super::personal::mark_arrivals(tx, changed)?;
        }
    } else {
        view::reproject(tx, changed)?;
        for id in changed {
            if personal_arrivals {
                super::personal::on_arrival(tx, *id)?;
            }
            refresh_job(tx, *id)?;
        }
    }
    Ok(())
}

pub fn prepare(tx: &Transaction<'_>, input: &PreparedInput) -> StoreResult<bool> {
    atomic(tx, || {
        match check_thread(tx, &input.thread) {
            Ok(()) => {}
            Err(SplitStoreError::Conflict) => return Ok(false),
            Err(error) => return Err(error),
        }
        if !view::eligible_thread(tx, input.thread.thread_id)? {
            return Ok(false);
        }
        let Some((dirty, prepared, old_hash)) = current_input(tx, input.thread.thread_id)? else {
            return Ok(false);
        };
        if dirty != input.expected_dirty_revision {
            return Ok(false);
        }
        if prepared == dirty && old_hash.as_deref() == Some(input.canonical.hash.as_str()) {
            return Ok(true);
        }
        if serde_json::to_vec(&input.canonical.state)?.len() > 24 * 1024 {
            return Err(SplitStoreError::InvalidInput);
        }
        write_prepared(tx, input, old_hash.as_deref())?;
        // The point worker binds both the prepared revision and hash. Even
        // identical bytes under a newly prepared revision need a fresh nonce.
        super::reward::evidence_available(tx, &input.thread)?;
        view::reproject(tx, &[input.thread.thread_id])?;
        super::personal::classify(tx, &input.thread, &input.canonical)?;
        refresh_job(tx, input.thread.thread_id)?;
        bump_view(tx)?;
        Ok(true)
    })
}

fn write_prepared(
    conn: &Connection,
    input: &PreparedInput,
    old_hash: Option<&str>,
) -> StoreResult<()> {
    let completeness = serde_json::to_value(&input.canonical.completeness)?;
    conn.execute(
        "UPDATE split_thread_state SET prepared_revision=dirty_revision,input_hash=?2,
        completeness=?3,partial_reasons_json=?4,anchor_sender=COALESCE(anchor_sender,?5),
        anchor_domain=COALESCE(anchor_domain,?6) WHERE thread_id=?1",
        params![
            input.thread.thread_id,
            input.canonical.hash.as_str(),
            if input.canonical.completeness.is_complete() {
                "complete"
            } else {
                "partial"
            },
            completeness["reasons"].to_string(),
            input.anchor.as_ref().map(|a| a.address.as_str()),
            input.anchor.as_ref().map(|a| a.domain.as_str())
        ],
    )?;
    if old_hash != Some(input.canonical.hash.as_str()) {
        conn.execute("UPDATE split_jobs SET state='queued',lease_id=NULL,lease_until=NULL,request_reserved=0,
            attempts=0,input_hash=?2,question_hashes_json='{}',next_attempt_at=0,error_code=NULL WHERE thread_id=?1",
            params![input.thread.thread_id,input.canonical.hash.as_str()])?;
    }
    Ok(())
}

pub(super) fn refresh_job(conn: &Connection, id: i64) -> StoreResult<()> {
    refresh_job_with_eligibility(conn, id, view::eligible_thread(conn, id)?)
}

pub(super) fn refresh_job_with_eligibility(
    conn: &Connection,
    id: i64,
    eligible: bool,
) -> StoreResult<()> {
    if !eligible {
        return suspend_job(conn, id, false);
    }
    let pending_sql = if super::personal::legacy(conn)? {
        "SELECT EXISTS(SELECT 1 FROM split_memberships m JOIN split_definitions d ON d.id=m.split_id
         WHERE m.thread_id=?1 AND d.enabled=1 AND d.question_hash<>'' AND m.source='none' AND m.kind IN ('pending','error'))"
    } else {
        "SELECT EXISTS(SELECT 1 FROM split_memberships m JOIN split_definitions d
        ON d.id=m.split_id WHERE m.thread_id=?1 AND d.enabled=1 AND d.question_hash<>'' AND m.source='none'
        AND m.kind IN ('pending','error') AND NOT EXISTS (
            SELECT 1 FROM split_personal_examples pc JOIN threads t ON t.id=m.thread_id AND t.account_id=pc.account_id
            JOIN split_thread_state s ON s.thread_id=t.id AND s.personal_input_revision=s.dirty_revision
            WHERE pc.split_id=m.split_id AND pc.ordinal=abs(m.personal_revision)
              AND (m.reward_version IS NULL OR EXISTS(SELECT 1 FROM split_reward_models rm
                WHERE rm.account_id=pc.account_id AND rm.split_id=pc.split_id AND rm.active=m.reward_version))
              AND pc.decision=CASE WHEN m.personal_revision>0 THEN 1 ELSE -1 END
              AND m.personal_opposition=(SELECT CASE pc.decision WHEN 1 THEN last_exclude ELSE last_include END
                FROM split_personal_scopes WHERE account_id=pc.account_id AND split_id=pc.split_id)
              AND m.definition_hash=d.definition_hash))"
    };
    let pending: bool = conn
        .prepare_cached(pending_sql)?
        .query_row([id], |r| r.get(0))?;
    if pending {
        conn.prepare_cached(
            "INSERT INTO split_jobs(thread_id,state) VALUES(?1,'queued')
            ON CONFLICT(thread_id) DO UPDATE SET suspended=0",
        )?
        .execute([id])?;
    } else {
        suspend_job(conn, id, true)?;
    }
    Ok(())
}

fn suspend_job(conn: &Connection, id: i64, preserve_reserved: bool) -> StoreResult<()> {
    // Manual/filter decisions stop new work but can still accept a current answer already paid
    // for. Admission remains closed; Complete resolves the latest manual winners after caching.
    if preserve_reserved
        && conn.execute(
            "UPDATE split_jobs SET suspended=1
            WHERE thread_id=?1 AND state='leased' AND request_reserved=1",
            [id],
        )? > 0
    {
        return Ok(());
    }
    // Eligibility/manual/filter changes do not create a new input/question batch. Keep its
    // attempt ledger and reserved-request deadline, but make every old lease permanently stale.
    conn.execute("UPDATE split_jobs SET suspended=1,
        state=CASE WHEN state='leased' THEN 'queued' ELSE state END,
        next_attempt_at=CASE WHEN state='leased' THEN max(next_attempt_at,lease_until) ELSE next_attempt_at END,
        lease_id=NULL,lease_until=NULL,request_reserved=0 WHERE thread_id=?1", [id])?;
    Ok(())
}
