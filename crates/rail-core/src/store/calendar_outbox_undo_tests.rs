//! The calendar outbox's undo, retry and expiry, and the bound on an account's failed rows.

use super::Store;
use super::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, MAX_FAILED_WRITES};
use super::calendar_outbox_claim_tests::{answer, claim, claimed_id, column, enqueue, rows, write};
use super::calendar_outbox_event_tests::{create, draft, half_hour, key};
use super::calendar_tests::{NOW, store_with_two_accounts};
use super::outbox::Failure;
use crate::ops::RowToken;

/// Seven days, in seconds: how long a queued change may wait.
const WEEK: i64 = 7 * 24 * 60 * 60;

const EXPIRED: &str = "Not sent within 7 days, so Rail did not send it late. Retry to send it now.";

/// The error of a row that expires after a try that may have reached the provider.
const UNCONFIRMED: &str = "Tried but not confirmed within 7 days, so Rail did not try again. \
    The earlier try may have reached the calendar. Retry to check and send it.";

/// The account `answer` queues for.
const WORK: i64 = 1;

fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

fn undo(store: &mut Store, rows: Vec<RowToken>) -> CalendarOutboxOutcome {
    write(store, CalendarOutboxWrite::Undo { rows }, NOW + 1)
}

fn retry(store: &mut Store, id: i64, client_token: &str, now: i64) -> bool {
    let write_retry = CalendarOutboxWrite::Retry {
        id,
        client_token: client_token.into(),
    };
    match write(store, write_retry, now) {
        CalendarOutboxOutcome::Retried(retried) => retried,
        other => panic!("a retry answers whether it queued the row, not {other:?}"),
    }
}

