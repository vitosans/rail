use super::*;
use crate::ops::splits::{
    SplitTeachApplyRequest, SplitTeachEpoch, SplitTeachFeedback, SplitTeachFeedbackRequest,
    SplitTeachReadRequest, SplitTeachReadResponse, SplitTeachUndoRequest,
};
use crate::store::splits::{lifecycle, prediction_version, reward};

pub(super) mod bulk;

struct Context {
    runtime: RuntimeState,
    epoch: SplitTeachEpoch,
    active: BTreeSet<SplitId>,
    selected: view::SelectedThread,
}

impl Context {
    fn load(conn: &Connection, thread: &ThreadRef, revision: &ConfigRevision) -> StoreResult<Self> {
        check_thread(conn, thread)?;
        let runtime = runtime(conn)?;
        if &runtime.revision != revision {
            return Err(SplitStoreError::Conflict);
        }
        let (epoch, active) = lifecycle::teach_scope(conn, &runtime)?;
        let ids = serde_json::to_string(&active)?;
        let selected = view::SelectedThread::load(conn, thread, &runtime, &ids)?;
        Ok(Self {
            runtime,
            epoch,
            active,
            selected,
        })
    }

    fn check_choice(
        &self,
        split: SplitId,
        expected_epoch: SplitTeachEpoch,
        expected_rules: RulesRevision,
    ) -> StoreResult<()> {
        if self.epoch != expected_epoch || self.runtime.rules_revision != expected_rules {
            return Err(SplitStoreError::Conflict);
        }
        if !self.active.contains(&split) {
            return Err(SplitStoreError::NotFound);
        }
        Ok(())
    }

    fn finish_choice(
        &self,
        tx: &Transaction<'_>,
        thread: &ThreadRef,
        change: &RuleChange,
    ) -> StoreResult<RuntimeState> {
        if let Some(anchor) = &self.selected.anchor {
            tx.prepare_cached(
                "UPDATE split_thread_state SET anchor_sender=?2,anchor_domain=?3
                 WHERE thread_id=?1 AND anchor_sender IS NULL AND anchor_domain IS NULL",
            )?
            .execute(params![thread.thread_id, anchor.address, anchor.domain])?;
        }
        if !lifecycle::defer_projection(tx, &[thread.thread_id])? {
            self.selected.project_choice(tx, change)?;
            refresh_job(tx, thread.thread_id)?;
        }
        bump_view(tx)?;
        runtime(tx)
    }
}

/// Read the local decision without changing global readiness, jobs, rules or routing anchors.
pub fn teach_read(
    conn: &Connection,
    request: &SplitTeachReadRequest,
) -> StoreResult<SplitTeachReadResponse> {
    snapshot_read(conn, |conn| {
        let context = Context::load(conn, &request.thread, &request.expected_revision)?;
        let resolutions = context.selected.resolutions(conn, &[])?;
        let question_versions =
            prediction_version::for_resolutions(conn, request.thread.thread_id, &resolutions)?;
        let applicable_rules = selected_rules(conn, &context, &request.thread)?;
        let proposals = reward::proposals(
            conn,
            &request.thread,
            &resolutions,
            &context.runtime.revision,
            context.runtime.rules_revision,
            context.epoch,
        )?;
        Ok(SplitTeachReadResponse {
            thread: request.thread.clone(),
            proposals,
            epoch: context.epoch,
            lessons: crate::store::splits::personal::lessons(conn, &request.thread)?,
            rules: SplitRulesListResponse {
                revision: context.runtime.revision,
                view_revision: context.runtime.view_revision,
                rules_revision: context.runtime.rules_revision,
                routing_sender: context.selected.anchor,
                applicable_rules,
                resolutions,
                question_versions,
            },
        })
    })
}

