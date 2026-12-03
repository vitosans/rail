//! The calendar task's waits after something went wrong: a claim the store refused, rows left
//! inflight it would not queue again, and an answer refused twice are each tried again after
//! their own wait. No test sets a timer of its own; each waits on the board.

use std::time::Duration;

use super::calendar_send_fault_tests::REFUSE_CLAIMS;
use super::calendar_send_tests::{
    HOUR, PRIMARY, REVIEW, Rig, STANDUP, Watch, depth, invitation, passed, reply,
};
use super::calendar_tests::NOW;
use super::manager::retry_delay;
use super::outbox::{MAX_IDLE, MIN_IDLE};
use crate::ops::CalendarSyncStatus;
use crate::provider::ProviderError;
use crate::provider::mock::calendar::CalendarCall;
use crate::store::Store;
use crate::store::calendar_outbox::{CalendarOutboxState, MAX_WRITE_AGE};

/// The store takes claims again.
const ALLOW_CLAIMS: &str = "DROP TRIGGER refuse_claims";
/// A store that will not queue again a row left inflight.
const REFUSE_RECOVER: &str = "CREATE TRIGGER refuse_recover BEFORE UPDATE OF state \
    ON calendar_outbox WHEN OLD.state = 'inflight' AND NEW.state = 'pending' \
    BEGIN SELECT RAISE(ABORT, 'refused'); END;";
/// The store queues inflight rows again.
const ALLOW_RECOVER: &str = "DROP TRIGGER refuse_recover";
/// How many times the provider refuses the answer.
const REFUSALS: u32 = 2;

