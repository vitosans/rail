use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use uuid::Uuid;

use super::common::{
    atomic, bump_view, check_thread, current_input, runtime, snapshot_read, thread_ref,
};
use super::schema::refresh_job;
use super::types::StoreResult;
use super::{BudgetReservation, FailureKind, RequestReservation, SplitStoreError, view};
use crate::splits::input::{
    ACTIVE_QUESTION_TEMPLATE, BASELINE_QUESTION_TEMPLATE, QuestionTemplate,
};
use crate::splits::{
    ClaimedEvaluation, EvaluationRequest, LeaseToken, PreparedInput, QuestionHash,
    ResolutionSource, RuntimeGeneration, SplitId, ThreadRef, ValidatedBatch,
};

struct Job {
    state: String,
    suspended: bool,
    lease_id: Option<String>,
    lease_until: Option<i64>,
    generation: Option<i64>,
    input_hash: Option<String>,
    questions: String,
    attempts: u32,
    due: i64,
    reserved: bool,
}

fn job(conn: &Connection, id: i64) -> StoreResult<Option<Job>> {
    Ok(conn
        .query_row(
            "SELECT state,lease_id,lease_until,generation,input_hash,question_hashes_json,
        attempts,next_attempt_at,request_reserved,suspended FROM split_jobs WHERE thread_id=?1",
            [id],
            |r| {
                Ok(Job {
                    state: r.get(0)?,
                    lease_id: r.get(1)?,
                    lease_until: r.get(2)?,
                    generation: r.get(3)?,
                    input_hash: r.get(4)?,
                    questions: r.get(5)?,
                    attempts: r.get(6)?,
                    due: r.get(7)?,
                    reserved: r.get(8)?,
                    suspended: r.get(9)?,
                })
            },
        )
        .optional()?)
}

/// Due candidates interleave accounts. The scheduler retains its round-robin account cursor.
pub fn due_threads(conn: &Connection, now: i64, limit: usize) -> StoreResult<Vec<ThreadRef>> {
    due_threads_scoped(conn, None, now, limit)
}

pub fn due_threads_for_account(
    conn: &Connection,
    account: i64,
    now: i64,
    limit: usize,
) -> StoreResult<Vec<ThreadRef>> {
    due_threads_scoped(conn, Some(account), now, limit)
}

