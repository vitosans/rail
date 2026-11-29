//! One read snapshot binds the selected set, the visible subject and each
//! optional suggestion. One writer savepoint admits them all before mutation.
use super::*;
#[cfg(test)]
use crate::ops::splits::SplitTeachProposalSource;
use crate::ops::splits::{
    MAX_TEACH_BULK_THREADS, SplitTeachAction, SplitTeachBulkApplyRequest, SplitTeachBulkItem,
    SplitTeachBulkReadRequest, SplitTeachBulkReadResponse, SplitTeachBulkRow,
    SplitTeachBulkUndoRequest, SplitTeachProposal,
};
use crate::splits::{MailEvidence, PreparedInput, personalization};
use crate::store::splits::{common::current_input, mail_evidence, personal};

mod examples;
mod undo;
pub use undo::BulkUndoAdmission;
pub(crate) use undo::expire_bulk_undo;
pub(in crate::store::splits) use undo::teach_bulk_undo;
#[cfg(test)]
pub(crate) use undo::{bulk_undo_deadline, prepare_bulk_undo};

fn digest(value: &impl Serialize) -> StoreResult<ConfigRevision> {
    Ok(ConfigRevision::from_bytes(&serde_json::to_vec(value)?))
}

fn selection<'a>(
    members: impl ExactSizeIterator<Item = &'a ThreadRef>,
) -> StoreResult<ConfigRevision> {
    if !(2..=MAX_TEACH_BULK_THREADS).contains(&members.len()) {
        return Err(SplitStoreError::InvalidInput);
    }
    let mut threads: Vec<_> = members.collect();
    threads.sort_unstable_by_key(|t| t.thread_id);
    if threads
        .windows(2)
        .any(|pair| pair[0].thread_id == pair[1].thread_id)
    {
        return Err(SplitStoreError::InvalidInput);
    }
    digest(&threads)
}

struct Scope {
    runtime: RuntimeState,
    epoch: SplitTeachEpoch,
    active: String,
    split: SplitId,
    learnable: bool,
    members: ConfigRevision,
}

impl Scope {
    fn load(
        conn: &Connection,
        split: SplitId,
        revision: &ConfigRevision,
        members: ConfigRevision,
    ) -> StoreResult<Self> {
        let runtime = runtime(conn)?;
        if &runtime.revision != revision {
            return Err(SplitStoreError::Conflict);
        }
        let (epoch, active) = lifecycle::teach_scope(conn, &runtime)?;
        if !active.contains(&split) {
            return Err(SplitStoreError::NotFound);
        }
        let learnable = conn
            .prepare_cached(
                "SELECT 1 FROM split_definitions WHERE id=?1 AND enabled=1 AND question_hash<>''",
            )?
            .exists([split.to_string()])?;
        Ok(Self {
            runtime,
            epoch,
            active: serde_json::to_string(&active)?,
            split,
            learnable,
            members,
        })
    }

    fn check(&self, epoch: SplitTeachEpoch, rules: RulesRevision) -> StoreResult<()> {
        if self.epoch != epoch || self.runtime.rules_revision != rules {
            return Err(SplitStoreError::Conflict);
        }
        Ok(())
    }

    fn selected(&self, conn: &Connection, thread: &ThreadRef) -> StoreResult<view::SelectedThread> {
        check_thread(conn, thread)?;
        view::SelectedThread::load(conn, thread, &self.runtime, &self.active)
    }
}

#[derive(Clone, PartialEq, Serialize)]
struct Stamp {
    input: (i64, i64, Option<String>),
    fact: MailEvidence,
    policy: (i64, i64),
    resolution: crate::splits::SplitResolution,
    subject: String,
}

impl Stamp {
    fn load(
        conn: &Connection,
        scope: &Scope,
        thread: &ThreadRef,
        selected: &view::SelectedThread,
    ) -> StoreResult<Self> {
        let subject: Vec<u8> = conn
            .prepare_cached(
                "SELECT coalesce(substr(CAST(subject AS BLOB),1,512),X'') FROM threads WHERE id=?1",
            )?
            .query_row([thread.thread_id], |r| r.get(0))?;
        let subject = String::from_utf8_lossy(&subject)
            .chars()
            .filter(|ch| !ch.is_control() && !crate::config::is_format_char(*ch))
            .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
            .take(128)
            .collect();
        Ok(Self {
            input: current_input(conn, thread.thread_id)?.ok_or(SplitStoreError::Conflict)?,
            fact: mail_evidence::for_thread(conn, thread)?,
            policy: reward::versions(conn, thread.account_id, scope.split)?,
            resolution: selected.resolution_for(conn, scope.split, &[])?,
            subject,
        })
    }
}

