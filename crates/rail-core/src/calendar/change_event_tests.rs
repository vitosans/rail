//! What a new event's, a change's and a deletion's payloads store, and what `Debug` shows of
//! them: the kind, lengths, times and counts, never a title, place, description, address, name
//! or the saved file.

use super::change::CalendarChange;
use super::event::{
    EventChanges, EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery,
    RoleChange, TextChange, TimesChange,
};
use super::model::Role;
use crate::ops::Untrusted;

const TITLE: &str = "Budget sync";
const OLD_TITLE: &str = "Budget review";
const PLACE: &str = "Room 4";
const DESCRIPTION: &str = "Agenda in the doc.";
const GUEST: &str = "dana@example.com";
const NAME: &str = "Dana Reyes";
const GONE: &str = "sam@example.com";
const MOVED: &str = "lee@example.com";
const ZONE: &str = "America/Los_Angeles";
const TEXT: &str = "Title: Budget sync\nWhere: Room 4\n\nAgenda in the doc.\n";
/// Every text the changes below hold, which `Debug` must not show.
const CONTENT: [&str; 9] = [
    TITLE,
    OLD_TITLE,
    PLACE,
    DESCRIPTION,
    GUEST,
    NAME,
    GONE,
    MOVED,
    TEXT,
];

fn timed(starts_at: i64) -> EventTimes {
    EventTimes::Timed {
        starts_at,
        ends_at: starts_at + 1800,
    }
}

fn create() -> CalendarChange {
    let draft = EventDraft {
        title: TITLE.into(),
        place: PLACE.into(),
        times: timed(1_790_000_000),
        description: DESCRIPTION.into(),
        guests: vec![Guest {
            address: GUEST.into(),
            name: Some(NAME.into()),
            role: Role::Optional,
        }],
        meeting: Some(MeetingKind::Meet),
        repeat: Some(Repeat {
            every: RepeatEvery::Weekly,
            end: RepeatEnd::Times { count: 4 },
        }),
    };
    CalendarChange::Create {
        draft,
        zone: ZONE.into(),
        text: TEXT.into(),
    }
}

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.into()),
        after: after.into(),
    }
}

fn update() -> CalendarChange {
    let changes = EventChanges {
        title: Some(text(OLD_TITLE, TITLE)),
        place: Some(text("", PLACE)),
        times: Some(TimesChange {
            before: timed(1_790_000_030),
            after: timed(1_790_003_600),
        }),
        description: Some(text(DESCRIPTION, "")),
        added: vec![Guest {
            address: GUEST.into(),
            name: Some(NAME.into()),
            role: Role::Required,
        }],
        removed: vec![Untrusted::new(GONE.into())],
        role_changed: vec![RoleChange {
            address: Untrusted::new(MOVED.into()),
            role: Role::Optional,
        }],
        meeting: None,
    };
    CalendarChange::Update {
        base_etag: Some("\"e1\"".into()),
        changes,
        zone: ZONE.into(),
    }
}

fn leaked(shown: &str) -> Vec<&'static str> {
    (CONTENT.into_iter())
        .filter(|value| shown.contains(value))
        .collect()
}

#[test]
fn each_new_kind_of_change_keeps_its_fields_through_the_payload() {
    for change in [create(), update(), CalendarChange::Delete] {
        let stored = serde_json::to_string(&change).unwrap();

        let read = serde_json::from_str::<CalendarChange>(&stored).ok();

        assert_eq!(read, Some(change), "{stored}");
    }
}

/// A deletion carries nothing but its kind, and a payload with more is not one this build
/// reads, as for the other kinds.
#[test]
fn a_deletion_stores_its_kind_alone_and_a_stray_field_does_not_read() {
    let stored = serde_json::to_string(&CalendarChange::Delete).unwrap();
    let stray = serde_json::from_str::<CalendarChange>(r#"{"kind":"delete","notify":false}"#);

    assert_eq!(stored, r#"{"kind":"delete"}"#);
    assert!(stray.is_err(), "{stray:?}");
}

#[test]
fn the_payload_keeps_the_saved_file_and_debug_shows_none_of_it() {
    let change = create();

    let stored = serde_json::to_value(&change).unwrap();
    let shown = format!("{change:?}");

    assert_eq!(stored["text"], TEXT);
    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    let text_len = format!("text_len: {}", TEXT.len());
    let said = [
        "Create",
        "title_len: 11",
        &text_len,
        "zone: \"America/Los_Angeles\"",
        "Weekly",
    ];
    let missing: Vec<&str> = (said.into_iter())
        .filter(|word| !shown.contains(word))
        .collect();
    assert_eq!(missing, Vec::<&str>::new(), "{shown}");
}

#[test]
fn debug_shows_a_changes_lengths_times_and_counts_but_no_text() {
    let shown = format!("{:?}", update());

    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    let said = [
        "Update",
        "base_etag: Some(\"\\\"e1\\\"\")",
        "before_len: 13, after_len: 11",
        "starts_at: 1790003600",
        "removed_count: 1",
    ];
    let missing: Vec<&str> = (said.into_iter())
        .filter(|word| !shown.contains(word))
        .collect();
    assert_eq!(missing, Vec::<&str>::new(), "{shown}");
    assert_eq!(format!("{:?}", CalendarChange::Delete), "Delete");
}
