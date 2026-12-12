//! The calendar outbox drawn over the stored events: a live answer shows on its event, or on
//! every occurrence of its series, and on the attendee at the account's own address; the
//! newest row marks the event; the stored rows never change.

use jiff::civil::date;

use super::Store;
use super::calendar_events_tests::{at, full, store_with_two_calendars, timed, write_events};
use super::calendar_outbox::{CalendarOutboxWrite, NewCalendarWrite};
use super::calendar_outbox_claim_tests::{answer, claimed_id, column, enqueue, write};
use super::calendar_overlay::ShownEvent;
use super::calendar_tests::{NOW, calendar, write_calendars};
use super::outbox::Failure;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, Attendee, RemoteEvent, Response, Role};
use crate::ops::{RowToken, WriteKind, WriteMark, WriteState};

/// Every event of `calendars`, with the outbox drawn over it, by remote id.
fn shown(store: &Store, calendars: &[i64]) -> Vec<ShownEvent> {
    let mut events = store
        .events_shown(
            at(NOW - 86_400),
            at(NOW + 86_400),
            date(2026, 1, 1),
            date(2027, 1, 1),
            calendars,
        )
        .unwrap();
    events.sort_by(|a, b| a.event.remote_id.cmp(&b.event.remote_id));
    events
}

/// The response and the mark each event of `calendars` shows, by remote id.
fn drawn(store: &Store, calendars: &[i64]) -> Vec<(String, Response, Option<WriteMark>)> {
    shown(store, calendars)
        .into_iter()
        .map(|e| (e.event.remote_id, e.event.my_response, e.write))
        .collect()
}

/// The mark of answer row `row`. Each test here queues its rows in a new store under the
/// tokens `t1`, `t2`, … in turn, so row N carries `tN`.
fn mark(row: i64, state: WriteState) -> WriteMark {
    WriteMark {
        row: RowToken {
            row,
            client_token: format!("t{row}"),
        },
        kind: WriteKind::Respond,
        state,
    }
}

/// Account 1's answer `given` to occurrence `event` of series `weekly`, for `scope`, queued
/// now.
fn queue(store: &mut Store, token: &str, event: &str, scope: ChangeScope, given: Answer) -> i64 {
    let new = NewCalendarWrite {
        change: CalendarChange::Respond {
            answer: given,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope,
        ..answer(token, event, Some("weekly"))
    };
    enqueue(store, new)
}

fn event_id(store: &Store, calendar_id: i64, remote: &str) -> i64 {
    store
        .conn()
        .query_row(
            "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2",
            rusqlite::params![calendar_id, remote],
            |r| r.get(0),
        )
        .unwrap()
}

fn guest(address: &str, response: Response) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role: Role::Required,
        response,
    }
}

/// The account's own address in another case than the store's: Rail compares addresses
/// without regard to ASCII case.
#[test]
fn a_pending_answer_shows_on_its_event_and_the_attendee_at_the_accounts_address() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let invited = RemoteEvent {
        attendees: vec![
            guest("dana@example.com", Response::Organizer),
            guest("W@Example.com", Response::NeedsAction),
        ],
        ..full("e1")
    };
    write_events(&mut store, primary, vec![invited]);
    let row = queue(&mut store, "t1", "e1", ChangeScope::One, Answer::Accepted);
    let expected = (
        "e1".to_string(),
        Response::Accepted,
        Some(mark(row, WriteState::Queued)),
    );
    assert_eq!(drawn(&store, &[primary]), vec![expected]);
    let id = event_id(&store, primary, "e1");
    let detail = store.event_shown(id).unwrap().expect("stored");
    assert_eq!(detail.detail.event.my_response, Response::Accepted);
    assert_eq!(detail.write, Some(mark(row, WriteState::Queued)));
    let guests = [
        guest("dana@example.com", Response::Organizer),
        guest("W@Example.com", Response::Accepted),
    ];
    assert_eq!(detail.attendees, guests);
    let stored = store.event_detail(id).unwrap().expect("stored");
    assert_eq!(stored.event.my_response, Response::NeedsAction, "unchanged");
}

