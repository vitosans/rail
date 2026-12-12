//! The calendar task's sends when something goes wrong: a stop while an answer is in flight, a
//! row left inflight, a stale depth on the board, a login refused while a calendar is read
//! again, and an outbox the store will not write. Also the target an answer to a series
//! occurrence is sent to, which, when wrong, answers the wrong events.

use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use super::calendar::{CalendarParts, CalendarTask, calendar_poll};
use super::calendar_send::SEND_ERROR_WAIT;
use super::calendar_send_tests::{
    MAIL_POLL, PRIMARY, REVIEW, Rig, Running, STANDUP, TEAM, Watch, depth, invitation, passed,
    reads_from, reply, responded, yielding,
};
use super::calendar_tests::{ADDRESS, NOW, recorded};
use super::outbox::MIN_IDLE;
use super::writer::spawn_gated;
use crate::calendar::change::ChangeScope;
use crate::calendar::model::{RemoteEvent, Response};
use crate::config::AccountKind;
use crate::ops::{CalendarQueueDepth, CalendarSyncStatus};
use crate::provider::ProviderError;
use crate::provider::calendar::EventTarget;
use crate::provider::mock::calendar::{CalendarCall, own_calendar};
use crate::store::Store;
use crate::store::calendar_outbox::{CalendarOutboxState, NewCalendarWrite};
use crate::test_support::logged;

/// How long each mock call takes when a test holds an answer in flight.
const IN_FLIGHT: Duration = Duration::from_secs(10);
/// The longest a real-time test waits for the task.
const WAIT: Duration = Duration::from_secs(10);
/// An hour, as a test's own sleep while the task is paused.
const AN_HOUR: Duration = Duration::from_secs(3600);
/// A store that refuses every claim: a claim sets `inflight_at`.
pub(super) const REFUSE_CLAIMS: &str = "CREATE TRIGGER refuse_claims BEFORE UPDATE OF inflight_at \
    ON calendar_outbox BEGIN SELECT RAISE(ABORT, 'claims refused'); END;";
/// The task's line for each claim that failed.
const CLAIM_FAILED: &str = "could not take the next calendar change to send";
/// The task's line for each settlement write that failed.
const NOT_RECORDED: &str = "could not record how a calendar change went; trying again";
/// A weekly series in the primary calendar, and its first two occurrences.
const WEEKLY: &str = "weekly";
const FIRST_WEEK: &str = "weekly-1";
const SECOND_WEEK: &str = "weekly-2";

/// Until the mock has a call under way.
async fn in_flight(rig: &Rig) {
    yielding("a call in flight", || {
        rig.h.mock.with(|book| book.in_flight) == 1
    })
    .await;
}

/// After a stop that came while the answer for `first` was in flight: it landed and was
/// recorded, `next` was not sent, and nothing was read after it.
#[track_caller]
fn assert_stopped_after_one_answer(rig: &Rig, first: i64, next: i64) {
    assert_eq!(rig.h.mock.responds().len(), 1, "only the answer in flight");
    assert_eq!(rig.row(first).unwrap().state, CalendarOutboxState::Sent);
    assert_eq!(rig.row(next).unwrap().state, CalendarOutboxState::Pending);
    let mark = rig.h.mock.respond_marks()[0];
    assert_eq!(reads_from(&rig.h.mock, mark), [], "no read after the stop");
}

/// Set the depth on the board by hand.
pub(super) fn show_depth(rig: &Rig, wrong: CalendarQueueDepth) {
    rig.h.board.update(ADDRESS, |s| {
        if let Some(calendar) = s.calendar.as_mut() {
            calendar.writes = wrong;
        }
    });
}

#[tokio::test(start_paused = true)]
async fn a_stop_before_the_first_pass_lets_the_answer_in_flight_land_and_reads_nothing() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, invitation(REVIEW));
    let first = rig.seed(reply(STANDUP, NOW));
    let next = rig.seed(reply(REVIEW, NOW));
    rig.h.mock.with(|book| book.delay = IN_FLIGHT);
    let running = rig.spawn();
    in_flight(&rig).await;

    running.stop().await;

    assert_stopped_after_one_answer(&rig, first, next);
    assert_eq!(rig.h.mock.calls(), [], "no pass ran");
}

#[tokio::test(start_paused = true)]
async fn a_stop_after_a_pass_lets_the_answer_in_flight_land_and_reads_nothing() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, invitation(REVIEW));
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    let first = rig.seed(reply(STANDUP, rig.now()));
    let next = rig.seed(reply(REVIEW, rig.now()));
    rig.h.mock.with(|book| book.delay = IN_FLIGHT);
    rig.h.queue.notify_one();
    in_flight(&rig).await;

    running.stop().await;

    assert_stopped_after_one_answer(&rig, first, next);
}

