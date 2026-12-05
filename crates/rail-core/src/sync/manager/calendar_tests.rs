//! The calendar task under the manager: started beside the engine when the account's calendar
//! is on, and stopped, checked, woken and logged in with it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::parts::{Engines, stop_engine};
use super::tests::{context, until};
use super::{WRITER_HEALTHY, retry_delay};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::Answer;
use crate::daemon::DaemonContext;
use crate::ops::{CalendarQueueDepth, CalendarSyncStatus, SyncPhase};
use crate::paths::Paths;
use crate::provider::ProviderError;
use crate::provider::mock::MockProvider;
use crate::provider::mock::calendar::{CalendarCall, MockCalendar, own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::CalendarWrite;
use crate::store::calendar_outbox::{CalendarOutboxWrite, NewCalendarWrite};

const ADDRESS: &str = "me@example.com";
/// How long the slow calendar takes to answer each call: longer than any test here waits.
const SLOW_CALL: Duration = Duration::from_secs(60);
/// An hour, in seconds.
const HOUR: i64 = 60 * 60;

/// One calendar with one event in the window.
fn calendar() -> MockCalendar {
    let calendar = MockCalendar::new();
    calendar.seed_calendar(own_calendar("primary"));
    let now = crate::auth::unix_now();
    calendar.seed_event("primary", timed_event("standup", now, now + 1800));
    calendar
}

/// The account's calendar status once `done` holds.
async fn calendar_until(
    ctx: &DaemonContext,
    done: impl Fn(&CalendarSyncStatus) -> bool,
) -> CalendarSyncStatus {
    let status = until(ctx, |s| s.calendar.as_ref().is_some_and(&done)).await;
    status.calendar.expect("the calendar is on")
}

/// A pass that ended.
fn passed(passes: u64) -> impl Fn(&CalendarSyncStatus) -> bool {
    move |c| c.passes_completed >= passes && !c.pass_running
}

/// 05 #10: an account whose calendar is off runs no calendar task and has no calendar status.
#[tokio::test]
async fn an_account_with_its_calendar_off_has_no_calendar_task() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new());
    ctx.sync.reconcile(&ctx).await;
    let status = until(&ctx, |s| s.passes_completed >= 1).await;
    assert_eq!(status.calendar, None);
    assert!(
        ctx.sync.engines.lock().await.running[ADDRESS]
            .calendar
            .is_none()
    );
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// 05 #10: with the calendar on, a calendar task runs beside the engine and the outbox worker,
/// its pass is stored and counted, and stopping the account stops all three.
#[tokio::test]
async fn a_calendar_that_is_on_runs_beside_the_engine_and_stops_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(calendar()));
    ctx.sync.reconcile(&ctx).await;
    let synced = calendar_until(&ctx, passed(1)).await;
    assert_eq!((synced.calendars, synced.events), (1, 1));
    assert!(synced.last_success_at.is_some(), "{synced:?}");
    assert_eq!(synced.last_error, None);

    let running = ctx.sync.engines.lock().await.running.remove(ADDRESS);
    let running = running.expect("the account runs");
    let db = Paths::all_in(tmp.path()).db_file();
    let stored = Store::open_reader(&db)
        .unwrap()
        .calendars(running.account_id);
    let remotes: Vec<String> = stored.unwrap().into_iter().map(|c| c.remote_id).collect();
    assert_eq!(remotes, ["primary"]);
    let calendar = running.calendar.as_ref().expect("a calendar task");
    let tasks = [
        running.task.abort_handle(),
        running.outbox_task.abort_handle(),
        calendar.task.abort_handle(),
    ];
    stop_engine(running).await;
    assert!(tasks.iter().all(tokio::task::AbortHandle::is_finished));
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// When the account's ended calendar task waits to start again, with mail's engine running:
/// how long it still had to wait. It is then due at once.
fn calendar_wait_made_due(engines: &mut Engines) -> Option<Duration> {
    let running = engines
        .running
        .get_mut(ADDRESS)
        .expect("mail's engine runs");
    assert!(!running.task.is_finished(), "mail's engine runs");
    let calendar = running.calendar.as_mut().expect("a calendar task");
    let retry_at = calendar.retry_at?;
    let now = Instant::now();
    calendar.retry_at = Some(now);
    Some(retry_at.saturating_duration_since(now))
}

