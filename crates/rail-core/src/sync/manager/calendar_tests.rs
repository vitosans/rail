//! The calendar task under the manager: started beside the engine when the account's calendar
//! is on, and stopped, checked, woken and logged in with it.

use std::time::Duration;

use tokio::time::Instant;

use super::parts::{Engines, stop_engine};
use super::tests::{context, until};
use super::{WRITER_HEALTHY, retry_delay};
use crate::daemon::DaemonContext;
use crate::ops::{CalendarSyncStatus, SyncPhase};
use crate::paths::Paths;
use crate::provider::ProviderError;
use crate::provider::mock::MockProvider;
use crate::provider::mock::calendar::{CalendarCall, MockCalendar, own_calendar, timed_event};
use crate::store::Store;

const ADDRESS: &str = "me@example.com";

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
