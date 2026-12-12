//! The calendar outbox's queue and claim: a token queues one row, and a claim takes the
//! account's oldest due row that waits for no older live row of its occurrence or series.

use super::Store;
use super::calendar::{CalendarOutcome, CalendarWrite};
use super::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxState, CalendarOutboxWrite,
    NewCalendarWrite,
};
use super::calendar_tests::{NOW, store_with_two_accounts};
use super::outbox::Failure;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::Answer;

/// Seven days, in seconds: how long a queued change may wait.
const WEEK: i64 = 7 * 24 * 60 * 60;

/// Account 1's acceptance of occurrence `event` (of `series`, when given), queued with `token`
/// and due now.
pub(super) fn answer(token: &str, event: &str, series: Option<&str>) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id: 1,
        change: CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: "primary".into(),
        event_id: Some(7),
        event_remote: Some(event.into()),
        series_remote: series.map(Into::into),
        label: "Standup".into(),
        starts_at: Some(NOW + 3600),
        start_date: None,
        not_before: NOW,
        client_token: token.into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

/// `write` at `now`, answered with its outbox outcome.
pub(super) fn write(
    store: &mut Store,
    write: CalendarOutboxWrite,
    now: i64,
) -> CalendarOutboxOutcome {
    match store
        .calendar_write(&CalendarWrite::Outbox(write), now)
        .unwrap()
    {
        CalendarOutcome::Outbox(outcome) => *outcome,
        other => panic!("an outbox write answers with its outcome, not {other:?}"),
    }
}

/// Queue `new` at `NOW`; its row.
pub(super) fn enqueue(store: &mut Store, new: NewCalendarWrite) -> i64 {
    match write(store, CalendarOutboxWrite::Enqueue(Box::new(new)), NOW) {
        CalendarOutboxOutcome::Enqueued { row } => row,
        other => panic!("an enqueue answers with its row, not {other:?}"),
    }
}

/// Account 1's claim at `now`.
pub(super) fn claim(store: &mut Store, now: i64) -> Option<CalendarOutboxRow> {
    match write(store, CalendarOutboxWrite::Claim { account_id: 1 }, now) {
        CalendarOutboxOutcome::Claimed(row) => row,
        other => panic!("a claim answers with a row or none, not {other:?}"),
    }
}

pub(super) fn claimed_id(store: &mut Store, now: i64) -> Option<i64> {
    claim(store, now).map(|row| row.id)
}

/// A column of one row, read by hand.
pub(super) fn column<T: rusqlite::types::FromSql>(store: &Store, id: i64, name: &str) -> T {
    store
        .conn()
        .query_row(
            &format!("SELECT {name} FROM calendar_outbox WHERE id = ?1"),
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

pub(super) fn rows(store: &Store) -> i64 {
    store
        .conn()
        .query_row("SELECT count(*) FROM calendar_outbox", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn a_queued_change_is_pending_with_its_change_as_the_payload_and_a_week_to_be_sent() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", Some("weekly")));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<String>(&store, id, "kind"), "respond");
    assert_eq!(column::<String>(&store, id, "scope"), "one");
    assert_eq!(
        column::<String>(&store, id, "payload"),
        r#"{"kind":"respond","answer":"accepted","comment":null,"notify":true}"#
    );
    assert_eq!(column::<String>(&store, id, "label"), "Standup");
    assert_eq!(column::<i64>(&store, id, "created_at"), NOW);
    assert_eq!(column::<i64>(&store, id, "expires_at"), NOW + WEEK);
    assert_eq!(column::<i64>(&store, id, "attempts"), 0);
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), None);
}

#[test]
fn a_queued_answer_keeps_its_message_and_uid() {
    let mut store = store_with_two_accounts();
    let to_a_message = NewCalendarWrite {
        message_id: Some(40),
        ical_uid: Some("budget@example.com".into()),
        ..answer("t1", "e1", None)
    };
    let id = enqueue(&mut store, to_a_message);
    let row = claim(&mut store, NOW).expect("the row is due");
    assert_eq!(row.id, id);
    assert_eq!(
        (row.message_id, row.ical_uid.as_deref()),
        (Some(40), Some("budget@example.com"))
    );
}

#[test]
fn a_token_already_queued_answers_with_its_row_and_queues_nothing() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", None));
    let again = enqueue(&mut store, answer("t1", "e2", None));
    assert_eq!(again, first);
    assert_eq!(rows(&store), 1);
    assert_eq!(column::<String>(&store, first, "event_remote"), "e1");
}

