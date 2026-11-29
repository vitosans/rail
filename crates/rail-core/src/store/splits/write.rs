//! Typed commands for the existing single writer. No connection, clock or transport is opened here.

use rusqlite::Transaction;

use super::types::StoreResult as Result;
use super::{
    DirtyReason, FailureKind, ReconcileProgress, ReconcileToken, RepairContext, RequestReservation,
    RuntimeState,
};
use super::{jobs, lifecycle, personal_review, reward, rules, schema, status};
use crate::ops::splits::{
    SplitRouteRequest, SplitRouteResponse, SplitRulesResetRequest, SplitRulesResetResponse,
    SplitTeachApplyRequest, SplitTeachBulkApplyRequest, SplitTeachBulkUndoRequest,
    SplitTeachFeedbackRequest, SplitTeachUndoRequest, SplitUndoResponse,
};
use crate::splits::{
    ClaimedEvaluation, EvaluationRequest, LeaseToken, PreparedInput, RuntimeGeneration, SplitScope,
    SplitSnapshot, ThreadRef, UndoToken, ValidatedBatch,
};

#[derive(Clone)]
pub enum SplitWrite {
    /// Persist the selected accounts after successful setup in the daemon.
    RecordConsent {
        accounts: Vec<String>,
        consent_version: u32,
        payload_version: u32,
        approved_at: i64,
    },
    RevokeConsent,
    /// Withdraw a projection when new configuration cannot form a valid snapshot.
    SuspendProjection,
    /// Withdraw a previously activated projection while preserving lessons and rules.
    Deactivate,
    /// A fresh actor or daemon config refresh may adopt matching work after fencing prior leases.
    StartReconcile {
        snapshot: Box<SplitSnapshot>,
    },
    BeginReconcile {
        snapshot: Box<SplitSnapshot>,
    },
    ReconcilePage {
        token: ReconcileToken,
    },
    FinishReconcile {
        token: ReconcileToken,
    },
    RepairVerified {
        context: RepairContext,
    },
    PreparationFailed {
        thread: ThreadRef,
        dirty_revision: i64,
        generation: RuntimeGeneration,
    },
    /// G1 transaction helper. Runtime bootstrap must use the gated, yielding G2 lifecycle.
    Reconcile {
        snapshot: Box<SplitSnapshot>,
    },
    MarkDirty {
        threads: Vec<i64>,
        reason: DirtyReason,
    },
    Prepare {
        input: Box<PreparedInput>,
    },
    ApplyPersonalReview {
        page: Box<super::personal_review::PersonalReviewPage>,
    },
    PublishRewardModel {
        model: Box<super::reward::Trained>,
    },
    ApplyRewardPoint {
        point: Box<super::reward::Point>,
    },
    ExpireBulkTeachUndo,
    Claim {
        input: Box<PreparedInput>,
        request: Box<EvaluationRequest>,
    },
    ReserveRequest {
        lease: LeaseToken,
        utc_day: String,
    },
    Complete {
        lease: LeaseToken,
        batch: ValidatedBatch,
    },
    Fail {
        lease: LeaseToken,
        kind: FailureKind,
        retry_at: Option<i64>,
    },
    Route {
        request: SplitRouteRequest,
    },
    TeachApply {
        request: SplitTeachApplyRequest,
    },
    TeachFeedback {
        request: SplitTeachFeedbackRequest,
        admission: Box<super::reward::Admission>,
    },
    TeachUndo {
        request: SplitTeachUndoRequest,
    },
    TeachBulkApply {
        request: SplitTeachBulkApplyRequest,
        admission: Box<super::BulkAdmission>,
    },
    TeachBulkUndo {
        request: SplitTeachBulkUndoRequest,
        admission: Box<super::BulkUndoAdmission>,
    },
    Reset {
        request: SplitRulesResetRequest,
    },
    Undo {
        token: UndoToken,
    },
    Retry {
        thread: Option<ThreadRef>,
    },
}

#[derive(Clone)]
pub enum SplitWriteOutcome {
    Reconcile(ReconcileProgress),
    Finished(Option<RuntimeState>),
    Runtime(RuntimeState),
    Changed,
    Prepared(bool),
    Claimed(Option<Box<ClaimedEvaluation>>),
    Reservation(RequestReservation),
    Applied(bool),
    Routed(SplitRouteResponse),
    Reset(SplitRulesResetResponse),
    Undone(SplitUndoResponse),
    Retried(u64),
}

