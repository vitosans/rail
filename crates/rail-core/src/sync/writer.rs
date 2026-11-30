//! The writer: one thread that owns the only connection writing sync data. Engines and the
//! search operation send `Batch` values over a bounded channel of `WRITER_QUEUE` batches, so a
//! fast provider waits for the disk; each batch commits in one transaction.

use std::path::Path;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot, watch};

use super::batch::{Batch, BatchOutcome};
use crate::auth::unix_now;
use crate::config::AccountConfig;
use crate::error::ErrorClass;
use crate::ops::{ErrorCode, OpError};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::notes::{NoteWrite, NoteWritten};
use crate::store::outbox::{OutboxOutcome, OutboxWrite};
use crate::store::splits::{SplitWrite, SplitWriteOutcome};

/// Batches that may wait for the writer.
pub const WRITER_QUEUE: usize = 4;

// Other SQLite connections cannot signal the writer's mailbox. Leave the database
// unlocked between bursts of optional count work so their busy handlers can acquire it.
const COUNT_WORK_SLICE: Duration = Duration::from_millis(12);
const COUNT_WRITE_GAP: Duration = Duration::from_millis(10);
// Other connections' writes are found by polling `PRAGMA data_version`: soon after count
// work or a foreground job, then less often while nothing changes.
const WATCH_MIN: Duration = Duration::from_millis(250);
// The rate at which the daemon already notices external config edits (`CONFIG_CHECK`).
const WATCH_MAX: Duration = Duration::from_secs(2);

enum Job {
    Accounts(
        Vec<AccountConfig>,
        oneshot::Sender<Result<Vec<i64>, OpError>>,
    ),
    Batch(Box<Batch>, oneshot::Sender<Result<BatchOutcome, OpError>>),
    /// A write, stamped with the caller's time when it has one.
    Outbox(
        OutboxWrite,
        Option<i64>,
        oneshot::Sender<Result<OutboxOutcome, OpError>>,
    ),
    /// A write, stamped with the caller's time when it has one.
    Calendar(
        CalendarWrite,
        Option<i64>,
        oneshot::Sender<Result<CalendarOutcome, OpError>>,
    ),
    /// A write, stamped with the writer's time.
    Note(NoteWrite, oneshot::Sender<Result<NoteWritten, OpError>>),
    Split(
        Box<SplitWrite>,
        i64,
        oneshot::Sender<Result<SplitWriteOutcome, OpError>>,
    ),
    RemoveSplitStorage(oneshot::Sender<Result<(), OpError>>),
}

/// Where batches go. Cheap to clone; the writer ends once every handle is dropped.
#[derive(Clone)]
pub struct WriterHandle {
    jobs: mpsc::Sender<Job>,
    changes: watch::Receiver<u64>,
}

/// Waits for the writer to end.
pub struct WriterTask {
    done: oneshot::Receiver<()>,
}

/// The writer thread is gone (ended or panicked): retrying cannot help, so it is permanent.
fn stopped() -> OpError {
    OpError::new(
        ErrorCode::Store,
        ErrorClass::Permanent,
        "the store writer has stopped",
    )
}

