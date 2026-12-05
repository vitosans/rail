//! The calendar task's sends: the account's queued answers go out one at a time through
//! `MockCalendar`, with a real temporary store and the real writer, in tokio's paused time and a
//! task clock that follows it.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::calendar::{CalendarParts, CalendarTask, calendar_poll};
use super::calendar_send::MIN_SEND_WAIT;
use super::calendar_send_fault_tests::show_depth;
use super::calendar_tests::{
    ACCOUNT_ID, ADDRESS, Harness, NOW, assert_mail_untouched, changes, harness, recorded,
};
use super::manager::retry_delay;
use super::status::StatusBoard;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, RemoteEvent, Response};
use crate::config::AccountKind;
use crate::ops::{CalendarQueueDepth, CalendarSyncStatus};
use crate::provider::ProviderError;
use crate::provider::calendar::EventTarget;
use crate::provider::mock::calendar::{CalendarCall, MockCalendar, own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxState, CalendarOutboxWrite,
    MAX_WRITE_AGE, NewCalendarWrite,
};

/// Mail's poll interval in these tests; the task passes every `calendar_poll` of it.
pub(super) const MAIL_POLL: Duration = Duration::from_secs(60);
pub(super) const PRIMARY: &str = "primary";
pub(super) const TEAM: &str = "team";
pub(super) const STANDUP: &str = "standup";
pub(super) const REVIEW: &str = "review";
pub(super) const HOUR: i64 = 3600;
/// The undo grace of a row queued in these tests.
const GRACE: i64 = 30;
/// The note each queued answer carries.
const NOTE: &str = "running late";
/// The most real time a wait with no timer may take before the test fails.
const WALL: Duration = Duration::from_secs(10);
/// A depth no outbox state in these tests gives: no row, one sent, or one queued.
const NEVER_QUEUED: CalendarQueueDepth = CalendarQueueDepth {
    queued: 7,
    sending: 7,
    failed: 7,
};

/// A harness whose task clock follows tokio's time from `start`.
pub(super) struct Rig {
    pub(super) h: Harness,
    pub(super) start: Instant,
}

/// A running task, and the sender of its stop signal.
pub(super) struct Running {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Running {
    pub(super) fn is_running(&self) -> bool {
        !self.task.is_finished()
    }

    /// Stop the task and wait for it to end.
    pub(super) async fn stop(self) {
        self.stop.send(true).unwrap();
        self.task.await.unwrap();
    }
}

impl Rig {
    /// The harness, with the primary calendar and its invitation to the standup in the mock.
    pub(super) fn new() -> Self {
        let h = harness();
        h.mock.seed_calendar(own_calendar(PRIMARY));
        h.mock.seed_event(PRIMARY, invitation(STANDUP));
        Self {
            h,
            start: Instant::now(),
        }
    }

    /// The task clock: `NOW` plus the time since the rig was made.
    pub(super) fn now(&self) -> i64 {
        clock_at(self.start)
    }

    /// The task's parts for an account of `kind`, with its clock.
    pub(super) fn parts(&self, kind: AccountKind) -> CalendarParts {
        let start = self.start;
        CalendarParts {
            address: ADDRESS.into(),
            name: "work".into(),
            account_id: ACCOUNT_ID,
            calendar: Arc::new(self.h.mock.clone()),
            writer: self.h.writer.clone(),
            db: self.h.db.clone(),
            board: self.h.board.clone(),
            wake: self.h.wake.clone(),
            queue: self.h.queue.clone(),
            kind,
            poll_interval: MAIL_POLL,
            clock: Arc::new(move || clock_at(start)),
        }
    }

    pub(super) fn spawn(&self) -> Running {
        self.spawn_as(AccountKind::Gmail)
    }

    pub(super) fn spawn_as(&self, kind: AccountKind) -> Running {
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(CalendarTask::new(self.parts(kind)).run(stopped));
        Running { stop, task }
    }

    /// Queue `new` without the writer, stamped by the task clock; its row.
    pub(super) fn seed(&self, new: NewCalendarWrite) -> i64 {
        self.seed_at(new, self.now())
    }

