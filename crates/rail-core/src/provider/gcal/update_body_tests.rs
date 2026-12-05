//! Google Calendar's body for a change to an event, as golden JSON: each field alone, cleared
//! fields as null, both switches between timed and all-day, a series and an occurrence, and the
//! guest list merged into the event's own copy.

use serde_json::{Value, json};

use super::body::update_body;
use super::body_tests::{LOS_ANGELES, at, morning, wednesday};
use crate::calendar::event::{
    EventChanges, EventTimes, Guest, MeetingKind, RoleChange, TextChange, TimesChange,
};
use crate::calendar::model::Role;
use crate::ops::calendar::UNKNOWN_ZONE;

/// The request id a test passes for a meeting.
const REQUEST: &str = "request-1";

/// A changed text field.
pub(super) fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: before.into(),
        after: after.into(),
    }
}

/// Changed times.
pub(super) fn moved(before: EventTimes, after: EventTimes) -> TimesChange {
    TimesChange { before, after }
}

/// 10:00 to 11:00 on Thursday 2025-10-09 in Los Angeles.
pub(super) fn thursday_morning() -> EventTimes {
    EventTimes::Timed {
        starts_at: at("2025-10-09T17:00:00Z"),
        ends_at: at("2025-10-09T18:00:00Z"),
    }
}

/// The event's own guest list as Google sent it: a guest who answered and wrote a note, an
/// optional one, a room, and the user.
pub(super) fn fresh() -> Value {
    json!({"attendees": [
        {"email": "Zoe@Example.com", "displayName": "Zoe Ng", "responseStatus": "accepted",
         "comment": "see you", "additionalGuests": 1},
        {"email": "adam@example.com", "optional": true, "responseStatus": "needsAction"},
        {"email": "room4@resource.example.com", "displayName": "Room 4", "resource": true,
         "responseStatus": "accepted"},
        {"email": "me@example.com", "self": true, "organizer": true, "responseStatus": "accepted"},
    ]})
}

fn body(changes: &EventChanges) -> Value {
    update_body(changes, LOS_ANGELES, &fresh(), REQUEST).unwrap()
}

#[test]
fn a_title_alone_is_sent_as_the_summary_alone() {
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };
    assert_eq!(body(&changes), json!({"summary": "Review"}));
}

#[test]
fn a_place_alone_is_sent_as_the_location_and_a_cleared_one_as_null() {
    let place = |after: &str| EventChanges {
        place: Some(text("Room 4", after)),
        ..EventChanges::default()
    };
    assert_eq!(body(&place("Room 7")), json!({"location": "Room 7"}));
    assert_eq!(body(&place("")), json!({"location": null}));
}

#[test]
fn a_description_alone_is_sent_plain_or_as_html_and_a_cleared_one_as_null() {
    let description = |after: &str| EventChanges {
        description: Some(text("Old", after)),
        ..EventChanges::default()
    };
    let sent = |after: &str| body(&description(after))["description"].clone();
    assert_eq!(sent("Bring the numbers"), json!("Bring the numbers"));
    assert_eq!(sent("x <y\nz"), json!("<span>x &lt;y<br>z</span>"));
    assert_eq!(body(&description("")), json!({"description": null}));
}

#[test]
fn timed_times_carry_the_zone_and_its_offset_and_all_day_dates_go_alone() {
    let timed = EventChanges {
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&timed),
        json!({
            "start": {"dateTime": "2025-10-09T10:00:00-07:00", "timeZone": LOS_ANGELES},
            "end": {"dateTime": "2025-10-09T11:00:00-07:00", "timeZone": LOS_ANGELES},
        })
    );
    let friday = EventTimes::AllDay {
        start_date: "2025-10-10".into(),
        end_date: "2025-10-11".into(),
    };
    let all_day = EventChanges {
        times: Some(moved(wednesday(), friday)),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&all_day),
        json!({"start": {"date": "2025-10-10"}, "end": {"date": "2025-10-11"}})
    );
}

#[test]
fn a_switch_to_all_day_clears_the_time_and_one_to_timed_clears_the_date() {
    let to_all_day = EventChanges {
        times: Some(moved(morning(), wednesday())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&to_all_day),
        json!({
            "start": {"date": "2025-10-08", "dateTime": null, "timeZone": null},
            "end": {"date": "2025-10-09", "dateTime": null, "timeZone": null},
        })
    );
    let to_timed = EventChanges {
        times: Some(moved(wednesday(), morning())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&to_timed),
        json!({
            "start": {"dateTime": "2025-10-08T08:30:00-07:00", "timeZone": LOS_ANGELES, "date": null},
            "end": {"dateTime": "2025-10-08T09:30:00-07:00", "timeZone": LOS_ANGELES, "date": null},
        })
    );
}

