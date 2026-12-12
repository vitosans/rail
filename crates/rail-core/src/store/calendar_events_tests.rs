//! The calendar store's events write: a pass upserts, deletes what it did not return, replaces
//! attendees and records its window, all or nothing.

use jiff::Timestamp;
use jiff::civil::{Date, date};
use rusqlite::{ErrorCode, params};

use super::calendar::{CalendarOutcome, CalendarWrite};
use super::calendar_tests::{NOW, calendar, store_with_two_accounts, write_calendars};
use super::{Store, StoreError};
use crate::calendar::model::{
    Attendee, CalendarWindow, EventStatus, EventTime, RemoteEvent, Response, Role,
};

const WINDOW_FROM: i64 = 1_780_000_000;
const WINDOW_TO: i64 = 1_800_000_000;

pub(super) fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

/// A confirmed timed event the user accepted, from `start` to `end` (Unix seconds), no guests.
pub(super) fn timed(remote: &str, start: i64, end: i64) -> RemoteEvent {
    RemoteEvent {
        remote_id: remote.into(),
        series_remote: None,
        ical_uid: None,
        etag: None,
        summary: format!("Event {remote}"),
        location: None,
        body: None,
        time: EventTime::Timed {
            start: at(start),
            end: at(end),
            zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::Accepted,
        organizer_name: None,
        organizer_address: None,
        join_url: None,
        attendees: Vec::new(),
    }
}

/// An all-day event from `start` up to `end`, which is exclusive.
pub(super) fn all_day(remote: &str, start: Date, end: Date) -> RemoteEvent {
    RemoteEvent {
        time: EventTime::AllDay { start, end },
        ..timed(remote, 0, 0)
    }
}

fn guest(address: &str, role: Role, response: Response) -> Attendee {
    Attendee {
        address: address.into(),
        name: Some(address.to_uppercase()),
        role,
        response,
    }
}

/// Every field filled in: an occurrence of a weekly meeting, with two guests.
pub(super) fn full(remote: &str) -> RemoteEvent {
    RemoteEvent {
        series_remote: Some("weekly".into()),
        ical_uid: Some("weekly@example.com".into()),
        etag: Some("\"1\"".into()),
        summary: "Planning".into(),
        location: Some("Room 4".into()),
        body: Some("Agenda\nfirst".into()),
        time: EventTime::Timed {
            start: at(NOW),
            end: at(NOW + 1800),
            zone: Some("Europe/Berlin".into()),
        },
        status: EventStatus::Tentative,
        my_response: Response::NeedsAction,
        organizer_name: Some("Dana".into()),
        organizer_address: Some("dana@example.com".into()),
        join_url: Some("https://meet.example.com/abc".into()),
        attendees: vec![
            guest("dana@example.com", Role::Required, Response::Organizer),
            guest("w@example.com", Role::Optional, Response::NeedsAction),
        ],
        ..timed(remote, 0, 0)
    }
}

fn window() -> CalendarWindow {
    CalendarWindow {
        from: at(WINDOW_FROM),
        to: at(WINDOW_TO),
    }
}

/// A store with account 1's calendars `primary` and `team`; their ids.
pub(super) fn store_with_two_calendars() -> (Store, [i64; 2]) {
    let mut store = store_with_two_accounts();
    let ids = write_calendars(
        &mut store,
        1,
        vec![calendar("primary", "Work"), calendar("team", "Team")],
    );
    (store, [ids[0], ids[1]])
}

/// Write the calendar's events for `window()` at `NOW`; how many it stored and deleted.
pub(super) fn write_events(
    store: &mut Store,
    calendar_id: i64,
    events: Vec<RemoteEvent>,
) -> (usize, usize) {
    let write = CalendarWrite::Events {
        calendar_id,
        window: window(),
        events,
    };
    let CalendarOutcome::Events { stored, deleted } = store.calendar_write(&write, NOW).unwrap()
    else {
        panic!("an events write answers with its counts");
    };
    (stored, deleted)
}

/// The calendar's events as (remote id, id), by remote id.
fn stored_events(store: &Store, calendar_id: i64) -> Vec<(String, i64)> {
    let mut stmt = store
        .conn()
        .prepare("SELECT remote_id, id FROM events WHERE calendar_id = ?1 ORDER BY remote_id")
        .unwrap();
    stmt.query_map([calendar_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn id_of(store: &Store, calendar_id: i64, remote: &str) -> i64 {
    store
        .conn()
        .query_row(
            "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2",
            params![calendar_id, remote],
            |r| r.get(0),
        )
        .unwrap()
}

const EVERY_COLUMN: [&str; 18] = [
    "remote_id",
    "series_remote",
    "ical_uid",
    "etag",
    "summary",
    "location",
    "body",
    "all_day",
    "starts_at",
    "ends_at",
    "start_date",
    "end_date",
    "time_zone",
    "status",
    "my_response",
    "organizer_name",
    "organizer_address",
    "join_url",
];

/// The event's `columns`, each as an SQL literal (`quote`), joined by spaces.
fn columns_of(store: &Store, id: i64, columns: &[&str]) -> String {
    let quoted: Vec<String> = columns.iter().map(|c| format!("quote({c})")).collect();
    let sql = format!(
        "SELECT {} FROM events WHERE id = ?1",
        quoted.join(" || ' ' || ")
    );
    store.conn().query_row(&sql, [id], |r| r.get(0)).unwrap()
}

type AttendeeColumns = (String, Option<String>, String, String);

/// The event's attendees as (address, name, role, response), in the order written.
fn attendees(store: &Store, event_id: i64) -> Vec<AttendeeColumns> {
    let mut stmt = store
        .conn()
        .prepare(
            "SELECT address, name, role, response FROM event_attendees WHERE event_id = ?1
             ORDER BY rowid",
        )
        .unwrap();
    stmt.query_map([event_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// The columns a `guest` is stored as: its name is its address in capitals.
fn guest_row(address: &str, role: &str, response: &str) -> AttendeeColumns {
    (
        address.into(),
        Some(address.to_uppercase()),
        role.into(),
        response.into(),
    )
}

#[test]
fn a_second_pass_keeps_every_id_and_updates_a_changed_event_in_place() {
    let (mut store, [cal, _]) = store_with_two_calendars();
    let b = timed("b", NOW, NOW + 60);
    assert_eq!(
        write_events(&mut store, cal, vec![full("a"), b.clone()]),
        (2, 0)
    );
    let before = stored_events(&store, cal);
    let a = id_of(&store, cal, "a");
    assert_eq!(
        columns_of(&store, a, &EVERY_COLUMN),
        "'a' 'weekly' 'weekly@example.com' '\"1\"' 'Planning' 'Room 4' 'Agenda\nfirst' 0 \
         1790000000 1790001800 NULL NULL 'Europe/Berlin' 'tentative' 'needs_action' 'Dana' \
         'dana@example.com' 'https://meet.example.com/abc'"
    );

    let moved = all_day("a", date(2026, 9, 22), date(2026, 9, 23));
    assert_eq!(write_events(&mut store, cal, vec![b, moved]), (2, 0));

    assert_eq!(stored_events(&store, cal), before, "both keep their ids");
    assert_eq!(
        columns_of(&store, a, &EVERY_COLUMN),
        "'a' NULL NULL NULL 'Event a' NULL NULL 1 NULL NULL '2026-09-22' '2026-09-23' NULL \
         'confirmed' 'accepted' NULL NULL NULL",
        "every column takes the provider's new value"
    );
}

#[test]
fn an_event_not_returned_is_deleted_inside_the_window_or_out_of_it() {
    let (mut store, [cal, team]) = store_with_two_calendars();
    let b = timed("b", NOW, NOW + 60);
    let early = timed("early", WINDOW_FROM - 7200, WINDOW_FROM - 3600);
    assert_eq!(
        write_events(&mut store, cal, vec![full("a"), b.clone(), early]),
        (3, 0)
    );
    write_events(&mut store, team, vec![full("a")]);
    let a = id_of(&store, cal, "a");

    assert_eq!(write_events(&mut store, cal, vec![b]), (1, 2));

    let remotes: Vec<String> = stored_events(&store, cal)
        .into_iter()
        .map(|(remote, _)| remote)
        .collect();
    assert_eq!(remotes, ["b"]);
    assert!(attendees(&store, a).is_empty(), "its attendees go with it");
    assert_eq!(
        stored_events(&store, team).len(),
        1,
        "another calendar's event with the same remote id stays"
    );
}

#[test]
fn a_pass_replaces_an_events_attendees() {
    let (mut store, [cal, _]) = store_with_two_calendars();
    assert_eq!(write_events(&mut store, cal, vec![full("a")]), (1, 0));
    let a = id_of(&store, cal, "a");
    assert_eq!(
        attendees(&store, a),
        [
            guest_row("dana@example.com", "required", "organizer"),
            guest_row("w@example.com", "optional", "needs_action"),
        ]
    );
    let room = Attendee {
        name: None,
        ..guest("room@example.com", Role::Resource, Response::Accepted)
    };
    let changed = RemoteEvent {
        attendees: vec![
            guest("w@example.com", Role::Optional, Response::Declined),
            room,
            guest("room@example.com", Role::Required, Response::Declined),
        ],
        ..full("a")
    };

    write_events(&mut store, cal, vec![changed]);

    let unnamed_room: AttendeeColumns = (
        "room@example.com".into(),
        None,
        "resource".into(),
        "accepted".into(),
    );
    assert_eq!(
        attendees(&store, a),
        [
            guest_row("w@example.com", "optional", "declined"),
            unnamed_room
        ],
        "the new list; an address named twice keeps its first entry"
    );
}

#[test]
fn a_pass_records_its_window_and_time_on_its_own_calendar() {
    let (mut store, [cal, team]) = store_with_two_calendars();
    assert_eq!(
        write_events(&mut store, cal, vec![timed("b", NOW, NOW + 60)]),
        (1, 0)
    );
    let windows = |store: &Store| -> Vec<_> {
        store
            .calendars(1)
            .unwrap()
            .iter()
            .map(|c| (c.id, c.window_start, c.window_end, c.synced_at))
            .collect()
    };
    assert_eq!(
        windows(&store),
        [
            (cal, Some(WINDOW_FROM), Some(WINDOW_TO), Some(NOW)),
            (team, None, None, None),
        ]
    );
    assert_eq!(write_events(&mut store, team, Vec::new()), (0, 0));
    assert_eq!(
        windows(&store)[1],
        (team, Some(WINDOW_FROM), Some(WINDOW_TO), Some(NOW)),
        "a calendar with nothing in the window was still read"
    );
}

#[test]
fn an_events_write_that_fails_before_commit_changes_nothing() {
    let (mut store, [cal, _]) = store_with_two_calendars();
    let b = timed("b", NOW, NOW + 60);
    assert_eq!(write_events(&mut store, cal, vec![full("a"), b]), (2, 0));
    let events_before = stored_events(&store, cal);
    let a = id_of(&store, cal, "a");
    let a_before = columns_of(&store, a, &EVERY_COLUMN);
    let calendars_before = store.calendars(1).unwrap();
    let renamed = RemoteEvent {
        summary: "Renamed".into(),
        attendees: Vec::new(),
        ..full("a")
    };
    let same_day = all_day("bad", date(2026, 9, 22), date(2026, 9, 22));
    let write = CalendarWrite::Events {
        calendar_id: cal,
        window: CalendarWindow {
            from: at(WINDOW_FROM + 1),
            to: at(WINDOW_TO + 1),
        },
        events: vec![renamed, same_day],
    };

    let result = store.calendar_write(&write, NOW + 60);

    assert!(
        matches!(&result, Err(StoreError::Sqlite(e))
            if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation)),
        "{result:?}"
    );
    assert_eq!(
        stored_events(&store, cal),
        events_before,
        "b is not deleted"
    );
    assert_eq!(
        columns_of(&store, a, &EVERY_COLUMN),
        a_before,
        "a is not renamed"
    );
    assert_eq!(attendees(&store, a).len(), 2, "nor are its guests replaced");
    assert_eq!(
        store.calendars(1).unwrap(),
        calendars_before,
        "nor is the window moved"
    );
}

#[test]
fn a_deleted_events_id_is_never_used_again() {
    let (mut store, [cal, _]) = store_with_two_calendars();
    let a = timed("a", NOW, NOW + 60);
    assert_eq!(
        write_events(&mut store, cal, vec![a.clone(), timed("b", NOW, NOW + 60)]),
        (2, 0)
    );
    let b = id_of(&store, cal, "b");
    let highest: i64 = store
        .conn()
        .query_row("SELECT max(id) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        b, highest,
        "b holds the highest id, the one SQLite would reuse"
    );
    write_events(&mut store, cal, vec![a.clone()]);

    write_events(&mut store, cal, vec![a, timed("c", NOW, NOW + 60)]);

    let c = id_of(&store, cal, "c");
    assert!(c > b, "c took id {c}; the deleted b had {b}");
}