/// Check the engines until the ended calendar task is noticed; see `calendar_wait_made_due`.
async fn calendar_restart_made_due(ctx: &DaemonContext) -> Duration {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            ctx.sync.check_engines().await;
            if let Some(wait) = calendar_wait_made_due(&mut *ctx.sync.engines.lock().await) {
                return wait;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the ended calendar task was noticed")
}

/// 05 #10, changed after review (user decision, 2026-11-30): a calendar task that ends on its
/// own (a panic) starts again alone, after its own backoff. Mail's engine keeps running and
/// mail's status never shows the calendar's failure; the calendar's status does, with the code
/// "calendar".
#[tokio::test]
async fn a_calendar_task_that_panics_starts_again_alone_after_its_backoff() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let mock = calendar();
    mock.with(|book| book.panic = true);
    let ctx = context(&tmp, &MockProvider::new().with_calendar(mock.clone()));
    ctx.sync.reconcile(&ctx).await;

    // Act
    let wait = calendar_restart_made_due(&ctx).await;
    let noticed = ctx.sync.board().get(ADDRESS).unwrap();

    // Assert
    let backoff = retry_delay(1).saturating_sub(Duration::from_secs(10));
    assert!(wait > backoff, "{wait:?}");
    assert_ne!(noticed.phase, SyncPhase::Stopped);
    assert_eq!(noticed.last_error, None);
    let calendar = noticed.calendar.expect("still on");
    assert_eq!(calendar.last_error.map(|e| e.code), Some("calendar".into()));
    assert!(!calendar.pass_running);
    assert!(calendar.next_attempt_at.is_some());

    // Act: the bug is gone, and the next check starts the calendar task again
    mock.with(|book| book.panic = false);
    ctx.sync.check_engines().await;
    let back = calendar_until(&ctx, |c| passed(1)(c) && c.last_error.is_none()).await;

    // Assert
    assert_eq!((back.calendars, back.events), (1, 1));
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// A calendar task that keeps panicking waits longer before each start (`retry_delay`, as a
/// failed engine start does), while mail's engine passes as usual.
#[tokio::test]
async fn a_calendar_task_that_keeps_panicking_waits_longer_each_time() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let mock = calendar();
    mock.with(|book| book.panic = true);
    let ctx = context(&tmp, &MockProvider::new().with_calendar(mock.clone()));
    ctx.sync.reconcile(&ctx).await;

    // Act
    let first = calendar_restart_made_due(&ctx).await;
    let second = calendar_restart_made_due(&ctx).await;
    let mail = until(&ctx, |s| s.passes_completed >= 1).await;

    // Assert
    let slack = Duration::from_secs(10);
    assert!(first > retry_delay(1).saturating_sub(slack), "{first:?}");
    assert!(first <= retry_delay(1), "{first:?}");
    assert!(second > retry_delay(2).saturating_sub(slack), "{second:?}");
    assert_eq!(mail.last_error, None);
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// A calendar task that ran `WRITER_HEALTHY` (an hour) before it ended starts its count again,
/// as the writer does: it waits the first backoff, not the next one.
#[tokio::test]
async fn a_calendar_task_that_ran_an_hour_before_it_panicked_waits_the_first_backoff() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let mock = calendar();
    mock.with(|book| book.panic = true);
    let ctx = context(&tmp, &MockProvider::new().with_calendar(mock.clone()));
    ctx.sync.reconcile(&ctx).await;
    calendar_restart_made_due(&ctx).await;
    ctx.sync.check_engines().await;
    {
        let mut engines = ctx.sync.engines.lock().await;
        let running = engines
            .running
            .get_mut(ADDRESS)
            .expect("mail's engine runs");
        let calendar = running.calendar.as_mut().expect("a calendar task");
        assert_eq!(
            (calendar.restarts, calendar.retry_at),
            (1, None),
            "started again"
        );
        let healthy = i64::try_from(WRITER_HEALTHY.as_secs()).unwrap();
        calendar.started_at -= healthy + 1;
    }

    // Act
    let wait = calendar_restart_made_due(&ctx).await;

    // Assert
    let slack = Duration::from_secs(10);
    assert!(wait > retry_delay(1).saturating_sub(slack), "{wait:?}");
    assert!(wait <= retry_delay(1), "{wait:?}");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// 05 #10: `sync.now` wakes the calendar task too (its poll is five minutes); the passes it
/// names are mail's.
#[tokio::test]
async fn sync_now_wakes_the_calendar_task_too() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(calendar()));
    ctx.sync.reconcile(&ctx).await;
    calendar_until(&ctx, passed(1)).await;
    let mail = until(&ctx, |s| s.passes_completed >= 1 && !s.pass_running).await;

    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();
    assert_eq!(targets.len(), 1);
    let target = targets[0].pass;
    assert!(target > mail.passes_completed, "{target}");
    calendar_until(&ctx, passed(2)).await;
    until(&ctx, |s| s.passes_completed >= target).await;
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// 05 #6 and #10: a login clears the calendar's `needs_auth` at once and wakes the task the
/// refusal paused.
#[tokio::test]
async fn a_login_clears_the_calendars_needs_auth_and_wakes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = calendar();
    let refused = ProviderError::NeedsAuth { detail: None };
    mock.fail_next(CalendarCall::Calendars, refused);
    let ctx = context(&tmp, &MockProvider::new().with_calendar(mock));
    ctx.sync.reconcile(&ctx).await;
    let paused = calendar_until(&ctx, passed(1)).await;
    assert!(paused.needs_auth, "{paused:?}");

    ctx.sync.logged_in(&ctx, ADDRESS).await;
    let cleared = ctx.sync.board().get(ADDRESS).unwrap().calendar.unwrap();
    assert!(!cleared.needs_auth, "{cleared:?}");
    let resumed = calendar_until(&ctx, passed(2)).await;
    assert!(!resumed.needs_auth, "{resumed:?}");
    assert_eq!(resumed.last_error, None);
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// A manager whose calendar task is held in its first pass by the mock's delay, so the task
/// neither waits for its `queue` nor publishes a depth while a test runs; the account's store
/// id and the task's `queue`.
async fn held_in_a_pass(ctx: &DaemonContext) -> (i64, Arc<Notify>) {
    ctx.sync.reconcile(ctx).await;
    calendar_until(ctx, |c| c.pass_running).await;
    let engines = ctx.sync.engines.lock().await;
    let running = &engines.running[ADDRESS];
    let queue = running.calendar_queue().expect("a calendar task");
    (running.account_id, queue)
}