impl SplitWrite {
    /// The writer announces these committed choices to the existing split observer.
    pub(crate) fn notifies_on_commit(&self) -> bool {
        match self {
            Self::Undo { .. }
            | Self::TeachApply { .. }
            | Self::TeachFeedback { .. }
            | Self::TeachUndo { .. }
            | Self::TeachBulkApply { .. }
            | Self::TeachBulkUndo { .. }
            | Self::PublishRewardModel { .. }
            | Self::ApplyRewardPoint { .. } => true,
            Self::Route { request } => {
                request.scope == SplitScope::Conversation
                    && request.threads.len() == 1
                    && request.source_split_id.is_some() != request.destination_split_id.is_some()
            }
            _ => false,
        }
    }
}

impl std::fmt::Debug for SplitWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SplitWrite { <redacted> }")
    }
}

impl std::fmt::Debug for SplitWriteOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SplitWriteOutcome { <redacted> }")
    }
}

use SplitWrite::*;
use SplitWriteOutcome::{
    Applied, Changed, Claimed, Finished, Prepared, Reconcile as Progress, Reservation,
    Reset as RulesReset, Retried, Routed, Runtime, Undone,
};

/// Execute inside the caller's writer transaction. A BudgetPaused outcome must commit;
/// an error must never authorize transport or a partial routing operation.
pub fn apply(tx: &Transaction<'_>, command: &SplitWrite, now: i64) -> Result<SplitWriteOutcome> {
    match command {
        RecordConsent {
            accounts,
            consent_version,
            payload_version,
            approved_at,
        } => super::consent::record(
            tx,
            accounts,
            *consent_version,
            *payload_version,
            *approved_at,
        )
        .map(Applied),
        RevokeConsent => super::consent::revoke(tx).map(|()| Changed),
        SuspendProjection => lifecycle::suspend_projection(tx).map(Applied),
        Deactivate => lifecycle::deactivate(tx).map(Applied),
        BeginReconcile { snapshot } => lifecycle::begin_reconcile(tx, snapshot).map(Progress),
        StartReconcile { snapshot } => lifecycle::begin(tx, snapshot, true).map(Progress),
        ReconcilePage { token } => lifecycle::reconcile_page(tx, token).map(Progress),
        FinishReconcile { token } => lifecycle::finish_reconcile(tx, token).map(Finished),
        RepairVerified { context } => status::repair_verified(tx, context).map(Applied),
        PreparationFailed {
            thread,
            dirty_revision,
            generation,
        } => jobs::preparation_failed(tx, thread, *dirty_revision, *generation).map(Applied),
        Reconcile { snapshot } => schema::reconcile(tx, snapshot).map(Runtime),
        MarkDirty { threads, reason } => schema::mark_dirty(tx, threads, *reason).map(|()| Changed),
        Prepare { input } => schema::prepare(tx, input).map(Prepared),
        ApplyPersonalReview { page } => personal_review::apply_page(tx, page).map(|()| Changed),
        PublishRewardModel { model } => reward::publish(tx, model).map(Applied),
        ApplyRewardPoint { point } => reward::apply_point(tx, point).map(Applied),
        ExpireBulkTeachUndo => super::expire_bulk_undo(tx, now).map(Applied),
        Claim { input, request } => {
            jobs::claim(tx, input, request, now).map(|claim| Claimed(claim.map(Box::new)))
        }
        ReserveRequest { lease, utc_day } => {
            jobs::reserve_request(tx, lease, utc_day, now).map(Reservation)
        }
        Complete { lease, batch } => jobs::complete(tx, lease, batch, now).map(Applied),
        Fail {
            lease,
            kind,
            retry_at,
        } => jobs::fail(tx, lease, *kind, *retry_at, now).map(Applied),
        Route { request } => rules::route(tx, request, now).map(Routed),
        TeachApply { request } => rules::teach_apply(tx, request, now).map(Routed),
        TeachFeedback { request, admission } => {
            rules::teach_feedback(tx, request, admission, now).map(Routed)
        }
        TeachUndo { request } => rules::teach_undo(tx, request, now).map(Undone),
        TeachBulkApply { request, admission } => {
            rules::teach_bulk_apply(tx, request, admission, now).map(Routed)
        }
        TeachBulkUndo { request, admission } => {
            rules::teach_bulk_undo(tx, request, admission, now).map(Undone)
        }
        Reset { request } => rules::reset_rules(tx, request, now).map(RulesReset),
        Undo { token } => rules::undo(tx, *token, now).map(Undone),
        Retry { thread } => jobs::retry(tx, thread.as_ref(), now).map(Retried),
    }
}
