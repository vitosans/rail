//! Admission and cancellation of the deliberate credential repair probe.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{DaemonContext, SplitRuntime, load_key, read_config};
use crate::ops::OpError;
use crate::ops::splits::SplitApplyState;
use crate::splits::ConfigRevision;
use crate::store::splits::{RepairContext, SplitWrite, SplitWriteOutcome};

impl SplitRuntime {
    pub(super) async fn verify_repair(
        self: &Arc<Self>,
        ctx: &DaemonContext,
        proof: RepairContext,
    ) -> Result<SplitApplyState, OpError> {
        let (config, revision) = read_config(ctx).await?;
        if revision != proof.revision {
            return Ok(SplitApplyState::SavedPendingReconcile);
        }
        let (Some(key), _) = load_key(ctx, &config).await else {
            return Ok(SplitApplyState::RepairRequired);
        };
        let Some(epoch) = self.repair_epoch(ctx, &proof.revision).await? else {
            return Ok(SplitApplyState::SavedPendingReconcile);
        };
        let verifier = ctx.split_verifier()?;
        let verified = tokio::select! {
            biased;
            () = self.epoch_changed(epoch) => return Ok(SplitApplyState::SavedPendingReconcile),
            result = verifier.verify(&key) => result,
        };
        if verified.is_err() {
            return Ok(SplitApplyState::RepairRequired);
        }
        let editing = self.editing.lock().await;
        if self.control_epoch() != epoch || read_config(ctx).await?.1 != proof.revision {
            return Ok(SplitApplyState::SavedPendingReconcile);
        }
        let writer = ctx.sync.writer(ctx).await?;
        let repaired = writer
            .split_at(SplitWrite::RepairVerified { context: proof }, self.now())
            .await?;
        if !matches!(repaired, SplitWriteOutcome::Applied(true)) {
            return Ok(SplitApplyState::RepairRequired);
        }
        if self.control_epoch() != epoch {
            return Ok(SplitApplyState::SavedPendingReconcile);
        }
        if let Some(active) = self.running.lock().await.as_mut() {
            active.revision = None;
        }
        drop(editing);
        self.reconcile(ctx).await?;
        Ok(crate::daemon::handlers::splits::mutation_state(ctx).await)
    }

    async fn repair_epoch(
        &self,
        ctx: &DaemonContext,
        expected: &ConfigRevision,
    ) -> Result<Option<u64>, OpError> {
        let _editing = self.editing.lock().await;
        let (config, revision) = read_config(ctx).await?;
        if revision != *expected
            || !config.split_inboxes.enabled
            || self.stopping.load(Ordering::SeqCst)
            || self.inactive_reason(ctx, &config).await?.is_some()
        {
            return Ok(None);
        }
        // Keep the snapshot revision: an ordinary list read must not cancel this probe.
        self.fence(false).await.map(Some)
    }
}