#[test]
fn a_row_is_not_claimed_before_it_is_due() {
    let mut store = store_with_two_accounts();
    let later = NewCalendarWrite {
        not_before: NOW + 10,
        ..answer("t1", "e1", None)
    };
    let id = enqueue(&mut store, later);
    assert_eq!(claimed_id(&mut store, NOW + 9), None);
    assert_eq!(claimed_id(&mut store, NOW + 10), Some(id));
}

#[test]
fn the_oldest_due_row_is_claimed_first() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", None));
    let second = enqueue(&mut store, answer("t2", "e2", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    assert_eq!(claimed_id(&mut store, NOW), Some(second));
    assert_eq!(claimed_id(&mut store, NOW), None);
}

#[test]
fn a_claim_takes_only_its_accounts_rows() {
    let mut store = store_with_two_accounts();
    let home = NewCalendarWrite {
        account_id: 2,
        ..answer("t1", "e1", None)
    };
    enqueue(&mut store, home);
    assert_eq!(claimed_id(&mut store, NOW), None);
}

#[test]
fn a_claimed_row_is_inflight_with_its_change_and_records_its_first_claim() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    let row = claim(&mut store, NOW + 5).expect("the row is due");
    assert_eq!(row.state, CalendarOutboxState::Inflight);
    assert_eq!(row.change, Some(answer("t1", "e1", None).change));
    assert_eq!(row.inflight_at, None, "never claimed before this claim");
    assert_eq!(column::<String>(&store, id, "state"), "inflight");
    assert_eq!(
        column::<Option<i64>>(&store, id, "inflight_at"),
        Some(NOW + 5)
    );
}

/// A row waits while an older row of its occurrence is pending, even one not yet due, and
/// while it is inflight.
#[test]
fn a_row_waits_for_an_older_live_row_of_its_occurrence() {
    let mut store = store_with_two_accounts();
    let older = NewCalendarWrite {
        not_before: NOW + 100,
        ..answer("t1", "e1", None)
    };
    let first = enqueue(&mut store, older);
    enqueue(&mut store, answer("t2", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), None, "waits for a pending row");
    assert_eq!(claimed_id(&mut store, NOW + 100), Some(first));
    assert_eq!(
        claimed_id(&mut store, NOW + 100),
        None,
        "waits for an inflight row"
    );
}

#[test]
fn a_row_waits_for_an_older_live_row_of_its_series_and_not_for_others() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", Some("weekly")));
    let whole_series = NewCalendarWrite {
        scope: ChangeScope::Series,
        ..answer("t2", "e2", Some("weekly"))
    };
    enqueue(&mut store, whole_series);
    let other = enqueue(&mut store, answer("t3", "e3", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    assert_eq!(claimed_id(&mut store, NOW), Some(other));
    assert_eq!(claimed_id(&mut store, NOW), None);
}

/// `new`, due only at `NOW + 100`.
fn later(new: NewCalendarWrite) -> NewCalendarWrite {
    NewCalendarWrite {
        not_before: NOW + 100,
        ..new
    }
}

/// `new` for its whole series.
fn whole_series(new: NewCalendarWrite) -> NewCalendarWrite {
    NewCalendarWrite {
        scope: ChangeScope::Series,
        ..new
    }
}

/// `older` and then `newer` queued: `newer` waits while `older` is pending and while it is
/// inflight, and is claimed once `older` was sent.
fn holds_back(older: NewCalendarWrite, newer: NewCalendarWrite) {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, later(older));
    let second = enqueue(&mut store, newer);
    assert_eq!(claimed_id(&mut store, NOW), None, "waits for a pending row");
    assert_eq!(claimed_id(&mut store, NOW + 100), Some(first));
    let inflight = claimed_id(&mut store, NOW + 100);
    assert_eq!(inflight, None, "waits for an inflight row");
    let sent = CalendarOutboxWrite::Sent {
        id: first,
        found: None,
    };
    write(&mut store, sent, NOW + 100);
    assert_eq!(claimed_id(&mut store, NOW + 100), Some(second));
}

/// A send can find a series' own event, which an answer from the calendar names as its series.
#[test]
fn a_row_naming_a_series_own_event_holds_back_a_later_answer_to_that_series() {
    let found_master = answer("t1", "weekly", None);
    holds_back(
        found_master,
        whole_series(answer("t2", "e2", Some("weekly"))),
    );
}

#[test]
fn a_row_naming_a_series_holds_back_a_later_row_naming_that_series_own_event() {
    let occurrence = answer("t1", "e1", Some("weekly"));
    holds_back(occurrence, answer("t2", "weekly", None));
}

