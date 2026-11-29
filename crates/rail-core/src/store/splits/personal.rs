//! Retained evidence is created only by explicit selected Teach. Readers inspect
//! a revision on the normal filing row and never classify mail.
use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};

use super::types::StoreResult;
use super::{SplitStoreError, input, thread_ref};
use crate::ops::splits::SplitTeachApplyRequest;
use crate::splits::personalization::{self, Features};
use crate::splits::{
    CanonicalInput, MailEvidence, PreparedInput, RuleDecision, SplitId, ThreadRef, UndoToken,
};

pub(super) fn sign(decision: RuleDecision) -> i64 {
    match decision {
        RuleDecision::Include => 1,
        RuleDecision::Exclude => -1,
    }
}

pub(super) fn decision(value: i64) -> StoreResult<RuleDecision> {
    match value {
        1 => Ok(RuleDecision::Include),
        -1 => Ok(RuleDecision::Exclude),
        _ => Err(SplitStoreError::InvalidInput),
    }
}

pub(super) fn lessons(
    conn: &Connection,
    thread: &ThreadRef,
) -> StoreResult<BTreeMap<SplitId, RuleDecision>> {
    conn.prepare_cached(
        "SELECT split_id,decision FROM split_personal_examples
        WHERE thread_id=?1 AND account_id=?2",
    )?
    .query_and_then(params![thread.thread_id, thread.account_id], |r| {
        let key: String = r.get(0)?;
        Ok((
            key.parse().map_err(|_| SplitStoreError::InvalidInput)?,
            decision(r.get(1)?)?,
        ))
    })?
    .collect()
}

// Reject dense conversations and large related fields before ordering or decoding them.
pub(super) fn bounded_input(
    conn: &Connection,
    thread: &ThreadRef,
) -> StoreResult<Option<PreparedInput>> {
    if conn
        .prepare_cached("SELECT 1 FROM messages WHERE thread_id=?1 LIMIT 1 OFFSET 24")?
        .exists([thread.thread_id])?
        || conn
            .prepare_cached(
                "SELECT 1 FROM messages WHERE thread_id=?1 AND
            (octet_length(remote_id)>2048 OR
             octet_length(from_json)+octet_length(to_json)+octet_length(cc_json)>16384) LIMIT 1",
            )?
            .exists([thread.thread_id])?
    {
        return Ok(None);
    }
    let raw = input::checked_raw_snapshot(conn, thread)?;
    let Ok(canonical) = crate::splits::input::canonical_input(&raw) else {
        return Ok(None);
    };
    Ok(Some(PreparedInput {
        thread: raw.thread,
        expected_dirty_revision: raw.dirty_revision,
        canonical,
        anchor: raw.anchor,
    }))
}

pub(super) fn remember(
    conn: &Connection,
    request: &SplitTeachApplyRequest,
    token: UndoToken,
    feedback: Option<&super::reward::Captured>,
) -> StoreResult<()> {
    let account = request.thread.account_id;
    let thread = request.thread.thread_id;
    let split = request.split_id.to_string();
    let previous: Option<i64> = conn.prepare_cached(
        "SELECT ordinal FROM split_personal_examples WHERE thread_id=?1 AND split_id=?2 AND account_id=?3")?
        .query_row(params![thread,split,account], |r| r.get(0)).optional()?;
    let features = lesson_features(conn, request, &split, feedback)?;
    // The selected Undo CAS admits only the latest rules revision. Its previous
    // example or the displaced oldest example share one compact, expiring slot.
    conn.execute("DELETE FROM split_personal_undo", [])?;
    let displaced = if previous.is_some() || features.is_none() {
        previous
    } else {
        oldest_at_capacity(conn, account, &split)?
    };
    if let Some(ordinal) = displaced {
        let (previous_bytes, previous_sign, previous_shown) = backup_example(conn, ordinal, token)?;
        if previous == Some(ordinal)
            && previous_sign == sign(request.decision)
            && previous_shown == feedback.map(|f| sign(f.shown))
            && features
                .as_ref()
                .is_some_and(|current| current.encode() == previous_bytes)
        {
            return Ok(());
        }
        conn.execute(
            "DELETE FROM split_personal_examples WHERE ordinal=?1",
            [ordinal],
        )?;
    }
    if let Some(features) = features {
        conn.execute("INSERT INTO split_personal_examples(thread_id,split_id,account_id,decision,features,ordinal,shown,fact)
            SELECT ?1,?2,?3,?4,?5,revision+1,?6,?7 FROM split_personal_clock WHERE id=1",
            params![thread,split,account,sign(request.decision),features.encode(),feedback.map(|f| sign(f.shown)),
                feedback.map(|f| f.fact.key())])?;
    }
    Ok(())
}

