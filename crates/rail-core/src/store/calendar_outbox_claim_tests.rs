//! The calendar outbox's queue and claim: a token queues one row, and a claim takes the
//! account's oldest due row that waits for no older live row of its occurrence or series.

use super::Store;
use super::calendar::{CalendarOutcome, CalendarWrite};
use super::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxState, CalendarOutboxWrite,
    NewCalendarWrite,
};
use super::calendar_tests::{NOW, store_with_two_accounts};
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
    match write(store, CalendarOutboxWrite::Enqueue(new), NOW) {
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
