//! New events, changes and deletions drawn over the stored events. A live change draws its new
//! values, and moves its event into or out of the span read; a live deletion hides its event
//! from a list; a live new event is drawn as a provisional event `-row` until a read stores it.
//! A failed row only marks. The stored rows never change.

use jiff::Timestamp;
use jiff::civil::{Date, date};

use super::Store;
use super::calendar_events_tests::{at, full, store_with_two_calendars, timed, write_events};
use super::calendar_outbox::{CalendarOutboxWrite, NewCalendarWrite};
use super::calendar_outbox_claim_tests::{answer, claimed_id, enqueue, write};
use super::calendar_outbox_event_tests::{
    DESCRIPTION, GUEST, PLACE, TITLE, ZONE, create, delete, draft, half_hour, key, retitled, update,
};
use super::calendar_overlay::ShownEvent;
use super::calendar_tests::NOW;
use super::outbox::Failure;
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{
    EventChanges, EventDraft, Guest, Repeat, RepeatEnd, RepeatEvery, RoleChange, TextChange,
    TimesChange,
};
use crate::calendar::model::{Attendee, EventStatus, EventTime, RemoteEvent, Response, Role};
use crate::ops::{RowToken, Untrusted, WriteKind, WriteMark, WriteState};

const HOUR: i64 = 3600;
/// Ten hours: past the span every read here asks for.
const LATER: i64 = 10 * HOUR;

/// The events of `calendars` that a read of the hour either side of `NOW` shows, by id.
fn listed(store: &Store, calendars: &[i64]) -> Vec<ShownEvent> {
    let day = |offset: i64| date_of(NOW + offset);
    let mut events = store
        .events_shown(
            at(NOW - HOUR),
            at(NOW + HOUR),
            day(-HOUR),
            day(HOUR),
            calendars,
        )
        .unwrap();
    events.sort_by_key(|shown| shown.event.id);
    events
}

fn date_of(second: i64) -> Date {
    let utc = jiff::tz::TimeZone::UTC;
    Timestamp::from_second(second)
        .unwrap()
        .to_zoned_datetime(utc)
        .date()
}

fn remotes(shown: &[ShownEvent]) -> Vec<&str> {
    shown.iter().map(|e| e.event.remote_id.as_str()).collect()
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

fn mark(row: i64, token: &str, kind: WriteKind, state: WriteState) -> WriteMark {
    WriteMark {
        row: RowToken {
            row,
            client_token: token.into(),
        },
        kind,
        state,
    }
}

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.into()),
        after: after.into(),
    }
}

fn guest(address: &str, role: Role) -> Attendee {
    Attendee {
        address: address.into(),
        name: Some(address.to_uppercase()),
        role,
        response: Response::NeedsAction,
    }
}

/// `changes` to occurrence `e1` of the weekly series, queued with `token`.
fn change_e1(store: &mut Store, token: &str, changes: EventChanges) -> i64 {
    let one = ("e1", Some("weekly"));
    enqueue(store, update(token, one, ChangeScope::One, changes))
}

/// The times of the stored `full` event moved by `by` seconds.
fn moved(by: i64) -> TimesChange {
    TimesChange {
        before: half_hour(NOW),
        after: half_hour(NOW + by),
    }
}

fn timed_in_zone(start: i64, end: i64) -> EventTime {
    EventTime::Timed {
        start: at(start),
        end: at(end),
        zone: Some(ZONE.into()),
    }
}

fn fail_now(store: &mut Store, row: i64) {
    assert_eq!(claimed_id(store, NOW), Some(row));
    let fail = CalendarOutboxWrite::Fail {
        id: row,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(store, fail, NOW);
}

#[test]
fn a_change_draws_each_field_it_changes_and_the_guests_in_the_detail() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let lee = Guest {
        address: "lee@example.com".into(),
        name: None,
        role: Role::Required,
    };
    let changes = EventChanges {
        title: Some(text("Planning", TITLE)),
        place: Some(text("Room 4", "")),
        times: Some(moved(600)),
        description: Some(text("Agenda\nfirst", "New agenda")),
        added: vec![lee],
        removed: vec![Untrusted::new("DANA@example.com".into())],
        role_changed: vec![RoleChange {
            address: Untrusted::new("w@example.com".into()),
            role: Role::Required,
        }],
        meeting: None,
    };
    let row = change_e1(&mut store, "t1", changes);

    let shown = listed(&store, &[primary]);
    let id = event_id(&store, primary, "e1");
    let detail = store.event_shown(id).unwrap().unwrap();

    assert_eq!(remotes(&shown), ["e1"]);
    let event = &shown[0].event;
    assert_eq!((event.summary.as_str(), &event.location), (TITLE, &None));
    assert_eq!(event.time, timed_in_zone(NOW + 600, NOW + 2400));
    let queued = Some(mark(row, "t1", WriteKind::Update, WriteState::Queued));
    assert_eq!(shown[0].write, queued);
    assert_eq!(detail.detail.event, *event);
    assert_eq!(detail.detail.body.as_deref(), Some("New agenda"));
    let lee = Attendee {
        name: None,
        ..guest("lee@example.com", Role::Required)
    };
    let guests = vec![guest("w@example.com", Role::Required), lee];
    assert_eq!(detail.attendees, guests);
    let stored = store.event_detail(id).unwrap().unwrap();
    assert_eq!(
        stored.event.summary, "Planning",
        "the stored event is unchanged"
    );
}

