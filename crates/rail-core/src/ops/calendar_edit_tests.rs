//! The event writes as the operations show them: each request and answer on the wire, no
//! `Debug` of their text or tokens, and the words both front ends show, from one home.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarCreateRequest, CalendarDeleteRequest,
    CalendarInfo, CalendarUpdateRequest, CalendarWriteResponse, CutField, EventChanges, EventDraft,
    EventSummary, EventTimes, EventWhen, Guest, RoleChange, RowToken, TextChange, TimesChange,
    UNDO_DOUBT, Untrusted, WriteKind, WriteScope, WriteState, added_then_gone, calendar_label,
    calendar_service, cannot_edit_here, cut_refusal, doubt_line, doubt_unsettled, edit_refusal,
    may_have_added, names, scope_refusal,
};
use crate::calendar::change::CREATE_GONE;
use crate::calendar::model::{EventStatus, Response, Role};
use crate::config::AccountKind;

const TITLE: &str = "Budget sync";
const PLACE: &str = "Room 4";
const DESCRIPTION: &str = "Agenda in the doc.";
const GUEST: &str = "dana@example.com";
const TEXT: &str = "Title: Budget sync\nWhere: Room 4\n\nAgenda in the doc.\n";
const TOKEN: &str = "tok-secret-123";
const ZONE: &str = "America/Los_Angeles";
const READ_ONLY: &str = "Work (work) is read-only, so Rail cannot add or change its events.";
const NOT_ORGANIZER: &str = "You did not organize this event, so Rail cannot change or delete it.";
const INVITED: &str =
    "You did not organize this event, so Rail cannot change or delete it; answer it instead.";
const DELETE_WAITING: &str = "This event is waiting to be deleted; undo the delete first.";
const SERIES_TIMES: &str =
    "A change to the whole series cannot move it; change one occurrence instead.";
const NO_SERIES: &str = "This event does not repeat, so it has no series.";

fn token(row: i64) -> RowToken {
    RowToken {
        row,
        client_token: TOKEN.into(),
    }
}

fn draft() -> EventDraft {
    EventDraft {
        title: TITLE.into(),
        place: PLACE.into(),
        times: EventTimes::Timed {
            starts_at: 1_790_000_000,
            ends_at: 1_790_001_800,
        },
        description: DESCRIPTION.into(),
        guests: vec![Guest {
            address: GUEST.into(),
            name: Some("Dana Reyes".into()),
            role: Role::Required,
        }],
        meeting: None,
        repeat: None,
    }
}

fn changes() -> EventChanges {
    EventChanges {
        title: Some(TextChange {
            before: Untrusted::new("Planning".into()),
            after: TITLE.into(),
        }),
        place: Some(TextChange {
            before: Untrusted::new(String::new()),
            after: PLACE.into(),
        }),
        times: Some(TimesChange {
            before: EventTimes::Timed {
                starts_at: 1,
                ends_at: 2,
            },
            after: EventTimes::Timed {
                starts_at: 3,
                ends_at: 4,
            },
        }),
        description: Some(TextChange {
            before: Untrusted::new("Old notes".into()),
            after: DESCRIPTION.into(),
        }),
        added: draft().guests,
        removed: vec![Untrusted::new("sam@example.com".into())],
        role_changed: vec![RoleChange {
            address: Untrusted::new("lee@example.com".into()),
            role: Role::Optional,
        }],
        meeting: None,
    }
}

fn create() -> CalendarCreateRequest {
    CalendarCreateRequest {
        calendar: 3,
        draft: draft(),
        zone: ZONE.into(),
        text: TEXT.into(),
        replaces: Some(token(12)),
        grace: true,
        client_token: TOKEN.into(),
    }
}

fn update() -> CalendarUpdateRequest {
    CalendarUpdateRequest {
        event: 812,
        scope: WriteScope::One,
        base_etag: Some("e1".into()),
        changes: changes(),
        zone: ZONE.into(),
        replaces: Some(token(12)),
        grace: false,
        client_token: TOKEN.into(),
    }
}