fn selected_rules(
    conn: &Connection,
    context: &Context,
    thread: &ThreadRef,
) -> StoreResult<Vec<ApplicableRule>> {
    let anchor = context.selected.anchor.as_ref();
    let subjects = [
        (
            SplitScope::Conversation,
            Some(thread.remote_thread_id.as_str()),
            Some(thread.thread_id),
        ),
        (SplitScope::Domain, anchor.map(|a| a.domain.as_str()), None),
        (SplitScope::Sender, anchor.map(|a| a.address.as_str()), None),
    ];
    let mut statement = conn.prepare_cached(
        "SELECT decision,revision FROM split_rules WHERE account_id=?1 AND split_id=?2
         AND scope=?3 AND subject=?4 AND thread_id IS ?5 AND decision<>'cleared'",
    )?;
    let mut rules = Vec::new();
    for &split_id in &context.active {
        for (scope, subject, id) in subjects {
            let Some(subject) = subject else { continue };
            let row = statement
                .query_row(
                    params![
                        thread.account_id,
                        split_id.to_string(),
                        scope_word(scope),
                        subject,
                        id
                    ],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            if let Some((decision, revision)) = row {
                rules.push(ApplicableRule {
                    split_id,
                    scope,
                    subject: subject.to_owned(),
                    decision: parse_decision(&decision)?.ok_or(SplitStoreError::InvalidInput)?,
                    revision: RuleRevision(revision),
                });
            }
        }
    }
    Ok(rules)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectedBefore {
    thread: ThreadRef,
    revision: ConfigRevision,
    epoch: SplitTeachEpoch,
    before: BeforeImage,
    #[serde(default)]
    changed_lesson: bool,
    #[serde(default)]
    forget_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    untouched_revision: Option<i64>,
}

fn choice(thread: &ThreadRef, split_id: SplitId, decision: RuleDecision) -> RuleChange {
    RuleChange {
        account_id: thread.account_id,
        split_id,
        scope: SplitScope::Conversation,
        subject: thread.remote_thread_id.clone(),
        thread_id: Some(thread.thread_id),
        decision: Some(decision),
    }
}

fn selected_rule(
    conn: &Connection,
    change: &RuleChange,
) -> StoreResult<Option<(Option<RuleDecision>, i64)>> {
    let record = conn
        .prepare_cached(
            "SELECT thread_id,decision,revision FROM split_rules
         WHERE account_id=?1 AND split_id=?2 AND scope='conversation' AND subject=?3",
        )?
        .query_row(
            params![
                change.account_id,
                change.split_id.to_string(),
                change.subject
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    record
        .map(|(id, decision, revision)| {
            if Some(id) != change.thread_id {
                return Err(SplitStoreError::Conflict);
            }
            Ok((parse_decision(&decision)?, revision))
        })
        .transpose()
}

pub(in crate::store::splits) fn teach_apply(
    tx: &Transaction<'_>,
    request: &SplitTeachApplyRequest,
    now: i64,
) -> StoreResult<SplitRouteResponse> {
    apply_selected(tx, request, now, None)
}

#[cfg(test)]
pub(crate) fn prepare_feedback(
    conn: &Connection,
    request: &SplitTeachFeedbackRequest,
) -> StoreResult<reward::Admission> {
    snapshot_read(conn, |tx| {
        let context = Context::load(tx, &request.thread, &request.expected_revision)?;
        context.check_choice(
            request.split_id,
            request.expected_epoch,
            request.expected_rules_revision,
        )?;
        let selected =
            reward::Selected::read(tx, &request.thread)?.ok_or(SplitStoreError::Conflict)?;
        let resolutions = context.selected.resolutions(tx, &[])?;
        let resolution = resolutions
            .get(&request.split_id)
            .ok_or(SplitStoreError::Conflict)?;
        let current = selected.proposal(
            tx,
            request.split_id,
            resolution,
            &context.runtime.revision,
            context.runtime.rules_revision,
            context.epoch,
        )?;
        if current.as_ref() != Some(&request.proposal) {
            return Err(SplitStoreError::Conflict);
        }
        selected.admit(tx, request.split_id, &request.proposal, resolution.clone())
    })
}

pub(in crate::store::splits) fn teach_feedback(
    tx: &Transaction<'_>,
    request: &SplitTeachFeedbackRequest,
    admission: &reward::Admission,
    now: i64,
) -> StoreResult<SplitRouteResponse> {
    let context = Context::load(tx, &request.thread, &request.expected_revision)?;
    context.check_choice(
        request.split_id,
        request.expected_epoch,
        request.expected_rules_revision,
    )?;
    let resolutions = context.selected.resolutions(tx, &[])?;
    admission.check(
        tx,
        &request.thread,
        request.split_id,
        resolutions
            .get(&request.split_id)
            .ok_or(SplitStoreError::Conflict)?,
        &request.proposal,
    )?;
    let decision = match request.feedback.filing(request.proposal.action) {
        Some(choice) => choice,
        None => match request.feedback {
            SplitTeachFeedback::CorrectInclude => RuleDecision::Include,
            SplitTeachFeedback::CorrectExclude => RuleDecision::Exclude,
            _ => return Err(SplitStoreError::InvalidInput),
        },
    };
    let capture = admission.captured.as_ref();
    let apply = SplitTeachApplyRequest {
        thread: request.thread.clone(),
        split_id: request.split_id,
        decision,
        learn_similar: capture.is_some(),
        forget_example: false,
        expected_revision: request.expected_revision.clone(),
        expected_rules_revision: request.expected_rules_revision,
        expected_epoch: request.expected_epoch,
    };
    apply_selected(tx, &apply, now, capture)
}

fn apply_selected(
    tx: &Transaction<'_>,
    request: &SplitTeachApplyRequest,
    now: i64,
    feedback: Option<&reward::Captured>,
) -> StoreResult<SplitRouteResponse> {
    atomic(tx, || {
        if request.learn_similar && request.forget_example {
            return Err(SplitStoreError::InvalidInput);
        }
        let context = Context::load(tx, &request.thread, &request.expected_revision)?;
        context.check_choice(
            request.split_id,
            request.expected_epoch,
            request.expected_rules_revision,
        )?;
        let mut change = choice(&request.thread, request.split_id, request.decision);
        let previous = selected_rule(tx, &change)?;
        let (affected_conversations, selected_outcomes) = if request.forget_example {
            change.decision = previous.and_then(|rule| rule.0);
            (0, Vec::new())
        } else {
            let (count, outcome) =
                context
                    .selected
                    .route_effect(tx, &request.thread, &change, request.decision)?;
            (count, vec![outcome])
        };
        let (after, token) = context.record_choice(tx, request, change, previous, now, feedback)?;
        let state = context.finish_choice(tx, &request.thread, &after.change)?;
        Ok(SplitRouteResponse {
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
            undo_token: token,
            affected_conversations,
            selected_outcomes,
        })
    })
}

impl Context {
    fn record_choice(
        &self,
        tx: &Transaction<'_>,
        request: &SplitTeachApplyRequest,
        change: RuleChange,
        previous: Option<(Option<RuleDecision>, i64)>,
        now: i64,
        feedback: Option<&reward::Captured>,
    ) -> StoreResult<(AfterImage, UndoToken)> {
        let before = SelectedBefore {
            thread: request.thread.clone(),
            changed_lesson: request.learn_similar || request.forget_example,
            forget_only: request.forget_example,
            untouched_revision: previous
                .filter(|_| request.forget_example)
                .map(|rule| rule.1),
            revision: self.runtime.revision.clone(),
            epoch: self.epoch,
            before: BeforeImage {
                change: change.clone(),
                previous: previous.and_then(|rule| rule.0),
            },
        };
        let revision = if request.forget_example {
            next_rule_revision(tx)?
        } else {
            write_rule(tx, &change, now)?
        };
        // Expiry is also enforced at redemption. Inspect only a fixed oldest insertion window.
        tx.execute(
            "DELETE FROM split_undo WHERE rowid IN (
             SELECT rowid FROM (SELECT rowid,expires_at FROM split_undo ORDER BY rowid LIMIT 32)
             WHERE expires_at<=?1)",
            [now],
        )?;
        let after = AfterImage { change, revision };
        let token = store_undo(tx, now, &before, &after)?;
        if before.changed_lesson {
            crate::store::splits::personal::remember(tx, request, token, feedback)?;
        }
        Ok((after, token))
    }
}

pub(in crate::store::splits) fn teach_undo(
    tx: &Transaction<'_>,
    request: &SplitTeachUndoRequest,
    now: i64,
) -> StoreResult<SplitUndoResponse> {
    atomic(tx, || {
        let context = Context::load(tx, &request.thread, &request.expected_revision)?;
        context.check_choice(
            request.split_id,
            request.expected_epoch,
            request.expected_rules_revision,
        )?;
        let (before, after) = selected_undo_images(tx, request.undo_token, now)?;
        check_undo_choice(tx, &context, request, &before, &after)?;
        let restore = RuleChange {
            decision: before.before.previous,
            ..after.change
        };
        if before.forget_only {
            next_rule_revision(tx)?;
        } else {
            write_rule(tx, &restore, now)?;
        }
        if before.changed_lesson {
            crate::store::splits::personal::restore(
                tx,
                &request.thread,
                request.split_id,
                request.undo_token,
            )?;
        }
        tx.execute(
            "DELETE FROM split_undo WHERE token=?1",
            [request.undo_token.to_string()],
        )?;
        let state = context.finish_choice(tx, &request.thread, &restore)?;
        Ok(SplitUndoResponse {
            view_revision: state.view_revision,
            rules_revision: state.rules_revision,
        })
    })
}

fn selected_undo_images(
    tx: &Transaction<'_>,
    token: UndoToken,
    now: i64,
) -> StoreResult<(SelectedBefore, AfterImage)> {
    // Legacy arrays cannot supply a selected origin. Only return object images for parsing.
    let row = tx
        .query_row(
            "SELECT expires_at,CASE WHEN substr(before_json,1,1)='{' THEN before_json END,
             CASE WHEN substr(expected_after_json,1,1)='{' THEN expected_after_json END
             FROM split_undo WHERE token=?1",
            [token.to_string()],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or(SplitStoreError::UndoExpired)?;
    if now >= row.0 {
        return Err(SplitStoreError::UndoExpired);
    }
    let before: SelectedBefore =
        serde_json::from_str(&row.1.ok_or(SplitStoreError::UndoConflict)?)?;
    let after: AfterImage = serde_json::from_str(&row.2.ok_or(SplitStoreError::UndoConflict)?)?;
    Ok((before, after))
}

fn check_undo_choice(
    tx: &Transaction<'_>,
    context: &Context,
    request: &SplitTeachUndoRequest,
    before: &SelectedBefore,
    after: &AfterImage,
) -> StoreResult<()> {
    let mut expected_change = choice(&request.thread, request.split_id, RuleDecision::Include);
    expected_change.decision = after.change.decision;
    let expected_rule = if before.forget_only {
        before
            .untouched_revision
            .map(|revision| (before.before.previous, revision))
    } else {
        Some((
            Some(after.change.decision.ok_or(SplitStoreError::UndoConflict)?),
            after.revision,
        ))
    };
    if before.thread != request.thread
        || before.revision != request.expected_revision
        || before.epoch != context.epoch
        || after.change != expected_change
        || before.before.change != after.change
        || RulesRevision(after.revision) != context.runtime.rules_revision
        || selected_rule(tx, &after.change)? != expected_rule
    {
        return Err(SplitStoreError::UndoConflict);
    }
    Ok(())
}