fn due_threads_scoped(
    conn: &Connection,
    account: Option<i64>,
    now: i64,
    limit: usize,
) -> StoreResult<Vec<ThreadRef>> {
    snapshot_read(conn, |conn| {
        let state = runtime(conn)?;
        if !state.enabled || !state.ready || super::status::pause(conn)?.is_some() {
            return Ok(Vec::new());
        }
        // Claim compares the input and question hashes. Even an exhausted queued
        // job needs that local decision after interrupted preparation or re-entry.
        let sql=format!("SELECT thread_id FROM (SELECT j.thread_id,t.account_id,j.next_attempt_at,
        row_number() OVER(PARTITION BY t.account_id ORDER BY j.next_attempt_at,j.thread_id) AS turn
        FROM split_jobs j JOIN threads t ON t.id=j.thread_id JOIN split_accounts a ON a.account_id=t.account_id
        WHERE j.suspended=0 AND ((j.state IN ('queued','retry','budget_paused') AND j.next_attempt_at<=?1)
          OR (j.state='leased' AND j.lease_until<=?1)
          OR (j.state<>'leased' AND j.input_hash IS NOT NULL AND j.error_code IS NOT 'input_limited'
              AND ((j.state='error' AND j.generation IS NOT ?4)
                   OR EXISTS(SELECT 1 FROM split_thread_state s WHERE s.thread_id=j.thread_id
                    AND s.prepared_revision<>s.dirty_revision))))
          AND (?3 IS NULL OR t.account_id=?3) AND {})
        ORDER BY turn,next_attempt_at,account_id,thread_id LIMIT ?2",view::inbox_eligible_sql());
        let ids = conn
            .prepare(&sql)?
            .query_map(
                params![now, limit.min(100) as i64, account, state.generation.0],
                |r| r.get::<_, i64>(0),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        ids.into_iter()
            .map(|id| thread_ref(conn, id)?.ok_or(SplitStoreError::Conflict))
            .collect()
    })
}

/// Preflight only. A separate successful reservation is required before starting HTTP.
pub fn lease_is_current(conn: &Connection, lease: &LeaseToken, now: i64) -> StoreResult<bool> {
    snapshot_read(conn, |conn| {
        if super::status::provider_retry_after(conn, now)?.is_some()
            || super::recovery::hold(conn, now, Some(lease))?.is_some()
            || !lease_current(conn, lease, now, false)?
            || !view::eligible_thread(conn, lease.thread.thread_id)?
        {
            return Ok(false);
        }
        // A legacy mail writer can replace a verified body without advancing
        // the split revision. Check the projection that would leave now.
        let raw = super::input::checked_raw_snapshot(conn, &lease.thread)?;
        Ok(crate::splits::canonical_input(&raw).is_ok_and(|input| input.hash == lease.input_hash))
    })
}

pub fn preparation_failed(
    tx: &Transaction<'_>,
    thread: &ThreadRef,
    dirty_revision: i64,
    generation: RuntimeGeneration,
) -> StoreResult<bool> {
    atomic(tx, || {
        match check_thread(tx, thread) {
            Err(SplitStoreError::Conflict) => return Ok(false),
            Err(error) => return Err(error),
            Ok(()) => {}
        }
        let state = runtime(tx)?;
        if state.generation != generation
            || !view::eligible_thread(tx, thread.thread_id)?
            || super::status::pause(tx)?.is_some()
        {
            return Ok(false);
        }
        let Some((dirty, _, hash)) = current_input(tx, thread.thread_id)? else {
            return Ok(false);
        };
        if dirty != dirty_revision
            || job(tx, thread.thread_id)?.is_some_and(|job| job.state == "leased")
        {
            return Ok(false);
        }
        tx.execute("INSERT INTO split_jobs(thread_id,state,generation,input_hash,error_code) VALUES(?1,'error',?2,?3,'input_limited')
            ON CONFLICT(thread_id) DO UPDATE SET state='error',generation=excluded.generation,input_hash=excluded.input_hash,
            error_code='input_limited',lease_id=NULL,lease_until=NULL,request_reserved=0,next_attempt_at=0",
            params![thread.thread_id,generation.0,hash])?;
        view::reproject(tx, &[thread.thread_id])?;
        bump_view(tx)?;
        Ok(true)
    })
}

pub fn claim(
    tx: &Transaction<'_>,
    input: &PreparedInput,
    request: &EvaluationRequest,
    now: i64,
) -> StoreResult<Option<ClaimedEvaluation>> {
    claim_with_template(tx, input, request, now, &ACTIVE_QUESTION_TEMPLATE)
}

pub(super) fn claim_with_template(
    tx: &Transaction<'_>,
    input: &PreparedInput,
    request: &EvaluationRequest,
    now: i64,
    template: &QuestionTemplate,
) -> StoreResult<Option<ClaimedEvaluation>> {
    atomic(tx, || claim_inner(tx, input, request, now, template))
}

fn claim_inner(
    tx: &Transaction<'_>,
    input: &PreparedInput,
    request: &EvaluationRequest,
    now: i64,
    template: &QuestionTemplate,
) -> StoreResult<Option<ClaimedEvaluation>> {
    let Some((state, existing)) = claimable_job(tx, input, request)? else {
        return Ok(None);
    };
    let (mut request, questions) = pending_request(tx, input.thread.thread_id, request, template)?;
    if questions.is_empty() {
        return Ok(None);
    }
    let encoded = serde_json::to_string(&questions)?;
    let Some(attempts) = claim_attempt(tx, input, &existing, &encoded, state.generation, now)?
    else {
        return Ok(None);
    };
    request.collect_mail_evidence = needs_mail_evidence(tx, &request, input)?;
    let lease_until = now.checked_add(45).ok_or(SplitStoreError::InvalidInput)?;
    let lease = LeaseToken {
        thread: input.thread.clone(),
        lease_id: Uuid::new_v4(),
        generation: state.generation,
        dirty_revision: input.expected_dirty_revision,
        input_hash: input.canonical.hash.clone(),
        model: state.model,
        question_template_version: template.version(),
        question_hashes: questions,
    };
    tx.execute("UPDATE split_jobs SET state='leased',generation=?2,input_hash=?3,question_hashes_json=?4,
        lease_id=?5,lease_until=?6,attempts=?7,request_reserved=0,error_code=NULL WHERE thread_id=?1",
        params![input.thread.thread_id,lease.generation.0,lease.input_hash.as_str(),encoded,
            lease.storage_id(),lease_until,attempts])?;
    Ok(Some(ClaimedEvaluation {
        lease,
        request,
        lease_until,
        attempt: attempts + 1,
    }))
}

fn claimable_job(
    tx: &Transaction<'_>,
    input: &PreparedInput,
    request: &EvaluationRequest,
) -> StoreResult<Option<(super::RuntimeState, Job)>> {
    if !prepared_current(tx, input)?
        || !view::eligible_thread(tx, input.thread.thread_id)?
        || super::status::pause(tx)?.is_some()
    {
        return Ok(None);
    }
    let state = runtime(tx)?;
    if state.model != request.model
        || request.state != input.canonical.state
        || serde_json::to_vec(request)?.len() > 60 * 1024
    {
        return Err(SplitStoreError::InvalidInput);
    }
    let Some(existing) = job(tx, input.thread.thread_id)? else {
        return Ok(None);
    };
    if existing.suspended {
        return Ok(None);
    }
    Ok(Some((state, existing)))
}

fn claim_attempt(
    tx: &Transaction<'_>,
    input: &PreparedInput,
    existing: &Job,
    encoded: &str,
    generation: RuntimeGeneration,
    now: i64,
) -> StoreResult<Option<u32>> {
    let same = existing.input_hash.as_deref() == Some(input.canonical.hash.as_str())
        && existing.questions == encoded;
    if same && existing.state == "error" {
        if existing.generation != Some(generation.0) {
            rebind_terminal_error(tx, input.thread.thread_id, generation)?;
        }
        return Ok(None);
    }
    let attempts = if same { existing.attempts } else { 0 };
    if attempts >= 3 {
        if existing.state != "leased" || existing.lease_until.is_some_and(|until| until <= now) {
            tx.execute(
                "UPDATE split_jobs SET state='error',lease_id=NULL,lease_until=NULL,
                request_reserved=0,generation=?2,error_code='evaluation_failed' WHERE thread_id=?1",
                params![input.thread.thread_id, generation.0],
            )?;
            view::reproject(tx, &[input.thread.thread_id])?;
            bump_view(tx)?;
        }
        return Ok(None);
    }
    if existing.due > now
        || (existing.state == "leased" && existing.lease_until.is_some_and(|until| until > now))
    {
        return Ok(None);
    }
    let inflight: i64 = tx.query_row(
        "SELECT count(*) FROM split_jobs WHERE state='leased' AND lease_until>?1",
        [now],
        |r| r.get(0),
    )?;
    if inflight >= 2 {
        return Ok(None);
    }
    Ok(Some(attempts))
}

fn rebind_terminal_error(
    tx: &Transaction<'_>,
    thread: i64,
    generation: RuntimeGeneration,
) -> StoreResult<()> {
    // Claim has verified both the canonical input and the pending question hashes.
    tx.execute(
        "UPDATE split_jobs SET generation=?2 WHERE thread_id=?1",
        params![thread, generation.0],
    )?;
    view::reproject(tx, &[thread])?;
    bump_view(tx)
}

fn needs_mail_evidence(
    conn: &Connection,
    request: &EvaluationRequest,
    input: &PreparedInput,
) -> StoreResult<bool> {
    // Only enrich an already-scheduled, consented evaluation. A Teach action,
    // background review or cache miss never creates an additional provider job.
    Ok(request.questions.len() < 20
        && input.canonical.completeness.is_complete()
        && request.state["messages"]
            .as_array()
            .and_then(|m| m.last())
            .and_then(|m| m["direction"].as_str())
            == Some("received")
        && super::mail_evidence::cached(conn, &input.thread)?.is_none())
}

fn prepared_current(conn: &Connection, input: &PreparedInput) -> StoreResult<bool> {
    match check_thread(conn, &input.thread) {
        Err(SplitStoreError::Conflict) => return Ok(false),
        Err(error) => return Err(error),
        Ok(()) => {}
    }
    Ok(
        current_input(conn, input.thread.thread_id)?.is_some_and(|(dirty, prepared, hash)| {
            dirty == input.expected_dirty_revision
                && prepared == dirty
                && hash.as_deref() == Some(input.canonical.hash.as_str())
        }),
    )
}

fn pending_request(
    conn: &Connection,
    id: i64,
    request: &EvaluationRequest,
    template: &QuestionTemplate,
) -> StoreResult<(EvaluationRequest, BTreeMap<SplitId, QuestionHash>)> {
    let resolutions = view::resolve_thread(conn, id, &[])?;
    let mut questions = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    for (key, value) in &request.questions {
        let id: SplitId = key
            .strip_prefix("split_")
            .ok_or(SplitStoreError::InvalidInput)?
            .parse()
            .map_err(|_| SplitStoreError::InvalidInput)?;
        if id.question_id() != *key {
            return Err(SplitStoreError::InvalidInput);
        }
        let (question, hash, enabled) = request_definition(conn, id)?;
        if *value != template.compile(&question) {
            return Err(SplitStoreError::InvalidInput);
        }
        let resolution = resolutions.get(&id).ok_or(SplitStoreError::Conflict)?;
        if !enabled
            || question.is_empty()
            || resolution.source != ResolutionSource::None
            || resolution.probability.is_some()
        {
            continue;
        }
        hashes.insert(id, hash.parse().map_err(|_| SplitStoreError::InvalidInput)?);
        questions.insert(key.clone(), value.clone());
    }
    Ok((
        EvaluationRequest {
            collect_mail_evidence: false,
            model: request.model.clone(),
            state: request.state.clone(),
            questions,
        },
        hashes,
    ))
}

fn request_definition(conn: &Connection, id: SplitId) -> StoreResult<(String, String, bool)> {
    let definition: Option<(String, String, bool)> = conn
        .query_row(
            "SELECT question,question_hash,enabled
            FROM split_definitions WHERE id=?1",
            [id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    definition.ok_or(SplitStoreError::Conflict)
}

fn lease_current(
    conn: &Connection,
    lease: &LeaseToken,
    now: i64,
    accept_reserved_response: bool,
) -> StoreResult<bool> {
    match check_thread(conn, &lease.thread) {
        Err(SplitStoreError::Conflict) => return Ok(false),
        Err(error) => return Err(error),
        Ok(()) => {}
    }
    let state = runtime(conn)?;
    if !state.enabled
        || !state.ready
        || super::status::pause(conn)?.is_some()
        || state.generation != lease.generation
        || state.model != lease.model
    {
        return Ok(false);
    }
    let Some(current) = job(conn, lease.thread.thread_id)? else {
        return Ok(false);
    };
    if (current.suspended && !(accept_reserved_response && current.reserved))
        || current.state != "leased"
        || current.lease_id.as_deref() != Some(lease.storage_id().as_str())
        || current.generation != Some(lease.generation.0)
        || current.input_hash.as_deref() != Some(lease.input_hash.as_str())
        || current.questions != serde_json::to_string(&lease.question_hashes)?
        || current.lease_until.is_none_or(|until| now >= until)
    {
        return Ok(false);
    }
    if !current_input(conn, lease.thread.thread_id)?.is_some_and(|(dirty, prepared, hash)| {
        dirty == lease.dirty_revision
            && prepared == dirty
            && hash.as_deref() == Some(lease.input_hash.as_str())
    }) {
        return Ok(false);
    }
    questions_current(conn, lease)
}

fn questions_current(conn: &Connection, lease: &LeaseToken) -> StoreResult<bool> {
    for (id, hash) in &lease.question_hashes {
        let valid: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM split_definitions WHERE id=?1
            AND question_hash=?2 AND enabled=1)",
            params![id.to_string(), hash.as_str()],
            |r| r.get(0),
        )?;
        if !valid {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn reserve_request(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    utc_day: &str,
    now: i64,
) -> StoreResult<RequestReservation> {
    atomic(tx, || {
        if crate::store::filter::Day::parse(utc_day).is_none() {
            return Err(SplitStoreError::InvalidInput);
        }
        if !lease_current(tx, lease, now, false)? {
            return Err(SplitStoreError::StaleLease);
        }
        if !view::eligible_thread(tx, lease.thread.thread_id)? {
            return Err(SplitStoreError::StaleLease);
        }
        let current = job(tx, lease.thread.thread_id)?.ok_or(SplitStoreError::StaleLease)?;
        if current.reserved {
            return Err(SplitStoreError::AlreadyReserved);
        }
        let provider_wait = super::status::provider_retry_after(tx, now)?;
        if let Some(retry_at) = provider_wait.max(super::recovery::hold(tx, now, None)?) {
            tx.execute(
                "UPDATE split_jobs SET state='queued',lease_id=NULL,lease_until=NULL,
                 next_attempt_at=max(next_attempt_at,?2) WHERE thread_id=?1",
                params![lease.thread.thread_id, provider_wait.unwrap_or(0)],
            )?;
            return Ok(RequestReservation::ProviderDeferred { retry_at });
        }
        reserve_from_budget(tx, lease, &current, now)
    })
}

fn reserve_from_budget(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    current: &Job,
    now: i64,
) -> StoreResult<RequestReservation> {
    // The legacy caller date is syntax-checked only. Admission time and durable history
    // are the sole accounting authority, even if preparation crossed midnight.
    let day = super::status::effective_day(tx, now)?;
    let started = super::status::requests_started(tx, &day)?;
    if runtime(tx)?.daily_limit_reached(started) {
        let retry_at: Option<i64> =
            tx.query_row("SELECT unixepoch(?1,'+1 day')", [&day], |r| r.get(0))?;
        let retry_at = retry_at.ok_or(SplitStoreError::InvalidInput)?;
        tx.execute("UPDATE split_jobs SET state='budget_paused',lease_id=NULL,lease_until=NULL,
                request_reserved=0,next_attempt_at=?2,error_code='budget_paused' WHERE thread_id=?1",
                params![lease.thread.thread_id,retry_at])?;
        view::reproject(tx, &[lease.thread.thread_id])?;
        bump_view(tx)?;
        return Ok(RequestReservation::BudgetPaused { retry_at });
    }
    let requests_started = started
        .checked_add(1)
        .ok_or(SplitStoreError::InvalidInput)?;
    super::recovery::reserve(
        tx,
        lease,
        current.lease_until.ok_or(SplitStoreError::StaleLease)?,
    )?;
    tx.execute(
        "INSERT INTO split_budget(utc_day,requests_started) VALUES(?1,1)
            ON CONFLICT(utc_day) DO UPDATE SET requests_started=requests_started+1",
        [&day],
    )?;
    tx.execute(
        "UPDATE split_jobs SET request_reserved=1,attempts=attempts+1 WHERE thread_id=?1",
        [lease.thread.thread_id],
    )?;
    Ok(RequestReservation::Reserved(BudgetReservation {
        utc_day: day,
        requests_started,
    }))
}

pub fn complete(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    batch: &ValidatedBatch,
    now: i64,
) -> StoreResult<bool> {
    atomic(tx, || {
        if !lease_current(tx, lease, now, true)? {
            return Ok(false);
        }
        if !job(tx, lease.thread.thread_id)?.is_some_and(|job| job.reserved) {
            return Ok(false);
        }
        if batch.model != lease.model
            || batch.answers.len() != lease.question_hashes.len()
            || batch.answers.iter().any(|(id, p)| {
                !lease.question_hashes.contains_key(id)
                    || !p.is_finite()
                    || !(0.0..=1.0).contains(p)
            })
        {
            return Err(SplitStoreError::InvalidInput);
        }
        super::recovery::responded(tx, lease, now)?;
        store_predictions(tx, lease, batch, now)?;
        if let Some(evidence) = batch.mail_evidence
            && super::mail_evidence::save(tx, lease, evidence)?
            && evidence != crate::splits::MailEvidence::Unknown
        {
            super::reward::evidence_available(tx, &lease.thread)?;
        }
        tx.execute("UPDATE split_jobs SET state='queued',lease_id=NULL,lease_until=NULL,request_reserved=0,
            attempts=0,question_hashes_json='{}',next_attempt_at=0,error_code=NULL WHERE thread_id=?1",[lease.thread.thread_id])?;
        view::reproject(tx, &[lease.thread.thread_id])?;
        refresh_job(tx, lease.thread.thread_id)?;
        bump_view(tx)?;
        Ok(true)
    })
}

fn store_predictions(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    batch: &ValidatedBatch,
    now: i64,
) -> StoreResult<()> {
    let version = lease.question_template_version;
    if version != BASELINE_QUESTION_TEMPLATE.version() {
        super::prediction_version::ensure_installed(tx)?;
    }
    for (id, probability) in &batch.answers {
        let question = lease
            .question_hashes
            .get(id)
            .ok_or(SplitStoreError::InvalidInput)?;
        tx.execute("INSERT INTO split_predictions(thread_id,split_id,input_hash,question_hash,requested_model,returned_model,probability,computed_at)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(thread_id,split_id) DO UPDATE SET
                input_hash=excluded.input_hash,question_hash=excluded.question_hash,requested_model=excluded.requested_model,
                returned_model=excluded.returned_model,probability=excluded.probability,computed_at=excluded.computed_at",
                params![lease.thread.thread_id,id.to_string(),lease.input_hash.as_str(),question.as_str(),lease.model,batch.model,probability,now])?;
        if version != BASELINE_QUESTION_TEMPLATE.version() {
            tx.prepare_cached("UPDATE split_predictions SET question_template_version=?3 WHERE thread_id=?1 AND split_id=?2")?
                    .execute(params![lease.thread.thread_id, id.to_string(), version])?;
        }
    }
    Ok(())
}

pub fn fail(
    tx: &Transaction<'_>,
    lease: &LeaseToken,
    kind: FailureKind,
    retry_at: Option<i64>,
    now: i64,
) -> StoreResult<bool> {
    atomic(tx, || {
        if !lease_current(tx, lease, now, true)? {
            return Ok(false);
        }
        let current = job(tx, lease.thread.thread_id)?.ok_or(SplitStoreError::StaleLease)?;
        let retry = kind.retryable() && current.attempts < 3 && retry_at.is_some();
        if current.reserved {
            if kind == FailureKind::Transient {
                super::recovery::unavailable(tx, lease, retry_at, now)?;
            } else {
                super::recovery::responded(tx, lease, now)?;
            }
        }
        tx.execute(
            "UPDATE split_jobs SET state=?2,lease_id=NULL,lease_until=NULL,request_reserved=0,
            next_attempt_at=?3,error_code=?4 WHERE thread_id=?1",
            params![
                lease.thread.thread_id,
                if retry { "retry" } else { "error" },
                if retry { retry_at.unwrap_or(0) } else { 0 },
                kind.code()
            ],
        )?;
        apply_provider_failure(tx, kind, retry_at, now)?;
        view::reproject(tx, &[lease.thread.thread_id])?;
        bump_view(tx)?;
        Ok(true)
    })
}

fn apply_provider_failure(
    tx: &Transaction<'_>,
    kind: FailureKind,
    retry_at: Option<i64>,
    now: i64,
) -> StoreResult<()> {
    if kind == FailureKind::RateLimited
        && let Some(deadline) = retry_at
    {
        tx.execute(
            "UPDATE split_runtime SET provider_retry_after=max(coalesce(provider_retry_after,0),?1)
                 WHERE singleton=1",
            [deadline],
        )?;
    }
    if kind == FailureKind::AuthFailed || kind == FailureKind::ModelMismatch {
        if tx.execute(
            "UPDATE split_runtime SET dispatch_pause=?1,pause_epoch=pause_epoch+1
                WHERE singleton=1 AND pause_epoch<9223372036854775807",
            [kind.code()],
        )? != 1
        {
            return Err(SplitStoreError::InvalidInput);
        }
        // The latch invalidates every lease. Only the at most two live rows need release;
        // expired residual leases remain fenced until normal recovery after explicit repair.
        tx.execute(
            "UPDATE split_jobs SET state='queued',lease_id=NULL,lease_until=NULL,
                request_reserved=0,next_attempt_at=0 WHERE state='leased' AND lease_until>?1",
            [now],
        )?;
    }
    Ok(())
}

/// Explicit retry resets attempts but never request accounting.
pub fn retry(tx: &Transaction<'_>, thread: Option<&ThreadRef>, now: i64) -> StoreResult<u64> {
    atomic(tx, || {
        let state = runtime(tx)?;
        if !state.enabled || !state.ready || super::status::pause(tx)?.is_some() {
            return Err(SplitStoreError::NotReady);
        }
        if let Some(thread) = thread {
            check_thread(tx, thread)?;
            if !view::eligible_thread(tx, thread.thread_id)? {
                return Err(SplitStoreError::Conflict);
            }
        }
        let count=tx.execute("UPDATE split_jobs SET state='queued',attempts=0,next_attempt_at=0,error_code=NULL,
            lease_id=NULL,lease_until=NULL,request_reserved=0 WHERE (state<>'leased' OR lease_until<=?2)
            AND (?1 IS NULL OR thread_id=?1)",params![thread.map(|thread|thread.thread_id),now])?;
        let ids=tx.prepare("SELECT thread_id FROM split_jobs WHERE state='queued' AND (?1 IS NULL OR thread_id=?1)")?
            .query_map([thread.map(|thread|thread.thread_id)],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?;
        for page in ids.chunks(100) {
            view::reproject(tx, page)?;
        }
        for id in &ids {
            refresh_job(tx, *id)?;
        }
        if count > 0 {
            bump_view(tx)?;
        }
        Ok(count as u64)
    })
}