fn delete() -> CalendarDeleteRequest {
    CalendarDeleteRequest {
        event: 812,
        scope: WriteScope::Series,
        grace: true,
        client_token: TOKEN.into(),
    }
}

fn answer_with_text() -> CalendarChangeResponse {
    CalendarChangeResponse {
        kind: WriteKind::Create,
        state: WriteState::Failed,
        calendar: 3,
        event: None,
        scope: WriteScope::One,
        text: Some(TEXT.into()),
        changes: None,
    }
}

fn answer_with_changes() -> CalendarChangeResponse {
    CalendarChangeResponse {
        kind: WriteKind::Update,
        state: WriteState::Failed,
        calendar: 3,
        event: Some(812),
        scope: WriteScope::Series,
        text: None,
        changes: Some(changes()),
    }
}

/// `value` sent and read back.
fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: &T) {
    let wire = serde_json::to_value(value).unwrap();
    let back: T = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(&back, value, "{wire}");
}

#[test]
fn each_request_and_answer_comes_back_from_the_wire_unchanged() {
    round_trip(&create());
    round_trip(&update());
    round_trip(&delete());
    round_trip(&CalendarWriteResponse { row: token(14) });
    round_trip(&CalendarChangeRequest { row: token(12) });
    round_trip(&answer_with_text());
    round_trip(&answer_with_changes());
}

#[test]
fn the_wire_names_each_field_as_the_operations_table_does() {
    let wire = serde_json::to_value(answer_with_text()).unwrap();
    let expected = json!({
        "kind": "create", "state": "failed", "calendar": 3, "event": null, "scope": "one",
        "text": TEXT, "changes": null,
    });
    assert_eq!(wire, expected);
    let delete = serde_json::to_value(delete()).unwrap();
    let expected = json!({"event": 812, "scope": "series", "grace": true, "client_token": TOKEN});
    assert_eq!(delete, expected);
}

#[test]
fn replaces_grace_and_the_base_etag_may_be_left_out() {
    let mut wire = serde_json::to_value(create()).unwrap();
    let object = wire.as_object_mut().unwrap();
    object.remove("replaces");
    object.remove("grace");
    let read: CalendarCreateRequest = serde_json::from_value(wire).unwrap();
    assert_eq!((read.replaces, read.grace), (None, false));
    let mut wire = serde_json::to_value(update()).unwrap();
    let object = wire.as_object_mut().unwrap();
    for key in ["replaces", "grace", "base_etag"] {
        object.remove(key);
    }
    let read: CalendarUpdateRequest = serde_json::from_value(wire).unwrap();
    assert_eq!(
        (read.replaces, read.grace, read.base_etag),
        (None, false, None)
    );
}

/// `value`'s wire form with one more key.
fn with_stray<T: Serialize>(value: &T) -> Value {
    let mut wire = serde_json::to_value(value).unwrap();
    wire.as_object_mut()
        .unwrap()
        .insert("account".into(), json!("work"));
    wire
}

#[test]
fn every_request_refuses_an_unknown_field() {
    let refused = [
        serde_json::from_value::<CalendarCreateRequest>(with_stray(&create())).is_err(),
        serde_json::from_value::<CalendarUpdateRequest>(with_stray(&update())).is_err(),
        serde_json::from_value::<CalendarDeleteRequest>(with_stray(&delete())).is_err(),
        serde_json::from_value::<CalendarChangeRequest>(with_stray(&CalendarChangeRequest {
            row: token(12),
        }))
        .is_err(),
    ];
    assert_eq!(refused, [true; 4]);
}

