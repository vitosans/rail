//! Microsoft Graph's body for a change to an event, as golden JSON: each field alone, cleared
//! fields as empty text, timed times in UTC whatever the zone, all-day dates in the zone's
//! Windows name, both switches, a series and an occurrence, and the guest list rebuilt from the
//! event's own copy.

use serde_json::{Value, json};

use super::{meeting_body, update_body};
use crate::calendar::event::{
    EventChanges, EventTimes, Guest, MeetingKind, RoleChange, TextChange, TimesChange,
};
use crate::calendar::model::Role;
use crate::calendar::provider_rules::no_microsoft_zone;
use crate::provider::graph::calendar_body_tests::{
    LOS_ANGELES, PACIFIC, TROLL, morning, timed, wednesday,
};

/// A changed text field.
pub(in crate::provider::graph) fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: before.into(),
        after: after.into(),
    }
}

/// Changed times.
pub(in crate::provider::graph) fn moved(before: EventTimes, after: EventTimes) -> TimesChange {
    TimesChange { before, after }
}

/// 10:00 to 11:00 on Thursday 2025-10-09 in Los Angeles.
pub(in crate::provider::graph) fn thursday_morning() -> EventTimes {
    timed("2025-10-09T17:00:00Z", "2025-10-09T18:00:00Z")
}

/// A guest to add.
pub(in crate::provider::graph) fn guest(address: &str, name: Option<&str>, role: Role) -> Guest {
    Guest {
        address: address.into(),
        name: name.map(str::to_string),
        role,
    }
}

/// A move of the guest `address` to `role`.
pub(in crate::provider::graph) fn role(address: &str, role: Role) -> RoleChange {
    RoleChange {
        address: address.into(),
        role,
    }
}

/// The event's own guest list as Graph sent it: a guest who accepted, an optional one, a room.
pub(in crate::provider::graph) fn fresh() -> Value {
    let status = |response: &str| json!({"response": response, "time": "2025-10-01T00:00:00Z"});
    json!({"attendees": [
        {"type": "required", "status": status("accepted"),
         "emailAddress": {"address": "Zoe@Example.com", "name": "Zoe Ng"}},
        {"type": "optional", "status": status("none"),
         "emailAddress": {"address": "adam@example.com"}},
        {"type": "resource", "status": status("accepted"),
         "emailAddress": {"address": "room4@example.com", "name": "Room 4"}},
    ]})
}

fn body(changes: &EventChanges) -> Value {
    update_body(changes, LOS_ANGELES, &fresh()).unwrap()
}

/// `dateTimeTimeZone` at `wall` in `zone`.
fn at(wall: &str, zone: &str) -> Value {
    json!({"dateTime": wall, "timeZone": zone})
}

#[test]
fn a_title_alone_is_sent_as_the_subject_alone() {
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };
    assert_eq!(body(&changes), json!({"subject": "Review"}));
}

#[test]
fn a_place_and_a_description_go_as_graph_writes_them_and_a_cleared_one_as_empty_text() {
    let place = |after: &str| EventChanges {
        place: Some(text("Room 4", after)),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&place("Room 7")),
        json!({"location": {"displayName": "Room 7"}})
    );
    assert_eq!(body(&place("")), json!({"location": {"displayName": ""}}));
    let description = |after: &str| EventChanges {
        description: Some(text("Old", after)),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&description("x <y")),
        json!({"body": {"contentType": "text", "content": "x <y"}})
    );
    assert_eq!(
        body(&description("")),
        json!({"body": {"contentType": "text", "content": ""}})
    );
}

#[test]
fn timed_times_go_in_utc_whatever_the_zone() {
    let changes = EventChanges {
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };
    let expected = json!({
        "start": at("2025-10-09T17:00:00", "UTC"),
        "end": at("2025-10-09T18:00:00", "UTC"),
    });
    for zone in [LOS_ANGELES, "Asia/Kolkata", TROLL] {
        assert_eq!(
            update_body(&changes, zone, &fresh()),
            Ok(expected.clone()),
            "{zone}"
        );
    }
}