/// `wait` in whole seconds, as the outbox stamps times.
fn seconds(wait: Duration) -> i64 {
    i64::try_from(wait.as_secs()).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_claim_the_store_refused_is_tried_again_one_idle_wait_later() {
    let rig = Rig::new();
    rig.seed(reply(STANDUP, NOW));
    let store = Store::open(&rig.h.db).unwrap();
    store.conn().execute_batch(REFUSE_CLAIMS).unwrap();
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();
    board.until(1, passed(1)).await;

    store.conn().execute_batch(ALLOW_CLAIMS).unwrap();
    let (at, _) = board.until(1, |c| c.writes.sending == 1).await;

    assert_eq!(at - rig.start, MAX_IDLE, "claimed again an idle wait later");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn rows_left_inflight_the_store_would_not_queue_again_are_tried_one_idle_wait_later() {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    rig.claim();
    let store = Store::open(&rig.h.db).unwrap();
    store.conn().execute_batch(REFUSE_RECOVER).unwrap();
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    board.until(1, passed(1)).await;
    let left = rig.row(row).expect("the row is kept");
    assert_eq!(
        left.state,
        CalendarOutboxState::Inflight,
        "not queued again"
    );
    store.conn().execute_batch(ALLOW_RECOVER).unwrap();
    let (at, _) = board.until(1, |c| c.writes.sending == 0).await;

    assert_eq!(at - rig.start, MAX_IDLE, "queued again an idle wait later");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_second_transient_refusal_waits_the_retry_delay_of_a_second_attempt() {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    for _ in 0..REFUSALS {
        rig.h
            .mock
            .fail_respond(ProviderError::transient("Google Calendar is unavailable"));
    }
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();
    let sending = |c: &CalendarSyncStatus| c.writes == depth(0, 1, 0);
    board.until(0, sending).await;

    let (second, _) = board.until(1, sending).await;
    board.until(1, |c| c.writes == depth(1, 0, 0)).await;

    let first_wait = retry_delay(1);
    assert_eq!(
        second - rig.start,
        first_wait,
        "tried again a first delay later"
    );
    let refused = rig.row(row).expect("a refused row stays");
    assert_eq!(
        (refused.state, refused.attempts),
        (CalendarOutboxState::Pending, REFUSALS)
    );
    let next = NOW + seconds(first_wait) + seconds(retry_delay(REFUSALS));
    assert_eq!(refused.not_before, next, "a second attempt's delay later");
    running.stop().await;
}

/// A row queued for this long after `NOW`, well inside a poll.
const LATER: Duration = Duration::from_secs(30);

/// A row due after one that waited too long is sent when it is due, not at the next poll: the
/// claim that failed the old row found the new one not yet due.
#[tokio::test(start_paused = true)]
async fn a_row_due_after_one_that_expired_is_sent_when_due() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, invitation(REVIEW));
    let queued = NOW - seconds(MAX_WRITE_AGE) - HOUR;
    rig.seed_at(reply(STANDUP, queued), queued);
    rig.seed(reply(REVIEW, NOW + seconds(LATER)));
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    let (at, _) = board.until(1, |c| c.writes.sending == 1).await;

    assert_eq!(at - rig.start, LATER, "sent when due");
    running.stop().await;
}

/// A store that refuses to mark a row sent before `NOW` plus one idle wait has passed, so the
/// first two tries fail.
fn refuse_sent_twice() -> String {
    format!(
        "CREATE TRIGGER refuse_sent BEFORE UPDATE OF sent_at ON calendar_outbox \
         WHEN NEW.sent_at <= {} BEGIN SELECT RAISE(ABORT, 'sent refused'); END;",
        NOW + seconds(MIN_IDLE)
    )
}

/// A `Sent` mark the store refuses twice waits an idle wait, then twice that, before it lands.
#[tokio::test(start_paused = true)]
async fn a_sent_mark_refused_twice_waits_twice_as_long_the_second_time() {
    let rig = Rig::new();
    let row = rig.seed(reply(STANDUP, NOW));
    let store = Store::open(&rig.h.db).unwrap();
    store.conn().execute_batch(&refuse_sent_twice()).unwrap();
    // The pass fails before it writes any events, so no read again clears the sent row.
    let down = ProviderError::transient("Google Calendar is unavailable");
    rig.h.mock.fail_next(CalendarCall::Calendars, down);
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    board.until(1, passed(1)).await;

    let sent = rig.row(row).expect("the sent row is kept");
    let idle = seconds(MIN_IDLE);
    assert_eq!(rig.h.mock.responds().len(), 1, "answered once");
    assert_eq!(sent.state, CalendarOutboxState::Sent);
    assert_eq!(sent.sent_at, Some(NOW + 3 * idle), "an idle wait, then two");
    running.stop().await;
}

/// Once a row is marked sent, a pending row whose due time the store cannot read.
const UNREADABLE_AFTER_SENT: &str = "CREATE TRIGGER unreadable_after_sent AFTER UPDATE OF \
    sent_at ON calendar_outbox BEGIN INSERT INTO calendar_outbox (account_id, kind, \
    calendar_remote, event_id, event_remote, label, payload, not_before, expires_at, \
    client_token, created_at) VALUES (NEW.account_id, 'respond', NEW.calendar_remote, 2, \
    'unreadable', 'unreadable', '{}', 'soon', NEW.sent_at + 3600, 'unreadable', \
    NEW.sent_at); END;";
/// The store reads its outbox again.
const READABLE: &str = "DROP TRIGGER unreadable_after_sent; \
    DELETE FROM calendar_outbox WHERE client_token = 'unreadable';";

/// An outbox the task cannot read after a send is read again an idle wait later, not at the
/// next poll.
#[tokio::test(start_paused = true)]
async fn an_outbox_unreadable_after_a_send_is_read_again_one_idle_wait_later() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, invitation(REVIEW));
    rig.seed(reply(STANDUP, NOW));
    let store = Store::open(&rig.h.db).unwrap();
    store.conn().execute_batch(UNREADABLE_AFTER_SENT).unwrap();
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();
    board.until(1, passed(1)).await;

    store.conn().execute_batch(READABLE).unwrap();
    rig.seed(reply(REVIEW, rig.now()));
    let (at, _) = board.until(1, |c| c.writes.sending == 1).await;

    assert_eq!(at - rig.start, MAX_IDLE, "read again an idle wait later");
    running.stop().await;
}