    /// Queue `new` without the writer, stamped `at`; its row.
    pub(super) fn seed_at(&self, new: NewCalendarWrite, at: i64) -> i64 {
        let write = CalendarOutboxWrite::Enqueue(Box::new(new));
        match self.write(write, at) {
            CalendarOutboxOutcome::Enqueued { row } => row,
            other => panic!("not queued: {other:?}"),
        }
    }

    /// Claim the next due row without the writer, as a send cut short leaves it: inflight.
    pub(super) fn claim(&self) -> CalendarOutboxRow {
        let claim = CalendarOutboxWrite::Claim {
            account_id: ACCOUNT_ID,
        };
        match self.write(claim, self.now()) {
            CalendarOutboxOutcome::Claimed(Some(row)) => row,
            other => panic!("nothing claimed: {other:?}"),
        }
    }

    pub(super) fn write(&self, write: CalendarOutboxWrite, at: i64) -> CalendarOutboxOutcome {
        let mut store = Store::open(&self.h.db).unwrap();
        match store.calendar_write(&CalendarWrite::Outbox(write), at) {
            Ok(CalendarOutcome::Outbox(outcome)) => *outcome,
            other => panic!("not an outbox outcome: {other:?}"),
        }
    }

    /// The row as the store holds it now; `None` once it is gone.
    pub(super) fn row(&self, id: i64) -> Option<CalendarOutboxRow> {
        let rows = self.h.store().calendar_writes(&[ACCOUNT_ID]).unwrap();
        rows.into_iter().find(|row| row.id == id)
    }
}

/// `NOW` plus the whole seconds of tokio time since `start`.
fn clock_at(start: Instant) -> i64 {
    NOW + i64::try_from(start.elapsed().as_secs()).unwrap()
}

/// An invitation the user has not answered, an hour from `NOW`.
pub(super) fn invitation(remote: &str) -> RemoteEvent {
    RemoteEvent {
        my_response: Response::NeedsAction,
        ..timed_event(remote, NOW + HOUR, NOW + 2 * HOUR)
    }
}

/// A decline, with a note, of the invitation `event` in the primary calendar, due
/// `not_before`.
pub(super) fn reply(event: &str, not_before: i64) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id: ACCOUNT_ID,
        change: CalendarChange::Respond {
            answer: Answer::Declined,
            comment: Some(NOTE.into()),
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: PRIMARY.into(),
        event_id: Some(1),
        event_remote: Some(event.into()),
        series_remote: None,
        label: format!("Event {event}"),
        starts_at: Some(NOW + HOUR),
        start_date: None,
        not_before,
        client_token: format!("{event}-{not_before}"),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

pub(super) fn depth(queued: u64, sending: u64, failed: u64) -> CalendarQueueDepth {
    CalendarQueueDepth {
        queued,
        sending,
        failed,
    }
}

/// Every change of the account's calendar status, with the tokio time it came at.
pub(super) struct Watch(UnboundedReceiver<(Instant, CalendarSyncStatus)>);

impl Watch {
    pub(super) fn new(board: &StatusBoard) -> Self {
        let (tx, rx) = unbounded_channel();
        board.subscribe(Box::new(move |s| {
            s.calendar
                .clone()
                .is_none_or(|c| tx.send((Instant::now(), c)).is_ok())
        }));
        Self(rx)
    }

    /// The first change `done` accepts, and when it came. A change after `passes` passes fails
    /// the test, so a task that never gets there fails instead of polling for ever.
    pub(super) async fn until(
        &mut self,
        passes: u64,
        done: impl Fn(&CalendarSyncStatus) -> bool,
    ) -> (Instant, CalendarSyncStatus) {
        loop {
            let (at, status) = self.0.recv().await.expect("the board publishes");
            assert!(
                status.passes_completed <= passes,
                "not seen by pass {passes}: {status:?}"
            );
            if done(&status) {
                return (at, status);
            }
        }
    }
}

/// A pass that ended.
pub(super) fn passed(passes: u64) -> impl Fn(&CalendarSyncStatus) -> bool {
    move |c| c.passes_completed >= passes && !c.pass_running
}

/// Yield until `done` holds, with no timer, so tokio's paused clock stays where it is; fails
/// after `WALL` of real time.
pub(super) async fn yielding(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + WALL;
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "{what} did not happen"
        );
        tokio::task::yield_now().await;
    }
}