/// A guest added who is on the event already, written in another case and with another role,
/// is that guest in the new role: no second entry, and the answer the event holds stays.
#[test]
fn a_guest_added_who_is_already_on_the_event_takes_the_new_role_and_keeps_the_answer() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let again = Guest {
        address: "W@example.com".into(),
        name: None,
        role: Role::Required,
    };
    let changes = EventChanges {
        added: vec![again],
        ..EventChanges::default()
    };
    change_e1(&mut store, "t1", changes);

    let detail = store.event_shown(event_id(&store, primary, "e1"));

    let dana = Attendee {
        response: Response::Organizer,
        ..guest("dana@example.com", Role::Required)
    };
    let guests = vec![dana, guest("w@example.com", Role::Required)];
    assert_eq!(detail.unwrap().unwrap().attendees, guests);
}

#[test]
fn a_failed_change_only_marks_its_event() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let row = change_e1(&mut store, "t1", retitled("Planning", TITLE));
    fail_now(&mut store, row);

    let shown = listed(&store, &[primary]);

    assert_eq!(shown[0].event.summary, "Planning");
    let failed = Some(mark(row, "t1", WriteKind::Update, WriteState::Failed));
    assert_eq!(shown[0].write, failed);
}

/// A live change draws values no stored version holds, so the detail names no version and the
/// next change is judged field by field. A failed change, an answer or a deletion leaves the
/// stored version.
#[test]
fn a_live_change_hides_the_stored_version_and_other_rows_keep_it() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let events = ["e1", "e2", "e3", "e4"].map(full).to_vec();
    write_events(&mut store, primary, events);
    let (e2, e4) = (("e2", Some("weekly")), ("e4", Some("weekly")));
    let retitle = || retitled("Planning", TITLE);
    let failed = enqueue(&mut store, update("t1", e2, ChangeScope::One, retitle()));
    fail_now(&mut store, failed);
    change_e1(&mut store, "t2", retitle());
    enqueue(&mut store, answer("t3", "e3", Some("weekly")));
    enqueue(&mut store, delete("t4", e4, ChangeScope::One));

    let etag = |remote: &str| {
        let detail = store.event_shown(event_id(&store, primary, remote));
        detail.unwrap().unwrap().detail.etag
    };

    let stored = Some("\"1\"".to_string());
    let shown = ["e1", "e2", "e3", "e4"].map(etag);
    assert_eq!(shown, [None, stored.clone(), stored.clone(), stored]);
}

#[test]
fn two_changes_draw_in_the_order_they_were_made() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let first = EventChanges {
        title: Some(text("Planning", "First")),
        place: Some(text("Room 4", "Room 9")),
        ..EventChanges::default()
    };
    change_e1(&mut store, "t1", first);
    let second = change_e1(&mut store, "t2", retitled("First", "Second"));

    let shown = listed(&store, &[primary]);

    let event = &shown[0].event;
    let drawn = (event.summary.as_str(), event.location.as_deref());
    assert_eq!(drawn, ("Second", Some("Room 9")));
    let queued = Some(mark(second, "t2", WriteKind::Update, WriteState::Queued));
    assert_eq!(shown[0].write, queued);
}

/// The read asks for the hour either side of `NOW`: an event moved into it from later shows,
/// with its new times, and one moved out of it leaves.
#[test]
fn a_change_moving_an_event_into_the_span_shows_it_and_one_moving_it_out_hides_it() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let later = timed("e2", NOW + LATER, NOW + LATER + 1800);
    write_events(&mut store, primary, vec![full("e1"), later]);
    let out = EventChanges {
        times: Some(moved(LATER)),
        ..EventChanges::default()
    };
    change_e1(&mut store, "t1", out);
    let into = EventChanges {
        times: Some(TimesChange {
            before: half_hour(NOW + LATER),
            after: half_hour(NOW + 600),
        }),
        ..EventChanges::default()
    };
    enqueue(
        &mut store,
        update("t2", ("e2", None), ChangeScope::One, into),
    );

    let shown = listed(&store, &[primary]);

    assert_eq!(remotes(&shown), ["e2"]);
    assert_eq!(shown[0].event.time, timed_in_zone(NOW + 600, NOW + 2400));
}