#[derive(Clone)]
struct Lesson {
    bytes: Vec<u8>,
    shown: Option<RuleDecision>,
    fact: Option<MailEvidence>,
}

struct Reviewed {
    review_token: ConfigRevision,
    proposal: Option<SplitTeachProposal>,
    stamp: Stamp,
    signed: Option<Lesson>,
    unsigned: Option<Lesson>,
}

impl Reviewed {
    fn into_row(self, thread: &ThreadRef) -> SplitTeachBulkRow {
        SplitTeachBulkRow {
            thread: thread.clone(),
            subject: self.stamp.subject,
            review_token: self.review_token,
            proposal: self.proposal,
            can_learn: self.signed.is_some() || self.unsigned.is_some(),
        }
    }
}

fn inspect(conn: &Connection, scope: &Scope, thread: &ThreadRef) -> StoreResult<Reviewed> {
    let point = scope.selected(conn, thread)?;
    let stamp = Stamp::load(conn, scope, thread, &point)?;
    let input = if scope.learnable {
        personal::bounded_input(conn, thread)?
    } else {
        None
    };
    let hash = input.as_ref().map(|i| i.canonical.hash.clone());
    let unsigned = input
        .as_ref()
        .and_then(|i| personalization::extract(&i.canonical))
        .map(|features| Lesson {
            bytes: features.encode(),
            shown: None,
            fact: None,
        });
    let (proposal, signed) = signed_lesson(conn, scope, &stamp, input)?;
    let can_learn = signed.is_some() || unsigned.is_some();
    let review_token = digest(&(
        "split-bulk-teach-v1",
        &scope.members,
        thread,
        scope.split,
        &scope.runtime.revision,
        scope.runtime.rules_revision,
        scope.epoch,
        &stamp,
        hash,
        can_learn,
        &proposal,
    ))?;
    Ok(Reviewed {
        review_token,
        proposal,
        stamp,
        signed,
        unsigned,
    })
}

fn signed_lesson(
    conn: &Connection,
    scope: &Scope,
    stamp: &Stamp,
    input: Option<PreparedInput>,
) -> StoreResult<(Option<SplitTeachProposal>, Option<Lesson>)> {
    let Some(input) = input else {
        return Ok((None, None));
    };
    let Some(selected) = reward::Selected::from_input(conn, input)? else {
        return Ok((None, None));
    };
    let proposal = selected.proposal(
        conn,
        scope.split,
        &stamp.resolution,
        &scope.runtime.revision,
        scope.runtime.rules_revision,
        scope.epoch,
    )?;
    let signed = proposal.as_ref().and_then(|proposal| {
        let shown = match proposal.action {
            SplitTeachAction::Include => RuleDecision::Include,
            SplitTeachAction::Exclude => RuleDecision::Exclude,
            SplitTeachAction::Abstain => return None,
        };
        Some(Lesson {
            bytes: selected.features.encode(),
            shown: Some(shown),
            fact: Some(stamp.fact),
        })
    });
    Ok((proposal, signed))
}

pub fn teach_bulk_read(
    conn: &Connection,
    request: &SplitTeachBulkReadRequest,
) -> StoreResult<SplitTeachBulkReadResponse> {
    let members = selection(request.threads.iter())?;
    snapshot_read(conn, |conn| {
        let scope = Scope::load(conn, request.split_id, &request.expected_revision, members)?;
        let rows = request
            .threads
            .iter()
            .map(|t| Ok(inspect(conn, &scope, t)?.into_row(t)))
            .collect::<StoreResult<_>>()?;
        Ok(SplitTeachBulkReadResponse {
            split_id: scope.split,
            revision: scope.runtime.revision,
            rules_revision: scope.runtime.rules_revision,
            epoch: scope.epoch,
            rows,
        })
    })
}

#[derive(Clone)]
struct PointAdmission {
    stamp: Stamp,
    lesson: Option<Lesson>,
}

#[derive(Clone)]
pub struct BulkAdmission {
    request: ConfigRevision,
    points: Vec<PointAdmission>,
}

#[cfg(test)]
fn admit(item: &SplitTeachBulkItem, reviewed: Reviewed) -> StoreResult<PointAdmission> {
    if reviewed.review_token != item.review_token {
        return Err(SplitStoreError::Conflict);
    }
    let lesson = match (&item.proposal, &reviewed.proposal) {
        (Some(visible), Some(current))
            if visible == current && visible.action != SplitTeachAction::Abstain =>
        {
            reviewed.signed
        }
        (None, None) => reviewed.unsigned,
        (None, Some(current))
            if current.source == SplitTeachProposalSource::Practice
                || current.action == SplitTeachAction::Abstain =>
        {
            reviewed.unsigned
        }
        _ => return Err(SplitStoreError::Conflict),
    };
    Ok(PointAdmission {
        stamp: reviewed.stamp,
        lesson,
    })
}