/// Queue, claim and fail for good the row `token` on occurrence `event`; its id.
fn failed_row(store: &mut Store, client_token: &str, event: &str) -> i64 {
    let id = enqueue(store, answer(client_token, event, None));
    assert_eq!(claimed_id(store, NOW), Some(id));
    let refused = CalendarOutboxWrite::Fail {
        id,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(store, refused, NOW);
    id
}

#[test]
fn undo_takes_back_pending_and_failed_rows_whose_token_matches() {
    let mut store = store_with_two_accounts();
    let failed = failed_row(&mut store, "t1", "e1");
    let pending = enqueue(&mut store, answer("t2", "e2", None));
    let outcome = undo(&mut store, vec![token(pending, "t2"), token(failed, "t1")]);
    assert_eq!(
        outcome,
        CalendarOutboxOutcome::Undone {
            undone: vec![pending, failed],
            too_late: Vec::new(),
            in_doubt: Vec::new(),
        }
    );
    assert_eq!(rows(&store), 0);
}

#[test]
fn undo_of_an_inflight_or_sent_row_a_wrong_token_or_an_unknown_row_is_too_late() {
    let mut store = store_with_two_accounts();
    let sent = enqueue(&mut store, answer("t1", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(sent));
    write(
        &mut store,
        CalendarOutboxWrite::Sent {
            id: sent,
            found: None,
        },
        NOW,
    );
    let inflight = enqueue(&mut store, answer("t2", "e2", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(inflight));
    let pending = enqueue(&mut store, answer("t3", "e3", None));
    let named = vec![
        token(inflight, "t2"),
        token(sent, "t1"),
        token(pending, "t1"),
        token(99, "t9"),
    ];
    let outcome = undo(&mut store, named);
    assert_eq!(
        outcome,
        CalendarOutboxOutcome::Undone {
            undone: Vec::new(),
            too_late: vec![inflight, sent, pending, 99],
            in_doubt: Vec::new(),
        }
    );
    assert_eq!(rows(&store), 3);
}

/// A row named with the token of another pending row: neither is taken back.
#[test]
fn undo_with_another_pending_rows_token_takes_back_neither() {
    let mut store = store_with_two_accounts();
    let named = enqueue(&mut store, answer("t1", "e1", None));
    let other = enqueue(&mut store, answer("t2", "e2", None));
    let outcome = undo(&mut store, vec![token(named, "t2")]);
    assert_eq!(
        outcome,
        CalendarOutboxOutcome::Undone {
            undone: Vec::new(),
            too_late: vec![named],
            in_doubt: Vec::new(),
        }
    );
    assert!(exists(&store, named));
    assert!(exists(&store, other), "the row the token is for stays");
}

#[test]
fn a_row_named_twice_in_one_undo_is_undone_once() {
    let mut store = store_with_two_accounts();
    let pending = enqueue(&mut store, answer("t1", "e1", None));
    let outcome = undo(&mut store, vec![token(pending, "t1"), token(pending, "t1")]);
    assert_eq!(
        outcome,
        CalendarOutboxOutcome::Undone {
            undone: vec![pending],
            too_late: Vec::new(),
            in_doubt: Vec::new(),
        }
    );
}

/// Undo account 1's new event, pending again after a try that ended in doubt or not.
fn undo_of_a_tried_create(doubt: bool) -> (i64, CalendarOutboxOutcome) {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, create("t1", &key(1), draft(half_hour(NOW))));
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    let (error, retry_at) = ("busy".into(), NOW + 60);
    let failure = Failure::Transient { error, retry_at };
    let fail = CalendarOutboxWrite::Fail {
        id,
        failure,
        found: None,
        doubt,
    };
    write(&mut store, fail, NOW);
    (id, undo(&mut store, vec![token(id, "t1")]))
}

/// The undo's answer when it took back `id` alone.
fn undone_alone(id: i64, in_doubt: Vec<i64>) -> CalendarOutboxOutcome {
    let (undone, too_late) = (vec![id], Vec::new());
    CalendarOutboxOutcome::Undone {
        undone,
        too_late,
        in_doubt,
    }
}

/// The row went into doubt after a front end listed it: the undo itself says so.
#[test]
fn an_undo_of_a_create_that_went_into_doubt_after_it_was_listed_reports_it_in_doubt() {
    let (id, outcome) = undo_of_a_tried_create(true);
    assert_eq!(outcome, undone_alone(id, vec![id]));
}

#[test]
fn an_undo_of_a_create_not_in_doubt_reports_none() {
    let (id, outcome) = undo_of_a_tried_create(false);
    assert_eq!(outcome, undone_alone(id, Vec::new()));
}

#[test]
fn retry_queues_a_failed_row_again_now_with_a_new_week_to_be_sent() {
    let mut store = store_with_two_accounts();
    let id = failed_row(&mut store, "t1", "e1");
    assert!(retry(&mut store, id, "t1", NOW + 100));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<i64>(&store, id, "attempts"), 0);
    assert_eq!(column::<Option<String>>(&store, id, "last_error"), None);
    assert_eq!(column::<i64>(&store, id, "not_before"), NOW + 100);
    assert_eq!(column::<i64>(&store, id, "expires_at"), NOW + 100 + WEEK);
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    let again = claim(&mut store, NOW + 100).expect("due again");
    assert_eq!(
        again.inflight_at,
        Some(NOW),
        "a resend checks the provider first"
    );
}

#[test]
fn retry_of_a_row_that_did_not_fail_or_with_another_token_queues_nothing() {
    let mut store = store_with_two_accounts();
    let failed = failed_row(&mut store, "t1", "e1");
    let pending = enqueue(&mut store, answer("t2", "e2", None));
    assert!(!retry(&mut store, failed, "t2", NOW + 1));
    assert!(!retry(&mut store, pending, "t2", NOW + 1));
    assert!(!retry(&mut store, 99, "t1", NOW + 1));
    assert_eq!(column::<String>(&store, failed, "state"), "failed");
}

#[test]
fn a_row_is_sent_until_its_week_is_out() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW + WEEK - 1), Some(id));
}

/// The sender never sees an expired row: the claim fails it without a request and goes on to
/// the next due row.
#[test]
fn an_expired_due_row_fails_unsent_and_the_claim_goes_on_to_the_next() {
    let mut store = store_with_two_accounts();
    let expired = enqueue(&mut store, answer("t1", "e1", None));
    let queued_later = CalendarOutboxWrite::Enqueue(Box::new(answer("t2", "e2", None)));
    let CalendarOutboxOutcome::Enqueued { row: later } = write(&mut store, queued_later, NOW + 10)
    else {
        panic!("queued");
    };
    assert_eq!(claimed_id(&mut store, NOW + WEEK), Some(later));
    assert_eq!(column::<String>(&store, expired, "state"), "failed");
    assert_eq!(column::<String>(&store, expired, "last_error"), EXPIRED);
    assert_eq!(column::<i64>(&store, expired, "attempts"), 0, "never sent");
    assert_eq!(column::<Option<i64>>(&store, expired, "inflight_at"), None);
}