impl WriterHandle {
    /// Observe successful mail, outbox and local correction commits without message content.
    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes.clone()
    }

    /// Synchronize at most one hundred account rows, using the same writer as mail.
    pub async fn sync_accounts(&self, accounts: Vec<AccountConfig>) -> Result<Vec<i64>, OpError> {
        if accounts.len() > 100 {
            return Err(OpError::invalid_input(
                "account synchronization page is too large",
            ));
        }
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Accounts(accounts, reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    /// True once the writer thread is gone (it panicked, or it ended): every write fails.
    pub fn is_closed(&self) -> bool {
        self.jobs.is_closed()
    }

    /// Queue `batch` (waiting while the queue is full) and wait for its commit.
    pub async fn write(&self, batch: Batch) -> Result<BatchOutcome, OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Batch(Box::new(batch), reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    /// Queue one outbox write and wait for its commit.
    pub async fn outbox(&self, write: OutboxWrite) -> Result<OutboxOutcome, OpError> {
        self.outbox_job(write, None).await
    }

    /// `outbox`, stamped `now` by the caller's clock instead of the writer's: a wake decides what
    /// is due by the outbox worker's clock, and the store must agree with it.
    ///
    /// # Errors
    /// The write's own, or the writer's when it has stopped.
    pub async fn outbox_at(&self, write: OutboxWrite, now: i64) -> Result<OutboxOutcome, OpError> {
        self.outbox_job(write, Some(now)).await
    }

    /// Queue one calendar write and wait for its commit. The queue is first in, first out: a
    /// write queued after another commits after it.
    ///
    /// # Errors
    /// The write's own, or the writer's when it has stopped.
    pub async fn calendar(&self, write: CalendarWrite) -> Result<CalendarOutcome, OpError> {
        self.calendar_job(write, None).await
    }

    /// `calendar`, stamped `now` by the caller's clock instead of the writer's: the calendar
    /// task decides what is due, and when a row expires, by its own clock, and the store must
    /// agree with it.
    ///
    /// # Errors
    /// The write's own, or the writer's when it has stopped.
    pub async fn calendar_at(
        &self,
        write: CalendarWrite,
        now: i64,
    ) -> Result<CalendarOutcome, OpError> {
        self.calendar_job(write, Some(now)).await
    }

    async fn calendar_job(
        &self,
        write: CalendarWrite,
        at: Option<i64>,
    ) -> Result<CalendarOutcome, OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Calendar(write, at, reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    /// Queue a split command on the same bounded channel as sync and outbox writes.
    /// The caller's clock determines lease expiry, budgets and undo expiry.
    ///
    /// # Errors
    /// A sanitized split operation error, or a permanent error if the writer stopped.
    pub async fn split_at(
        &self,
        write: SplitWrite,
        now: i64,
    ) -> Result<SplitWriteOutcome, OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Split(Box::new(write), now, reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    /// Queue one note write and wait for its commit. Its base check and its write share one
    /// transaction, so no sync pass or other write comes between them.
    ///
    /// # Errors
    /// The write's own, or the writer's when it has stopped.
    pub async fn note(&self, write: NoteWrite) -> Result<NoteWritten, OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Note(write, reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    /// Commit a consent change while its caller holds the configuration file lock.
    pub(crate) fn split_blocking(&self, write: SplitWrite) -> Result<(), OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .blocking_send(Job::Split(Box::new(write), unix_now(), reply))
            .map_err(|_| stopped())?;
        answer.blocking_recv().map_err(|_| stopped())??;
        Ok(())
    }

    /// Remove the optional schema while the blocking caller holds the configuration lock.
    /// Returns after the writer has committed or rolled back the transaction.
    pub(crate) fn remove_split_storage_blocking(&self) -> Result<(), OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .blocking_send(Job::RemoveSplitStorage(reply))
            .map_err(|_| stopped())?;
        answer.blocking_recv().map_err(|_| stopped())?
    }

    async fn outbox_job(
        &self,
        write: OutboxWrite,
        at: Option<i64>,
    ) -> Result<OutboxOutcome, OpError> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Outbox(write, at, reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }
}

impl WriterTask {
    /// After every handle is dropped, wait at most `grace` for the batch in hand to commit.
    /// False when the grace ran out or the writer thread died (panicked) instead of ending.
    pub async fn finish(self, grace: Duration) -> bool {
        matches!(tokio::time::timeout(grace, self.done).await, Ok(Ok(())))
    }
}

/// Commit one job and answer its sender.
fn run_job(store: &mut Store, job: Job, changed: &watch::Sender<u64>) {
    match job {
        Job::Accounts(accounts, reply) => {
            let _ = reply.send(store.sync_account_rows(&accounts).map_err(OpError::from));
        }
        Job::RemoveSplitStorage(reply) => {
            let result = store.remove_split_storage().map_err(OpError::from);
            if result.is_ok() {
                changed.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
            let _ = reply.send(result);
        }
        Job::Batch(batch, reply) => {
            #[cfg(test)]
            if batch.panic_writer {
                panic!("test: the writer thread panics");
            }
            let now = batch.at.unwrap_or_else(unix_now);
            let outcome = store.apply(&batch, now).map_err(OpError::from);
            if let Err(error) = &outcome {
                tracing::warn!(account = batch.account_id, error = %error.message, "a sync batch was rolled back");
            } else {
                changed.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
            let _ = reply.send(outcome);
        }
        Job::Outbox(write, at, reply) => {
            let outcome = store
                .outbox_write(&write, at.unwrap_or_else(unix_now))
                .map_err(OpError::from);
            if let Err(error) = &outcome {
                tracing::warn!(error = %error.message, "an outbox write was rolled back");
            } else {
                changed.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
            let _ = reply.send(outcome);
        }
        Job::Split(write, now, reply) => {
            let outcome = store.split_write(&write, now).map_err(OpError::from);
            if let Err(error) = &outcome {
                tracing::warn!(error = %error.message, "a split write was rolled back");
            } else if write.notifies_on_commit() {
                // Publish before answering, even when the caller has already disconnected.
                changed.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
            let _ = reply.send(outcome);
        }
        Job::Calendar(write, at, reply) => {
            let outcome = store
                .calendar_write(&write, at.unwrap_or_else(unix_now))
                .map_err(OpError::from);
            if let Err(error) = &outcome {
                tracing::warn!(error = %error.message, "a calendar write was rolled back");
            }
            let _ = reply.send(outcome);
        }
        Job::Note(write, reply) => {
            let _ = reply.send(write_note(store, &write));
        }
    }
}

/// Commit one note write, stamped by the writer's clock. A rollback is logged without the text.
fn write_note(store: &mut Store, write: &NoteWrite) -> Result<NoteWritten, OpError> {
    let outcome = store.note_write(write, unix_now()).map_err(OpError::from);
    if let Err(error) = &outcome {
        tracing::warn!(error = %error.message, "a note write was rolled back");
    }
    outcome
}

/// Open the store (migrating it) and start the writer thread.
pub fn spawn_writer(db: &Path) -> Result<(WriterHandle, WriterTask), OpError> {
    spawn(db, None)
}

/// `spawn_writer` whose every batch waits for a permit from `permits` first.
#[cfg(test)]
pub(crate) fn spawn_gated(
    db: &Path,
    permits: std::sync::mpsc::Receiver<()>,
) -> Result<(WriterHandle, WriterTask), OpError> {
    spawn(db, Some(permits))
}

/// `spawn_writer`; when `permits` is given (tests), each batch waits for a permit first.
fn spawn(
    db: &Path,
    permits: Option<std::sync::mpsc::Receiver<()>>,
) -> Result<(WriterHandle, WriterTask), OpError> {
    let mut store = Store::open(db)?;
    store
        .retire_counts_on_writer_start()
        .map_err(crate::store::StoreError::from)?;
    let (jobs, mut queue) = mpsc::channel::<Job>(WRITER_QUEUE);
    let (finished, done) = oneshot::channel();
    let (events, changes) = watch::channel(0);
    std::thread::Builder::new()
        .name("rail-writer".into())
        .spawn(move || {
            writer_loop(&mut None, &mut store, &mut queue, &events, permits);
            let _ = finished.send(());
        })
        .map_err(|e| OpError::io(ErrorCode::Store, "starting the store writer", &e))?;
    Ok((WriterHandle { jobs, changes }, WriterTask { done }))
}

/// Run jobs until every handle is dropped, with count work between them while split inboxes
/// are active. `counts` is passed in so tests can give it a timer on a paused clock.
fn writer_loop(
    counts: &mut Option<CountWork>,
    store: &mut Store,
    queue: &mut mpsc::Receiver<Job>,
    events: &watch::Sender<u64>,
    permits: Option<std::sync::mpsc::Receiver<()>>,
) {
    while let Some(job) = next_writer_job(counts, store, queue) {
        if let Some(permits) = &permits
            && permits.recv().is_err()
        {
            break;
        }
        let configuration_finished = matches!(
            &job, Job::Split(write, _, _) if matches!(
                write.as_ref(), SplitWrite::FinishReconcile { .. } | SplitWrite::Reconcile { .. })
        );
        run_job(store, job, events);
        if let Some(counts) = counts.as_mut() {
            counts.started = None;
            counts.watch_delay = WATCH_MIN;
            counts.more |= configuration_finished || store.count_projection_enabled;
        }
    }
}

fn next_writer_job(
    counts: &mut Option<CountWork>,
    store: &mut Store,
    queue: &mut mpsc::Receiver<Job>,
) -> Option<Job> {
    if store.splits_active {
        counts
            .get_or_insert_with(CountWork::new)
            .next_job(store, queue)
    } else {
        *counts = None;
        queue.blocking_recv()
    }
}

/// State for background counts between foreground writes. Check the job queue before each
/// quantum, and check for writes from other SQLite connections when the queue is idle.
struct CountWork {
    more: bool,
    timer: Option<std::io::Result<tokio::runtime::Runtime>>,
    data_version: Option<i64>,
    retry_busy: bool,
    started: Option<Instant>,
    next_count: Instant,
    watch_delay: Duration,
}

impl CountWork {
    fn new() -> Self {
        Self {
            more: true,
            timer: None,
            data_version: None,
            retry_busy: false,
            started: None,
            next_count: Instant::now(),
            watch_delay: WATCH_MIN,
        }
    }

    /// After a quiet wait: count again when another connection wrote or a busy step should
    /// retry; otherwise wait twice as long, at most `WATCH_MAX`, before looking again.
    fn after_quiet_wait(&mut self, store: &Store) {
        self.more = self.retry_busy || Self::data_version(store) != self.data_version;
        self.retry_busy = false;
        if !self.more {
            self.watch_delay = (self.watch_delay * 2).min(WATCH_MAX);
        }
    }

    fn data_version(store: &Store) -> Option<i64> {
        store
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .ok()
    }

    fn step(&mut self, store: &mut Store) {
        self.watch_delay = WATCH_MIN;
        let started = *self.started.get_or_insert_with(Instant::now);
        self.data_version = Self::data_version(store);
        self.more = store.count_projection_step().unwrap_or_else(|error| {
            self.retry_busy = matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            );
            tracing::debug!(%error, "optional count worker deferred");
            false
        });
        if !self.more {
            self.started = None;
        } else if started.elapsed() >= COUNT_WORK_SLICE {
            self.next_count = Instant::now() + COUNT_WRITE_GAP;
            self.started = None;
        }
    }

    fn next_job(&mut self, store: &mut Store, queue: &mut mpsc::Receiver<Job>) -> Option<Job> {
        loop {
            match queue.try_recv() {
                Ok(job) => return Some(job),
                Err(mpsc::error::TryRecvError::Disconnected) => return None,
                Err(mpsc::error::TryRecvError::Empty) => {}
            }
            if self.more && Instant::now() >= self.next_count {
                self.step(store);
                continue;
            }
            if !self.more && !store.count_projection_watch && !self.retry_busy {
                return queue.blocking_recv();
            }
            let delay = if self.more {
                self.next_count.saturating_duration_since(Instant::now())
            } else {
                self.watch_delay
            };
            let timer = self.timer.get_or_insert_with(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
            });
            if let Ok(runtime) = timer {
                if let Ok(job) =
                    runtime.block_on(async { tokio::time::timeout(delay, queue.recv()).await })
                {
                    return job;
                }
                if !self.more {
                    self.after_quiet_wait(store);
                }
            } else if self.more {
                // Timer startup failed. Finish the current scan after its normal write gap.
                std::thread::sleep(delay);
            } else {
                return queue.blocking_recv();
            }
        }
    }
}

#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
