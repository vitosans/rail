//! The doubt on a new event: a try that ended without Rail learning the provider's answer
//! marks a create row `landed = 'maybe'` with the time it ended, a restart marks a create it
//! finds sending, and nothing clears the mark. Refusals, releases for a login and expiry keep
//! the value the row had; a retry keeps it and clears the create's first claim. Other kinds
//! are never marked.

use super::Store;
use super::calendar_events_tests::store_with_two_calendars;
use super::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxWrite};
use super::calendar_outbox_claim_tests::{answer, claimed_id, column, enqueue, write};
use super::calendar_outbox_event_tests::{create, draft, half_hour, key, retitled, update};
use super::calendar_tests::NOW;
use super::outbox::{Failure, MAX_ATTEMPTS};
use crate::calendar::change::ChangeScope;

/// Seven days, in seconds: past it a queued change expires.
const WEEK: i64 = 7 * 24 * 60 * 60;
/// When the sender settles a try in these tests.
const SETTLED: i64 = NOW + 5;
/// The backoff a transient refusal waits.
const MINUTE: i64 = 60;
const EXPIRED: &str = "Not sent within 7 days, so Rail did not send it late. Retry to send it now.";
const UNCONFIRMED: &str = "Tried but not confirmed within 7 days, so Rail did not try again. \
    The earlier try may have reached the calendar. Retry to check and send it.";

/// A store with account 1's new event queued now, and the event's row.
fn queued_create() -> (Store, i64) {
    let (mut store, _) = store_with_two_calendars();
    let id = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    (store, id)
}

/// A store with account 1's title change to occurrence `e1` queued now, and its row.
fn queued_update() -> (Store, i64) {
    let (mut store, _) = store_with_two_calendars();
    let changes = retitled("Planning", "Budget sync");
    let id = enqueue(
        &mut store,
        update("t1", ("e1", None), ChangeScope::One, changes),
    );
    (store, id)
}

/// Claim row `id` at `at`, as the sender does before it sends.
fn claimed(store: &mut Store, id: i64, at: i64) {
    assert_eq!(claimed_id(store, at), Some(id), "the row is claimed");
}

fn busy(retry_at: i64) -> Failure {
    Failure::Transient {
        error: "busy".into(),
        retry_at,
    }
}

fn refused() -> Failure {
    Failure::Permanent("refused".into())
}

/// Settle row `id` with `failure` at `at`, in doubt or not.
fn fail(store: &mut Store, id: i64, failure: Failure, doubt: bool, at: i64) {
    let fail = CalendarOutboxWrite::Fail {
        id,
        failure,
        found: None,
        doubt,
    };
    assert!(matches!(
        write(store, fail, at),
        CalendarOutboxOutcome::Failed { .. }
    ));
}

/// Release row `id` for a login at `at`, in doubt or not.
fn release(store: &mut Store, id: i64, doubt: bool, at: i64) {
    let release = CalendarOutboxWrite::Release {
        id,
        found: None,
        doubt,
    };
    write(store, release, at);
}

fn landed(store: &Store, id: i64) -> Option<String> {
    column(store, id, "landed")
}

fn doubt_at(store: &Store, id: i64) -> Option<i64> {
    column(store, id, "doubt_at")
}

fn row(store: &Store, id: i64) -> CalendarOutboxRow {
    let rows = store.calendar_writes(&[1]).unwrap();
    rows.into_iter().find(|row| row.id == id).expect("the row")
}

/// Row `id` claimed and refused for a while, in doubt, at `SETTLED`; due again a minute on.
fn doubtful_try(store: &mut Store, id: i64) {
    claimed(store, id, NOW);
    fail(store, id, busy(SETTLED + MINUTE), true, SETTLED);
}

#[test]
fn a_transient_settle_of_a_create_sets_landed_to_maybe() {
    let (mut store, id) = queued_create();

    doubtful_try(&mut store, id);

    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
}

#[test]
fn a_transient_settle_of_a_create_records_doubt_at() {
    let (mut store, id) = queued_create();

    doubtful_try(&mut store, id);

    assert_eq!(doubt_at(&store, id), Some(SETTLED));
}

