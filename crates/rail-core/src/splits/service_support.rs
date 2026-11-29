//! Private service adapters and pure scheduling helpers.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::{Reply, TrainingProgress};
use crate::auth::jev_key::JevApiKey;
use crate::error::ErrorClass;
use crate::ops::splits::{SplitPauseReason, SplitServiceStatus};
use crate::ops::{ErrorCode, OpError};
use crate::splits::jev::{JevClient, JevError, JevErrorKind, JevTransport};
use crate::splits::{
    EvaluationRequest, ResolutionSource, SplitDefinition, SplitSnapshot, ValidatedBatch,
};
use crate::store::Store;
use crate::store::splits::{self as repository, FailureKind, RuntimeState, SplitStoreError};

pub(super) enum Command {
    Reconcile(Box<ReconcileStart>),
    Continue(u64),
    Close(Reply<()>),
    Resume(u64, Reply<()>),
    Wake(Option<Reply<()>>),
    Shutdown(Reply<()>),
}

pub(super) struct ReconcileStart {
    pub snapshot: Box<SplitSnapshot>,
    pub key: Option<JevApiKey>,
    pub epoch: u64,
    pub automatic: bool,
    pub begun: Reply<()>,
    pub finished: Reply<RuntimeState>,
}

impl ReconcileStart {
    pub fn reject(self, error: OpError) {
        let _ = self.begun.send(Err(error.clone()));
        let _ = self.finished.send(Err(error));
    }
}

/// A bounded Begin has committed. Polling finish drives pages; dropping work retires its epoch.
pub struct ReconcileWork {
    answer: Option<oneshot::Receiver<Result<RuntimeState, OpError>>>,
    commands: mpsc::Sender<Command>,
    gate: Arc<AtomicU64>,
    epoch: u64,
    cancel_on_drop: bool,
}

impl ReconcileWork {
    pub fn admission_epoch(&self) -> u64 {
        self.epoch
    }

    pub async fn finish(mut self) -> Result<RuntimeState, OpError> {
        let answer = self.answer.take().ok_or_else(stopped)?;
        self.commands
            .send(Command::Continue(self.epoch))
            .await
            .map_err(|_| stopped())?;
        let result = answer.await.map_err(|_| stopped())?;
        self.cancel_on_drop = false;
        result
    }
}

impl Drop for ReconcileWork {
    fn drop(&mut self) {
        if self.cancel_on_drop
            && self
                .gate
                .compare_exchange(
                    self.epoch,
                    self.epoch.wrapping_add(1),
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
        {
            // A full channel already wakes the actor; it checks the rebuild epoch between pages.
            let _ = self.commands.try_send(Command::Wake(None));
        }
    }
}

#[derive(Clone)]
pub struct SplitService {
    pub(super) commands: mpsc::Sender<Command>,
    pub(super) status: watch::Receiver<SplitServiceStatus>,
    pub(super) training: watch::Receiver<TrainingProgress>,
    pub(super) epoch: Arc<AtomicU64>,
    #[cfg(test)]
    pub(super) admission: Arc<AdmissionLatch>,
}

impl SplitService {
    pub(super) fn new(
        commands: mpsc::Sender<Command>,
        status: watch::Receiver<SplitServiceStatus>,
        training: watch::Receiver<TrainingProgress>,
    ) -> Self {
        Self {
            commands,
            status,
            training,
            epoch: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            admission: Arc::default(),
        }
    }

    pub(crate) fn subscribe_training(&self) -> watch::Receiver<TrainingProgress> {
        self.training.clone()
    }

    #[cfg(test)]
    pub(crate) fn pause_before_admission(
        &self,
        skip: usize,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        self.admission.arm(skip)
    }

    /// Test fixtures inject an evaluator and explicitly authorize their synthetic snapshot.
    #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
    pub async fn reconcile(
        &self,
        snapshot: SplitSnapshot,
        key: Option<JevApiKey>,
    ) -> Result<RuntimeState, OpError> {
        self.begin_reconcile(snapshot, key, true)
            .await?
            .finish()
            .await
    }

    /// Commit only Begin. Completion publishes projection while keeping dispatch closed.
    pub async fn start_reconcile_paused(
        &self,
        snapshot: SplitSnapshot,
        key: Option<JevApiKey>,
    ) -> Result<ReconcileWork, OpError> {
        self.begin_reconcile(snapshot, key, false).await
    }