/// Invited through an alias or a group: no attendee is the account's address.
#[test]
fn an_answer_through_another_address_leaves_the_attendees_as_they_are() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let guests = vec![
        guest("dana@example.com", Response::Organizer),
        guest("team@example.com", Response::NeedsAction),
    ];
    let via_group = RemoteEvent {
        attendees: guests.clone(),
        ..full("e1")
    };
    write_events(&mut store, primary, vec![via_group]);
    queue(&mut store, "t1", "e1", ChangeScope::One, Answer::Declined);
    let detail = store
        .event_shown(event_id(&store, primary, "e1"))
        .unwrap()
        .expect("stored");
    assert_eq!(detail.detail.event.my_response, Response::Declined);
    assert_eq!(detail.attendees, guests);
}

#[test]
fn a_series_answer_covers_every_occurrence_and_the_newest_row_wins() {
    let (mut store, [primary, team]) = store_with_two_calendars();
    let single = timed("e3", NOW, NOW + 60);
    let unanswered = RemoteEvent {
        my_response: Response::NeedsAction,
        ..single
    };
    write_events(
        &mut store,
        primary,
        vec![full("e1"), full("e2"), unanswered, full("e4")],
    );
    write_events(&mut store, team, vec![full("e1")]);
    let series = queue(
        &mut store,
        "t1",
        "e1",
        ChangeScope::Series,
        Answer::Accepted,
    );
    let one = queue(&mut store, "t2", "e2", ChangeScope::One, Answer::Tentative);
    let queued = WriteState::Queued;
    // Team's e1 is another calendar's occurrence of a series of the same remote id.
    assert_eq!(
        drawn(&store, &[primary, team]),
        vec![
            ("e1".into(), Response::Accepted, Some(mark(series, queued))),
            ("e1".into(), Response::NeedsAction, None),
            ("e2".into(), Response::Tentative, Some(mark(one, queued))),
            ("e3".into(), Response::NeedsAction, None),
            ("e4".into(), Response::Accepted, Some(mark(series, queued))),
        ]
    );
}

#[test]
fn another_accounts_row_on_a_calendar_of_the_same_remote_id_draws_nothing() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let home = write_calendars(&mut store, 2, vec![calendar("primary", "Home")])[0];
    write_events(&mut store, primary, vec![full("e1")]);
    write_events(&mut store, home, vec![full("e1")]);
    let row = enqueue(
        &mut store,
        NewCalendarWrite {
            account_id: 2,
            ..answer("t1", "e1", None)
        },
    );
    assert_eq!(
        drawn(&store, &[primary]),
        vec![("e1".into(), Response::NeedsAction, None)]
    );
    assert_eq!(
        drawn(&store, &[home]),
        vec![(
            "e1".into(),
            Response::Accepted,
            Some(mark(row, WriteState::Queued))
        )]
    );
}

#[test]
fn a_sending_or_sent_row_draws_its_answer_and_a_failed_row_only_marks() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(
        &mut store,
        primary,
        vec![full("e1"), full("e2"), full("e3")],
    );
    // Rows of no series, so each is claimed while the one before it is inflight.
    let sending = enqueue(&mut store, answer("t1", "e1", None));
    let sent = enqueue(&mut store, answer("t2", "e2", None));
    let failed = enqueue(&mut store, answer("t3", "e3", None));
    for id in [sending, sent, failed] {
        assert_eq!(claimed_id(&mut store, NOW), Some(id));
    }
    write(
        &mut store,
        CalendarOutboxWrite::Sent {
            id: sent,
            found: None,
        },
        NOW,
    );
    let fail = CalendarOutboxWrite::Fail {
        id: failed,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(&mut store, fail, NOW);
    assert_eq!(
        drawn(&store, &[primary]),
        vec![
            (
                "e1".into(),
                Response::Accepted,
                Some(mark(sending, WriteState::Sending))
            ),
            (
                "e2".into(),
                Response::Accepted,
                Some(mark(sent, WriteState::Sent))
            ),
            (
                "e3".into(),
                Response::NeedsAction,
                Some(mark(failed, WriteState::Failed))
            ),
        ]
    );
}

