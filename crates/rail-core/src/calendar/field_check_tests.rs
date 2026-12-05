//! The field check: equal versions send every change; otherwise each changed field is sent
//! while the fresh copy shows what the user saw, dropped once it shows the change, and a
//! conflict when it shows anything else. Guests never conflict, and a meeting passes through.

use jiff::Timestamp;
use jiff::civil::date;

use super::event::{
    EventChanges, EventTimes, Guest, MeetingKind, RoleChange, TextChange, TimesChange,
};
use super::field_check::{ChangedField, FieldCheck, conflict_words, field_check};
use super::model::{Attendee, EventStatus, EventTime, RemoteEvent, Response, Role};
use crate::ops::Untrusted;

const ZONE: &str = "America/Los_Angeles";

/// The instant of `hour`:`minute`:`second` on 2025-10-08 in Los Angeles.
fn at(hour: i8, minute: i8, second: i8) -> i64 {
    let day = date(2025, 10, 8).at(hour, minute, second, 0);
    day.in_tz(ZONE).unwrap().timestamp().as_second()
}

fn times(start: i64, end: i64) -> EventTimes {
    EventTimes::Timed {
        starts_at: start,
        ends_at: end,
    }
}

fn guest(address: &str, role: Role) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role,
        response: Response::NeedsAction,
    }
}

/// The event as the provider holds it now: "Budget sync" in Room 4, 08:30:30 to 09:00, with
/// an agenda and two guests.
fn fresh() -> RemoteEvent {
    let instant = |second: i64| Timestamp::from_second(second).unwrap();
    RemoteEvent {
        remote_id: "e1".into(),
        series_remote: None,
        ical_uid: None,
        etag: Some("e2".into()),
        summary: "Budget sync".into(),
        location: Some("Room 4".into()),
        body: Some("Agenda".into()),
        time: EventTime::Timed {
            start: instant(at(8, 30, 30)),
            end: instant(at(9, 0, 0)),
            zone: Some(ZONE.into()),
        },
        status: EventStatus::Confirmed,
        my_response: Response::Organizer,
        organizer_name: None,
        organizer_address: Some("me@example.com".into()),
        join_url: None,
        attendees: vec![
            guest("sam@example.com", Role::Required),
            guest("dana@example.com", Role::Optional),
        ],
    }
}

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.into()),
        after: after.into(),
    }
}

fn title(before: &str, after: &str) -> EventChanges {
    EventChanges {
        title: Some(text(before, after)),
        ..EventChanges::default()
    }
}

fn place(before: &str, after: &str) -> EventChanges {
    EventChanges {
        place: Some(text(before, after)),
        ..EventChanges::default()
    }
}

fn description(before: &str, after: &str) -> EventChanges {
    EventChanges {
        description: Some(text(before, after)),
        ..EventChanges::default()
    }
}

fn moved(before: EventTimes, after: EventTimes) -> EventChanges {
    EventChanges {
        times: Some(TimesChange { before, after }),
        ..EventChanges::default()
    }
}

/// The stored times, 08:30:30 to 09:00, as the event showed them.
fn stored_times() -> EventTimes {
    times(at(8, 30, 30), at(9, 0, 0))
}

fn sends(changes: EventChanges) -> FieldCheck {
    FieldCheck::Send(Box::new(changes))
}

/// `changes` made from version `e1`, judged against `fresh` at version `e2`.
fn judged(changes: &EventChanges, fresh: &RemoteEvent) -> FieldCheck {
    field_check(changes, Some("e1"), fresh, Some("e2"))
}

/// What each of the three arms gives for one field: the fresh copy as the user saw it, as
/// changed, and as someone else changed it.
fn arms(changes: &EventChanges, elsewhere: &RemoteEvent, already: &RemoteEvent) -> [FieldCheck; 3] {
    [
        judged(changes, &fresh()),
        judged(changes, already),
        judged(changes, elsewhere),
    ]
}

#[test]
fn equal_versions_send_every_change_whatever_the_fresh_copy_shows() {
    let changes = title("Budget review", "Budget sync");
    let elsewhere = RemoteEvent {
        summary: "Renamed elsewhere".into(),
        ..fresh()
    };

    let checked = field_check(&changes, Some("e2"), &elsewhere, Some("e2"));

    assert_eq!(checked, sends(changes));
}

/// A change with no version to start from is judged field by field, never sent whole.
#[test]
fn a_change_with_no_version_is_judged_field_by_field() {
    let changes = title("Budget review", "Budget sync");

    let checked = field_check(&changes, None, &fresh(), Some("e2"));

    assert_eq!(checked, FieldCheck::AlreadyThere);
}