#[test]
fn recovering_an_in_flight_create_sets_maybe() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);

    write(
        &mut store,
        CalendarOutboxWrite::Recover { account_id: 1 },
        SETTLED,
    );

    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(doubt_at(&store, id), Some(SETTLED));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
}

#[test]
fn a_first_try_400_leaves_it_null() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);

    fail(&mut store, id, refused(), false, SETTLED);

    assert_eq!((landed(&store, id), doubt_at(&store, id)), (None, None));
    assert_eq!(column::<String>(&store, id, "state"), "failed");
}

#[test]
fn a_400_after_a_doubtful_try_keeps_maybe() {
    let (mut store, id) = queued_create();
    doubtful_try(&mut store, id);
    claimed(&mut store, id, SETTLED + MINUTE);

    fail(&mut store, id, refused(), false, SETTLED + MINUTE + 5);

    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(
        doubt_at(&store, id),
        Some(SETTLED),
        "the doubtful try's end"
    );
    assert_eq!(column::<String>(&store, id, "state"), "failed");
}

#[test]
fn a_needs_auth_release_leaves_it_null() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);

    release(&mut store, id, false, SETTLED);

    assert_eq!((landed(&store, id), doubt_at(&store, id)), (None, None));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
}

#[test]
fn a_needs_auth_release_after_a_taken_id_sets_maybe() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);

    release(&mut store, id, true, SETTLED);

    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(doubt_at(&store, id), Some(SETTLED));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
}

#[test]
fn an_unsendable_create_leaves_it_null() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);
    let unsendable = Failure::Permanent("This queued change names no event".into());

    fail(&mut store, id, unsendable, false, SETTLED);

    assert_eq!((landed(&store, id), doubt_at(&store, id)), (None, None));
}

#[test]
fn an_expired_tried_create_keeps_its_landed_value() {
    let (mut store, id) = queued_create();
    doubtful_try(&mut store, id);

    assert_eq!(
        claimed_id(&mut store, NOW + WEEK),
        None,
        "it expires instead"
    );

    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(doubt_at(&store, id), Some(SETTLED));
}

#[test]
fn an_expired_never_claimed_create_keeps_null() {
    let (mut store, id) = queued_create();

    assert_eq!(
        claimed_id(&mut store, NOW + WEEK),
        None,
        "it expires instead"
    );

    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert_eq!((landed(&store, id), doubt_at(&store, id)), (None, None));
    assert_eq!(column::<String>(&store, id, "last_error"), EXPIRED);
}

/// A release for a login reached no event, so the create, claimed once, still says it was not
/// sent.
#[test]
fn an_expired_create_not_in_doubt_gets_the_plain_expired_words_even_after_a_login_release() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);
    release(&mut store, id, false, SETTLED);

    assert_eq!(
        claimed_id(&mut store, NOW + WEEK),
        None,
        "it expires instead"
    );

    assert_eq!(column::<String>(&store, id, "last_error"), EXPIRED);
    assert_eq!(landed(&store, id), None);
}

#[test]
fn an_expired_create_in_doubt_keeps_the_unconfirmed_words() {
    let (mut store, id) = queued_create();
    doubtful_try(&mut store, id);

    assert_eq!(
        claimed_id(&mut store, NOW + WEEK),
        None,
        "it expires instead"
    );

    assert_eq!(column::<String>(&store, id, "last_error"), UNCONFIRMED);
}

/// The row's attempts set by hand to one short of giving up.
fn one_attempt_left(store: &Store, id: i64) {
    let left = i64::from(MAX_ATTEMPTS) - 1;
    store
        .conn()
        .execute(
            "UPDATE calendar_outbox SET attempts = ?2 WHERE id = ?1",
            rusqlite::params![id, left],
        )
        .unwrap();
}

#[test]
fn giving_up_at_attempt_20_keeps_landed() {
    let (mut store, id) = queued_create();
    doubtful_try(&mut store, id);
    one_attempt_left(&store, id);
    claimed(&mut store, id, SETTLED + MINUTE);

    fail(
        &mut store,
        id,
        busy(NOW + WEEK),
        false,
        SETTLED + MINUTE + 5,
    );

    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(doubt_at(&store, id), Some(SETTLED));
}

