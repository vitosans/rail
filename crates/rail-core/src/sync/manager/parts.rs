//! The manager's own bookkeeping: what runs, what failed and when to try again, and the small
//! pieces the reconcile and the checks share.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::ENGINE_STOP;
use crate::auth::unix_now;
use crate::config::{
    self, AccountConfig, Config, ConfigError, OnePasswordConfig, SecretsBackend, SyncSettings,
};
use crate::error::ErrorClass;
use crate::ops::{
    AccountSyncStatus, CalendarQueueDepth, ErrorCode, M365_LABELS, OpError, SyncErrorInfo,
    SyncPhase,
};
use crate::provider::Provider;
use crate::provider::http::RetryObserver;
use crate::store::{Store, SyncStateRow};
use crate::sync::calendar::{CalendarParts, CalendarTask};
use crate::sync::status::StatusBoard;
use crate::sync::writer::{WriterHandle, WriterTask};

/// How long after each failed start (or engine crash) an account is tried again: 1, 5, then
/// every 15 minutes.
pub(super) const START_RETRIES: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];

pub(crate) fn retry_delay(attempts: u32) -> Duration {
    let index = usize::try_from(attempts.saturating_sub(1)).unwrap_or(usize::MAX);
    START_RETRIES[index.min(START_RETRIES.len() - 1)]
}

/// Clears the `checking` flag however the check ends, so a panic cannot stop the checks.
pub(super) struct Checked<'a>(pub(super) &'a AtomicBool);

impl Drop for Checked<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// What an engine was started with; a change restarts it.
#[derive(Clone, PartialEq)]
pub(super) struct EngineKey {
    account: AccountConfig,
    settings: SyncSettings,
    secrets: SecretsBackend,
    onepassword: Option<OnePasswordConfig>,
}

pub(super) fn key(config: &Config, account: &AccountConfig) -> EngineKey {
    EngineKey {
        account: account.clone(),
        settings: SyncSettings::for_account(&config.general, account),
        secrets: config.general.secrets,
        onepassword: config.onepassword.clone(),
    }
}

#[cfg(test)]
impl EngineKey {
    /// The window the engine was started with.
    pub(super) fn history_days(&self) -> u32 {
        self.settings.history_days
    }
}

pub(super) struct Running {
    pub(super) key: EngineKey,
    pub(super) name: String,
    pub(super) account_id: i64,
    pub(super) wake: Arc<Notify>,
    pub(super) stop: watch::Sender<bool>,
    pub(super) task: JoinHandle<()>,
    /// Wakes the account's outbox worker (a new row, a login).
    pub(super) outbox_signal: Arc<Notify>,
    pub(super) outbox_task: JoinHandle<()>,
    pub(super) provider: Arc<dyn Provider>,
    /// The account's calendar task; `None` when its calendar is off.
    pub(super) calendar: Option<CalendarHandle>,
}

/// A running calendar task: it stops with the engine, on the same stop signal. One that ends on
/// its own (a panic) is started again alone, from the same parts (`check_calendars`).
pub(super) struct CalendarHandle {
    pub(super) wake: Arc<Notify>,
    pub(super) task: JoinHandle<()>,
    parts: CalendarParts,
    stopped: watch::Receiver<bool>,
    /// How many times the task was started again since the engine started.
    pub(super) restarts: u32,
    /// When a task that ended on its own starts again; `None` while it runs.
    pub(super) retry_at: Option<Instant>,
    /// When the current task started, in unix seconds of the parts' clock.
    pub(super) started_at: i64,
}

impl CalendarHandle {
    /// Start a calendar task from `parts`; it stops on `stopped`, the engine's stop signal.
    pub(super) fn start(parts: CalendarParts, stopped: watch::Receiver<bool>) -> Self {
        let task = tokio::spawn(CalendarTask::new(parts.clone()).run(stopped.clone()));
        Self {
            wake: parts.wake.clone(),
            task,
            started_at: (parts.clock)(),
            parts,
            stopped,
            restarts: 0,
            retry_at: None,
        }
    }

    /// True when the engine was told to stop, so an ended task is not started again.
    pub(super) fn stopping(&self) -> bool {
        *self.stopped.borrow()
    }

