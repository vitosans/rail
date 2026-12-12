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

/// A description read back as it was sent.
fn as_sent(text: &str) -> String {
    text.to_string()
}

/// `changes` made from version `e1`, judged against `fresh` at version `e2`.
fn judged(changes: &EventChanges, fresh: &RemoteEvent) -> FieldCheck {
    field_check(changes, Some("e1"), fresh, Some("e2"), &as_sent, false)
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

    let checked = field_check(
        &changes,
        Some("e2"),
        &elsewhere,
        Some("e2"),
        &as_sent,
        false,
    );

    assert_eq!(checked, sends(changes));
}

/// A change with no version to start from is judged field by field, never sent whole.
#[test]
fn a_change_with_no_version_is_judged_field_by_field() {
    let changes = title("Budget review", "Budget sync");

    let checked = field_check(&changes, None, &fresh(), Some("e2"), &as_sent, false);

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

    let checked = field_check(&changes, Some("e1"), &fresh(), Some("e2"), &as_sent, false);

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

/// A new description with CRLF line ends, as a command-line or MCP request may carry it, is
/// already there in a copy that holds the same text with LF line ends.
#[test]
fn a_new_description_with_crlf_is_already_there_in_a_copy_with_lf() {
    let changes = description("Agenda", "New agenda\r\nline two");
    let with_lf = RemoteEvent {
        body: Some("New agenda\nline two".into()),
        ..fresh()
    };

    assert_eq!(judged(&changes, &with_lf), FieldCheck::AlreadyThere);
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

    let checked = field_check(&changes, None, &fresh(), None, &as_sent, false);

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

/// The meeting link Microsoft 365 writes into a Teams event's description.
const JOIN: &str = "https://teams.example/join/abc";

/// The fresh copy with the description `body` and the meeting link `join_url`.
fn copy(body: &str, join_url: Option<&str>) -> RemoteEvent {
    RemoteEvent {
        body: Some(body.into()),
        join_url: join_url.map(Into::into),
        ..fresh()
    }
}

/// `changes` judged against `copy` as `judged` judges, the new description read back by
/// `read`, the copy holding a meeting when `has_meeting`.
fn judged_as(
    changes: &EventChanges,
    copy: &RemoteEvent,
    read: &dyn Fn(&str) -> String,
    has_meeting: bool,
) -> FieldCheck {
    field_check(changes, Some("e1"), copy, Some("e2"), read, has_meeting)
}

fn with_teams(changes: EventChanges) -> EventChanges {
    EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..changes
    }
}

/// A provider that sends a description in another form reads it back in that form: the copy
/// holding the read-back of the new text has it. The text the user saw is compared as stored,
/// never read back.
#[test]
fn a_copy_holding_the_providers_read_back_of_the_new_description_already_has_it() {
    let unindented = |text: &str| text.replace("\n  ", "\n");
    let changes = description("Agenda\n  old", "Plan\n  indented");

    let checked = [
        judged_as(&changes, &copy("Plan\nindented", None), &unindented, false),
        judged_as(&changes, &copy("Plan\nindented", None), &as_sent, false),
        judged_as(&changes, &copy("Agenda\nold", None), &unindented, false),
    ];

    let (there, conflict) = (FieldCheck::AlreadyThere, description_conflict());
    assert_eq!(checked, [there, conflict.clone(), conflict]);
}

fn description_conflict() -> FieldCheck {
    FieldCheck::Conflict(vec![ChangedField::Description])
}

/// Microsoft 365 writes a Teams meeting's join text after the description: a change that adds
/// the meeting the copy now has, and whose new description starts the copy's, has landed.
#[test]
fn a_description_with_the_join_text_after_it_is_there_when_the_change_added_that_meeting() {
    let changes = with_teams(description("Agenda", "New agenda"));
    let body = format!("New agenda\n\nJoin the meeting: {JOIN}");
    let landed = copy(&body, Some(JOIN));

    let checked = judged_as(&changes, &landed, &as_sent, true);

    assert_eq!(checked, sends(with_teams(EventChanges::default())));
}

/// The join text follows the description as the provider reads it back, not as it was sent.
#[test]
fn the_join_text_follows_the_providers_read_back_of_the_new_description() {
    let unindented = |text: &str| text.replace("\n  ", "\n");
    let changes = with_teams(description("Agenda", "Plan\n  indented"));
    let body = format!("Plan\nindented\n\nJoin the meeting: {JOIN}");

    let checked = judged_as(&changes, &copy(&body, Some(JOIN)), &unindented, true);

    assert_eq!(checked, sends(with_teams(EventChanges::default())));
}

/// A change that cuts lines off the description has not landed while the copy holds the old
/// description with join text after it, though that starts with the new one.
#[test]
fn a_shortened_description_is_a_conflict_while_the_copy_has_the_old_one_with_join_text() {
    let changes = with_teams(description("Agenda\nextra", "Agenda"));
    let body = format!("Agenda\nextra\n\nJoin the meeting: {JOIN}");

    let checked = judged_as(&changes, &copy(&body, Some(JOIN)), &as_sent, true);

    assert_eq!(checked, description_conflict());
}

/// The join text counts for nothing without a meeting added, a meeting on the copy, a new
/// description, a line break after it, or the copy's link: each of those is a conflict.
#[test]
fn the_join_text_is_a_conflict_without_the_meeting_the_text_the_line_break_or_the_link() {
    let new = || description("Agenda", "New agenda");
    let linked = copy(&format!("New agenda\nJoin: {JOIN}"), Some(JOIN));
    let cleared = || with_teams(description("Agenda", ""));
    let join_only = copy(&format!("Join: {JOIN}"), Some(JOIN));
    let after_a_break = copy(&format!("\nJoin: {JOIN}"), Some(JOIN));
    let shorter = with_teams(description("Notes", "Agenda"));
    let longer = copy(&format!("Agenda and more\nJoin: {JOIN}"), Some(JOIN));
    let no_link = copy(&format!("New agenda\nJoin: {JOIN}"), None);
    let link_elsewhere = copy("New agenda\nSee you there", Some(JOIN));
    let cases = [
        (new(), linked.clone(), true),
        (with_teams(new()), linked, false),
        (cleared(), join_only, true),
        (cleared(), after_a_break, true),
        (shorter, longer, true),
        (with_teams(new()), no_link, true),
        (with_teams(new()), link_elsewhere, true),
    ];

    for (n, (changes, copy, has_meeting)) in cases.iter().enumerate() {
        let checked = judged_as(changes, copy, &as_sent, *has_meeting);
        assert_eq!(checked, description_conflict(), "case {n}");
    }
}