/// Until the mock has received `count` answers.
pub(super) async fn responded(mock: &MockCalendar, count: usize) {
    yielding("the answer", || mock.responds().len() >= count).await;
}

/// The reads the mock served from the `from`th on.
pub(super) fn reads_from(mock: &MockCalendar, from: usize) -> Vec<CalendarCall> {
    mock.calls()
        .into_iter()
        .skip(from)
        .map(|(c, _)| c)
        .collect()
}

fn secs(seconds: i64) -> Duration {
    Duration::from_secs(u64::try_from(seconds).unwrap())
}

#[tokio::test(start_paused = true)]
async fn nothing_is_sent_before_its_grace_ends() {
    let rig = Rig::new();
    rig.seed(reply(STANDUP, NOW + GRACE));
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    let (queued_at, _) = board.until(0, |c| c.writes == depth(1, 0, 0)).await;
    let (sending_at, _) = board.until(1, |c| c.writes == depth(0, 1, 0)).await;
    let (_, sent) = board.until(1, |c| c.writes == depth(0, 0, 0)).await;

    assert_eq!(queued_at, rig.start, "the depth shows at the start");
    assert_eq!(
        sending_at - rig.start,
        secs(GRACE),
        "sent when its grace ends"
    );
    assert_eq!(
        sent.passes_completed, 1,
        "the start's pass ran in the grace"
    );
    let responds = rig.h.mock.responds();
    assert_eq!(responds.len(), 1);
    let answer = &responds[0];
    let standup = EventTarget {
        calendar_remote: PRIMARY.into(),
        event_remote: STANDUP.into(),
        series_remote: None,
        scope: ChangeScope::One,
    };
    assert_eq!(answer.target, standup, "the occurrence alone");
    assert_eq!(
        (answer.answer, answer.comment.as_deref(), answer.notify),
        (Answer::Declined, Some(NOTE), true)
    );
    assert!(!answer.check_first, "a first send checks nothing first");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_queue_wake_runs_no_pass() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    let first = passes.recv().await.unwrap();
    // Nothing is queued, so no writer job is out while this timer runs.
    tokio::time::sleep(calendar_poll(MAIL_POLL) / 2).await;

    rig.h.queue.notify_one();
    let second = passes.recv().await.unwrap();

    assert_eq!(second - first, calendar_poll(MAIL_POLL));
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_due_row_queued_while_the_task_sleeps_is_sent_on_the_queue_wake() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    rig.seed(reply(STANDUP, rig.now()));

    let before = Instant::now();
    rig.h.queue.notify_one();
    responded(&rig.h.mock, 1).await;

    assert_eq!(Instant::now(), before, "sent on the wake, not on a timer");
    assert_eq!(rig.h.calendar().passes_completed, 1, "no pass on the wake");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn only_the_written_calendar_is_read_again_between_the_send_and_the_next_pass() {
    let rig = Rig::new();
    rig.h.mock.seed_calendar(own_calendar(TEAM));
    rig.h.mock.seed_event(TEAM, invitation(REVIEW));
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    let first = passes.recv().await.unwrap();
    let row = rig.seed(reply(STANDUP, rig.now()));

    let before = Instant::now();
    rig.h.queue.notify_one();
    yielding("the row cleared", || rig.row(row).is_none()).await;
    assert_eq!(Instant::now(), before, "the read again cleared it");
    let next = passes.recv().await.unwrap();

    assert_eq!(rig.h.mock.responds().len(), 1);
    let mark = rig.h.mock.respond_marks()[0];
    let events = |remote: &str| CalendarCall::Events(remote.into());
    assert_eq!(
        reads_from(&rig.h.mock, mark),
        [
            events(PRIMARY),
            CalendarCall::Calendars,
            events(PRIMARY),
            events(TEAM)
        ],
        "the written calendar, then the next pass"
    );
    assert_eq!(
        next - first,
        calendar_poll(MAIL_POLL),
        "the pass kept its poll"
    );
    assert_eq!(rig.row(row), None, "the read again showed the answer");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn one_call_at_a_time_while_sending() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, invitation(REVIEW));
    rig.h
        .mock
        .with(|book| book.delay = Duration::from_millis(50));
    rig.seed(reply(STANDUP, NOW));
    rig.seed(reply(REVIEW, NOW));
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();

    passes.recv().await.unwrap();

    assert_eq!(rig.h.mock.responds().len(), 2, "both sent before the pass");
    assert_eq!(rig.h.mock.with(|book| book.max_in_flight), 1);
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn needs_auth_from_a_send_releases_the_row_and_pauses_until_a_login() {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    rig.h
        .mock
        .fail_respond(ProviderError::NeedsAuth { detail: None });
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    let (_, paused) = board.until(0, |c| c.needs_auth).await;

    assert_eq!(rig.h.mock.responds().len(), 1);
    let released = rig.row(row).unwrap();
    assert_eq!(
        (released.state, released.attempts, released.not_before),
        (CalendarOutboxState::Pending, 0, NOW)
    );
    assert_eq!(paused.writes, depth(1, 0, 0), "the release is on the board");
    assert_eq!(paused.next_attempt_at, None);
    let error = paused.last_error.clone().expect("the refusal shows");
    assert_eq!((error.code.as_str(), error.at), ("needs_auth", NOW));
    assert_eq!((paused.passes_completed, paused.pass_running), (0, false));
    assert_eq!((paused.calendars, paused.events), (0, 0));
    assert_eq!(paused.last_success_at, None);
    assert_mail_untouched(&rig.h, "mail's needs_auth is mail's own");

    // The second wake is taken only once the turn of the first has ended.
    depth_put_back(&rig).await;
    depth_put_back(&rig).await;
    assert_eq!(rig.h.mock.responds().len(), 1, "a queue wake sends nothing");
    assert_eq!(rig.h.calendar().passes_completed, 0);

    rig.h.wake.notify_one();
    board.until(1, passed(1)).await;
    let responds = rig.h.mock.responds();
    assert_eq!(responds.len(), 2);
    assert!(responds[1].check_first, "a released row is checked first");
    assert_eq!(
        rig.h.mock.respond_marks()[1],
        0,
        "sent before the pass read"
    );
    assert_eq!(rig.h.mock.calls()[0].0, CalendarCall::Calendars);
    running.stop().await;
}

/// Show a depth the store never had, wake the queue, and wait with no timer until the task
/// puts the store's one queued row back on the board.
async fn depth_put_back(rig: &Rig) {
    show_depth(rig, NEVER_QUEUED);
    rig.h.queue.notify_one();
    let changed = || rig.h.calendar().writes != NEVER_QUEUED;
    yielding("the depth put back", changed).await;
    assert_eq!(rig.h.calendar().writes, depth(1, 0, 0), "the store's depth");
}

/// The row once its first send was refused with `error`, for an account of `kind`.
async fn refused(kind: AccountKind, error: ProviderError) -> CalendarOutboxRow {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    rig.h.mock.fail_respond(error);
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn_as(kind);
    // The first iteration sends before it passes.
    passes.recv().await.unwrap();
    assert_eq!(rig.h.mock.responds().len(), 1);
    let refused = rig.row(row).expect("a refused row stays");
    running.stop().await;
    refused
}

#[track_caller]
fn assert_row(row: &CalendarOutboxRow, state: CalendarOutboxState, not_before: i64, error: &str) {
    assert_eq!((row.state, row.attempts), (state, 1), "one attempt counted");
    assert_eq!(row.not_before, not_before);
    assert_eq!(row.last_error.as_deref(), Some(error));
}

/// When a row refused at `NOW` is sent again.
fn retried() -> i64 {
    NOW + i64::try_from(retry_delay(1).as_secs()).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_transient_refusal_queues_the_row_again_after_the_retry_delay() {
    let busy = ProviderError::transient("Google Calendar is unavailable")
        .with_detail("backendError".into());

    let row = refused(AccountKind::Gmail, busy).await;

    let words = "Google Calendar is unavailable: backendError";
    assert_row(&row, CalendarOutboxState::Pending, retried(), words);
}

#[tokio::test(start_paused = true)]
async fn a_conflict_queues_the_row_again_as_a_transient_refusal_does() {
    let row = refused(AccountKind::Gmail, ProviderError::Conflict).await;

    let words = "the provider's copy changed after Rail read it";
    assert_row(&row, CalendarOutboxState::Pending, retried(), words);
}

#[tokio::test(start_paused = true)]
async fn an_event_google_calendar_no_longer_has_fails_the_row_naming_it() {
    let row = refused(AccountKind::Gmail, ProviderError::NotFound).await;

    let words = "Google Calendar no longer has this event";
    assert_row(&row, CalendarOutboxState::Failed, NOW, words);
}

#[tokio::test(start_paused = true)]
async fn an_event_microsoft_365_no_longer_has_fails_the_row_naming_it() {
    let row = refused(AccountKind::M365, ProviderError::NotFound).await;

    let words = "Microsoft 365 no longer has this event";
    assert_row(&row, CalendarOutboxState::Failed, NOW, words);
}

#[tokio::test(start_paused = true)]
async fn a_permanent_refusal_fails_the_row() {
    let refusal = ProviderError::permanent("Google Calendar refused the change")
        .with_detail("forbidden".into());

    let row = refused(AccountKind::Gmail, refusal).await;

    let words = "Google Calendar refused the change: forbidden";
    assert_row(&row, CalendarOutboxState::Failed, NOW, words);
}

#[tokio::test(start_paused = true)]
async fn an_expired_cursor_from_a_send_fails_the_row() {
    let row = refused(AccountKind::Gmail, ProviderError::CursorExpired).await;

    let words = "the sync cursor expired; a full resync is needed";
    assert_row(&row, CalendarOutboxState::Failed, NOW, words);
}

#[tokio::test(start_paused = true)]
async fn a_refused_page_token_from_a_send_fails_the_row() {
    let row = refused(AccountKind::Gmail, ProviderError::PageTokenRejected).await;

    let words = "the mail provider refused the listing's page token";
    assert_row(&row, CalendarOutboxState::Failed, NOW, words);
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_change_and_a_change_naming_no_event_fail_without_a_call() {
    let rig = Rig::new();
    let unreadable = rig.seed(reply(STANDUP, NOW));
    let store = Store::open(&rig.h.db).unwrap();
    store
        .conn()
        .execute(
            "UPDATE calendar_outbox SET payload = '{\"later\": true}' WHERE id = ?1",
            [unreadable],
        )
        .unwrap();
    let payload = serde_json::to_string(&reply(REVIEW, NOW).change).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, label, payload,
               not_before, expires_at, client_token, created_at)
             VALUES (?1, 'create', ?2, 'Event review', ?3, ?4, ?5, 'no-event', ?4)",
            rusqlite::params![ACCOUNT_ID, PRIMARY, payload, NOW, NOW + HOUR],
        )
        .unwrap();
    let no_event = store.conn().last_insert_rowid();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();

    passes.recv().await.unwrap();

    assert!(rig.h.mock.responds().is_empty(), "no call for either");
    let unread = rig.row(unreadable).unwrap();
    let words = "Rail could not read this queued change";
    assert_row(&unread, CalendarOutboxState::Failed, NOW, words);
    let nameless = rig.row(no_event).unwrap();
    let words = "This queued change names no event";
    assert_row(&nameless, CalendarOutboxState::Failed, NOW, words);
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_claim_that_fails_an_expired_row_publishes_the_failed_count() {
    let rig = Rig::new();
    let age = i64::try_from(MAX_WRITE_AGE.as_secs()).unwrap();
    let queued = NOW - age - HOUR;
    let row = rig.seed_at(reply(STANDUP, queued), queued);
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    let (_, failed) = board.until(0, |c| c.writes.failed == 1).await;

    assert_eq!(failed.writes, depth(0, 0, 1));
    assert!(
        rig.h.mock.responds().is_empty(),
        "an expired row is not sent"
    );
    let expired = rig.row(row).unwrap();
    assert_eq!(
        (expired.state, expired.attempts),
        (CalendarOutboxState::Failed, 0)
    );
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_queue_wake_with_nothing_queued_changes_nothing_on_the_board() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    let mut board = changes(&rig.h.board);

    rig.h.queue.notify_one();
    // With nothing queued the task has no writer job out while this timer runs.
    tokio::time::sleep(MIN_SEND_WAIT).await;

    assert!(
        board.try_recv().is_err(),
        "an empty queue publishes nothing"
    );
    running.stop().await;
}
