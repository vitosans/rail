//! The calendar task under the manager: started beside the engine when the account's calendar
//! is on, and stopped, checked, woken and logged in with it.

use std::time::Duration;

use super::parts::stop_engine;
use super::retry_delay;
use super::tests::{context, until};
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

/// 05 #10: a calendar task that ends on its own (a panic) is noticed like an engine that does:
/// the account stops with the code "calendar", waits its backoff, and starts again with its
/// calendar.
#[tokio::test]
async fn a_calendar_task_that_panics_is_noticed_and_started_again() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = calendar();
    mock.with(|book| book.panic = true);
    let ctx = context(&tmp, &MockProvider::new().with_calendar(mock.clone()));
    ctx.sync.reconcile(&ctx).await;
    let stopped = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            ctx.sync.check_engines().await;
            let status = ctx.sync.board().get(ADDRESS).unwrap();
            if status.phase == SyncPhase::Stopped {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the ended calendar task was noticed");
    assert_eq!(stopped.last_error.map(|e| e.code), Some("calendar".into()));
    assert!(!stopped.calendar.expect("still on").pass_running);
    {
        let mut engines = ctx.sync.engines.lock().await;
        assert!(engines.running.is_empty());
        assert_eq!(engines.attempts.get(ADDRESS), Some(&1));
        let failed = engines
            .failed
            .get_mut(ADDRESS)
            .expect("waiting to start again");
        let wait = failed.retry_at - tokio::time::Instant::now();
        let backoff = retry_delay(1).saturating_sub(Duration::from_secs(10));
        assert!(wait > backoff, "{wait:?}");
        failed.retry_at = tokio::time::Instant::now();
    }

    mock.with(|book| book.panic = false);
    ctx.sync.refresh_if_changed(&ctx).await;
    let back = calendar_until(&ctx, passed(1)).await;
    assert_eq!((back.calendars, back.events), (1, 1));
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