#[test]
fn a_deletion_hides_its_event_from_a_list_and_the_detail_still_shows_it_marked() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1"), full("e2")]);
    let one = ("e1", Some("weekly"));
    let row = enqueue(&mut store, delete("t1", one, ChangeScope::One));

    let shown = listed(&store, &[primary]);
    let id = event_id(&store, primary, "e1");
    let detail = store.event_shown(id).unwrap().unwrap();

    assert_eq!(remotes(&shown), ["e2"]);
    assert_eq!(detail.detail.event.summary, "Planning");
    let queued = Some(mark(row, "t1", WriteKind::Delete, WriteState::Queued));
    assert_eq!(detail.write, queued);
}

#[test]
fn a_deletion_of_a_whole_series_hides_every_occurrence() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let lone = timed("e3", NOW, NOW + 600);
    write_events(&mut store, primary, vec![full("e1"), full("e2"), lone]);
    let one = ("e1", Some("weekly"));
    enqueue(&mut store, delete("t1", one, ChangeScope::Series));

    assert_eq!(remotes(&listed(&store, &[primary])), ["e3"]);
}

/// A new Google event queued now, half an hour from `start`, under key `n`.
fn queue_create(store: &mut Store, token: &str, n: u32, start: i64) -> i64 {
    enqueue(store, create(token, &key(n), draft(half_hour(start))))
}

/// A waiting new event's detail, unless the read leaves its row out, as an answer's checks do
/// for the rows they would replace.
#[test]
fn a_new_events_detail_is_left_out_with_its_row_and_only_with_it() {
    let (mut store, _) = store_with_two_calendars();
    let row = queue_create(&mut store, "t1", 1, NOW + 600);

    let shown = |left_out: &[i64]| store.event_shown_without(-row, left_out).unwrap();

    assert!(store.event_shown(-row).unwrap().is_some(), "shown");
    assert!(shown(&[row]).is_none(), "left out with its row");
    assert!(shown(&[row + 1]).is_some(), "another row left out");
}

/// A change whose times draw a later event at its stored times leaves it outside the span read.
#[test]
fn a_change_drawing_an_event_outside_the_span_at_its_stored_times_leaves_it_unlisted() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let (start, end) = (NOW + LATER, NOW + LATER + 1800);
    let later = RemoteEvent {
        time: timed_in_zone(start, end),
        ..timed("e2", start, end)
    };
    write_events(&mut store, primary, vec![later]);
    let same = EventChanges {
        times: Some(TimesChange {
            before: half_hour(start),
            after: half_hour(start),
        }),
        ..EventChanges::default()
    };
    let e2 = update("t1", ("e2", None), ChangeScope::One, same);
    enqueue(&mut store, e2);

    assert_eq!(remotes(&listed(&store, &[primary])), Vec::<&str>::new());
}

#[test]
fn a_new_event_is_drawn_as_minus_its_row_inside_the_span_and_not_outside_it() {
    let (mut store, [primary, team]) = store_with_two_calendars();
    let inside = queue_create(&mut store, "t1", 1, NOW + 600);
    queue_create(&mut store, "t2", 2, NOW + LATER);
    let graph = NewCalendarWrite {
        event_remote: None,
        ..create("t3", &key(3), draft(half_hour(NOW - 600)))
    };
    let unnamed = enqueue(&mut store, graph);

    let shown = listed(&store, &[primary]);

    let ids: Vec<i64> = shown.iter().map(|e| e.event.id).collect();
    assert_eq!(ids, [-unnamed, -inside]);
    let event = &shown[1].event;
    let place = (event.calendar_id, event.remote_id.as_str());
    assert_eq!(place, (primary, key(1).as_str()));
    let text = (event.summary.as_str(), event.location.as_deref());
    assert_eq!(text, (TITLE, Some(PLACE)));
    assert_eq!(event.time, timed_in_zone(NOW + 600, NOW + 2400));
    let state = (event.status, event.my_response);
    assert_eq!(state, (EventStatus::Confirmed, Response::Organizer));
    assert_eq!(event.organizer_address.as_deref(), Some("w@example.com"));
    let none = (&event.series_remote, &event.organizer_name, &event.join_url);
    assert_eq!(none, (&None, &None, &None));
    let queued = Some(mark(inside, "t1", WriteKind::Create, WriteState::Queued));
    assert_eq!(shown[1].write, queued);
    assert_eq!(shown[0].event.remote_id, "", "a new event with no id yet");
    assert!(
        listed(&store, &[team]).is_empty(),
        "another calendar's read draws none"
    );
}

