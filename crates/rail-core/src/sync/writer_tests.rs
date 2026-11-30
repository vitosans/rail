//! The writer thread: batches, their order, the grace on shutdown.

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

/// An answer to queue for account 1.
fn queued_answer() -> crate::store::calendar_outbox::NewCalendarWrite {
    use crate::calendar::change::{CalendarChange, ChangeScope};
    use crate::calendar::model::Answer;
    crate::store::calendar_outbox::NewCalendarWrite {
        account_id: 1,
        change: CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: "primary".into(),
        event_id: Some(1),
        event_remote: Some("e1".into()),
        series_remote: None,
        label: "Standup".into(),
        starts_at: None,
        start_date: None,
        not_before: 0,
        client_token: "t".into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

#[tokio::test]
async fn a_calendar_write_given_a_time_is_stamped_with_it() {
    use crate::store::calendar_outbox::{
        CalendarOutboxOutcome, CalendarOutboxWrite, MAX_WRITE_AGE,
    };
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("rail.db");
    account(&db);
    let (writer, _task) = spawn_writer(&db).unwrap();
    let at = 1_000_000;
    let write = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(queued_answer())));

    let outcome = writer.calendar_at(write, at).await.unwrap();

    let CalendarOutcome::Outbox(outcome) = outcome else {
        panic!("an outbox write answers with its outcome");
    };
    let CalendarOutboxOutcome::Enqueued { row } = *outcome else {
        panic!("an enqueue answers with its row");
    };
    let stamped: (i64, i64) = Store::open_reader(&db)
        .unwrap()
        .conn()
        .query_row(
            "SELECT created_at, expires_at FROM calendar_outbox WHERE id = ?1",
            [row],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let week = i64::try_from(MAX_WRITE_AGE.as_secs()).unwrap();
    assert_eq!(stamped, (at, at + week));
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

#[test]
fn an_idle_writer_looks_for_other_writes_less_often_until_one_lands() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("rail.db");
    account(&db);
    let mut store = Store::open(&db).unwrap();
    store.count_projection_watch = true;
    let mut counts = CountWork::new();
    counts.step(&mut store);
    assert!(!counts.more, "an ineligible profile has no count work");

    let mut delays = Vec::new();
    for _ in 0..5 {
        delays.push(counts.watch_delay);
        counts.after_quiet_wait(&store);
        assert!(
            !counts.more,
            "nothing changed, so there is nothing to count"
        );
    }
    assert_eq!(
        delays,
        [250, 500, 1000, 2000, 2000].map(Duration::from_millis)
    );

    let other = rusqlite::Connection::open(&db).unwrap();
    let changed = other
        .execute("UPDATE accounts SET name='other'", [])
        .unwrap();
    assert_eq!(changed, 1);
    counts.after_quiet_wait(&store);
    assert!(counts.more, "another connection's write is still noticed");

    counts.step(&mut store);
    assert_eq!(counts.watch_delay, WATCH_MIN);
}

/// An idle writer that watches for other connections' writes. Its timer runs on a paused
/// clock, and its queue's only sender sends one cheap job after `after`, then hangs up.
struct Watching {
    store: Store,
    counts: CountWork,
    queue: mpsc::Receiver<Job>,
    answer: oneshot::Receiver<Result<Vec<i64>, OpError>>,
}

fn watching(db: &Path, after: Duration) -> Watching {
    account(db);
    let mut store = Store::open(db).unwrap();
    // The writer runs count work only while split inboxes are active.
    store.splits_active = true;
    store.count_projection_watch = true;
    let mut counts = CountWork::new();
    counts.step(&mut store);
    // Without the watch `next_job` blocks on the queue, and the paused sender never runs.
    assert!(!counts.more && store.count_projection_watch);
    assert!(!store.count_projection_enabled, "a job adds no count work");
    let timer = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    let (jobs, queue) = mpsc::channel(WRITER_QUEUE);
    let (reply, answer) = oneshot::channel();
    timer.spawn(async move {
        tokio::time::sleep(after).await;
        jobs.send(Job::Accounts(Vec::new(), reply)).await
    });
    counts.timer = Some(Ok(timer));
    Watching {
        store,
        counts,
        queue,
        answer,
    }
}

#[test]
fn an_idle_writer_waits_250_then_500_then_1000_ms_between_looks() {
    let tmp = tempfile::tempdir().unwrap();
    let mut idle = watching(&tmp.path().join("rail.db"), Duration::from_millis(1300));
    // Quiet waits end at 250 and 750 ms; the job lands during the third, 1000 ms long.
    let job = idle.counts.next_job(&mut idle.store, &mut idle.queue);
    assert!(
        matches!(job, Some(Job::Accounts(..))),
        "the job is returned"
    );
    assert_eq!(idle.counts.watch_delay, Duration::from_millis(1000));
}

#[test]
fn after_a_job_an_idle_writer_looks_again_after_250_ms() {
    let tmp = tempfile::tempdir().unwrap();
    let mut idle = watching(&tmp.path().join("rail.db"), Duration::from_millis(1300));
    let (events, _changes) = watch::channel(0);
    // The job lands during the 1000 ms wait; the loop ends when its sender hangs up.
    let mut counts = Some(idle.counts);
    writer_loop(&mut counts, &mut idle.store, &mut idle.queue, &events, None);
    assert_eq!(idle.answer.try_recv().unwrap().unwrap(), Vec::<i64>::new());
    assert_eq!(counts.map(|counts| counts.watch_delay), Some(WATCH_MIN));
}