#[tokio::test(start_paused = true)]
async fn a_stop_given_before_the_start_claims_no_row_and_ends_the_task() {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    let (_stop, stopped) = watch::channel(true);

    CalendarTask::new(rig.parts(AccountKind::Gmail))
        .run(stopped)
        .await;

    assert_eq!(rig.h.mock.responds().len(), 0, "nothing was sent");
    let waiting = rig.row(row).expect("the row is kept");
    assert_eq!(
        (waiting.state, waiting.attempts),
        (CalendarOutboxState::Pending, 0),
        "the row was not claimed"
    );
}

#[tokio::test(start_paused = true)]
async fn a_row_left_inflight_is_queued_again_on_start_and_checked_first() {
    let rig = Rig::new();
    rig.seed(reply(STANDUP, NOW));
    rig.claim();
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    board.until(0, |c| c.writes == depth(0, 1, 0)).await;
    let (_, settled) = board.until(1, passed(1)).await;

    let responds = rig.h.mock.responds();
    assert_eq!(responds.len(), 1);
    assert!(responds[0].check_first, "it may have reached the provider");
    assert_eq!(settled.writes, CalendarQueueDepth::default());
    running.stop().await;
}

/// Real time with a writer that runs no job: the start's pass is recorded only when the task
/// queued no outbox write while no row was inflight or due.
#[tokio::test]
async fn the_task_writes_nothing_to_the_outbox_while_no_row_is_inflight_or_due() {
    let rig = Rig::new();
    rig.seed(reply(STANDUP, NOW + super::calendar_send_tests::HOUR));
    let (permit, permits) = std::sync::mpsc::channel::<()>();
    let (gated, _gated_task) = spawn_gated(&rig.h.db, permits).unwrap();
    let down = ProviderError::transient("Google Calendar is unavailable");
    rig.h.mock.fail_next(CalendarCall::Calendars, down);
    let mut passes = recorded(&rig.h.board);
    let parts = CalendarParts {
        writer: gated,
        ..rig.parts(AccountKind::Gmail)
    };
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(CalendarTask::new(parts).run(stopped));

    let first_pass = tokio::time::timeout(WAIT, passes.recv()).await;

    assert!(
        first_pass.is_ok(),
        "a writer job held the task before its pass"
    );
    assert_eq!(
        rig.h.calendar().writes,
        depth(1, 0, 0),
        "the depth was read"
    );
    stop.send(true).unwrap();
    task.await.unwrap();
    drop(permit);
}

#[tokio::test(start_paused = true)]
async fn a_row_found_inflight_after_the_start_is_queued_again_on_a_queue_wake() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    rig.seed(reply(STANDUP, rig.now()));
    rig.claim();

    let before = Instant::now();
    rig.h.queue.notify_one();
    let settled = || rig.h.mock.responds().len() == 1 && rig.h.calendar().writes == depth(0, 0, 0);
    yielding("the recovered row sent", settled).await;

    assert!(rig.h.mock.responds()[0].check_first, "checked first");
    assert_eq!(Instant::now(), before, "on the wake, not on a timer");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_queue_wake_puts_the_stores_depth_back_on_the_board() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    rig.seed(reply(STANDUP, rig.now() + super::calendar_send_tests::HOUR));
    show_depth(&rig, depth(0, 0, 5));

    let before = Instant::now();
    rig.h.queue.notify_one();
    let shown = || rig.h.calendar().writes == depth(1, 0, 0);
    yielding("the depth put back", shown).await;

    assert_eq!(Instant::now(), before, "on the wake, not on a timer");
    assert!(rig.h.mock.responds().is_empty(), "the row is not due");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_queue_wake_puts_the_stores_depth_back_while_the_task_is_paused() {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    rig.h
        .mock
        .fail_respond(ProviderError::NeedsAuth { detail: None });
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();
    board.until(0, |c| c.needs_auth).await;
    show_depth(&rig, depth(0, 0, 5));

    rig.h.queue.notify_one();
    let shown = || rig.h.calendar().writes == depth(1, 0, 0);
    yielding("the depth put back", shown).await;
    // A send the wake started lands before the task stops.
    running.stop().await;

    assert_eq!(rig.h.mock.responds().len(), 1, "paused, nothing is sent");
    let waiting = rig.row(row).expect("the row is kept");
    assert_eq!(
        (waiting.state, waiting.attempts),
        (CalendarOutboxState::Pending, 0),
        "the row was not claimed"
    );
}