#[test]
fn timed_times_in_a_zone_jiff_cannot_load_are_refused_with_its_words() {
    let changes = EventChanges {
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };
    let refused = update_body(&changes, "Mars/Olympus_Mons", &fresh(), REQUEST);
    assert_eq!(refused, Err(UNKNOWN_ZONE.to_string()));
}

#[test]
fn a_meeting_asks_for_meet_under_the_request_id_it_is_given() {
    let changes = EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({"conferenceData": {"createRequest": {
            "requestId": REQUEST,
            "conferenceSolutionKey": {"type": "hangoutsMeet"},
        }}})
    );
}

/// A guest to add.
pub(super) fn guest(address: &str, name: Option<&str>, role: Role) -> Guest {
    Guest {
        address: address.into(),
        name: name.map(str::to_string),
        role,
    }
}

/// A move of the guest `address` to `role`.
pub(super) fn role(address: &str, role: Role) -> RoleChange {
    RoleChange {
        address: address.into(),
        role,
    }
}

#[test]
fn the_guest_list_keeps_each_entry_as_received_and_applies_the_changes_to_it() {
    let changes = EventChanges {
        added: vec![
            guest("ana@example.com", Some("Ana Ruiz"), Role::Optional),
            guest("ADAM@example.com", None, Role::Required),
            guest("ben@example.com", Some(" "), Role::Required),
        ],
        removed: vec![
            "zoe@example.COM".into(),
            "ROOM4@resource.example.com".into(),
        ],
        role_changed: vec![role("Room4@Resource.Example.com", Role::Optional)],
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({"attendees": [
            {"email": "adam@example.com", "responseStatus": "needsAction"},
            {"email": "room4@resource.example.com", "displayName": "Room 4", "resource": true,
             "responseStatus": "accepted"},
            {"email": "me@example.com", "self": true, "organizer": true,
             "responseStatus": "accepted"},
            {"email": "ana@example.com", "displayName": "Ana Ruiz", "optional": true},
            {"email": "ben@example.com"},
        ]})
    );
}

#[test]
fn a_role_change_sets_or_removes_optional_and_keeps_unknown_fields() {
    let changes = EventChanges {
        role_changed: vec![
            role("zoe@example.com", Role::Optional),
            role("Adam@Example.com", Role::Required),
        ],
        ..EventChanges::default()
    };
    let sent = body(&changes)["attendees"].clone();
    assert_eq!(
        sent[0],
        json!({"email": "Zoe@Example.com", "displayName": "Zoe Ng", "responseStatus": "accepted",
               "comment": "see you", "additionalGuests": 1, "optional": true})
    );
    assert_eq!(
        sent[1],
        json!({"email": "adam@example.com", "responseStatus": "needsAction"})
    );
    assert_eq!(sent.as_array().map(Vec::len), Some(4));
}

#[test]
fn an_event_with_no_guest_list_gets_the_added_guests_alone() {
    let changes = EventChanges {
        added: vec![guest("ana@example.com", None, Role::Required)],
        ..EventChanges::default()
    };
    let sent = update_body(&changes, LOS_ANGELES, &json!({}), REQUEST).unwrap();
    assert_eq!(sent, json!({"attendees": [{"email": "ana@example.com"}]}));
}

#[test]
fn a_series_update_sends_its_fields_and_no_times() {
    let changes = EventChanges {
        title: Some(text("Standup", "Daily standup")),
        place: Some(text("", "Room 7")),
        description: Some(text("", "Ten minutes")),
        removed: vec!["adam@example.com".into()],
        ..EventChanges::default()
    };
    let sent = body(&changes);
    assert_eq!(sent["summary"], json!("Daily standup"));
    assert_eq!(sent["location"], json!("Room 7"));
    assert_eq!(sent["description"], json!("Ten minutes"));
    assert_eq!(sent["attendees"].as_array().map(Vec::len), Some(3));
    let mut fields: Vec<&String> = sent.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["attendees", "description", "location", "summary"]);
}

#[test]
fn an_occurrence_update_sends_its_new_times_and_fields() {
    let changes = EventChanges {
        title: Some(text("Planning", "Planning, moved")),
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({
            "summary": "Planning, moved",
            "start": {"dateTime": "2025-10-09T10:00:00-07:00", "timeZone": LOS_ANGELES},
            "end": {"dateTime": "2025-10-09T11:00:00-07:00", "timeZone": LOS_ANGELES},
        })
    );
}