fn lesson_features(
    conn: &Connection,
    request: &SplitTeachApplyRequest,
    split: &str,
    feedback: Option<&super::reward::Captured>,
) -> StoreResult<Option<Features>> {
    if let Some(feedback) = feedback {
        return Ok(Some(feedback.features.clone()));
    }
    if request.learn_similar
        && conn
            .prepare_cached(
                "SELECT 1 FROM split_definitions WHERE id=?1 AND enabled=1 AND question_hash<>''",
            )?
            .exists([split])?
    {
        Ok(bounded_input(conn, &request.thread)?
            .and_then(|input| personalization::extract(&input.canonical)))
    } else {
        Ok(None)
    }
}

fn backup_example(
    conn: &Connection,
    ordinal: i64,
    token: UndoToken,
) -> StoreResult<(Vec<u8>, i64, Option<i64>)> {
    let (previous_bytes, previous_sign, previous_shown): (Vec<u8>, i64, Option<i64>) = conn
        .query_row(
            "SELECT features,decision,shown FROM split_personal_examples WHERE ordinal=?1",
            [ordinal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
    let fingerprint = Sha256::digest(&previous_bytes);
    conn.execute(
            "INSERT INTO split_personal_undo(id,token,thread_id,split_id,account_id,ordinal,decision,fingerprint,used,shown,fact)
            SELECT 1,?1,thread_id,split_id,account_id,ordinal,decision,?3,used,shown,fact
            FROM split_personal_examples WHERE ordinal=?2",
            params![token.to_string(), ordinal, &fingerprint[..]],
        )?;
    Ok((previous_bytes, previous_sign, previous_shown))
}

fn oldest_at_capacity(conn: &Connection, account: i64, split: &str) -> StoreResult<Option<i64>> {
    // The narrowest saturated scope also frees one slot in every broader cap.
    Ok(conn.prepare_cached("SELECT coalesce(
        (SELECT min(ordinal) FROM split_personal_examples WHERE account_id=?1 AND split_id=?2 HAVING count(*)>=128),
        (SELECT min(ordinal) FROM split_personal_examples WHERE account_id=?1 HAVING count(*)>=512),
        (SELECT min(ordinal) FROM split_personal_examples HAVING count(*)>=2048))")?
        .query_row(params![account,split], |r| r.get(0))?)
}

pub(super) fn restore(
    conn: &Connection,
    thread: &ThreadRef,
    split: SplitId,
    token: UndoToken,
) -> StoreResult<()> {
    conn.execute(
        "DELETE FROM split_personal_examples WHERE thread_id=?1 AND account_id=?2 AND split_id=?3",
        params![thread.thread_id, thread.account_id, split.to_string()],
    )?;
    let prior: Option<(i64, Vec<u8>, Option<String>)> = conn
        .query_row(
            "SELECT thread_id,fingerprint,fact FROM split_personal_undo WHERE token=?1",
            [token.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((id, fingerprint, fact)) = prior {
        let original = thread_ref(conn, id)?.ok_or(SplitStoreError::UndoConflict)?;
        let features = bounded_input(conn, &original)?
            .and_then(|input| match fact.as_deref() {
                None => personalization::extract(&input.canonical),
                Some(key) => MailEvidence::ALL
                    .into_iter()
                    .find(|e| e.key() == key)
                    .and_then(|e| personalization::extract_with_evidence(&input.canonical, e)),
            })
            .ok_or(SplitStoreError::UndoConflict)?
            .encode();
        if Sha256::digest(&features)[..] != fingerprint {
            return Err(SplitStoreError::UndoConflict);
        }
        conn.execute("INSERT INTO split_personal_examples(thread_id,split_id,account_id,ordinal,decision,features,used,shown,fact)
            SELECT thread_id,split_id,account_id,ordinal,decision,?2,used,shown,fact FROM split_personal_undo WHERE token=?1",
            params![token.to_string(),features])?;
    }
    conn.execute(
        "DELETE FROM split_personal_undo WHERE token=?1",
        [token.to_string()],
    )?;
    Ok(())
}

pub(super) fn on_arrival(tx: &Transaction<'_>, id: i64) -> StoreResult<()> {
    if !tx
        .prepare_cached(
            "SELECT 1 FROM threads t JOIN split_personal_examples p ON p.account_id=t.account_id AND p.shown IS NULL
        JOIN split_runtime r ON r.singleton=1 AND r.enabled=1 AND r.ready=1 WHERE t.id=?1 LIMIT 1",
        )?
        .exists([id])?
        || !super::view::eligible_thread(tx, id)?
    {
        return Ok(());
    }
    let Some(thread) = thread_ref(tx, id)? else {
        return Ok(());
    };
    if let Some(input) = bounded_input(tx, &thread)? {
        apply_current(tx, &input)?;
    }
    Ok(())
}

pub(super) fn has_examples(conn: &Connection) -> StoreResult<bool> {
    if legacy(conn)? {
        return Ok(false);
    }
    Ok(conn
        .prepare_cached("SELECT 1 FROM split_personal_scopes LIMIT 1")?
        .exists([])?)
}

pub(super) fn has_unsigned(conn: &Connection) -> StoreResult<bool> {
    if super::reward::legacy(conn)? {
        return has_examples(conn);
    }
    Ok(conn
        .prepare_cached("SELECT 1 FROM split_personal_examples WHERE shown IS NULL LIMIT 1")?
        .exists([])?)
}

/// Only migration fixtures can run a current writer against an older schema.
pub(super) fn legacy(_conn: &Connection) -> rusqlite::Result<bool> {
    #[cfg(any(test, feature = "test-gates"))]
    return Ok(crate::store::migrations::split_layout_version(_conn)? < 18);
    #[cfg(not(any(test, feature = "test-gates")))]
    Ok(false)
}

fn pin_anchor(conn: &Connection, input: &PreparedInput) -> StoreResult<bool> {
    let Some(anchor) = &input.anchor else {
        return Ok(false);
    };
    Ok(conn
        .prepare_cached(
            "UPDATE split_thread_state SET anchor_sender=?2,anchor_domain=?3
        WHERE thread_id=?1 AND anchor_sender IS NULL AND anchor_domain IS NULL",
        )?
        .execute(params![
            input.thread.thread_id,
            anchor.address,
            anchor.domain
        ])?
        != 0)
}

/// The writer has verified the input identity and dirty revision in this transaction.
pub(super) fn apply_current(tx: &Transaction<'_>, input: &PreparedInput) -> StoreResult<()> {
    if pin_anchor(tx, input)? {
        super::view::reproject(tx, &[input.thread.thread_id])?;
    }
    classify(tx, &input.thread, &input.canonical)
}

/// Flag only new delivery work on the existing rebuild queue. Historical scan rows
/// never acquire this flag. Saturated work retains its regular classification path.
/// Twelve conversations times the maximum twenty splits fits 240 pending pairs.
pub(super) fn mark_arrivals(conn: &Connection, changes: &[i64]) -> StoreResult<()> {
    conn.execute("UPDATE split_reconcile_dirty SET personal_arrival=1 WHERE thread_id IN (
        SELECT q.thread_id FROM json_each(?1) x JOIN split_reconcile_dirty q ON q.thread_id=x.value
        JOIN threads t ON t.id=q.thread_id WHERE q.personal_arrival=0
          AND EXISTS(SELECT 1 FROM split_personal_examples p WHERE p.account_id=t.account_id AND p.shown IS NULL)
        ORDER BY q.thread_id LIMIT max(0,12-(SELECT count(*) FROM split_reconcile_dirty WHERE personal_arrival=1)))",
        [serde_json::to_string(changes)?])?;
    Ok(())
}

pub(super) fn prepare_rebuilding(
    tx: &Transaction<'_>,
    ids: &[i64],
    token: &super::ReconcileToken,
) -> StoreResult<()> {
    if legacy(tx)? {
        return Ok(());
    }
    let pending = tx
        .prepare_cached(
            "SELECT q.thread_id FROM split_reconcile_dirty q JOIN threads t ON t.id=q.thread_id
        WHERE q.personal_arrival=1 AND q.thread_id IN (SELECT value FROM json_each(?1))
        AND EXISTS(SELECT 1 FROM split_personal_examples e WHERE e.account_id=t.account_id AND e.shown IS NULL)",
        )?
        .query_map([serde_json::to_string(ids)?], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in pending {
        let Some(thread) = thread_ref(tx, id)? else {
            continue;
        };
        let Some(input) = bounded_input(tx, &thread)? else {
            continue;
        };
        if pin_anchor(tx, &input)? {
            super::view::reproject_rebuilding(tx, &[id], token.generation, &token.revision)?;
        }
        classify(tx, &thread, &input.canonical)?;
    }
    Ok(())
}

pub(super) fn classify(
    conn: &Connection,
    thread: &ThreadRef,
    input: &CanonicalInput,
) -> StoreResult<()> {
    if legacy(conn)? {
        return Ok(());
    }
    conn.prepare_cached(
        "UPDATE split_memberships SET personal_revision=NULL,personal_opposition=NULL
        WHERE thread_id=?1 AND personal_revision IS NOT NULL AND reward_version IS NULL",
    )?
    .execute([thread.thread_id])?;
    let mut scopes = conn.prepare_cached(
        "SELECT p.split_id,d.question FROM split_personal_scopes p
        JOIN split_definitions d ON d.id=p.split_id AND d.enabled=1 AND d.question_hash<>''
        WHERE p.account_id=?1 AND EXISTS(SELECT 1 FROM split_personal_examples e
          WHERE e.account_id=p.account_id AND e.split_id=p.split_id AND e.shown IS NULL)
        ORDER BY p.split_id LIMIT 20",
    )?;
    let scopes = scopes
        .query_map([thread.account_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if scopes.is_empty() {
        return Ok(());
    }
    let Some(query) = personalization::extract(input) else {
        return Ok(());
    };
    conn.prepare_cached(
        "UPDATE split_thread_state SET personal_input_revision=dirty_revision
        WHERE thread_id=?1 AND personal_input_revision IS NOT dirty_revision",
    )?
    .execute([thread.thread_id])?;
    for (split, criterion) in scopes {
        if let Some((choice, ordinal)) = classify_scope(conn, thread, &split, &criterion, &query)? {
            apply_scope_choice(conn, thread, &split, choice, ordinal)?;
        }
    }
    Ok(())
}

fn classify_scope(
    conn: &Connection,
    thread: &ThreadRef,
    split: &str,
    criterion: &str,
    query: &Features,
) -> StoreResult<Option<(RuleDecision, i64)>> {
    let mut statement = conn.prepare_cached(
            "SELECT decision,features,ordinal FROM split_personal_examples
            WHERE account_id=?1 AND split_id=?2 AND thread_id<>?3 AND shown IS NULL ORDER BY ordinal DESC LIMIT 128",
        )?;
    let mut records = statement.query(params![thread.account_id, split, thread.thread_id])?;
    let mut examples = Vec::new();
    let mut ordinals = Vec::new();
    while let Some(record) = records.next()? {
        let bytes = record
            .get_ref(1)?
            .as_blob()
            .map_err(|_| SplitStoreError::InvalidInput)?;
        let Some(features) = Features::decode(bytes) else {
            return Ok(None);
        };
        examples.push((decision(record.get(0)?)?, features));
        ordinals.push(record.get::<_, i64>(2)?);
    }
    Ok(personalization::decide_for_criterion_with_witness(
        query,
        &examples,
        criterion,
        &thread.account_address,
    )
    .map(|(choice, index)| (choice, ordinals[index])))
}

fn apply_scope_choice(
    conn: &Connection,
    thread: &ThreadRef,
    split: &str,
    choice: RuleDecision,
    ordinal: i64,
) -> StoreResult<()> {
    conn.prepare_cached(
        "UPDATE split_memberships SET personal_revision=?3,reward_version=NULL,
                personal_opposition=(SELECT CASE WHEN ?3>0 THEN last_exclude ELSE last_include END
                 FROM split_personal_scopes WHERE account_id=?4 AND split_id=?2)
                WHERE thread_id=?1 AND split_id=?2",
    )?
    .execute(params![
        thread.thread_id,
        split,
        sign(choice) * ordinal,
        thread.account_id
    ])?;
    conn.prepare_cached("UPDATE split_personal_examples SET used=1 WHERE ordinal=?1 AND used=0")?
        .execute([ordinal])?;
    Ok(())
}