#[test]
fn an_undone_answer_shows_the_stored_state_again() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let row = queue(&mut store, "t1", "e1", ChangeScope::One, Answer::Accepted);
    let undo = CalendarOutboxWrite::Undo {
        rows: vec![RowToken {
            row,
            client_token: "t1".into(),
        }],
    };
    write(&mut store, undo, NOW + 1);
    assert_eq!(
        drawn(&store, &[primary]),
        vec![("e1".into(), Response::NeedsAction, None)]
    );
}

/// A pass that brings the event back without the answer, before the row is sent, keeps the
/// row and its drawing.
#[test]
fn a_pending_row_survives_a_pass() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let row = queue(&mut store, "t1", "e1", ChangeScope::One, Answer::Accepted);
    write_events(&mut store, primary, vec![full("e1")]);
    assert_eq!(column::<String>(&store, row, "state"), "pending");
    assert_eq!(
        drawn(&store, &[primary]),
        vec![(
            "e1".into(),
            Response::Accepted,
            Some(mark(row, WriteState::Queued))
        )]
    );
}

/// A change this build cannot read is left out: no answer and no mark. The sender fails it.
#[test]
fn a_row_whose_change_cannot_be_read_draws_nothing() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let row = queue(&mut store, "t1", "e1", ChangeScope::One, Answer::Accepted);
    store
        .conn()
        .execute(
            "UPDATE calendar_outbox SET payload = '{\"kind\":\"later\"}' WHERE id = ?1",
            [row],
        )
        .unwrap();
    assert_eq!(
        drawn(&store, &[primary]),
        vec![("e1".into(), Response::NeedsAction, None)]
    );
    let detail = store
        .event_shown(event_id(&store, primary, "e1"))
        .unwrap()
        .expect("stored");
    assert_eq!(detail.write, None);
}

#[test]
fn an_unknown_event_is_none() {
    let (store, _) = store_with_two_calendars();
    assert_eq!(store.event_shown(99).unwrap(), None);
}

/// How an answer is judged on a second try of the same request: the event without the rows
/// the first try queued, every other row still drawn over it.
#[test]
fn an_event_shown_without_some_rows_draws_only_the_others() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let older = queue(&mut store, "t1", "e1", ChangeScope::One, Answer::Tentative);
    let newer = queue(
        &mut store,
        "t2",
        "e1",
        ChangeScope::Series,
        Answer::Declined,
    );
    let id = event_id(&store, primary, "e1");
    let without = |left_out: &[i64]| store.event_shown_without(id, left_out).unwrap();
    let response = |left_out: &[i64]| without(left_out).expect("stored").detail.event.my_response;
    let marked = |left_out: &[i64]| without(left_out).expect("stored").write;
    let queued = |row| Some(mark(row, WriteState::Queued));

    assert_eq!(response(&[]), Response::Declined);
    assert_eq!(response(&[newer]), Response::Tentative);
    assert_eq!(response(&[older]), Response::Declined);
    assert_eq!(response(&[older, newer]), Response::NeedsAction);
    assert_eq!(marked(&[newer]), queued(older));
    assert_eq!(marked(&[older]), queued(newer));
    assert_eq!(marked(&[older, newer]), None);
    let guests: Vec<Response> = (without(&[newer]).expect("stored").attendees.iter())
        .map(|guest| guest.response)
        .collect();
    assert_eq!(guests, [Response::Organizer, Response::Tentative]);
    let seen = store.event_shown(id).unwrap().expect("stored");
    let drawn_newest = (seen.detail.event.my_response, seen.write);
    assert_eq!(drawn_newest, (Response::Declined, queued(newer)));
    assert_eq!(store.event_shown_without(99, &[newer]).unwrap(), None);
}