#[cfg(test)]
pub(crate) fn prepare_bulk_feedback(
    conn: &Connection,
    request: &SplitTeachBulkApplyRequest,
) -> StoreResult<BulkAdmission> {
    let members = selection(request.items.iter().map(|item| &item.thread))?;
    snapshot_read(conn, |conn| {
        let scope = Scope::load(conn, request.split_id, &request.expected_revision, members)?;
        scope.check(request.expected_epoch, request.expected_rules_revision)?;
        let points = request
            .items
            .iter()
            .map(|item| admit(item, inspect(conn, &scope, &item.thread)?))
            .collect::<StoreResult<_>>()?;
        Ok(BulkAdmission {
            request: digest(request)?,
            points,
        })
    })
}

struct Target {
    selected: view::SelectedThread,
    change: RuleChange,
}

fn project(tx: &Transaction<'_>, targets: &[Target]) -> StoreResult<()> {
    let ids: Vec<_> = targets.iter().filter_map(|t| t.change.thread_id).collect();
    let deferred = lifecycle::defer_projection(tx, &ids)?;
    for (t, id) in targets.iter().zip(ids) {
        if let Some(anchor) = &t.selected.anchor {
            tx.prepare_cached("UPDATE split_thread_state SET anchor_sender=?2,anchor_domain=?3 WHERE thread_id=?1 AND anchor_sender IS NULL AND anchor_domain IS NULL")?
                .execute(params![id,anchor.address,anchor.domain])?;
        }
        if !deferred {
            t.selected.project_choice(tx, &t.change)?;
            refresh_job(tx, id)?;
        }
    }
    bump_view(tx)
}

struct BulkChanges {
    targets: Vec<Target>,
    previous: Vec<(i64, Option<RuleDecision>)>,
    selected_outcomes: Vec<RouteOutcome>,
    affected_conversations: u64,
}

fn bulk_changes(
    tx: &Transaction<'_>,
    scope: &Scope,
    request: &SplitTeachBulkApplyRequest,
    proof: &BulkAdmission,
) -> StoreResult<BulkChanges> {
    let mut targets = Vec::new();
    let mut previous = Vec::new();
    let mut selected_outcomes = Vec::new();
    let mut affected_conversations = 0;
    for (item, point) in request.items.iter().zip(&proof.points) {
        let selected = scope.selected(tx, &item.thread)?;
        if Stamp::load(tx, scope, &item.thread, &selected)? != point.stamp {
            return Err(SplitStoreError::Conflict);
        }
        let change = choice(&item.thread, scope.split, request.decision);
        let (count, outcome) =
            selected.route_effect(tx, &item.thread, &change, request.decision)?;
        affected_conversations += count;
        selected_outcomes.push(outcome);
        previous.push((
            item.thread.thread_id,
            selected_rule(tx, &change)?.and_then(|r| r.0),
        ));
        targets.push(Target { selected, change });
    }
    Ok(BulkChanges {
        targets,
        previous,
        selected_outcomes,
        affected_conversations,
    })
}

pub(in crate::store::splits) fn teach_bulk_apply(
    tx: &Transaction<'_>,
    request: &SplitTeachBulkApplyRequest,
    proof: &BulkAdmission,
    now: i64,
) -> StoreResult<SplitRouteResponse> {
    let members = selection(request.items.iter().map(|item| &item.thread))?;
    if proof.request != digest(request)? || proof.points.len() != request.items.len() {
        return Err(SplitStoreError::Conflict);
    }
    atomic(tx, || {
        let scope = Scope::load(tx, request.split_id, &request.expected_revision, members)?;
        scope.check(request.expected_epoch, request.expected_rules_revision)?;
        let changes = bulk_changes(tx, &scope, request, proof)?;
        let revision = next_rule_revision(tx)?;
        for t in &changes.targets {
            write_rule_at(tx, &t.change, now, revision)?;
        }
        let examples = examples::apply(
            tx,
            scope.split,
            request.decision,
            &request.items,
            &proof.points,
        )?;
        let undo_token = undo::save(
            tx,
            &scope,
            request.decision,
            revision,
            changes.previous,
            examples,
            now,
        )?;
        project(tx, &changes.targets)?;
        let state = runtime(tx)?;
        Ok(SplitRouteResponse {
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
            undo_token,
            affected_conversations: changes.affected_conversations,
            selected_outcomes: changes.selected_outcomes,
        })
    })
}
