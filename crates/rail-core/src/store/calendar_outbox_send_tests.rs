//! The calendar outbox's answers from a send: sent, a transient or permanent failure, a
//! release for a login, and the restart's recover. A row's first claim (`inflight_at`) stays
//! through all of them.

use super::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxState, CalendarOutboxWrite};
use super::calendar_outbox_claim_tests::{answer, claim, claimed_id, column, enqueue, write};
use super::calendar_tests::{NOW, store_with_two_accounts};
use super::outbox::{Failure, MAX_ATTEMPTS};
use crate::sync::manager::retry_delay;

fn transient(retry_at: i64) -> Failure {
    Failure::Transient {
        error: "timeout".into(),
        retry_at,
    }
}

fn fail(store: &mut super::Store, id: i64, failure: Failure, now: i64) -> (bool, i64) {
    match write(store, CalendarOutboxWrite::Fail { id, failure }, now) {
        CalendarOutboxOutcome::Failed {
            gave_up,
            row: Some(row),
        } => (gave_up, row.attempts.into()),
        other => panic!("a fail answers with the row, not {other:?}"),
    }
}

#[test]
fn a_sent_row_is_kept_as_sent_and_frees_the_next_row_of_its_occurrence() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", None));
    let second = enqueue(&mut store, answer("t2", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    fail(&mut store, first, transient(NOW), NOW);
    assert_eq!(claimed_id(&mut store, NOW + 1), Some(first));
    let done = write(&mut store, CalendarOutboxWrite::Sent { id: first }, NOW + 5);
    assert_eq!(done, CalendarOutboxOutcome::Done);
    assert_eq!(column::<String>(&store, first, "state"), "sent");
    assert_eq!(
        column::<Option<i64>>(&store, first, "sent_at"),
        Some(NOW + 5)
    );
    assert_eq!(column::<Option<String>>(&store, first, "last_error"), None);
    assert_eq!(
        column::<Option<i64>>(&store, first, "inflight_at"),
        Some(NOW)
    );
    assert_eq!(claimed_id(&mut store, NOW + 5), Some(second));
}

/// The sender passes `retry_delay` of the attempt it counts; the first is a minute.
#[test]
fn a_transient_failure_queues_the_row_again_after_its_backoff() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    claim(&mut store, NOW).expect("due");
    let backoff = i64::try_from(retry_delay(1).as_secs()).unwrap();
    let (gave_up, attempts) = fail(&mut store, id, transient(NOW + backoff), NOW);
    assert!(!gave_up);
    assert_eq!(attempts, 1);
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<i64>(&store, id, "not_before"), NOW + 60);
    assert_eq!(column::<String>(&store, id, "last_error"), "timeout");
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    assert_eq!(claimed_id(&mut store, NOW + 59), None);
    assert_eq!(claimed_id(&mut store, NOW + 60), Some(id));
}

#[test]
fn the_last_attempt_gives_up() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    for attempt in 1..MAX_ATTEMPTS {
        assert_eq!(claimed_id(&mut store, NOW), Some(id), "attempt {attempt}");
        let (gave_up, attempts) = fail(&mut store, id, transient(NOW), NOW);
        assert!(!gave_up, "attempt {attempt}");
        assert_eq!(attempts, i64::from(attempt));
    }
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    let (gave_up, attempts) = fail(&mut store, id, transient(NOW), NOW);
    assert!(gave_up);
    assert_eq!(attempts, i64::from(MAX_ATTEMPTS));
    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert_eq!(
        column::<String>(&store, id, "last_error"),
        "gave up after 20 attempts: timeout"
    );
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    assert_eq!(claimed_id(&mut store, NOW), None);
}

#[test]
fn a_permanent_failure_fails_at_once_and_frees_the_next_row_of_its_occurrence() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", None));
    let second = enqueue(&mut store, answer("t2", "e1", None));
    claim(&mut store, NOW).expect("due");
    let refused = Failure::Permanent("Google Calendar refused the change".into());
    let (gave_up, attempts) = fail(&mut store, first, refused, NOW);
    assert!(gave_up);
    assert_eq!(attempts, 1);
    assert_eq!(column::<String>(&store, first, "state"), "failed");
    assert_eq!(
        column::<String>(&store, first, "last_error"),
        "Google Calendar refused the change"
    );
    assert_eq!(
        column::<Option<i64>>(&store, first, "inflight_at"),
        Some(NOW)
    );
    assert_eq!(claimed_id(&mut store, NOW), Some(second));
}

#[test]
fn a_failure_of_a_row_that_is_gone_answers_with_no_row() {
    let mut store = store_with_two_accounts();
    let outcome = write(
        &mut store,
        CalendarOutboxWrite::Fail {
            id: 99,
            failure: transient(NOW),
        },
        NOW,
    );
    assert_eq!(
        outcome,
        CalendarOutboxOutcome::Failed {
            gave_up: false,
            row: None
        }
    );
}

#[test]
fn a_released_row_counts_no_attempt_and_keeps_its_first_claim() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    claim(&mut store, NOW).expect("due");
    let done = write(&mut store, CalendarOutboxWrite::Release { id }, NOW + 1);
    assert_eq!(done, CalendarOutboxOutcome::Done);
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<i64>(&store, id, "attempts"), 0);
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    let again = claim(&mut store, NOW + 2).expect("claimed again");
    assert_eq!(again.inflight_at, Some(NOW), "claimed before");
}

#[test]
fn a_recovered_row_keeps_its_first_claim_so_the_next_claim_shows_it() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    let waiting = enqueue(&mut store, answer("t2", "e2", None));
    assert_eq!(claim(&mut store, NOW).map(|r| r.inflight_at), Some(None));
    let recovered = write(
        &mut store,
        CalendarOutboxWrite::Recover { account_id: 1 },
        NOW + 3,
    );
    assert_eq!(recovered, CalendarOutboxOutcome::Recovered(vec![id]));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    let row = claim(&mut store, NOW + 5).expect("claimed again");
    assert_eq!(row.id, id);
    assert_eq!(row.state, CalendarOutboxState::Inflight);
    assert_eq!(row.inflight_at, Some(NOW), "the first claim, from before");
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    assert_eq!(column::<String>(&store, waiting, "state"), "pending");
}

#[test]
fn a_recover_moves_only_its_accounts_inflight_rows() {
    let mut store = store_with_two_accounts();
    let home = super::calendar_outbox::NewCalendarWrite {
        account_id: 2,
        ..answer("t1", "e1", None)
    };
    let id = enqueue(&mut store, home);
    let claimed = write(
        &mut store,
        CalendarOutboxWrite::Claim { account_id: 2 },
        NOW,
    );
    assert!(matches!(claimed, CalendarOutboxOutcome::Claimed(Some(_))));
    let recovered = write(
        &mut store,
        CalendarOutboxWrite::Recover { account_id: 1 },
        NOW,
    );
    assert_eq!(recovered, CalendarOutboxOutcome::Recovered(Vec::new()));
    assert_eq!(column::<String>(&store, id, "state"), "inflight");
}