#[test]
fn a_title_is_sent_while_unchanged_dropped_once_there_and_a_conflict_when_changed_elsewhere() {
    let changes = title("Budget sync", "Budget review");
    let with = |summary: &str| RemoteEvent {
        summary: summary.into(),
        ..fresh()
    };

    let [unchanged, already, elsewhere] =
        arms(&changes, &with("Q4 budget"), &with("Budget review"));

    assert_eq!(unchanged, sends(changes));
    assert_eq!(already, FieldCheck::AlreadyThere);
    assert_eq!(elsewhere, FieldCheck::Conflict(vec![ChangedField::Title]));
}

/// An empty place and no place are the same, on both sides.
#[test]
fn a_place_is_judged_with_no_place_and_an_empty_one_the_same() {
    let cleared = place("Room 4", "");
    let nowhere = RemoteEvent {
        location: None,
        ..fresh()
    };
    let room = |name: &str| RemoteEvent {
        location: Some(name.into()),
        ..fresh()
    };

    let [unchanged, already, elsewhere] = arms(&cleared, &room("Room 9"), &nowhere);
    let added = place("", "Room 4");

    assert_eq!(unchanged, sends(cleared));
    assert_eq!(already, FieldCheck::AlreadyThere);
    assert_eq!(elsewhere, FieldCheck::Conflict(vec![ChangedField::Place]));
    assert_eq!(judged(&added, &nowhere), sends(added));
}

#[test]
fn times_are_judged_as_the_fresh_copy_maps_them() {
    let later = times(at(9, 0, 0), at(9, 30, 0));
    let changes = moved(stored_times(), later.clone());
    let at_times = |start: i64, end: i64| RemoteEvent {
        time: EventTime::Timed {
            start: Timestamp::from_second(start).unwrap(),
            end: Timestamp::from_second(end).unwrap(),
            zone: None,
        },
        ..fresh()
    };

    let [unchanged, already, elsewhere] = arms(
        &changes,
        &at_times(at(10, 0, 0), at(10, 30, 0)),
        &at_times(at(9, 0, 0), at(9, 30, 0)),
    );

    assert_eq!(unchanged, sends(changes));
    assert_eq!(already, FieldCheck::AlreadyThere);
    assert_eq!(elsewhere, FieldCheck::Conflict(vec![ChangedField::Time]));
}

#[test]
fn a_description_is_sent_while_unchanged_dropped_once_there_and_a_conflict_when_changed() {
    let changes = description("Agenda", "Agenda and notes");
    let body = |text: Option<&str>| RemoteEvent {
        body: text.map(Into::into),
        ..fresh()
    };

    let [unchanged, already, elsewhere] = arms(
        &changes,
        &body(Some("Other plans")),
        &body(Some("Agenda and notes")),
    );
    let cleared = description("Agenda", "");

    assert_eq!(unchanged, sends(changes));
    assert_eq!(already, FieldCheck::AlreadyThere);
    assert_eq!(
        elsewhere,
        FieldCheck::Conflict(vec![ChangedField::Description])
    );
    assert_eq!(judged(&cleared, &body(None)), FieldCheck::AlreadyThere);
}

/// A guest's answer moved the version, and the stored start has seconds: moving only the end
/// is no conflict, because the start the change keeps is the one the event showed.
#[test]
fn an_end_moved_on_an_event_whose_start_has_seconds_is_sent_after_a_guest_answered() {
    let changes = moved(stored_times(), times(at(8, 30, 30), at(9, 30, 0)));

    let checked = field_check(&changes, Some("e1"), &fresh(), Some("e2"));

    assert_eq!(checked, sends(changes));
}

/// A provider that sends a description back with CRLF line ends and a final newline still
/// shows the description the change wrote.
#[test]
fn a_description_sent_back_with_crlf_and_a_final_newline_is_already_there() {
    let changes = description("Agenda", "Agenda\nNotes");
    let with_crlf = RemoteEvent {
        body: Some("Agenda\r\nNotes\r\n".into()),
        ..fresh()
    };

    assert_eq!(judged(&changes, &with_crlf), FieldCheck::AlreadyThere);
}

fn added(address: &str, role: Role) -> Guest {
    Guest {
        address: address.into(),
        name: None,
        role,
    }
}

fn role(address: &str, role: Role) -> RoleChange {
    RoleChange {
        address: Untrusted::new(address.into()),
        role,
    }
}