/// A calendar that answers each call only after `SLOW_CALL`.
fn slow_calendar() -> MockCalendar {
    let mock = calendar();
    mock.with(|book| book.delay = SLOW_CALL);
    mock
}

#[tokio::test]
async fn an_outbox_change_tells_the_calendar_task_even_when_its_depth_did_not_change() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(slow_calendar()));
    let (_, queue) = held_in_a_pass(&ctx).await;

    ctx.sync.calendar_changed(&ctx).await;

    let told = tokio::time::timeout(Duration::from_secs(5), queue.notified()).await;
    assert!(told.is_ok(), "the task's queue was not notified");
    let calendar = ctx.sync.board().get(ADDRESS).unwrap().calendar.unwrap();
    assert_eq!(calendar.writes, CalendarQueueDepth::default());
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn an_outbox_change_puts_the_new_depth_on_the_board() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(slow_calendar()));
    let (account_id, _) = held_in_a_pass(&ctx).await;
    let later = NewCalendarWrite {
        account_id,
        change: CalendarChange::Respond {
            answer: Answer::Declined,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: "primary".into(),
        event_id: Some(1),
        event_remote: Some("standup".into()),
        series_remote: None,
        label: "Event standup".into(),
        starts_at: None,
        start_date: None,
        not_before: crate::auth::unix_now() + HOUR,
        client_token: "t1".into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    };
    let enqueue = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(later)));
    let writer = ctx.sync.writer(&ctx).await.unwrap();
    writer.calendar(enqueue).await.unwrap();

    ctx.sync.calendar_changed(&ctx).await;

    let calendar = ctx.sync.board().get(ADDRESS).unwrap().calendar.unwrap();
    let queued = CalendarQueueDepth {
        queued: 1,
        ..CalendarQueueDepth::default()
    };
    assert_eq!(calendar.writes, queued);
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// Until the account's calendar outbox is empty: its last row was cleared.
async fn outbox_emptied(ctx: &DaemonContext, account_id: i64) {
    let db = ctx.paths.db_file();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !Store::open_reader(&db)
            .unwrap()
            .calendar_writes(&[account_id])
            .unwrap()
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the outbox emptied in time");
}

