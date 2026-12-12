//! What the calendar outbox reads without writing: the depth by state, when the next row falls
//! due, and the rows of the accounts asked for. Also, in one place, that each outbox write
//! answers with its own outcome.

use super::Store;
use super::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxState, CalendarOutboxWrite, NewCalendarWrite,
};
use super::calendar_outbox_claim_tests::{answer, claimed_id, enqueue, write};
use super::calendar_tests::{NOW, store_with_two_accounts};
use super::outbox::Failure;
use crate::calendar::change::ChangeScope;
use crate::ops::{CalendarQueueDepth, RowToken};

/// Seven days, in seconds: how long a queued change may wait.
const WEEK: i64 = 7 * 24 * 60 * 60;

/// Account 1's acceptance of `event`, queued with `token`, due at `not_before`.
fn due_at(token: &str, event: &str, not_before: i64) -> NewCalendarWrite {
    NewCalendarWrite {
        not_before,
        ..answer(token, event, None)
    }
}

fn depth(store: &Store, account: i64) -> CalendarQueueDepth {
    store.calendar_queue_depth(account).unwrap()
}

fn next_due(store: &Store, account: i64) -> Option<i64> {
    store.calendar_next_due(account).unwrap()
}

/// Claim account 1's next row at `NOW` and settle it with `write`, built from its id.
fn claim_and(store: &mut Store, settle: impl FnOnce(i64) -> CalendarOutboxWrite) -> i64 {
    let id = claimed_id(store, NOW).expect("a due row");
    write(store, settle(id), NOW);
    id
}

/// Row `id` failed for good, with no doubt about it.
fn refused(id: i64) -> CalendarOutboxWrite {
    CalendarOutboxWrite::Fail {
        id,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    }
}

/// Account 1 with a row in each state, in id order: sent, failed, inflight, pending.
fn one_row_in_each_state(store: &mut Store) -> [i64; 4] {
    for (token, event) in [("t1", "e1"), ("t2", "e2"), ("t3", "e3"), ("t4", "e4")] {
        enqueue(store, answer(token, event, None));
    }
    let sent = claim_and(store, |id| CalendarOutboxWrite::Sent { id, found: None });
    let failed = claim_and(store, refused);
    let inflight = claimed_id(store, NOW).expect("a due row");
    [sent, failed, inflight, inflight + 1]
}

#[test]
fn the_depth_counts_each_state_and_a_sent_row_nowhere() {
    let mut store = store_with_two_accounts();
    assert_eq!(depth(&store, 1), CalendarQueueDepth::default());
    one_row_in_each_state(&mut store);
    let home = NewCalendarWrite {
        account_id: 2,
        ..answer("h1", "e1", None)
    };
    enqueue(&mut store, home);

    let expected = CalendarQueueDepth {
        queued: 1,
        sending: 1,
        failed: 1,
    };
    assert_eq!(depth(&store, 1), expected);
    let home_only = CalendarQueueDepth {
        queued: 1,
        ..CalendarQueueDepth::default()
    };
    assert_eq!(depth(&store, 2), home_only);
}

#[test]
fn the_next_due_time_is_the_earliest_pending_row_of_the_account() {
    let mut store = store_with_two_accounts();
    assert_eq!(next_due(&store, 1), None);
    enqueue(&mut store, due_at("t1", "e1", NOW + 100));
    enqueue(&mut store, due_at("t2", "e2", NOW + 50));
    let home = NewCalendarWrite {
        account_id: 2,
        ..due_at("h1", "e3", NOW + 10)
    };
    enqueue(&mut store, home);

    assert_eq!(next_due(&store, 1), Some(NOW + 50));
    assert_eq!(next_due(&store, 2), Some(NOW + 10));
    assert_eq!(claimed_id(&mut store, NOW + 49), None, "the claim agrees");
    assert!(claimed_id(&mut store, NOW + 50).is_some());
    assert_eq!(next_due(&store, 1), Some(NOW + 100));
}

#[test]
fn a_row_held_by_an_older_live_row_of_its_occurrence_is_left_out() {
    let mut store = store_with_two_accounts();
    let older = enqueue(&mut store, due_at("t1", "e1", NOW + 100));
    enqueue(&mut store, due_at("t2", "e1", NOW));

    assert_eq!(
        next_due(&store, 1),
        Some(NOW + 100),
        "held by a pending row"
    );
    assert_eq!(claimed_id(&mut store, NOW), None, "the claim agrees");
    assert_eq!(claimed_id(&mut store, NOW + 100), Some(older));
    assert_eq!(next_due(&store, 1), None, "held by an inflight row");
    assert_eq!(claimed_id(&mut store, NOW + 100), None, "the claim agrees");
}

#[test]
fn a_row_held_by_its_series_is_left_out_and_other_rows_are_not() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", Some("weekly")));
    let whole_series = NewCalendarWrite {
        scope: ChangeScope::Series,
        not_before: NOW - 10,
        ..answer("t2", "e2", Some("weekly"))
    };
    enqueue(&mut store, whole_series);
    enqueue(&mut store, due_at("t3", "e3", NOW + 5));

    assert_eq!(next_due(&store, 1), Some(NOW), "the series row waits");
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    assert_eq!(next_due(&store, 1), Some(NOW + 5));
    assert_eq!(claimed_id(&mut store, NOW), None, "the claim agrees");
}