/// Guests are changes to the fresh list. One already made is dropped, as is one naming a
/// guest no longer there; the rest go, and none is ever a conflict.
#[test]
fn guest_changes_already_made_or_naming_no_guest_are_dropped_and_none_conflicts() {
    let changes = EventChanges {
        added: vec![
            added("SAM@example.com", Role::Required),
            added("dana@example.com", Role::Required),
            added("lee@example.com", Role::Optional),
        ],
        removed: vec![
            Untrusted::new("gone@example.com".into()),
            Untrusted::new("Dana@Example.com".into()),
        ],
        role_changed: vec![
            role("dana@example.com", Role::Optional),
            role("away@example.com", Role::Optional),
            role("sam@example.com", Role::Optional),
        ],
        ..EventChanges::default()
    };

    let checked = judged(&changes, &fresh());

    let left = EventChanges {
        added: vec![
            added("dana@example.com", Role::Required),
            added("lee@example.com", Role::Optional),
        ],
        removed: vec![Untrusted::new("Dana@Example.com".into())],
        role_changed: vec![role("sam@example.com", Role::Optional)],
        ..EventChanges::default()
    };
    assert_eq!(checked, sends(left));
}

#[test]
fn a_meeting_asked_for_passes_through() {
    let changes = EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..title("Budget review", "Budget sync")
    };

    let checked = judged(&changes, &fresh());

    let meeting = EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };
    assert_eq!(checked, sends(meeting));
}

#[test]
fn a_change_the_fresh_copy_already_shows_in_full_is_already_there() {
    let changes = EventChanges {
        title: Some(text("Budget review", "Budget sync")),
        place: Some(text("", "Room 4")),
        description: Some(text("", "Agenda")),
        added: vec![added("sam@example.com", Role::Required)],
        removed: vec![Untrusted::new("gone@example.com".into())],
        role_changed: vec![role("dana@example.com", Role::Optional)],
        ..moved(times(at(8, 0, 0), at(8, 30, 0)), stored_times())
    };

    assert_eq!(judged(&changes, &fresh()), FieldCheck::AlreadyThere);
}

/// The three outcomes in one change: the title already there is dropped, the place still as
/// the user saw it would go, and the times changed elsewhere make a conflict on them alone.
#[test]
fn a_conflict_names_only_the_field_changed_elsewhere_beside_one_already_there_and_one_unchanged() {
    let changes = EventChanges {
        title: Some(text("Old title", "Budget sync")),
        place: Some(text("Room 4", "Room 9")),
        times: Some(TimesChange {
            before: times(at(7, 0, 0), at(7, 30, 0)),
            after: times(at(7, 30, 0), at(8, 0, 0)),
        }),
        ..EventChanges::default()
    };

    let checked = judged(&changes, &fresh());

    assert_eq!(checked, FieldCheck::Conflict(vec![ChangedField::Time]));
}

/// A change made from no version, checked against a copy that names none either, is judged
/// field by field: two missing versions are not the same version.
#[test]
fn a_check_with_no_version_on_either_side_is_judged_field_by_field() {
    let changes = title("Old title", "New title");

    let checked = field_check(&changes, None, &fresh(), None);

    assert_eq!(checked, FieldCheck::Conflict(vec![ChangedField::Title]));
}

/// A title whose two values are the same, as the fresh copy shows it, is already there: the
/// new value is checked first.
#[test]
fn a_change_to_the_value_it_already_had_is_already_there() {
    let unchanged = title("Budget sync", "Budget sync");

    assert_eq!(judged(&unchanged, &fresh()), FieldCheck::AlreadyThere);
}

#[test]
fn a_conflict_names_every_field_changed_elsewhere_in_order() {
    let changes = EventChanges {
        description: Some(text("Old agenda", "New agenda")),
        times: Some(TimesChange {
            before: times(at(7, 0, 0), at(7, 30, 0)),
            after: times(at(7, 30, 0), at(8, 0, 0)),
        }),
        place: Some(text("Room 1", "Room 2")),
        title: Some(text("Old title", "New title")),
        added: vec![added("lee@example.com", Role::Required)],
        ..EventChanges::default()
    };

    let all = [
        ChangedField::Title,
        ChangedField::Place,
        ChangedField::Time,
        ChangedField::Description,
    ];
    assert_eq!(
        judged(&changes, &fresh()),
        FieldCheck::Conflict(all.to_vec())
    );
}

#[test]
fn the_conflict_words_name_one_two_three_or_four_fields_and_the_service() {
    let (place, time, title) = (ChangedField::Place, ChangedField::Time, ChangedField::Title);
    let tail = "after you edited the event; edit it again";

    let words = [
        conflict_words(&[place], "Google Calendar"),
        conflict_words(&[place, time], "Google Calendar"),
        conflict_words(&[title, place, time], "Microsoft 365"),
        conflict_words(
            &[title, place, time, ChangedField::Description],
            "Microsoft 365",
        ),
    ];

    assert_eq!(
        words,
        [
            format!("Location changed in Google Calendar {tail}"),
            format!("Location and time changed in Google Calendar {tail}"),
            format!("Title, location and time changed in Microsoft 365 {tail}"),
            format!("Title, location, time and description changed in Microsoft 365 {tail}"),
        ]
    );
}