#[test]
fn a_repeating_new_event_draws_its_first_occurrence_only() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let daily = Repeat {
        every: RepeatEvery::Daily,
        end: RepeatEnd::Never,
    };
    let repeating = EventDraft {
        repeat: Some(daily),
        ..draft(half_hour(NOW - 1800))
    };
    enqueue(&mut store, create("t1", &key(1), repeating));
    let (days, year) = (
        at(NOW + 3 * 24 * HOUR),
        (date(2026, 1, 1), date(2027, 1, 1)),
    );

    let shown = (store.events_shown(at(NOW - HOUR), days, year.0, year.1, &[primary])).unwrap();

    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].event.time, timed_in_zone(NOW - 1800, NOW));
}

#[test]
fn a_failed_new_event_draws_nothing() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let row = queue_create(&mut store, "t1", 1, NOW + 600);
    fail_now(&mut store, row);

    assert_eq!(listed(&store, &[primary]), Vec::<ShownEvent>::new());
    assert_eq!(store.event_shown(-row).unwrap(), None);
}

/// A send that landed but whose answer was lost leaves the row waiting while a pass stores
/// the event under the id the create chose: the stored event shows, once, with the mark.
#[test]
fn a_new_event_already_stored_under_its_id_shows_once_with_the_creates_mark() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let row = queue_create(&mut store, "t1", 1, NOW + 600);
    write_events(
        &mut store,
        primary,
        vec![timed(&key(1), NOW + 600, NOW + 2400)],
    );

    let shown = listed(&store, &[primary]);

    assert_eq!(shown.len(), 1);
    assert!(shown[0].event.id > 0, "the stored event");
    let queued = Some(mark(row, "t1", WriteKind::Create, WriteState::Queued));
    assert_eq!(shown[0].write, queued);
    assert_eq!(store.event_shown(-row).unwrap(), None);
}

/// A repeating new event's occurrences carry the new series' id, which is the create's.
#[test]
fn a_repeating_new_event_whose_occurrences_are_stored_draws_no_provisional_event() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let row = queue_create(&mut store, "t1", 1, NOW + 600);
    let occurrence = |remote: &str, start: i64| RemoteEvent {
        series_remote: Some(key(1)),
        ..timed(remote, start, start + 1800)
    };
    let stored = vec![
        occurrence("first", NOW + 600),
        occurrence("second", NOW + 900),
    ];
    write_events(&mut store, primary, stored);

    let shown = listed(&store, &[primary]);

    assert_eq!(remotes(&shown), ["first", "second"]);
    assert_eq!(store.event_shown(-row).unwrap(), None);
}

#[test]
fn undoing_a_waiting_new_event_removes_its_provisional_event() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let row = queue_create(&mut store, "t1", 1, NOW + 600);
    let undo = CalendarOutboxWrite::Undo {
        rows: vec![RowToken {
            row,
            client_token: "t1".into(),
        }],
    };

    write(&mut store, undo, NOW + 1);

    assert_eq!(listed(&store, &[primary]), Vec::<ShownEvent>::new());
    assert_eq!(store.event_shown(-row).unwrap(), None);
}

/// A provisional event's detail is its draft; any other id below zero is no event.
#[test]
fn the_detail_of_a_new_event_is_its_draft_and_no_other_row_has_one() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let row = queue_create(&mut store, "t1", 1, NOW + 600);
    let reply = enqueue(&mut store, answer("t2", "e1", None));

    let detail = store.event_shown(-row).unwrap().expect("its draft");

    let listed = listed(&store, &[primary]);
    assert_eq!(detail.detail.event, listed[0].event);
    let body = (detail.detail.body.as_deref(), &detail.detail.etag);
    assert_eq!(body, (Some(DESCRIPTION), &None));
    let dana = Attendee {
        address: GUEST.into(),
        name: Some("Dana Reyes".into()),
        role: Role::Required,
        response: Response::NeedsAction,
    };
    assert_eq!(detail.attendees, vec![dana]);
    let queued = Some(mark(row, "t1", WriteKind::Create, WriteState::Queued));
    assert_eq!(detail.write, queued);
    assert_eq!(store.event_shown(-reply).unwrap(), None, "an answer");
    assert_eq!(store.event_shown(-99).unwrap(), None, "no row");
    assert_eq!(store.event_shown(i64::MIN).unwrap(), None);
}