#[tokio::test(start_paused = true)]
async fn needs_auth_while_reading_again_pauses_and_leaves_the_next_calendar_unread() {
    let rig = Rig::new();
    rig.h.mock.seed_calendar(own_calendar(TEAM));
    rig.h.mock.seed_event(TEAM, invitation(REVIEW));
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();
    let (_, first) = board.until(1, passed(1)).await;
    rig.seed(reply(STANDUP, rig.now()));
    rig.seed(NewCalendarWrite {
        calendar_remote: TEAM.into(),
        ..reply(REVIEW, rig.now())
    });
    let refused = ProviderError::NeedsAuth { detail: None };
    rig.h
        .mock
        .fail_next(CalendarCall::Events(PRIMARY.into()), refused);

    rig.h.queue.notify_one();
    let (_, paused) = board.until(1, |c| c.needs_auth).await;

    let marks = rig.h.mock.respond_marks();
    assert_eq!(marks.len(), 2, "both answers sent");
    let primary = CalendarCall::Events(PRIMARY.into());
    assert_eq!(
        reads_from(&rig.h.mock, marks[1]),
        [primary],
        "team not read"
    );
    assert_paused(&paused, rig.now());
    let kept = CalendarSyncStatus {
        needs_auth: true,
        next_attempt_at: None,
        last_error: paused.last_error.clone(),
        ..first
    };
    assert_eq!(paused, kept, "the pass's counts and success are kept");
    rig.h.queue.notify_one();
    // Paused, the task has no timer and no writer job out.
    tokio::time::sleep(AN_HOUR).await;
    assert_eq!(
        rig.h.mock.calls().len(),
        marks[1] + 1,
        "paused, nothing is read"
    );
    running.stop().await;
}

/// The status a refused login leaves outside a pass: paused, nothing planned, no pass counted.
#[track_caller]
fn assert_paused(paused: &CalendarSyncStatus, now: i64) {
    assert_eq!(paused.next_attempt_at, None);
    let error = paused.last_error.clone().expect("the refusal shows");
    assert_eq!((error.code.as_str(), error.at), ("needs_auth", now));
    assert_eq!((paused.passes_completed, paused.pass_running), (1, false));
}

/// A store that refuses the claim costs one try per error wait, not a loop: from the start's
/// pass to the next, at most a poll's worth of waits and the two ends.
#[test]
fn a_claim_the_store_refuses_is_tried_again_only_after_the_error_wait() {
    let ((), log) = logged(async {
        tokio::time::pause();
        let rig = Rig::new();
        let row = rig.seed(reply(STANDUP, NOW));
        let store = Store::open(&rig.h.db).unwrap();
        store.conn().execute_batch(REFUSE_CLAIMS).unwrap();
        let mut passes = recorded(&rig.h.board);
        let running = rig.spawn();

        passes.recv().await.unwrap();
        passes.recv().await.unwrap();

        assert!(rig.h.mock.responds().is_empty(), "nothing was sent");
        let waiting = rig.row(row).unwrap();
        assert_eq!(
            (waiting.state, waiting.attempts),
            (CalendarOutboxState::Pending, 0)
        );
        assert!(running.is_running(), "the task kept going");
        store
            .conn()
            .execute_batch("DROP TRIGGER refuse_claims")
            .unwrap();
        rig.h.queue.notify_one();
        responded(&rig.h.mock, 1).await;
        running.stop().await;
    });
    // `logged` hears only this thread, not the writer's own (writer.rs:226): count the task's line.
    let failed = u64::try_from(log.matches(CLAIM_FAILED).count()).unwrap();
    let most_tries = calendar_poll(MAIL_POLL).as_secs() / SEND_ERROR_WAIT.as_secs() + 2;
    assert!(
        (1..=most_tries).contains(&failed),
        "{failed} claims failed (at most {most_tries})"
    );
}

/// A store that refuses to mark a row sent at `NOW` or before, so only the first try fails.
fn refuse_sent_at_start() -> String {
    format!(
        "CREATE TRIGGER refuse_sent BEFORE UPDATE OF sent_at ON calendar_outbox \
         WHEN NEW.sent_at <= {NOW} BEGIN SELECT RAISE(ABORT, 'sent refused'); END;"
    )
}