#[test]
fn all_day_dates_go_at_midnight_in_the_zones_windows_name_with_the_end_exclusive() {
    let friday = EventTimes::AllDay {
        start_date: "2025-10-10".into(),
        end_date: "2025-10-11".into(),
    };
    let changes = EventChanges {
        times: Some(moved(wednesday(), friday)),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({
            "start": at("2025-10-10T00:00:00", PACIFIC),
            "end": at("2025-10-11T00:00:00", PACIFIC),
        })
    );
    let refused = update_body(&changes, TROLL, &fresh());
    assert_eq!(refused, Err(no_microsoft_zone(TROLL)));
}

#[test]
fn a_switch_sets_is_all_day_and_the_new_kind_of_times() {
    let to_all_day = EventChanges {
        times: Some(moved(morning(), wednesday())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&to_all_day),
        json!({
            "isAllDay": true,
            "start": at("2025-10-08T00:00:00", PACIFIC),
            "end": at("2025-10-09T00:00:00", PACIFIC),
        })
    );
    let to_timed = EventChanges {
        times: Some(moved(wednesday(), morning())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&to_timed),
        json!({
            "isAllDay": false,
            "start": at("2025-10-08T15:30:00", "UTC"),
            "end": at("2025-10-08T16:30:00", "UTC"),
        })
    );
}

#[test]
fn a_meeting_is_teams_and_its_own_body_holds_nothing_else() {
    let teams = json!({"isOnlineMeeting": true, "onlineMeetingProvider": "teamsForBusiness"});
    let changes = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };
    assert_eq!(body(&changes), teams);
    assert_eq!(meeting_body(), teams);
}

#[test]
fn the_guest_list_is_rebuilt_from_the_events_copy_with_the_changes_applied() {
    let changes = EventChanges {
        added: vec![
            guest("ana@example.com", Some("Ana Ruiz"), Role::Optional),
            guest("ADAM@example.com", None, Role::Required),
            guest("ben@example.com", Some(" "), Role::Required),
        ],
        removed: vec!["zoe@example.COM".into(), "ROOM4@example.com".into()],
        role_changed: vec![role("Room4@Example.com", Role::Optional)],
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({"attendees": [
            {"emailAddress": {"address": "adam@example.com"}, "type": "required"},
            {"emailAddress": {"address": "room4@example.com", "name": "Room 4"},
             "type": "resource"},
            {"emailAddress": {"address": "ana@example.com", "name": "Ana Ruiz"},
             "type": "optional"},
            {"emailAddress": {"address": "ben@example.com"}, "type": "required"},
        ]})
    );
}

#[test]
fn a_role_change_sets_the_type_and_every_kept_entry_drops_its_answer() {
    let changes = EventChanges {
        role_changed: vec![role("zoe@example.com", Role::Optional)],
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({"attendees": [
            {"emailAddress": {"address": "Zoe@Example.com", "name": "Zoe Ng"}, "type": "optional"},
            {"emailAddress": {"address": "adam@example.com"}, "type": "optional"},
            {"emailAddress": {"address": "room4@example.com", "name": "Room 4"},
             "type": "resource"},
        ]})
    );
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
    assert_eq!(sent["subject"], json!("Daily standup"));
    assert_eq!(sent["location"], json!({"displayName": "Room 7"}));
    assert_eq!(sent["body"]["content"], json!("Ten minutes"));
    assert_eq!(sent["attendees"].as_array().map(Vec::len), Some(2));
    let mut fields: Vec<&String> = sent.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["attendees", "body", "location", "subject"]);
}

#[test]
fn an_occurrence_update_sends_its_new_times_in_utc_and_its_fields() {
    let changes = EventChanges {
        title: Some(text("Planning", "Planning, moved")),
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };
    assert_eq!(
        body(&changes),
        json!({
            "subject": "Planning, moved",
            "start": at("2025-10-09T17:00:00", "UTC"),
            "end": at("2025-10-09T18:00:00", "UTC"),
        })
    );
}