#[test]
fn another_accounts_older_row_holds_nothing_and_a_create_is_never_held() {
    let mut store = store_with_two_accounts();
    let home = NewCalendarWrite {
        account_id: 2,
        ..answer("h1", "e1", None)
    };
    enqueue(&mut store, home);
    enqueue(&mut store, due_at("t1", "e1", NOW + 100));
    assert_eq!(next_due(&store, 1), Some(NOW + 100));
    store
        .conn()
        .execute(
            "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, event_remote,
               label, payload, not_before, expires_at, client_token, created_at)
             VALUES (1, 'create', 'primary', 'e1', 'Lunch', '{}', ?1, ?2, 't2', ?1)",
            [NOW + 20, NOW + WEEK],
        )
        .unwrap();
    let create = store.conn().last_insert_rowid();

    assert_eq!(next_due(&store, 1), Some(NOW + 20));
    assert_eq!(claimed_id(&mut store, NOW + 20), Some(create), "agrees");
}

#[test]
fn an_expired_row_counts_as_due_since_a_claim_fails_it() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    let later = NOW + WEEK;

    assert_eq!(next_due(&store, 1), Some(NOW));
    assert_eq!(claimed_id(&mut store, later), None);
    assert_eq!(next_due(&store, 1), None);
    let failed = CalendarQueueDepth {
        failed: 1,
        ..CalendarQueueDepth::default()
    };
    assert_eq!(depth(&store, 1), failed, "row {id}");
}

#[test]
fn the_list_holds_every_state_in_id_order_for_the_accounts_asked_only() {
    let mut store = store_with_two_accounts();
    let home = NewCalendarWrite {
        account_id: 2,
        ..answer("h1", "e1", None)
    };
    let home_id = enqueue(&mut store, home);
    let ids = one_row_in_each_state(&mut store);

    let work = store.calendar_writes(&[1]).unwrap();
    let listed: Vec<(i64, CalendarOutboxState)> =
        work.iter().map(|row| (row.id, row.state)).collect();
    let states = [
        CalendarOutboxState::Sent,
        CalendarOutboxState::Failed,
        CalendarOutboxState::Inflight,
        CalendarOutboxState::Pending,
    ];
    assert_eq!(listed, ids.into_iter().zip(states).collect::<Vec<_>>());
    let both: Vec<i64> = store
        .calendar_writes(&[2, 1])
        .unwrap()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(both, [home_id, ids[0], ids[1], ids[2], ids[3]]);
    assert_eq!(store.calendar_writes(&[]).unwrap(), []);
}

#[test]
fn a_row_whose_change_does_not_parse_is_listed_without_it() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    store
        .conn()
        .execute(
            "UPDATE calendar_outbox SET payload = '{\"kind\":\"teleport\"}' WHERE id = ?1",
            [id],
        )
        .unwrap();

    let listed = store.calendar_writes(&[1]).unwrap();

    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].id, listed[0].change.clone()), (id, None));
    assert_eq!(listed[0].label, "Standup");
}

/// The outcome variant's name, so a mismatch reads plainly.
fn variant(outcome: &CalendarOutboxOutcome) -> &'static str {
    match outcome {
        CalendarOutboxOutcome::Enqueued { .. } => "Enqueued",
        CalendarOutboxOutcome::Claimed(_) => "Claimed",
        CalendarOutboxOutcome::Done => "Done",
        CalendarOutboxOutcome::Failed { .. } => "Failed",
        CalendarOutboxOutcome::Recovered(_) => "Recovered",
        CalendarOutboxOutcome::Undone { .. } => "Undone",
        CalendarOutboxOutcome::Retried(_) => "Retried",
        CalendarOutboxOutcome::Replaced(_) => "Replaced",
    }
}

#[test]
fn each_outbox_write_answers_with_its_own_outcome() {
    let mut store = store_with_two_accounts();
    let token = |row: i64, client_token: &str| RowToken {
        row,
        client_token: client_token.into(),
    };
    let writes = [
        (
            CalendarOutboxWrite::Enqueue(Box::new(answer("t1", "e1", None))),
            "Enqueued",
        ),
        (CalendarOutboxWrite::Claim { account_id: 1 }, "Claimed"),
        (
            CalendarOutboxWrite::Release {
                id: 1,
                found: None,
                doubt: false,
            },
            "Done",
        ),
        (CalendarOutboxWrite::Claim { account_id: 1 }, "Claimed"),
        (CalendarOutboxWrite::Sent { id: 1, found: None }, "Done"),
        (
            CalendarOutboxWrite::Enqueue(Box::new(answer("t2", "e2", None))),
            "Enqueued",
        ),
        (CalendarOutboxWrite::Claim { account_id: 1 }, "Claimed"),
        (CalendarOutboxWrite::Recover { account_id: 1 }, "Recovered"),
        (CalendarOutboxWrite::Claim { account_id: 1 }, "Claimed"),
        (refused(2), "Failed"),
        (
            CalendarOutboxWrite::Retry {
                id: 2,
                client_token: "t2".into(),
            },
            "Retried",
        ),
        (
            CalendarOutboxWrite::Undo {
                rows: vec![token(2, "t2")],
            },
            "Undone",
        ),
    ];
    for (outbox_write, expected) in writes {
        let shown = format!("{outbox_write:?}");
        let outcome = write(&mut store, outbox_write, NOW);
        assert_eq!(variant(&outcome), expected, "{shown}");
    }
}
