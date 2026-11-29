//! Fair dispatch, lease admission, and completion of provider evaluations.

use std::sync::atomic::Ordering;

use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt};

use super::support::{failure_kind, obsolete, pending_definitions, read, retry_at, unexpected};
use super::{ACCOUNT_PAGE, Actor, AttemptResult, CONCURRENCY};
use crate::ops::OpError;
use crate::splits::input::evaluation_request;
use crate::splits::{
    ClaimedEvaluation, PreparedInput, RuntimeGeneration, SplitSnapshot, ThreadRef, canonical_input,
};
use crate::store::splits::{
    self as repository, DispatchStatus, FailureKind, RequestReservation, SplitWrite,
    SplitWriteOutcome,
};

impl Actor {
    pub(super) async fn fill_slots(&mut self, state: &DispatchStatus) -> Result<(), OpError> {
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let mut accounts = snapshot.consented_accounts.clone();
        accounts.sort_unstable();
        accounts.dedup();
        if accounts.is_empty() {
            return Ok(());
        }
        let visits = accounts.len().saturating_mul(CONCURRENCY).min(ACCOUNT_PAGE);
        for _ in 0..visits {
            if self.attempts.len() >= CONCURRENCY || !self.allowed(state) {
                break;
            }
            self.account_cursor %= accounts.len();
            let account = accounts[self.account_cursor];
            self.account_cursor = (self.account_cursor + 1) % accounts.len();
            let now = self.clock.now();
            let candidates = read(self.db.clone(), move |conn| {
                repository::due_threads_for_account(conn, account, now, CONCURRENCY + 1)
            })
            .await?;
            let Some(thread) = candidates
                .into_iter()
                .find(|thread| !self.active.contains(&thread.thread_id))
            else {
                continue;
            };
            if !self.prepare_attempt(thread, &snapshot, state).await? {
                break;
            }
        }
        Ok(())
    }

    async fn prepare_attempt(
        &mut self,
        thread: ThreadRef,
        snapshot: &SplitSnapshot,
        state: &DispatchStatus,
    ) -> Result<bool, OpError> {
        let Some(input) = self.prepare_input(thread, state.runtime.generation).await? else {
            return Ok(true);
        };
        let pending =
            pending_definitions(self.db.clone(), input.thread.thread_id, snapshot.clone()).await?;
        if pending.is_empty() {
            return Ok(true);
        }
        let request = match evaluation_request(&input.canonical, &pending) {
            Ok(request) => request,
            Err(_) => {
                self.preparation_failed(
                    input.thread,
                    input.expected_dirty_revision,
                    state.runtime.generation,
                )
                .await?;
                return Ok(true);
            }
        };
        match self
            .write(SplitWrite::Claim {
                input: Box::new(input),
                request: Box::new(request),
            })
            .await
        {
            Ok(SplitWriteOutcome::Claimed(Some(claim))) => self.admit(*claim, &state.utc_day).await,
            Ok(SplitWriteOutcome::Claimed(None)) => Ok(true),
            Err(error) if obsolete(&error) => Ok(true),
            Err(error) => Err(error),
            Ok(_) => Err(unexpected()),
        }
    }