#[test]
fn a_row_naming_a_series_own_event_or_a_series_holds_back_no_other_series() {
    let mut store = store_with_two_accounts();
    enqueue(&mut store, later(answer("t1", "weekly", None)));
    enqueue(&mut store, later(answer("t2", "e1", Some("daily"))));
    let other_series = enqueue(
        &mut store,
        whole_series(answer("t3", "e2", Some("monthly"))),
    );
    let other_master = enqueue(&mut store, answer("t4", "yearly", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(other_series));
    assert_eq!(claimed_id(&mut store, NOW), Some(other_master));
    assert_eq!(claimed_id(&mut store, NOW), None);
}

/// Account 2's older pending row on the same occurrence is another account's: it holds nothing.
#[test]
fn another_accounts_older_row_on_the_same_occurrence_holds_nothing() {
    let mut store = store_with_two_accounts();
    let home = NewCalendarWrite {
        account_id: 2,
        ..answer("t1", "e1", None)
    };
    enqueue(&mut store, home);
    let work = enqueue(&mut store, answer("t2", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(work));
}

/// Account 1's acceptance of the invitation in `message`, whose UID is `uid`, with no stored
/// event found for it.
fn answer_to_message(token: &str, message: i64, uid: &str) -> NewCalendarWrite {
    NewCalendarWrite {
        event_id: None,
        event_remote: None,
        message_id: Some(message),
        ical_uid: Some(uid.into()),
        ..answer(token, "unused", None)
    }
}

#[test]
fn a_row_waits_for_an_older_live_row_of_its_message() {
    let mut store = store_with_two_accounts();
    let first = enqueue(
        &mut store,
        answer_to_message("t1", 40, "budget@example.com"),
    );
    let later = NewCalendarWrite {
        ical_uid: Some("other@example.com".into()),
        ..answer_to_message("t2", 40, "budget@example.com")
    };
    let second = enqueue(&mut store, later);
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    assert_eq!(
        claimed_id(&mut store, NOW),
        None,
        "waits for the inflight row"
    );
    let refused = CalendarOutboxWrite::Fail {
        id: first,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(&mut store, refused, NOW);
    assert_eq!(claimed_id(&mut store, NOW), Some(second));
}

/// An answer queued from an invitation names no occurrence yet, and an answer queued from the
/// calendar names one: the UID they share makes the later one wait.
#[test]
fn a_row_waits_for_an_older_live_row_of_its_uid() {
    let mut store = store_with_two_accounts();
    let first = enqueue(
        &mut store,
        answer_to_message("t1", 40, "budget@example.com"),
    );
    let from_the_calendar = NewCalendarWrite {
        ical_uid: Some("budget@example.com".into()),
        ..answer("t2", "e1", None)
    };
    enqueue(&mut store, from_the_calendar);
    let other = enqueue(&mut store, answer_to_message("t3", 41, "lunch@example.com"));
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    assert_eq!(claimed_id(&mut store, NOW), Some(other));
    assert_eq!(claimed_id(&mut store, NOW), None);
}

/// An answer to a Microsoft 365 invitation with no stored event names no UID and no event:
/// only its message keeps it in order.
#[test]
fn a_row_with_no_uid_and_no_event_waits_for_an_older_row_of_its_message() {
    let mut store = store_with_two_accounts();
    let no_uid = |token: &str, message| NewCalendarWrite {
        ical_uid: None,
        ..answer_to_message(token, message, "unused")
    };
    let first = enqueue(&mut store, no_uid("t1", 40));
    let second = enqueue(&mut store, no_uid("t2", 40));
    let other = enqueue(&mut store, no_uid("t3", 41));
    let while_inflight = [(); 3].map(|()| claimed_id(&mut store, NOW));
    let refused = CalendarOutboxWrite::Fail {
        id: first,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(&mut store, refused, NOW);
    let after_failure = claimed_id(&mut store, NOW);
    assert_eq!(
        (while_inflight, after_failure),
        ([Some(first), Some(other), None], Some(second))
    );
}

#[test]
fn a_create_waits_for_nothing() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", Some("weekly")));
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    store
        .conn()
        .execute(
            "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, event_remote,
               series_remote, label, payload, not_before, expires_at, client_token, created_at)
             VALUES (1, 'create', 'primary', 'e1', 'weekly', 'Lunch', '{}', ?1, ?2, 't2', ?1)",
            [NOW, NOW + WEEK],
        )
        .unwrap();
    let create = store.conn().last_insert_rowid();
    assert_eq!(claimed_id(&mut store, NOW), Some(create));
}