/// A `Sent` mark the store refuses once is written again a backoff later, and the answer is
/// not sent again.
#[test]
fn a_sent_mark_the_store_refuses_once_is_written_again_after_a_backoff() {
    let ((), log) = logged(async {
        tokio::time::pause();
        let rig = Rig::new();
        let row = rig.seed(reply(STANDUP, NOW));
        let store = Store::open(&rig.h.db).unwrap();
        store.conn().execute_batch(&refuse_sent_at_start()).unwrap();
        // The pass fails before it writes any events, so no re-read clears the sent row.
        let down = ProviderError::transient("Google Calendar is unavailable");
        rig.h.mock.fail_next(CalendarCall::Calendars, down);
        let mut passes = recorded(&rig.h.board);
        let running = rig.spawn();

        passes.recv().await.unwrap();

        let sent = rig.row(row).expect("the sent row is kept");
        let backoff = i64::try_from(MIN_IDLE.as_secs()).unwrap();
        assert_eq!(rig.h.mock.responds().len(), 1, "answered once");
        assert_eq!(sent.state, CalendarOutboxState::Sent);
        assert_eq!(sent.sent_at, Some(NOW + backoff), "marked a backoff later");
        running.stop().await;
    });
    assert_eq!(log.matches(NOT_RECORDED).count(), 1, "one refusal");
}

/// The rig, with two unanswered occurrences of the weekly series in the primary calendar.
fn weekly_rig() -> Rig {
    let rig = Rig::new();
    for week in [FIRST_WEEK, SECOND_WEEK] {
        let occurrence = RemoteEvent {
            series_remote: Some(WEEKLY.into()),
            ..invitation(week)
        };
        rig.h.mock.seed_event(PRIMARY, occurrence);
    }
    rig
}

/// Spawn the task and, once its first pass is done, queue a decline of the first week for
/// `scope` and wake the queue; the task, and the target the answer was sent to.
async fn decline_first_week(rig: &Rig, scope: ChangeScope) -> (Running, EventTarget) {
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    rig.seed(NewCalendarWrite {
        scope,
        series_remote: Some(WEEKLY.into()),
        ..reply(FIRST_WEEK, rig.now())
    });
    rig.h.queue.notify_one();
    responded(&rig.h.mock, 1).await;
    (running, rig.h.mock.responds()[0].target.clone())
}

/// The first week's target for `scope`, naming its series.
fn first_week(scope: ChangeScope) -> EventTarget {
    EventTarget {
        calendar_remote: PRIMARY.into(),
        event_remote: FIRST_WEEK.into(),
        series_remote: Some(WEEKLY.into()),
        scope,
    }
}

/// Each stored event's remote id and the user's answer to it, by remote id.
fn stored_answers(rig: &Rig) -> Vec<(String, String)> {
    let store = rig.h.store();
    let mut stmt = store
        .conn()
        .prepare("SELECT remote_id, my_response FROM events ORDER BY remote_id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// The stored answers once the `declined` events show the decline; the rest are unanswered.
fn answers(declined: &[&str]) -> Vec<(String, String)> {
    let shown = |remote: &str| {
        if declined.contains(&remote) {
            Response::Declined
        } else {
            Response::NeedsAction
        }
    };
    [STANDUP, FIRST_WEEK, SECOND_WEEK]
        .into_iter()
        .map(|remote| (remote.to_string(), shown(remote).as_str().to_string()))
        .collect()
}

/// An answer to the whole series is sent for the series, beside the occurrence it was given
/// on, and the read again shows it on every occurrence.
#[tokio::test(start_paused = true)]
async fn a_series_answer_is_sent_for_the_series_and_shows_on_every_occurrence() {
    let rig = weekly_rig();
    let (running, target) = decline_first_week(&rig, ChangeScope::Series).await;
    let sent_at = Instant::now();

    assert_eq!(
        target,
        first_week(ChangeScope::Series),
        "the series and its occurrence"
    );
    let both = answers(&[FIRST_WEEK, SECOND_WEEK]);
    yielding("both weeks declined", || stored_answers(&rig) == both).await;
    assert_eq!(
        Instant::now(),
        sent_at,
        "shown by the read again, not a pass"
    );
    running.stop().await;
}

/// An answer to one occurrence of a series is sent with the series named as the row has it,
/// and only that occurrence shows it.
#[tokio::test(start_paused = true)]
async fn an_answer_to_one_occurrence_keeps_its_series_and_shows_on_that_occurrence_alone() {
    let rig = weekly_rig();
    let (running, target) = decline_first_week(&rig, ChangeScope::One).await;
    let sent_at = Instant::now();

    assert_eq!(
        target,
        first_week(ChangeScope::One),
        "passed through unchanged"
    );
    let first_only = answers(&[FIRST_WEEK]);
    yielding("the first week declined", || {
        stored_answers(&rig) == first_only
    })
    .await;
    assert_eq!(
        Instant::now(),
        sent_at,
        "shown by the read again, not a pass"
    );
    running.stop().await;
}