/// A retry is the one write that clears a create's first claim: the claim after it carries
/// none, which tells the sender the user asked for it again.
#[test]
fn retry_keeps_landed_and_create_key() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);
    fail(&mut store, id, refused(), true, SETTLED);
    let again = CalendarOutboxWrite::Retry {
        id,
        client_token: "t1".into(),
    };

    let retried = write(&mut store, again, SETTLED + MINUTE);

    assert_eq!(retried, CalendarOutboxOutcome::Retried(true));
    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
    assert_eq!(
        column::<Option<String>>(&store, id, "create_key"),
        Some(key(1))
    );
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), None);
    let read = row(&store, id);
    assert_eq!((read.in_doubt, read.inflight_at), (true, None));
}

#[test]
fn retry_keeps_the_first_claim_of_an_update() {
    let (mut store, id) = queued_update();
    claimed(&mut store, id, NOW);
    fail(&mut store, id, refused(), false, SETTLED);
    let again = CalendarOutboxWrite::Retry {
        id,
        client_token: "t1".into(),
    };

    write(&mut store, again, SETTLED + MINUTE);

    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
}

#[test]
fn a_permanent_failure_in_doubt_marks_a_create_in_doubt() {
    let (mut store, id) = queued_create();
    claimed(&mut store, id, NOW);

    fail(&mut store, id, refused(), true, SETTLED);

    let read = row(&store, id);
    assert_eq!((read.state.as_str(), read.in_doubt), ("failed", true));
    assert_eq!(doubt_at(&store, id), Some(SETTLED));
}

#[test]
fn giving_up_in_doubt_marks_a_create_in_doubt() {
    let (mut store, id) = queued_create();
    one_attempt_left(&store, id);
    claimed(&mut store, id, NOW);

    fail(&mut store, id, busy(NOW + WEEK), true, SETTLED);

    let read = row(&store, id);
    assert_eq!((read.state.as_str(), read.in_doubt), ("failed", true));
    assert_eq!(landed(&store, id).as_deref(), Some("maybe"));
}

/// Only a create can be in doubt: the store's check refuses the columns on any other kind,
/// so a settle in doubt of a change writes neither.
#[test]
fn a_doubtful_settle_of_an_update_writes_neither_column() {
    let (mut store, id) = queued_update();
    claimed(&mut store, id, NOW);
    fail(&mut store, id, busy(SETTLED + MINUTE), true, SETTLED);
    claimed(&mut store, id, SETTLED + MINUTE);
    release(&mut store, id, true, SETTLED + MINUTE + 1);
    claimed(&mut store, id, SETTLED + MINUTE + 2);

    fail(&mut store, id, refused(), true, SETTLED + MINUTE + 3);

    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert_eq!((landed(&store, id), doubt_at(&store, id)), (None, None));
    assert!(!row(&store, id).in_doubt);
}

#[test]
fn recovering_an_inflight_answer_leaves_it_null() {
    let (mut store, _) = store_with_two_calendars();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    claimed(&mut store, id, NOW);

    write(
        &mut store,
        CalendarOutboxWrite::Recover { account_id: 1 },
        SETTLED,
    );

    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!((landed(&store, id), doubt_at(&store, id)), (None, None));
}

/// A row's `Debug` names its create key, as it names its event, and whether it is in doubt.
#[test]
fn debug_of_a_create_and_its_row_shows_the_key_and_the_doubt() {
    let (mut store, id) = queued_create();
    let new = create("t2", &key(2), draft(half_hour(NOW)));
    doubtful_try(&mut store, id);

    let shown = format!("{new:?} {:?}", row(&store, id));

    let key_two = format!("create_key: Some(\"{}\")", key(2));
    let key_one = format!("create_key: Some(\"{}\")", key(1));
    for said in [key_two.as_str(), key_one.as_str(), "in_doubt: true"] {
        assert!(shown.contains(said), "{said} in {shown}");
    }
}