    async fn begin_reconcile(
        &self,
        snapshot: SplitSnapshot,
        key: Option<JevApiKey>,
        automatic: bool,
    ) -> Result<ReconcileWork, OpError> {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let (finished, answer) = oneshot::channel();
        let work = ReconcileWork {
            answer: Some(answer),
            commands: self.commands.clone(),
            gate: self.epoch.clone(),
            epoch,
            cancel_on_drop: true,
        };
        self.request(|begun| {
            Command::Reconcile(Box::new(ReconcileStart {
                snapshot: Box::new(snapshot),
                key,
                epoch,
                automatic,
                begun,
                finished,
            }))
        })
        .await?;
        Ok(work)
    }

    /// Fence admission immediately; ACK also proves owned attempts were dropped.
    pub async fn close_gate(&self) -> Result<(), OpError> {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.request(Command::Close).await
    }

    /// Reopen the current synthetic snapshot in a controlled test.
    #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
    pub async fn resume(&self) -> Result<(), OpError> {
        self.resume_reconcile(self.epoch.load(Ordering::SeqCst))
            .await
    }

    /// Refuse an old completion after a newer close/reconcile, even if the snapshot is unchanged.
    pub(crate) async fn resume_reconcile(&self, epoch: u64) -> Result<(), OpError> {
        self.request(|reply| Command::Resume(epoch, reply)).await
    }

    /// Complete one bounded pass, first evaluator polls, ready writes and status publication.
    /// During a rebuild, wait for publication or a classified cancellation.
    pub async fn wake(&self) -> Result<(), OpError> {
        self.request(|reply| Command::Wake(Some(reply))).await
    }

    /// Coalescing mail notification. A queued command already guarantees a scheduling pass.
    pub fn notify(&self) {
        let _ = self.commands.try_send(Command::Wake(None));
    }

    pub fn subscribe_status(&self) -> watch::Receiver<SplitServiceStatus> {
        self.status.clone()
    }

    async fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, OpError> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }
}

pub struct SplitServiceTask {
    pub(super) service: SplitService,
    pub(super) task: Option<JoinHandle<()>>,
    pub(super) reward_task: Option<JoinHandle<()>>,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct AdmissionLatch {
    pause: std::sync::Mutex<Option<AdmissionPause>>,
}

#[cfg(test)]
struct AdmissionPause {
    reached: oneshot::Sender<()>,
    proceed: oneshot::Receiver<()>,
    skip: usize,
}

#[cfg(test)]
impl AdmissionLatch {
    fn arm(&self, skip: usize) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, ready) = oneshot::channel();
        let (release, proceed) = oneshot::channel();
        *self.pause.lock().unwrap() = Some(AdmissionPause {
            reached,
            proceed,
            skip,
        });
        (ready, release)
    }

    pub async fn wait(&self) {
        let pause = {
            let mut slot = self.pause.lock().unwrap();
            match slot.as_mut() {
                Some(pause) if pause.skip > 0 => {
                    pause.skip -= 1;
                    None
                }
                _ => slot.take(),
            }
        };
        if let Some(pause) = pause {
            let _ = pause.reached.send(());
            let _ = pause.proceed.await;
        }
    }
}

impl SplitServiceTask {
    pub async fn shutdown(mut self) -> Result<(), OpError> {
        self.service.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(task) = self.reward_task.take() {
            task.abort();
            let _ = task.await;
        }
        let requested = self.service.request(Command::Shutdown).await;
        if let Some(task) = self.task.take() {
            task.await.map_err(|_| stopped())?;
        }
        requested
    }
}

impl Drop for SplitServiceTask {
    fn drop(&mut self) {
        self.service.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(task) = &self.reward_task {
            task.abort();
        }
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// One attempt, with the same canonical request/result as the real Jev adapter.
#[async_trait]
pub trait SplitEvaluator: Send + Sync {
    /// Called on the blocking pool alongside the final lease check. The daemon checks the
    /// current config and durable account grant here before the service polls the transport.
    fn allows_dispatch(
        &self,
        _revision: &crate::splits::ConfigRevision,
        _account: &str,
    ) -> Result<bool, SplitStoreError> {
        Ok(true)
    }

    async fn evaluate(
        &self,
        request: &EvaluationRequest,
        key: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError>;
}

#[async_trait]
impl<T: JevTransport> SplitEvaluator for JevClient<T> {
    async fn evaluate(
        &self,
        request: &EvaluationRequest,
        key: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError> {
        JevClient::evaluate(self, request, key).await
    }
}

/// UTC seconds are persisted; sleeps use a cancellable monotonic timer in production.
#[async_trait]
pub trait ServiceClock: Send + Sync {
    fn now(&self) -> i64;
    fn jitter(&self, base: Duration) -> Duration;
    async fn sleep_until(&self, deadline: i64);
}

pub struct SystemClock;

#[async_trait]
impl ServiceClock for SystemClock {
    fn now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
            })
    }
    fn jitter(&self, base: Duration) -> Duration {
        Duration::from_secs(fastrand::u64(0..=base.as_secs() / 5))
    }
    async fn sleep_until(&self, deadline: i64) {
        let seconds = deadline.saturating_sub(self.now()).max(0) as u64;
        tokio::time::sleep(Duration::from_secs(seconds)).await;
    }
}

pub(super) async fn read<T: Send + 'static>(
    db: PathBuf,
    action: impl FnOnce(&rusqlite::Connection) -> Result<T, SplitStoreError> + Send + 'static,
) -> Result<T, OpError> {
    tokio::task::spawn_blocking(move || {
        let store = Store::open_reader(&db).map_err(|error| {
            OpError::new(ErrorCode::Store, error.class(), "split storage unavailable")
        })?;
        action(store.conn()).map_err(OpError::from)
    })
    .await
    .map_err(|_| stopped())?
}