    /// How long the current task ran, by the parts' clock; zero if the clock went back.
    pub(super) fn ran_for(&self) -> Duration {
        let secs = (self.parts.clock)().saturating_sub(self.started_at);
        Duration::from_secs(u64::try_from(secs).unwrap_or(0))
    }

    /// Start the task again from the same parts; the old one ended on its own.
    pub(super) fn restart(&mut self) {
        let task = CalendarTask::new(self.parts.clone()).run(self.stopped.clone());
        self.task = tokio::spawn(task);
        self.started_at = (self.parts.clock)();
        self.retry_at = None;
    }
}

impl Running {
    /// What wakes the account's calendar task, when it has one.
    pub(super) fn calendar_wake(&self) -> Option<Arc<Notify>> {
        self.calendar.as_ref().map(|c| c.wake.clone())
    }

    /// What tells the account's calendar task that its outbox changed, when it has one. A
    /// restarted task keeps it.
    pub(super) fn calendar_queue(&self) -> Option<Arc<Notify>> {
        self.calendar.as_ref().map(|c| c.parts.queue.clone())
    }
}

/// An account with no engine because its start failed (or its engine ended): why, and when
/// it is tried again.
pub(super) struct Failed {
    pub(super) error: OpError,
    pub(super) retry_at: Instant,
    /// What the failed start was planned from: a change is tried at once, not after the wait.
    pub(super) key: EngineKey,
}

/// An account `plan` decided to start, with what it was planned from.
pub(super) struct PlannedAccount {
    pub(super) account: AccountConfig,
    pub(super) key: EngineKey,
    pub(super) settings: SyncSettings,
}

/// Everything a new engine needs that is slow to get (the store rows, the provider, which may
/// run `op read`), gathered without the engines lock.
pub(super) struct Prepared {
    pub(super) account_id: i64,
    pub(super) state: SyncStateRow,
    /// The account's calendar outbox as stored, for the calendar status the engine starts with
    /// (`CalendarSyncStatus::writes`).
    pub(super) writes: CalendarQueueDepth,
    pub(super) reader: Store,
    pub(super) outbox_reader: Store,
    pub(super) provider: Arc<dyn Provider>,
}

#[derive(Default)]
pub(super) struct Engines {
    pub(super) running: HashMap<String, Running>,
    pub(super) writer: Option<(WriterHandle, WriterTask)>,
    /// When the current writer started.
    pub(super) writer_started: Option<Instant>,
    /// Accounts (by lowercase address) without an engine because it failed.
    pub(super) failed: HashMap<String, Failed>,
    /// Failed starts and crashes per account, for the backoff; forgotten when it goes.
    pub(super) attempts: HashMap<String, u32>,
    pub(super) writer_restarts: u32,
}

impl Engines {
    /// Record that `address` has no engine because of `error`, and when to try again.
    pub(super) fn record_failure(&mut self, address: &str, key: EngineKey, error: OpError) {
        let attempts = self.attempts.entry(address.to_string()).or_insert(0);
        *attempts += 1;
        let retry_at = Instant::now() + retry_delay(*attempts);
        self.failed.insert(
            address.to_string(),
            Failed {
                error,
                retry_at,
                key,
            },
        );
    }

    /// True when `address` failed with these settings and its next try is not due yet: a
    /// reconcile leaves it waiting (no `op read` before `retry_at`).
    pub(super) fn waiting(&self, address: &str, key: &EngineKey) -> bool {
        self.failed
            .get(address)
            .is_some_and(|f| f.key == *key && f.retry_at > Instant::now())
    }

    /// Push every failed account's next try out by its backoff again (a reconcile that
    /// failed as a whole, or a writer given up), so the checks do not retry, and warn,
    /// every `CONFIG_CHECK`.
    pub(super) fn postpone_retries(&mut self) {
        let now = Instant::now();
        for (address, failed) in &mut self.failed {
            let attempts = self.attempts.get(address).copied().unwrap_or(1);
            failed.retry_at = now + retry_delay(attempts);
        }
    }

    pub(super) fn retry_due(&self) -> bool {
        let now = Instant::now();
        self.failed.values().any(|f| f.retry_at <= now)
    }
}

