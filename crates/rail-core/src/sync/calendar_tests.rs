//! The calendar task with `MockCalendar`, a real temporary store and the real writer.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{Notify, watch};

use super::calendar::{CalendarParts, CalendarTask, calendar_poll, window_at};
use super::status::StatusBoard;
use super::writer::{WriterHandle, WriterTask, spawn_gated, spawn_writer};
use crate::calendar::model::RemoteCalendar;
use crate::config::{AccountKind, DAY_SECS};
use crate::error::ErrorClass;
use crate::ops::{AccountSyncStatus, CalendarSyncStatus, SyncErrorInfo, SyncPhase};
use crate::provider::ProviderError;
use crate::provider::calendar::CalendarProvider;
use crate::provider::mock::calendar::{CalendarCall, MockCalendar, own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};

/// Noon UTC on a fixed day.
pub(super) const NOW: i64 = 20_000 * DAY_SECS + 12 * 3600;
pub(super) const ADDRESS: &str = "me@example.com";
pub(super) const ACCOUNT_ID: i64 = 1;

pub(super) struct Harness {
    _tmp: tempfile::TempDir,
    pub(super) db: PathBuf,
    pub(super) writer: WriterHandle,
    _task: WriterTask,
    pub(super) board: StatusBoard,
    pub(super) mock: MockCalendar,
    pub(super) wake: Arc<Notify>,
    pub(super) queue: Arc<Notify>,
}

/// A store with the account, the writer, and the account's status on the board with its
/// calendar on.
pub(super) fn harness() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("rail.db");
    let store = Store::open(&db).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', ?1)",
            [ADDRESS],
        )
        .unwrap();
    let (writer, task) = spawn_writer(&db).unwrap();
    let board = StatusBoard::default();
    board.insert(AccountSyncStatus {
        calendar: Some(CalendarSyncStatus::default()),
        ..mail_status()
    });
    Harness {
        _tmp: tmp,
        db,
        writer,
        _task: task,
        board,
        mock: MockCalendar::new(),
        wake: Arc::new(Notify::new()),
        queue: Arc::new(Notify::new()),
    }
}

/// Mail's status as a busy engine left it: the calendar task must leave all of it alone.
fn mail_status() -> AccountSyncStatus {
    let mut s = AccountSyncStatus::new("work", ADDRESS, AccountKind::Gmail);
    s.phase = SyncPhase::Delta;
    s.passes_completed = 7;
    s.pass_running = true;
    s.next_attempt_at = Some(NOW + 5);
    s.last_error = Some(SyncErrorInfo {
        code: "transient".into(),
        class: None,
        message: "mail's own error".into(),
        at: NOW - 60,
        detail: None,
    });
    s
}

impl Harness {
    /// The task over the mock, with mail polling every minute.
    fn task(&self) -> CalendarTask {
        self.task_with(Arc::new(self.mock.clone()), Duration::from_secs(60))
    }

    fn task_with(
        &self,
        calendar: Arc<dyn CalendarProvider>,
        poll_interval: Duration,
    ) -> CalendarTask {
        CalendarTask::new(CalendarParts {
            address: ADDRESS.into(),
            name: "work".into(),
            account_id: ACCOUNT_ID,
            calendar,
            writer: self.writer.clone(),
            db: self.db.clone(),
            board: self.board.clone(),
            wake: self.wake.clone(),
            queue: self.queue.clone(),
            kind: AccountKind::Gmail,
            poll_interval,
            clock: Arc::new(|| NOW),
        })
    }

    pub(super) fn status(&self) -> AccountSyncStatus {
        self.board.get(ADDRESS).unwrap()
    }

    pub(super) fn calendar(&self) -> CalendarSyncStatus {
        self.status().calendar.unwrap()
    }

    pub(super) fn store(&self) -> Store {
        Store::open_reader(&self.db).unwrap()
    }