pub(super) async fn pending_definitions(
    db: PathBuf,
    thread: i64,
    snapshot: SplitSnapshot,
) -> Result<Vec<SplitDefinition>, OpError> {
    match read(db, move |conn| {
        let resolutions = repository::view::resolve_thread(conn, thread, &[])?;
        Ok(snapshot
            .definitions
            .into_iter()
            .filter(|definition| {
                definition.enabled
                    && !definition.is_filter_only()
                    && resolutions.get(&definition.id).is_some_and(|resolution| {
                        resolution.source == ResolutionSource::None
                            && resolution.probability.is_none()
                    })
            })
            .collect())
    })
    .await
    {
        Err(error) if obsolete(&error) => Ok(Vec::new()),
        result => result,
    }
}

pub(super) fn obsolete(error: &OpError) -> bool {
    matches!(error.code, ErrorCode::InvalidInput | ErrorCode::NotFound)
        && error.detail.as_ref().is_some_and(|detail| {
            matches!(
                detail.get().as_str(),
                "conflict" | "not_found" | "setup_required"
            )
        })
}

pub(super) fn failure_kind(kind: JevErrorKind) -> FailureKind {
    match kind {
        JevErrorKind::Timeout | JevErrorKind::Transport | JevErrorKind::Unavailable => {
            FailureKind::Transient
        }
        JevErrorKind::RateLimited => FailureKind::RateLimited,
        JevErrorKind::AuthFailed => FailureKind::AuthFailed,
        JevErrorKind::InvalidResponse => FailureKind::InvalidResponse,
        JevErrorKind::InvalidRequest | JevErrorKind::Rejected => FailureKind::Permanent,
    }
}

pub(super) fn retry_at(
    clock: &dyn ServiceClock,
    attempt: u32,
    error: JevError,
    now: i64,
) -> Option<i64> {
    // Even a last-attempt failure supplies a provider deadline for other
    // conversations. The store enforces the three-attempt limit for this job.
    if error.class() != ErrorClass::Transient {
        return None;
    }
    let base = if attempt == 1 { 2 } else { 8 };
    let jitter = clock
        .jitter(Duration::from_secs(base))
        .as_secs()
        .min(base / 5);
    let retry_after = error.retry_after.map_or(0, |delay| {
        delay
            .as_secs()
            .saturating_add(u64::from(delay.subsec_nanos() != 0))
            .min(86400)
    });
    Some(now.saturating_add((base + jitter).max(retry_after) as i64))
}

pub(super) fn activation_pause(snapshot: &SplitSnapshot) -> Option<SplitPauseReason> {
    let Some(setup) = &snapshot.setup else {
        return Some(SplitPauseReason::SetupRequired);
    };
    if setup.setup_version != 1 {
        return Some(SplitPauseReason::UnsupportedSetup);
    }
    snapshot
        .consented_accounts
        .is_empty()
        .then_some(SplitPauseReason::InvalidConfig)
}

pub(super) fn empty_status() -> SplitServiceStatus {
    SplitServiceStatus {
        pause_reason: Some(SplitPauseReason::ReconcilePending),
        pending_count: 0,
        error_count: 0,
        requests_started_today: 0,
        daily_request_limit: 0,
        next_retry_at: None,
        budget_reset_at: 0,
    }
}
pub(super) fn stopped() -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Permanent,
        "split service stopped",
    )
}
pub(super) fn superseded() -> OpError {
    OpError::new(
        ErrorCode::Cancelled,
        ErrorClass::Permanent,
        "split reconciliation superseded",
    )
}
pub(super) fn unexpected() -> OpError {
    OpError::internal("unexpected split writer outcome")
}