pub(super) fn not_syncing(who: &str) -> OpError {
    OpError::not_found(format!("no account named {who:?} is configured for sync"))
        .with_hint("`rail account list` shows the configured accounts")
}

/// Why an account paused for a login cannot fetch: its name is a config name (letters, digits,
/// `-`, `_`), safe in the hint.
pub(super) fn needs_login(name: &str) -> OpError {
    OpError::new(
        ErrorCode::Auth,
        ErrorClass::Permanent,
        "this account needs a new login",
    )
    .with_hint(format!("log in again with `rail account login {name}`"))
}

pub(super) fn unsupported() -> OpError {
    OpError::new(
        ErrorCode::Unsupported,
        ErrorClass::Permanent,
        "Microsoft 365 sync arrives in a later phase of Rail",
    )
}

/// A labels action on Microsoft 365: Outlook has folders, and `m` moves to one.
pub(super) fn m365_labels() -> OpError {
    OpError::new(ErrorCode::Unsupported, ErrorClass::Permanent, M365_LABELS)
}

pub(super) fn not_running() -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Transient,
        "this account's sync is not running yet",
    )
    .with_hint("`rail doctor` and the daemon's log say why")
}

pub(super) fn shutting_down() -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Transient,
        "the daemon is shutting down",
    )
}

pub(super) fn writer_gone(failure: String) -> OpError {
    OpError::new(ErrorCode::Store, ErrorClass::Permanent, failure)
}

pub(super) fn engine_ended() -> OpError {
    OpError::new(
        ErrorCode::Internal,
        ErrorClass::Transient,
        "this account's sync stopped unexpectedly; it starts again shortly",
    )
}

pub(super) fn named(status: &AccountSyncStatus, who: &str) -> bool {
    status.name.eq_ignore_ascii_case(who) || status.address.eq_ignore_ascii_case(who)
}

pub(super) async fn stop_engine(running: Running) {
    stop_engine_within(running, ENGINE_STOP).await;
}

/// `stop_engine`, aborting the tasks once `limit` (at most `ENGINE_STOP`) has passed.
pub(super) async fn stop_engine_within(running: Running, limit: Duration) {
    let _ = running.stop.send(true);
    let limit = limit.min(ENGINE_STOP);
    let (mut task, mut outbox) = (running.task, running.outbox_task);
    let mut calendar = running.calendar.map(|c| c.task);
    let joined = tokio::time::timeout(limit, async {
        let _ = (&mut task).await;
        let _ = (&mut outbox).await;
        if let Some(calendar) = calendar.as_mut() {
            let _ = calendar.await;
        }
    })
    .await;
    if joined.is_err() {
        tracing::warn!(account = %running.name, "an engine, its outbox or its calendar did not stop in time; aborting it");
        task.abort();
        outbox.abort();
        calendar.iter().for_each(JoinHandle::abort);
    }
}

/// Drop the manager's handle and wait, at most `grace`, for the writer to commit what it has.
pub(super) async fn finish_writer(writer: Option<(WriterHandle, WriterTask)>, grace: Duration) {
    if let Some((handle, task)) = writer {
        drop(handle);
        if !task.finish(grace).await {
            tracing::warn!("the store writer did not end cleanly");
        }
    }
}

tokio::task_local! {
    /// Set while a server search runs: its retries are not the engine's.
    static SEARCHING: ();
}

/// Run `work` (a server search) so that the HTTP layer's retries inside it leave the account's
/// sync phase alone: the account is not retrying a sync step, and no engine step would set its
/// phase back afterwards.
pub(crate) async fn unobserved<F: Future>(work: F) -> F::Output {
    SEARCHING.scope((), work).await
}

pub(super) fn retry_observer(board: StatusBoard, address: String) -> RetryObserver {
    Arc::new(move |wait: Duration| {
        if SEARCHING.try_with(|()| ()).is_ok() {
            return;
        }
        let at = unix_now() + i64::try_from(wait.as_secs()).unwrap_or(0);
        board.update(&address, |s| {
            s.phase = SyncPhase::Retrying;
            s.next_attempt_at = Some(at);
        });
    })
}

