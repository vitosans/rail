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