    async fn prepare_input(
        &mut self,
        thread: ThreadRef,
        generation: RuntimeGeneration,
    ) -> Result<Option<PreparedInput>, OpError> {
        let raw = match read(self.db.clone(), move |conn| {
            repository::raw_conversation(conn, &thread)
        })
        .await
        {
            Ok(raw) => raw,
            Err(error) if obsolete(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let canonical = match canonical_input(&raw) {
            Ok(input) => input,
            Err(_) => {
                self.preparation_failed(raw.thread, raw.dirty_revision, generation)
                    .await?;
                return Ok(None);
            }
        };
        let input = PreparedInput {
            thread: raw.thread,
            expected_dirty_revision: raw.dirty_revision,
            canonical,
            anchor: raw.anchor,
        };
        match self
            .write(SplitWrite::Prepare {
                input: Box::new(input.clone()),
            })
            .await
        {
            Ok(SplitWriteOutcome::Prepared(true)) => Ok(Some(input)),
            Ok(SplitWriteOutcome::Prepared(false)) => Ok(None),
            Err(error) if obsolete(&error) => Ok(None),
            Err(error) => Err(error),
            Ok(_) => Err(unexpected()),
        }
    }

    async fn preparation_failed(
        &mut self,
        thread: ThreadRef,
        dirty_revision: i64,
        generation: RuntimeGeneration,
    ) -> Result<(), OpError> {
        self.write(SplitWrite::PreparationFailed {
            thread,
            dirty_revision,
            generation,
        })
        .await
        .map(|_| ())
    }

    async fn admit(&mut self, claim: ClaimedEvaluation, utc_day: &str) -> Result<bool, OpError> {
        let reserved = match self
            .write(SplitWrite::ReserveRequest {
                lease: claim.lease.clone(),
                utc_day: utc_day.into(),
            })
            .await
        {
            Ok(reserved) => reserved,
            Err(error) if obsolete(&error) => return Ok(true),
            Err(error) => return Err(error),
        };
        match reserved {
            SplitWriteOutcome::Reservation(
                RequestReservation::BudgetPaused { .. }
                | RequestReservation::ProviderDeferred { .. },
            ) => {
                return Ok(false);
            }
            SplitWriteOutcome::Reservation(RequestReservation::Reserved(_)) => {}
            _ => return Err(unexpected()),
        }
        self.start(claim).await
    }

    async fn dispatch_current(
        &mut self,
        lease: crate::splits::LeaseToken,
    ) -> Result<bool, OpError> {
        let now = self.clock.now();
        let Some(snapshot) = &self.snapshot else {
            return Ok(false);
        };
        let Some(account) = snapshot
            .active_accounts
            .iter()
            .find(|a| a.account_id == lease.thread.account_id)
        else {
            return Ok(false);
        };
        let address = account.address.clone();
        let revision = snapshot.revision.clone();
        let evaluator = self.evaluator.clone();
        read(self.db.clone(), move |conn| {
            Ok(repository::lease_is_current(conn, &lease, now)?
                && evaluator.allows_dispatch(&revision, &address)?)
        })
        .await
    }

    async fn start(&mut self, claim: ClaimedEvaluation) -> Result<bool, OpError> {
        #[cfg(test)]
        self.admission.wait().await;
        let current = self.dispatch_current(claim.lease.clone()).await?;
        let Some(epoch) = self.permit_epoch else {
            return Ok(false);
        };
        if !current || epoch != self.epoch.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let Some(key) = self.key.clone() else {
            return Ok(false);
        };
        let evaluator = self.evaluator.clone();
        let gate = self.epoch.clone();
        self.active.insert(claim.lease.thread.thread_id);
        let attempt = async move {
            let result = if gate.load(Ordering::SeqCst) == epoch {
                Some(evaluator.evaluate(&claim.request, &key).await)
            } else {
                None
            };
            (claim, result)
        }
        .boxed();
        self.first_poll(attempt).await?;
        Ok(true)
    }

    async fn first_poll(
        &mut self,
        mut attempt: BoxFuture<'static, AttemptResult>,
    ) -> Result<(), OpError> {
        // Do not yield between admission and this poll to prepare another conversation.
        match attempt.as_mut().now_or_never() {
            Some(result) => self.completed(result).await,
            None => {
                self.attempts.push(attempt);
                Ok(())
            }
        }
    }

    pub(super) async fn drain_ready(&mut self) -> Result<(), OpError> {
        for _ in 0..CONCURRENCY {
            match self.attempts.next().now_or_never() {
                Some(Some(result)) => self.completed(result).await?,
                Some(None) | None => break,
            }
        }
        Ok(())
    }

    pub(super) async fn completed(
        &mut self,
        (claim, result): AttemptResult,
    ) -> Result<(), OpError> {
        self.active.remove(&claim.lease.thread.thread_id);
        let Some(result) = result else {
            return Ok(());
        };
        let now = self.clock.now();
        let (command, global) = match result {
            Ok(batch) => (
                SplitWrite::Complete {
                    lease: claim.lease,
                    batch,
                },
                false,
            ),
            Err(error) => {
                let kind = failure_kind(error.kind);
                let retry_at = retry_at(self.clock.as_ref(), claim.attempt, error, now);
                (
                    SplitWrite::Fail {
                        lease: claim.lease,
                        kind,
                        retry_at,
                    },
                    kind == FailureKind::AuthFailed,
                )
            }
        };
        let applied = self.write(command).await?;
        if global && matches!(applied, SplitWriteOutcome::Applied(true)) {
            self.cancel_attempts();
        }
        Ok(())
    }
}