#[test]
fn a_claim_that_finds_only_expired_rows_answers_with_none() {
    let mut store = store_with_two_accounts();
    let expired = enqueue(&mut store, answer("t1", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW + WEEK), None);
    assert_eq!(column::<String>(&store, expired, "state"), "failed");
}

/// A row claimed at `NOW`, put back by `put_back`, and due again when its week is out; the
/// store and the row.
fn expired_after_a_claim(put_back: fn(i64) -> CalendarOutboxWrite) -> (Store, i64) {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    write(&mut store, put_back(id), NOW);
    assert_eq!(
        claimed_id(&mut store, NOW + WEEK),
        None,
        "the sender never sees it"
    );
    (store, id)
}

/// The row failed at its expiry with words that say the earlier try may have landed, with no
/// attempt counted and its first claim kept.
#[track_caller]
fn assert_unconfirmed(store: &Store, id: i64) {
    assert_eq!(column::<String>(store, id, "state"), "failed");
    assert_eq!(column::<String>(store, id, "last_error"), UNCONFIRMED);
    assert_eq!(
        column::<i64>(store, id, "attempts"),
        0,
        "no attempt counted"
    );
    assert_eq!(
        column::<Option<i64>>(store, id, "inflight_at"),
        Some(NOW),
        "its first claim stays"
    );
}

/// A row queued again on a restart may have reached the provider before it: its expiry says
/// so instead of saying it was not sent.
#[test]
fn a_recovered_row_that_expires_says_its_earlier_try_may_have_reached_the_calendar() {
    let (store, id) = expired_after_a_claim(|_| CalendarOutboxWrite::Recover { account_id: WORK });
    assert_unconfirmed(&store, id);
}

/// A row released for a login may have reached the provider before it: its expiry says so.
#[test]
fn a_released_row_that_expires_says_its_earlier_try_may_have_reached_the_calendar() {
    let (store, id) = expired_after_a_claim(|id| CalendarOutboxWrite::Release {
        id,
        found: None,
        doubt: false,
    });
    assert_unconfirmed(&store, id);
}

/// `account`'s failed row on occurrence `event`, written by hand.
fn insert_failed(store: &Store, account: i64, event: &str) -> i64 {
    store
        .conn()
        .execute(
            "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, event_id,
               event_remote, label, payload, state, not_before, expires_at, client_token,
               created_at, last_error)
             VALUES (?1, 'respond', 'primary', 7, ?2, 'Standup', '{}', 'failed', ?3, ?3, ?2, ?3,
               'refused')",
            rusqlite::params![account, event, NOW],
        )
        .unwrap();
    store.conn().last_insert_rowid()
}

pub(super) fn exists(store: &Store, id: i64) -> bool {
    let count: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM calendar_outbox WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    count == 1
}

fn failed_count(store: &Store, account: i64) -> usize {
    let count: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM calendar_outbox WHERE account_id = ?1 AND state = 'failed'",
            [account],
            |r| r.get(0),
        )
        .unwrap();
    usize::try_from(count).unwrap()
}

#[test]
fn a_failure_past_the_bound_drops_the_accounts_oldest_failed_row() {
    let mut store = store_with_two_accounts();
    let oldest = insert_failed(&store, 1, "old-0");
    for n in 1..MAX_FAILED_WRITES {
        insert_failed(&store, 1, &format!("old-{n}"));
    }
    let home = insert_failed(&store, 2, "home-0");
    let newest = failed_row(&mut store, "t1", "e1");
    assert_eq!(failed_count(&store, 1), MAX_FAILED_WRITES);
    assert_eq!(failed_count(&store, 1), 200, "the bound is 200 rows");
    assert!(!exists(&store, oldest), "the oldest failed row went");
    assert_eq!(column::<String>(&store, newest, "state"), "failed");
    assert_eq!(column::<String>(&store, home, "state"), "failed");
    assert_eq!(failed_count(&store, 2), 1);
}

#[test]
fn the_row_that_just_failed_is_kept_even_when_it_is_the_oldest() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    let oldest_other = insert_failed(&store, 1, "old-0");
    for n in 1..MAX_FAILED_WRITES {
        insert_failed(&store, 1, &format!("old-{n}"));
    }
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    let refused = CalendarOutboxWrite::Fail {
        id,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(&mut store, refused, NOW);
    assert_eq!(failed_count(&store, 1), MAX_FAILED_WRITES);
    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert!(!exists(&store, oldest_other), "the oldest other went");
}