#[test]
fn no_debug_shows_a_title_a_description_the_file_an_address_or_a_token() {
    let printed = [
        format!("{:?}", create()),
        format!("{:?}", update()),
        format!("{:?}", delete()),
        format!("{:?}", CalendarWriteResponse { row: token(14) }),
        format!("{:?}", CalendarChangeRequest { row: token(12) }),
        format!("{:?}", answer_with_text()),
        format!("{:?}", answer_with_changes()),
    ];
    for shown in &printed {
        for secret in [
            TITLE,
            PLACE,
            DESCRIPTION,
            GUEST,
            "Title:",
            "sam@",
            "lee@",
            TOKEN,
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    }
    assert!(printed[3].contains("14"), "{}", printed[3]);
    assert!(printed[4].contains("12"), "{}", printed[4]);
}

/// A writable calendar of the account `work`, named `name`.
fn calendar(name: &str) -> CalendarInfo {
    CalendarInfo {
        id: 3,
        account: "work".into(),
        address: "me@example.com".into(),
        name: Untrusted::new(name.into()),
        color: None,
        is_primary: false,
        can_write: true,
        can_meet: Some(true),
        selected: true,
        window_start: None,
        window_end: None,
        synced_at: None,
    }
}

fn read_only(name: &str) -> CalendarInfo {
    CalendarInfo {
        can_write: false,
        ..calendar(name)
    }
}

/// An event of calendar 3 holding the account's answer `my_response`.
fn event(my_response: Response, recurring: bool) -> EventSummary {
    EventSummary {
        id: 812,
        calendar_id: 3,
        summary: Untrusted::new(TITLE.into()),
        location: None,
        when: EventWhen::Timed {
            starts_at: 1_790_000_000,
            ends_at: 1_790_001_800,
            time_zone: None,
        },
        status: EventStatus::Confirmed,
        my_response,
        organizer: None,
        join_url: None,
        recurring,
        write: None,
    }
}

#[test]
fn a_calendars_label_is_its_name_on_one_line_then_its_account() {
    assert_eq!(calendar_label(&calendar("Work")), "Work (work)");
    assert_eq!(
        calendar_label(&calendar("Team\nPlans\tQ1")),
        "Team Plans Q1 (work)"
    );
}

#[test]
fn each_edit_refusal_has_its_words_and_the_first_that_applies_is_given() {
    let work = || calendar("Work");
    let locked = || read_only("Work");
    let with = |response| Some(event(response, false));
    let (invited, waiting) = (Some(INVITED), Some(DELETE_WAITING));
    let cases = [
        (locked(), None, false, Some(READ_ONLY)),
        (locked(), with(Response::None), true, Some(READ_ONLY)),
        (work(), with(Response::None), true, Some(NOT_ORGANIZER)),
        (work(), with(Response::NeedsAction), false, invited),
        (work(), with(Response::Accepted), false, invited),
        (work(), with(Response::Tentative), false, invited),
        (work(), with(Response::Declined), true, invited),
        (work(), with(Response::Organizer), true, waiting),
        (work(), None, true, waiting),
        (work(), with(Response::Organizer), false, None),
        (work(), None, false, None),
    ];
    for (calendar, event, delete_waiting, words) in cases {
        let refused = edit_refusal(&calendar, event.as_ref(), delete_waiting);
        assert_eq!(refused.as_deref(), words, "{event:?} {delete_waiting}");
    }
}

#[test]
fn the_read_only_words_carry_the_calendars_label() {
    let refused = edit_refusal(&read_only("Team\nPlans\tQ1"), None, false);
    let words = "Team Plans Q1 (work) is read-only, so Rail cannot add or change its events.";
    assert_eq!(refused.as_deref(), Some(words));
}

#[test]
fn a_series_change_needs_a_repeating_event_and_no_times() {
    let lone = event(Response::Organizer, false);
    let repeating = event(Response::Organizer, true);
    let timed = changes();
    let untimed = EventChanges {
        times: None,
        ..changes()
    };
    let cases = [
        (&lone, WriteScope::One, Some(&timed), None),
        (&repeating, WriteScope::One, Some(&timed), None),
        (&lone, WriteScope::Series, None, Some(NO_SERIES)),
        (&lone, WriteScope::Series, Some(&timed), Some(NO_SERIES)),
        (
            &repeating,
            WriteScope::Series,
            Some(&timed),
            Some(SERIES_TIMES),
        ),
        (&repeating, WriteScope::Series, Some(&untimed), None),
        (&repeating, WriteScope::Series, None, None),
    ];
    for (event, scope, changes, words) in cases {
        let refused = scope_refusal(event, scope, changes);
        assert_eq!(refused, words, "{event:?} {scope:?} {changes:?}");
    }
}

#[test]
fn a_cut_field_is_refused_with_the_place_to_change_it() {
    let cases = [
        (
            CutField::Title,
            AccountKind::Gmail,
            "title",
            "Google Calendar",
        ),
        (
            CutField::Place,
            AccountKind::Gmail,
            "place",
            "Google Calendar",
        ),
        (
            CutField::Description,
            AccountKind::Gmail,
            "description",
            "Google Calendar",
        ),
        (CutField::Title, AccountKind::M365, "title", "Outlook"),
        (CutField::Place, AccountKind::M365, "place", "Outlook"),
        (
            CutField::Description,
            AccountKind::M365,
            "description",
            "Outlook",
        ),
    ];
    for (field, kind, name, place) in cases {
        let words = format!(
            "This event's {name} is longer than Rail shows, so Rail cannot change it; change it \
             in {place}."
        );
        assert_eq!(cut_refusal(field, kind), words);
    }
}

#[test]
fn the_editable_rules_words_name_the_row_or_the_service() {
    assert_eq!(cannot_edit_here(12), "Change r12 cannot be edited here.");
    assert_eq!(
        doubt_unsettled(AccountKind::Gmail),
        "Rail could not tell whether an earlier try reached Google Calendar, so this change \
         cannot be edited; take it back, or wait while Rail looks for it."
    );
    assert_eq!(
        doubt_unsettled(AccountKind::M365),
        "Rail could not tell whether an earlier try reached Microsoft 365, so this change \
         cannot be edited; take it back, or wait while Rail looks for it."
    );
    assert_eq!(
        may_have_added(12),
        "Rail may already have added this event, so this change cannot be edited; retry it, or \
         take it back with rail calendar undo r12."
    );
    assert_eq!(
        added_then_gone(7),
        "An earlier try added this event, and it was deleted or moved since, so a retry sends \
         nothing; take it back with rail calendar undo r7 and add the event again."
    );
}

#[test]
fn the_calendar_service_is_named_for_each_account_kind() {
    assert_eq!(calendar_service(AccountKind::Gmail), "Google Calendar");
    assert_eq!(calendar_service(AccountKind::M365), "Microsoft 365");
}

#[test]
fn a_doubt_line_adds_what_rail_could_not_tell_once() {
    let busy = "Google Calendar is busy: try later";
    assert_eq!(
        doubt_line(busy, AccountKind::Gmail),
        "Google Calendar is busy: try later. Rail could not tell whether Google Calendar added it."
    );
    assert_eq!(
        doubt_line("Timed out.", AccountKind::M365),
        "Timed out. Rail could not tell whether Microsoft 365 added it."
    );
    assert_eq!(doubt_line(CREATE_GONE, AccountKind::Gmail), CREATE_GONE);
    let gone = format!("{CREATE_GONE} (Enter checks again)");
    assert_eq!(doubt_line(&gone, AccountKind::Gmail), gone);
}

#[test]
fn the_undo_of_a_new_event_in_doubt_says_what_to_look_for() {
    assert_eq!(
        UNDO_DOUBT,
        "An earlier try may have added this event; if it shows after the next sync, delete it \
         there."
    );
}

#[test]
fn the_four_event_operations_come_before_image_remote_and_are_retry_safe() {
    let four = [
        names::CALENDAR_CREATE,
        names::CALENDAR_UPDATE,
        names::CALENDAR_DELETE,
        names::CALENDAR_CHANGE,
    ];
    assert_eq!(
        four,
        [
            "calendar.create",
            "calendar.update",
            "calendar.delete",
            "calendar.change"
        ]
    );
    let at = four.map(|name| names::ALL.iter().position(|n| *n == name));
    assert_eq!(at, [Some(41), Some(42), Some(43), Some(44)]);
    assert_eq!(names::ALL.last(), Some(&names::IMAGE_REMOTE));
    assert_eq!(four.map(crate::daemon::retry_safe), [true; 4]);
}
