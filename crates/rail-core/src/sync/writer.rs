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
use crate::store::outbox::{OutboxOutcome, OutboxWrite};
use crate::store::splits::{SplitWrite, SplitWriteOutcome};

/// Batches that may wait for the writer.
pub const WRITER_QUEUE: usize = 4;

// Other SQLite connections cannot signal the writer's mailbox. Leave the database
// unlocked between bursts of optional count work so their busy handlers can acquire it.
const COUNT_WORK_SLICE: Duration = Duration::from_millis(12);
const COUNT_WRITE_GAP: Duration = Duration::from_millis(10);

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
    }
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
            writer_loop(&mut store, &mut queue, &events, permits);
            let _ = finished.send(());
        })
        .map_err(|e| OpError::io(ErrorCode::Store, "starting the store writer", &e))?;
    Ok((WriterHandle { jobs, changes }, WriterTask { done }))
}

fn writer_loop(
    store: &mut Store,
    queue: &mut mpsc::Receiver<Job>,
    events: &watch::Sender<u64>,
    permits: Option<std::sync::mpsc::Receiver<()>>,
) {
    let mut counts = None;
    while let Some(job) = next_writer_job(&mut counts, store, queue) {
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
        if let Some(counts) = &mut counts {
            counts.started = None;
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
        }
    }

    fn data_version(store: &Store) -> Option<i64> {
        store
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .ok()
    }

    fn step(&mut self, store: &mut Store) {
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
                Duration::from_millis(250)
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
                    self.more = self.retry_busy || Self::data_version(store) != self.data_version;
                    self.retry_busy = false;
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
mod tests {
    use super::*;
    use crate::provider::mock::envelope;
    use crate::sync::batch::Batch;

    fn account(db: &Path) {
        Store::open(db)
            .unwrap()
            .conn()
            .execute(
                "INSERT INTO accounts (name, kind, address) VALUES ('w', 'gmail', 'w@example.com')",
                [],
            )
            .unwrap();
    }

    fn page(start: usize, n: usize) -> Batch {
        Batch {
            upserts: (start..start + n)
                .map(|i| envelope(&format!("m{i}"), &format!("t{i}"), 1_000 + i as i64))
                .collect(),
            ..Batch::new(1)
        }
    }

    fn count(db: &Path) -> i64 {
        Store::open_reader(db)
            .unwrap()
            .conn()
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap()
    }

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn disabled_writer_starts_no_count_work_and_drops_pending_retries() {
        let mut store = Store::open_in_memory().unwrap();
        let (sender, mut queue) = mpsc::channel(1);
        let mut work = None;
        for was_active in [false, true] {
            if was_active {
                let mut previous = CountWork::new();
                previous.retry_busy = true;
                work = Some(previous);
            }
            let (reply, _answer) = oneshot::channel();
            assert!(sender.try_send(Job::Accounts(vec![], reply)).is_ok());
            assert!(matches!(
                next_writer_job(&mut work, &mut store, &mut queue),
                Some(Job::Accounts(..))
            ));
            assert!(work.is_none());
        }
    }

    #[tokio::test]
    async fn split_cleanup_replies_after_the_schema_is_gone_and_the_writer_still_accepts_mail() {
        use crate::store::migrations::{install_split_schema, splits_installed};

        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        {
            let store = Store::open(&db).unwrap();
            let tx = store.conn().unchecked_transaction().unwrap();
            install_split_schema(&tx).unwrap();
            tx.commit().unwrap();
        }
        let (writer, task) = spawn_writer(&db).unwrap();
        writer.write(page(0, 1)).await.unwrap();
        let cleanup = writer.clone();
        tokio::task::spawn_blocking(move || cleanup.remove_split_storage_blocking())
            .await
            .unwrap()
            .unwrap();
        assert!(!splits_installed(Store::open_reader(&db).unwrap().conn()).unwrap());
        writer.write(page(1, 1)).await.unwrap();
        assert_eq!(count(&db), 2);
        drop(writer);
        assert!(task.finish(WAIT).await);
    }

    /// Spec §8: readers on their own connections see a batch whole or not at all.
    #[tokio::test]
    async fn readers_never_see_half_a_batch() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        const ROUNDS: usize = 5;
        const PAGE: usize = 400;
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (writer, _task) = spawn_writer(&db).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(std::collections::BTreeSet::new()));
        let reader = std::thread::spawn({
            let (db, stop, seen) = (db.clone(), stop.clone(), seen.clone());
            move || {
                let reader = Store::open_reader(&db).unwrap();
                while !stop.load(Ordering::SeqCst) {
                    let n: i64 = reader
                        .conn()
                        .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
                        .unwrap();
                    seen.lock().unwrap().insert(n);
                }
            }
        });
        for round in 0..ROUNDS {
            writer.write(page(round * PAGE, PAGE)).await.unwrap();
            // The count stays put until the next write: wait for the reader to see it.
            let committed = ((round + 1) * PAGE) as i64;
            tokio::time::timeout(WAIT, async {
                while !seen.lock().unwrap().contains(&committed) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        reader.join().unwrap();
        let seen = seen.lock().unwrap().clone();
        let total = (ROUNDS * PAGE) as i64;
        assert!(
            seen.iter().any(|n| 0 < *n && *n < total),
            "the reader read between batches: {seen:?}"
        );
        assert!(
            seen.iter().all(|n| *n % PAGE as i64 == 0),
            "a reader saw part of a batch: {seen:?}"
        );
    }

    #[tokio::test]
    async fn a_failed_batch_does_not_stop_the_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (writer, task) = spawn_writer(&db).unwrap();
        let poisoned = Batch {
            poison: true,
            ..page(0, 3)
        };
        assert!(writer.write(poisoned).await.is_err());
        assert_eq!(count(&db), 0);
        let outcome = writer.write(page(10, 2)).await.unwrap();
        assert_eq!(outcome.upserted, 2);
        assert_eq!(count(&db), 2);
        drop(writer);
        assert!(task.finish(WAIT).await);
    }

    #[tokio::test]
    async fn a_dead_writer_is_permanent_and_finish_reports_it() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (writer, task) = spawn_writer(&db).unwrap();
        let fatal = Batch {
            panic_writer: true,
            ..page(0, 1)
        };
        let error = writer.write(fatal).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::Permanent);
        let after = writer.write(page(1, 1)).await.unwrap_err();
        assert_eq!(
            (after.code, after.class),
            (ErrorCode::Store, ErrorClass::Permanent)
        );
        drop(writer);
        assert!(
            !task.finish(WAIT).await,
            "a panicked writer must not look healthy"
        );
        assert_eq!(count(&db), 0);
    }

    #[tokio::test]
    async fn the_bounded_queue_applies_backpressure() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (permits, held) = std::sync::mpsc::channel::<()>();
        let (writer, _task) = spawn(&db, Some(held)).unwrap();
        // The writer takes one batch and waits for a permit; WRITER_QUEUE more fit the queue.
        let mut pending = Vec::new();
        for i in 0..=WRITER_QUEUE {
            let writer = writer.clone();
            pending.push(tokio::spawn(
                async move { writer.write(page(i * 10, 1)).await },
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (probe, _) = tokio::sync::oneshot::channel();
        assert!(
            writer
                .jobs
                .try_send(Job::Batch(Box::new(page(999, 1)), probe))
                .is_err(),
            "the queue is full while the writer is held"
        );
        for _ in 0..=WRITER_QUEUE {
            permits.send(()).unwrap();
        }
        for task in pending {
            tokio::time::timeout(std::time::Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn outbox_writes_commit_on_the_writer_thread() {
        use crate::ops::Action;
        use crate::store::outbox::NewAction;
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (writer, _task) = spawn_writer(&db).unwrap();
        writer.write(page(0, 1)).await.unwrap();
        let new = NewAction {
            account_id: 1,
            action: Action::Read { on: true },
            threads: vec![1],
            not_before: 0,
            client_token: "t".into(),
        };
        let outcome = writer.outbox(OutboxWrite::Enqueue(new)).await.unwrap();
        assert!(matches!(
            outcome,
            OutboxOutcome::Enqueued { applied: 1, .. }
        ));
        let claimed = writer
            .outbox(OutboxWrite::Claim { account_id: 1 })
            .await
            .unwrap();
        assert!(matches!(claimed, OutboxOutcome::Claimed(Some(_))));
    }

    #[tokio::test]
    async fn finish_lets_the_batch_in_hand_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (permits, held) = std::sync::mpsc::channel::<()>();
        let (writer, task) = spawn(&db, Some(held)).unwrap();
        let sent = tokio::spawn({
            let writer = writer.clone();
            async move { writer.write(page(0, 50)).await }
        });
        drop(writer);
        // The writer holds the batch (waiting for a permit) while `finish` waits.
        let finishing = tokio::spawn(task.finish(WAIT));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !finishing.is_finished(),
            "finish waits for the batch in hand"
        );
        permits.send(()).unwrap();
        tokio::time::timeout(WAIT, sent)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(WAIT, finishing)
                .await
                .unwrap()
                .unwrap()
        );
        assert_eq!(count(&db), 50);
    }

    #[tokio::test]
    async fn finish_is_false_when_the_grace_runs_out() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("rail.db");
        account(&db);
        let (permits, held) = std::sync::mpsc::channel::<()>();
        let (writer, task) = spawn(&db, Some(held)).unwrap();
        let sent = tokio::spawn({
            let writer = writer.clone();
            async move { writer.write(page(0, 5)).await }
        });
        drop(writer);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!task.finish(Duration::from_millis(50)).await);
        permits.send(()).unwrap();
        tokio::time::timeout(WAIT, sent)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(count(&db), 5);
    }
}