/// The status an engine starts from: what the store remembers.
pub(super) fn initial_status(account: &AccountConfig, state: &SyncStateRow) -> AccountSyncStatus {
    let mut status = AccountSyncStatus::new(&account.name, &account.address, account.kind);
    status.needs_auth = state.needs_auth;
    if state.needs_auth {
        status.phase = SyncPhase::NeedsAuth;
    }
    status.last_success_at = state.last_sync_at;
    if let (Some(code), Some(at)) = (&state.last_error_code, state.last_error_at) {
        status.last_error = Some(SyncErrorInfo {
            code: code.clone(),
            class: None,
            message: "the last sync pass failed".to_string(),
            at,
            detail: None,
        });
    }
    status
}

/// Mark a status stopped by `error` (`code` says what kind of stop).
pub(super) fn stopped_by(status: &mut AccountSyncStatus, code: &str, error: &OpError) {
    status.phase = SyncPhase::Stopped;
    status.pass_running = false;
    status.last_pass_failed = true;
    status.next_attempt_at = None;
    if let Some(calendar) = status.calendar.as_mut() {
        calendar.pass_running = false;
        calendar.next_attempt_at = None;
    }
    status.last_error = Some(SyncErrorInfo {
        code: code.to_string(),
        class: Some(error.class),
        message: error.message.clone(),
        at: unix_now(),
        detail: error.detail.clone(),
    });
}

/// Mark the calendar part of a status whose calendar task ended on its own, with the code
/// "calendar" and when it starts again; mail's part is not touched.
pub(super) fn calendar_stopped(status: &mut AccountSyncStatus, next_attempt_at: i64) {
    let Some(calendar) = status.calendar.as_mut() else {
        return;
    };
    let error = OpError::new(
        ErrorCode::Internal,
        ErrorClass::Transient,
        "this account's calendar sync stopped unexpectedly; it starts again shortly",
    );
    calendar.pass_running = false;
    calendar.next_attempt_at = Some(next_attempt_at);
    calendar.last_error = Some(SyncErrorInfo {
        code: "calendar".to_string(),
        class: Some(error.class),
        message: error.message,
        at: unix_now(),
        detail: error.detail,
    });
}

/// The status of an account whose engine could not start.
pub(super) fn failed_status(account: &AccountConfig, error: &OpError) -> AccountSyncStatus {
    let mut status = AccountSyncStatus::new(&account.name, &account.address, account.kind);
    stopped_by(&mut status, "start", error);
    status
}

/// The most of `config.toml` the change check hashes. A larger file is compared by its
/// modification time alone; Rail's own config is a few KiB.
const MAX_CONFIG_STAMP_BYTES: u64 = 1024 * 1024;

/// What the periodic check compares to tell whether `config.toml` changed: its modification
/// time and a SHA-256 of its contents, read through the guarded capped open (a FIFO swapped
/// in never blocks the check), so an edit within one mtime tick is still seen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ConfigStamp {
    pub(super) modified: Option<SystemTime>,
    /// `None`: missing, not a regular file, over the cap, or unreadable.
    pub(super) digest: Option<Vec<u8>>,
}

impl ConfigStamp {
    pub(super) fn read(path: &std::path::Path) -> Self {
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let digest = crate::guarded::read_capped(path, MAX_CONFIG_STAMP_BYTES)
            .ok()
            .map(|bytes| Sha256::digest(&bytes).to_vec());
        Self { modified, digest }
    }
}

/// The config file's stamp and its contents; a missing file is no accounts. The stamp is
/// taken first, so an edit during the load shows as a change at the next check.
pub(super) fn read_config(path: &std::path::Path) -> (ConfigStamp, Result<Config, OpError>) {
    let stamp = ConfigStamp::read(path);
    let config = match config::load(path) {
        Ok(config) => Ok(config),
        Err(ConfigError::Missing { .. }) => Ok(Config::default()),
        Err(error) => Err(error.into()),
    };
    (stamp, config)
}

/// A restart count once its task (the writer, or a calendar task) has run for `healthy_for`:
/// one that stayed up `WRITER_HEALTHY` (an hour) starts the count again.
pub(super) fn restarts_after(restarts: u32, healthy_for: Option<Duration>) -> u32 {
    if healthy_for.is_some_and(|d| d >= super::WRITER_HEALTHY) {
        0
    } else {
        restarts
    }
}