    /// Every stored event as (calendar id, remote id, id), by id.
    fn events(&self) -> Vec<(i64, String, i64)> {
        let store = self.store();
        let mut stmt = store
            .conn()
            .prepare("SELECT calendar_id, remote_id, id FROM events ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

/// Every change of the account's calendar status, as the board publishes it.
pub(super) fn changes(board: &StatusBoard) -> UnboundedReceiver<CalendarSyncStatus> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    board.subscribe(Box::new(move |s| {
        s.calendar.clone().is_none_or(|c| tx.send(c).is_ok())
    }));
    rx
}

/// The calendar status once `passes` passes are recorded. No timer: under paused time the
/// clock moves only while the task sleeps.
async fn after(
    changes: &mut UnboundedReceiver<CalendarSyncStatus>,
    passes: u64,
) -> CalendarSyncStatus {
    loop {
        let status = changes.recv().await.expect("the board publishes");
        if status.passes_completed >= passes && !status.pass_running {
            return status;
        }
    }
}

/// A pass and its record, as the task's loop runs them; true when the task pauses.
async fn one_pass(task: &CalendarTask) -> bool {
    let outcome = task.pass().await;
    task.record(outcome).await
}

/// Asserts that every field but `calendar` is still as `mail_status` set it.
#[track_caller]
pub(super) fn assert_mail_untouched(h: &Harness, why: &str) {
    let mail = AccountSyncStatus {
        calendar: None,
        ..h.status()
    };
    assert_eq!(mail, mail_status(), "{why}");
}

/// 05 #1: a pass stores every listed calendar, selected or not, and its events, records the
/// window it read, and counts them in the calendar status; mail's status stays as it was.
#[tokio::test]
async fn a_pass_stores_calendars_and_events_and_counts_them() {
    let h = harness();
    let start = NOW + DAY_SECS;
    h.mock.seed_calendar(own_calendar("primary"));
    h.mock.seed_calendar(RemoteCalendar {
        selected: false,
        ..own_calendar("holidays")
    });
    h.mock
        .seed_event("primary", timed_event("standup", start, start + 1800));
    h.mock
        .seed_event("primary", timed_event("review", start + 3600, start + 7200));
    h.mock
        .seed_event("holidays", timed_event("new-year", start, start + 60));

    assert!(!one_pass(&h.task()).await, "no pause");

    let store = h.store();
    let calendars = store.calendars(ACCOUNT_ID).unwrap();
    let remotes: Vec<&str> = calendars.iter().map(|c| c.remote_id.as_str()).collect();
    assert_eq!(remotes, ["primary", "holidays"]);
    let window = window_at(NOW).unwrap();
    for calendar in &calendars {
        assert_eq!(calendar.window_start, Some(window.from.as_second()));
        assert_eq!(calendar.window_end, Some(window.to.as_second()));
        assert!(calendar.synced_at.is_some(), "{calendar:?}");
    }
    let read: Vec<_> = h.mock.calls().into_iter().filter_map(|(_, w)| w).collect();
    assert_eq!(read, [window, window], "both read over the recorded window");
    assert_eq!(store.calendar_counts(ACCOUNT_ID).unwrap(), (2, 3));
    let calendar = h.calendar();
    assert_eq!(
        (
            calendar.calendars,
            calendar.events,
            calendar.passes_completed
        ),
        (2, 3, 1)
    );
    assert_eq!(calendar.last_success_at, Some(NOW));
    assert_eq!(calendar.last_error, None);
    assert!(!calendar.pass_running);
    assert_mail_untouched(&h, "mail's fields are untouched");
}

/// 05 #2: the next pass deletes an event the provider no longer returns, and the calendar and
/// the events it returns again keep their ids.
#[tokio::test]
async fn a_second_pass_deletes_what_went_and_keeps_the_ids_of_the_rest() {
    let h = harness();
    let start = NOW + DAY_SECS;
    h.mock.seed_calendar(own_calendar("primary"));
    for remote in ["standup", "cancelled", "review"] {
        h.mock
            .seed_event("primary", timed_event(remote, start, start + 1800));
    }
    let task = h.task();
    one_pass(&task).await;
    let before = h.events();
    assert_eq!(before.len(), 3);
    h.mock.with(|book| {
        if let Some(events) = book.events.get_mut("primary") {
            events.retain(|e| e.remote_id != "cancelled");
        }
    });

    one_pass(&task).await;

    let kept: Vec<_> = before
        .into_iter()
        .filter(|(_, remote, _)| remote != "cancelled")
        .collect();
    assert_eq!(h.events(), kept);
    let calendar = h.calendar();
    assert_eq!((calendar.events, calendar.passes_completed), (2, 2));
}

/// 05 #3: an empty calendar list fails the pass and deletes nothing: every account has a
/// primary or default calendar, so an empty list is an odd answer, not a reason to delete.
#[tokio::test]
async fn an_empty_calendar_list_fails_and_keeps_what_is_stored() {
    let h = harness();
    let start = NOW + DAY_SECS;
    h.mock.seed_calendar(own_calendar("primary"));
    h.mock
        .seed_event("primary", timed_event("standup", start, start + 1800));
    let task = h.task();
    one_pass(&task).await;
    let before = h.events();
    h.mock.with(|book| book.calendars.clear());

    let outcome = task.pass().await;

    let error = outcome.as_ref().expect_err("an empty list is an error");
    assert_eq!(error.code(), "permanent", "{error:?}");
    assert!(error.message().contains("no calendars"), "{error:?}");
    assert_eq!(h.store().calendars(ACCOUNT_ID).unwrap().len(), 1);
    assert_eq!(h.events(), before);
}

/// 05 #4: a calendar whose read fails keeps its stored events while the others are replaced;
/// the status shows the failure, and the next good pass clears it.
#[tokio::test]
async fn one_failing_calendar_keeps_its_rows_and_a_good_pass_clears_the_error() {
    let h = harness();
    let start = NOW + DAY_SECS;
    h.mock.seed_calendar(own_calendar("flaky"));
    h.mock.seed_calendar(own_calendar("steady"));
    h.mock
        .seed_event("flaky", timed_event("kept", start, start + 1800));
    h.mock
        .seed_event("steady", timed_event("old", start, start + 1800));
    let task = h.task();
    one_pass(&task).await;
    h.mock.with(|book| {
        book.events.insert("flaky".into(), Vec::new());
        book.events
            .insert("steady".into(), vec![timed_event("new", start, start + 60)]);
    });
    let unavailable = ProviderError::transient("Google Calendar is unavailable");
    h.mock
        .fail_next(CalendarCall::Events("flaky".into()), unavailable);

    assert!(!one_pass(&task).await, "no pause");

    let remotes: Vec<String> = h.events().into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(remotes, ["kept", "new"]);
    let calendar = h.calendar();
    let error = calendar.last_error.expect("the failure shows");
    assert_eq!(
        (error.code.as_str(), error.class, error.at),
        ("transient", Some(ErrorClass::Transient), NOW)
    );
    assert_eq!(error.message, "Google Calendar is unavailable");
    assert_eq!(calendar.passes_completed, 2);
    assert_mail_untouched(&h, "a calendar failure never marks mail failed");

    one_pass(&task).await;

    assert_eq!(h.calendar().last_error, None);
    let remotes: Vec<String> = h.events().into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(remotes, ["new"], "the good read replaced the kept rows");
}

/// 05 #5: a calendar that went away between the list and its read (a 404) is skipped without
/// an error; the next list drops it.
#[tokio::test]
async fn a_calendar_gone_since_the_list_is_skipped_without_an_error() {
    let h = harness();
    let start = NOW + DAY_SECS;
    h.mock.seed_calendar(own_calendar("gone"));
    h.mock.seed_calendar(own_calendar("primary"));
    h.mock
        .seed_event("primary", timed_event("standup", start, start + 1800));
    h.mock
        .fail_next(CalendarCall::Events("gone".into()), ProviderError::NotFound);

    let outcome = h.task().pass().await;

    assert!(outcome.is_ok(), "{outcome:?}");
    let remotes: Vec<String> = h.events().into_iter().map(|(_, r, _)| r).collect();
    assert_eq!(remotes, ["standup"]);
}

/// 05 #6: `NeedsAuth` ends the pass at once, sets `calendar.needs_auth` and pauses the task: no
/// pass runs on the poll, only after a wake (a login sends one: see the manager's tests).
#[tokio::test(start_paused = true)]
async fn needs_auth_ends_the_pass_and_pauses_the_task_until_a_wake() {
    let h = harness();
    h.mock.seed_calendar(own_calendar("first"));
    h.mock.seed_calendar(own_calendar("second"));
    let refused = ProviderError::NeedsAuth { detail: None };
    h.mock
        .fail_next(CalendarCall::Events("first".into()), refused);
    let mut changes = changes(&h.board);
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(h.task().run(stopped));

    let paused = after(&mut changes, 1).await;
    assert!(paused.needs_auth, "{paused:?}");
    assert_eq!(paused.next_attempt_at, None, "no next pass is planned");
    assert_eq!(paused.last_error.map(|e| e.code), Some("needs_auth".into()));
    let calls: Vec<CalendarCall> = h.mock.calls().into_iter().map(|(c, _)| c).collect();
    assert_eq!(
        calls,
        [
            CalendarCall::Calendars,
            CalendarCall::Events("first".into())
        ],
        "the pass ended at the refusal"
    );
    tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
    assert_eq!(h.mock.calls().len(), 2, "no pass on the poll while paused");

    h.wake.notify_one();
    let resumed = after(&mut changes, 2).await;
    assert!(!resumed.needs_auth, "{resumed:?}");
    assert_eq!(resumed.last_error, None);
    stop.send(true).unwrap();
    running.await.unwrap();
    assert!(!h.calendar().pass_running);
}

/// 05 #7: a calendar request the HTTP layer retries leaves mail's phase as it was. The client
/// is built as `sync/providers.rs` builds it: a sibling of the mail client, whose retry
/// observer marks mail `Retrying` as `manager/parts.rs`'s does.
#[tokio::test]
async fn a_retried_calendar_request_leaves_mails_phase_alone() {
    use crate::provider::gcal::fixtures::{API_PATH, Gcal, errors_shape, owned};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let h = harness();
    let gcal = Gcal::start().await;
    let busy = errors_shape(503, "backendError", "Backend Error");
    gcal.refuse_list(503, busy, Some(1)).await;
    gcal.mount_calendars(serde_json::json!([owned("primary", "Me")]))
        .await;
    gcal.mount_events("primary", serde_json::json!([])).await;
    let observed = Arc::new(AtomicUsize::new(0));
    let calendar = calendar_beside_mail(&gcal, &h.board, observed.clone());
    let task = h.task_with(Arc::new(calendar), Duration::from_secs(60));

    assert!(!one_pass(&task).await);

    let list = format!("{API_PATH}/users/me/calendarList");
    let requests = gcal.server.received_requests().await.unwrap();
    let lists = requests.iter().filter(|r| r.url.path() == list).count();
    assert_eq!(lists, 2, "the list was retried once");
    assert_eq!(h.calendar().last_error, None);
    assert_eq!(
        observed.load(Ordering::SeqCst),
        0,
        "mail's observer saw nothing"
    );
    assert_mail_untouched(&h, "mail's phase and next attempt are as they were");
}

/// A Google Calendar client built as `sync/providers.rs` builds it: a sibling of the mail
/// client, whose retry observer counts into `observed` and marks mail `Retrying` as
/// `manager/parts.rs`'s does.
fn calendar_beside_mail(
    gcal: &crate::provider::gcal::fixtures::Gcal,
    board: &StatusBoard,
    observed: Arc<std::sync::atomic::AtomicUsize>,
) -> crate::provider::gcal::GoogleCalendar {
    use crate::provider::http::{Dialect, Quota, SiblingQuota};

    let board = board.clone();
    let mail = gcal
        .api(Dialect::Google)
        .with_observer(Arc::new(move |wait: Duration| {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let at = NOW + i64::try_from(wait.as_secs()).unwrap_or(0);
            board.update(ADDRESS, |s| {
                s.phase = SyncPhase::Retrying;
                s.next_attempt_at = Some(at);
            });
        }));
    let base = url::Url::parse(&gcal.base()).unwrap();
    let sibling = mail.sibling(
        base,
        Dialect::GoogleCalendar,
        SiblingQuota::Own(Quota::unlimited()),
    );
    crate::provider::gcal::GoogleCalendar::new(sibling)
}

/// 05 #8: one calendar at a time, one request at a time: with every read taking a while, the
/// mock never has two under way.
#[tokio::test(start_paused = true)]
async fn a_pass_makes_one_request_at_a_time() {
    let h = harness();
    for remote in ["a", "b", "c"] {
        h.mock.seed_calendar(own_calendar(remote));
    }
    h.mock.with(|book| book.delay = Duration::from_millis(50));

    assert!(!one_pass(&h.task()).await);

    assert_eq!(h.mock.calls().len(), 4, "the list and three calendars");
    assert_eq!(h.mock.with(|book| book.max_in_flight), 1);
    assert_eq!(h.mock.with(|book| book.in_flight), 0);
}

/// 05 #9: the window is whole UTC days, from the day 31 days before today's to the end of the
/// day 183 days after it, wherever in the day the clock is.
#[test]
fn the_window_is_whole_utc_days() {
    let day = 20_000 * DAY_SECS;
    let from: jiff::Timestamp = "2024-09-03T00:00:00Z".parse().unwrap();
    let to: jiff::Timestamp = "2025-04-06T00:00:00Z".parse().unwrap();
    for now in [day, NOW, day + DAY_SECS - 1] {
        let window = window_at(now).unwrap();
        assert_eq!((window.from, window.to), (from, to), "at {now}");
    }
    let next = window_at(day + DAY_SECS).unwrap();
    assert_eq!(next.from.as_second() - from.as_second(), DAY_SECS);
    assert_eq!(window_at(i64::MAX), None);
}

/// 05 #9: the task waits the larger of mail's poll interval and five minutes between passes.
#[test]
fn the_poll_is_mails_but_never_under_five_minutes() {
    let secs = Duration::from_secs;
    assert_eq!(calendar_poll(secs(5)), secs(300));
    assert_eq!(calendar_poll(secs(60)), secs(300));
    assert_eq!(calendar_poll(secs(300)), secs(300));
    assert_eq!(calendar_poll(secs(600)), secs(600));
}

/// The time each pass was recorded, by the paused clock.
pub(super) fn recorded(board: &StatusBoard) -> UnboundedReceiver<tokio::time::Instant> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let seen = std::sync::Mutex::new(0);
    board.subscribe(Box::new(move |s| {
        let Some(calendar) = &s.calendar else {
            return true;
        };
        let mut last = seen.lock().unwrap();
        if calendar.passes_completed == *last {
            return true;
        }
        *last = calendar.passes_completed;
        tx.send(tokio::time::Instant::now()).is_ok()
    }));
    rx
}

/// 05 #9: with tokio's paused time, the next pass starts `max(poll_interval, 5 min)` after
/// the last one ended, and the status says when. Every pass fails at the list, so no write
/// is out while the clock moves.
#[tokio::test(start_paused = true)]
async fn the_task_waits_the_calendar_poll_between_passes() {
    for (mail, expected) in [(60_u64, 300_u64), (600, 600)] {
        let h = harness();
        for _ in 0..2 {
            let down = ProviderError::transient("Google Calendar is unavailable");
            h.mock.fail_next(CalendarCall::Calendars, down);
        }
        let mut passes = recorded(&h.board);
        let (stop, stopped) = watch::channel(false);
        let task = h.task_with(Arc::new(h.mock.clone()), Duration::from_secs(mail));
        let running = tokio::spawn(task.run(stopped));

        let first = passes.recv().await.unwrap();
        let next = NOW + i64::try_from(expected).unwrap();
        assert_eq!(h.calendar().next_attempt_at, Some(next));
        let second = passes.recv().await.unwrap();

        assert_eq!(
            second - first,
            Duration::from_secs(expected),
            "mail polls every {mail}s"
        );
        stop.send(true).unwrap();
        running.await.unwrap();
    }
}

/// 05 #11: the writer runs calendar writes in the order they were queued, so a `Forget` queued
/// behind a pass's list and events deletes them all, however long those waited for their
/// turn. A `Forget` run outside the queue (on a connection of its own) would run first and
/// leave them.
#[tokio::test]
async fn the_writer_runs_calendar_writes_in_the_order_they_were_queued() {
    let h = harness();
    let listed = vec![own_calendar("primary")];
    let seed = CalendarWrite::Calendars {
        account_id: ACCOUNT_ID,
        calendars: listed.clone(),
    };
    let Ok(CalendarOutcome::Calendars(ids)) = h.writer.calendar(seed).await else {
        panic!("the list is stored");
    };
    let (permit, permits) = std::sync::mpsc::channel();
    let (gated, task) = spawn_gated(&h.db, permits).unwrap();
    let writes = [
        CalendarWrite::Calendars {
            account_id: ACCOUNT_ID,
            calendars: listed,
        },
        CalendarWrite::Events {
            calendar_id: ids[0],
            window: window_at(NOW).unwrap(),
            events: vec![timed_event("standup", NOW, NOW + 1800)],
        },
        CalendarWrite::Forget {
            account_id: ACCOUNT_ID,
        },
    ];
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut queued = Vec::new();
    for write in writes {
        let mut job = Box::pin(gated.calendar(write));
        assert!(
            job.as_mut().poll(&mut cx).is_pending(),
            "queued behind a permit"
        );
        queued.push(job);
    }
    for _ in 0..queued.len() {
        permit.send(()).unwrap();
    }
    for job in queued {
        job.await.unwrap();
    }

    let left = h.store().calendars(ACCOUNT_ID).unwrap();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(h.events(), Vec::new());
    drop(gated);
    assert!(task.finish(Duration::from_secs(5)).await);
}

/// 05 #12: a task that starts again (the daemon restarted) shows what the store remembers
/// before its first pass: the counts, and the newest `synced_at` of the account's calendars as
/// its last success, which a failed first pass keeps.
#[tokio::test]
async fn a_task_that_starts_again_shows_the_last_success_the_store_remembers() {
    let h = harness();
    let synced = NOW - 3600;
    let window = window_at(synced).unwrap();
    let mut store = Store::open(&h.db).unwrap();
    let list = CalendarWrite::Calendars {
        account_id: ACCOUNT_ID,
        calendars: vec![own_calendar("primary"), own_calendar("team")],
    };
    let Ok(CalendarOutcome::Calendars(ids)) = store.calendar_write(&list, synced) else {
        panic!("the list is stored");
    };
    let stamps = [(ids[0], synced, 1), (ids[1], synced - 600, 0)];
    for (calendar_id, at, count) in stamps {
        let events = (0..count).map(|_| timed_event("standup", NOW, NOW + 1800));
        let write = CalendarWrite::Events {
            calendar_id,
            window,
            events: events.collect(),
        };
        store.calendar_write(&write, at).unwrap();
    }
    let down = ProviderError::transient("Google Calendar is unavailable");
    h.mock.fail_next(CalendarCall::Calendars, down);
    let mut changes = changes(&h.board);
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(h.task().run(stopped));

    let started = loop {
        let status = changes.recv().await.expect("the board publishes");
        if status.pass_running {
            break status;
        }
    };
    assert_eq!(started.last_success_at, Some(synced), "{started:?}");
    assert_eq!((started.calendars, started.events), (2, 1));
    let failed = after(&mut changes, 1).await;
    assert_eq!(failed.last_success_at, Some(synced));
    assert_eq!(failed.last_error.map(|e| e.code), Some("transient".into()));
    stop.send(true).unwrap();
    running.await.unwrap();
}