/// A decline of the stored `standup`, due now, that does not tell the organizer.
fn decline_standup(account_id: i64) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id,
        change: CalendarChange::Respond {
            answer: Answer::Declined,
            comment: None,
            notify: false,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: "primary".into(),
        event_id: Some(1),
        event_remote: Some("standup".into()),
        series_remote: None,
        label: "Event standup".into(),
        starts_at: None,
        start_date: None,
        not_before: crate::auth::unix_now(),
        client_token: "decline-standup".into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

#[tokio::test]
async fn a_queued_answer_is_sent_and_cleared_by_the_read_of_its_calendar() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = calendar();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(mock.clone()));
    ctx.sync.reconcile(&ctx).await;
    calendar_until(&ctx, passed(1)).await;
    let account_id = ctx.sync.engines.lock().await.running[ADDRESS].account_id;
    let decline = decline_standup(account_id);
    let enqueue = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(decline)));
    let writer = ctx.sync.writer(&ctx).await.unwrap();
    writer.calendar(enqueue).await.unwrap();

    ctx.sync.calendar_changed(&ctx).await;
    outbox_emptied(&ctx, account_id).await;

    assert_eq!(mock.responds().len(), 1, "sent once");
    let store = Store::open_reader(&ctx.paths.db_file()).unwrap();
    let shown: String = store
        .conn()
        .query_row(
            "SELECT my_response FROM events WHERE remote_id = 'standup'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(shown, "declined", "the stored event shows the answer");
    let calendar = calendar_until(&ctx, |c| c.writes == CalendarQueueDepth::default()).await;
    assert_eq!(calendar.writes, CalendarQueueDepth::default());
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn an_outbox_change_tells_the_calendar_task_even_when_its_depth_cannot_be_read() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(slow_calendar()));
    let (_, queue) = held_in_a_pass(&ctx).await;
    let store = Store::open(&ctx.paths.db_file()).unwrap();
    // The depth read finds no outbox; the task, held in its pass, does not read it.
    let away = "ALTER TABLE calendar_outbox RENAME TO calendar_outbox_away;";
    store.conn().execute_batch(away).unwrap();

    ctx.sync.calendar_changed(&ctx).await;

    let told = tokio::time::timeout(Duration::from_secs(5), queue.notified()).await;
    assert!(told.is_ok(), "the task's queue was not notified");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// The account's answer to the standup, refused and left in its calendar outbox, as an
/// earlier run of its calendar task leaves it.
fn store_refused_answer(tmp: &tempfile::TempDir, account_id: i64) {
    let mut store = Store::open(&Paths::all_in(tmp.path()).db_file()).unwrap();
    let decline = decline_standup(account_id);
    let enqueue = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(decline)));
    store
        .calendar_write(&enqueue, crate::auth::unix_now())
        .unwrap();
    let refused = "UPDATE calendar_outbox SET state = 'failed', last_error = 'refused'";
    store.conn().execute(refused, []).unwrap();
}

/// Every calendar outbox depth the board pushes from now on, in order.
fn pushed_depths(ctx: &DaemonContext) -> Arc<Mutex<Vec<CalendarQueueDepth>>> {
    let pushed = Arc::new(Mutex::new(Vec::new()));
    let sink = pushed.clone();
    ctx.sync.board().subscribe(Box::new(move |status| {
        if let Some(calendar) = &status.calendar {
            sink.lock().unwrap().push(calendar.writes);
        }
        true
    }));
    pushed
}

/// The first depth pushed in `pushed`, once there is one.
async fn first_depth(pushed: &Mutex<Vec<CalendarQueueDepth>>) -> CalendarQueueDepth {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(depth) = pushed.lock().unwrap().first().copied() {
                return depth;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a calendar status was pushed in time")
}

#[tokio::test]
async fn the_first_calendar_status_after_a_daemon_start_counts_a_refused_change_left_stored() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new().with_calendar(calendar());
    let earlier = context(&tmp, &mock);
    earlier.sync.reconcile(&earlier).await;
    calendar_until(&earlier, passed(1)).await;
    let account_id = earlier.sync.engines.lock().await.running[ADDRESS].account_id;
    earlier.sync.shutdown(Duration::from_secs(5)).await;
    store_refused_answer(&tmp, account_id);

    let ctx = context(&tmp, &mock);
    let pushed = pushed_depths(&ctx);
    ctx.sync.reconcile(&ctx).await;

    assert_eq!(first_depth(&pushed).await.failed, 1);
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn the_first_calendar_status_after_an_engine_restart_counts_a_refused_change_stored() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, &MockProvider::new().with_calendar(calendar()));
    ctx.sync.reconcile(&ctx).await;
    calendar_until(&ctx, passed(1)).await;
    let running = ctx.sync.engines.lock().await.running.remove(ADDRESS);
    let running = running.expect("the account runs");
    let account_id = running.account_id;
    stop_engine(running).await;
    store_refused_answer(&tmp, account_id);

    let pushed = pushed_depths(&ctx);
    ctx.sync.reconcile(&ctx).await;

    assert_eq!(first_depth(&pushed).await.failed, 1);
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}
