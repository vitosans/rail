//! The wire form of a new event and of a change, what an empty change is, how the stored and
//! the shown times map onto them, and what `Debug` leaves out.

use jiff::Timestamp;
use jiff::civil::date;
use serde_json::Value;

use super::event::{
    EventChanges, EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery,
    RoleChange, TextChange, TimesChange,
};
use super::model::{EventTime, Role};
use crate::ops::{EventWhen, Untrusted};

/// Text no `Debug` output may show: a title, a place, a description, a name and an address.
const TITLE: &str = "Quarterly layoffs";
const PLACE: &str = "Basement vault";
const DESCRIPTION: &str = "Bring the severance letters";
const NAME: &str = "Dana Reyes";
const ADDRESS: &str = "dana.reyes@example.com";
const SECRETS: [&str; 5] = [TITLE, PLACE, DESCRIPTION, NAME, ADDRESS];

/// 2025-10-08 08:30:00 and 09:00:00 in Los Angeles, Unix seconds.
const STARTS_AT: i64 = 1_759_937_400;
const ENDS_AT: i64 = 1_759_939_200;

fn guest(role: Role) -> Guest {
    Guest {
        address: ADDRESS.into(),
        name: Some(NAME.into()),
        role,
    }
}

fn timed() -> EventTimes {
    EventTimes::Timed {
        starts_at: STARTS_AT,
        ends_at: ENDS_AT,
    }
}

fn full_draft() -> EventDraft {
    EventDraft {
        title: TITLE.into(),
        place: PLACE.into(),
        times: timed(),
        description: DESCRIPTION.into(),
        guests: vec![
            guest(Role::Required),
            Guest {
                address: "sam@example.com".into(),
                name: None,
                role: Role::Optional,
            },
        ],
        meeting: Some(MeetingKind::Meet),
        repeat: Some(Repeat {
            every: RepeatEvery::EveryTwoWeeks,
            end: RepeatEnd::Until {
                date: "2025-12-31".into(),
            },
        }),
    }
}

fn text_change() -> TextChange {
    TextChange {
        before: Untrusted::new(format!("{TITLE} draft")),
        after: TITLE.into(),
    }
}

fn role_change() -> RoleChange {
    RoleChange {
        address: Untrusted::new(ADDRESS.into()),
        role: Role::Optional,
    }
}

fn full_changes() -> EventChanges {
    EventChanges {
        title: Some(text_change()),
        place: Some(TextChange {
            before: Untrusted::new(PLACE.into()),
            after: String::new(),
        }),
        times: Some(TimesChange {
            before: timed(),
            after: EventTimes::AllDay {
                start_date: "2025-10-08".into(),
                end_date: "2025-10-09".into(),
            },
        }),
        description: Some(TextChange {
            before: Untrusted::new(String::new()),
            after: DESCRIPTION.into(),
        }),
        added: vec![guest(Role::Required)],
        removed: vec![Untrusted::new(format!("old.{ADDRESS}"))],
        role_changed: vec![role_change()],
        meeting: Some(MeetingKind::Teams),
    }
}

/// The secrets `shown` holds, for an assertion that lists them.
fn leaked(shown: &str) -> Vec<&'static str> {
    SECRETS
        .into_iter()
        .filter(|secret| shown.contains(secret))
        .collect()
}

#[test]
fn a_full_draft_and_a_full_change_keep_every_field_through_json() {
    let draft = full_draft();
    let changes = full_changes();

    let draft_json = serde_json::to_string(&draft).unwrap();
    let changes_json = serde_json::to_string(&changes).unwrap();

    assert_eq!(
        serde_json::from_str::<EventDraft>(&draft_json).ok(),
        Some(draft)
    );
    assert_eq!(
        serde_json::from_str::<EventChanges>(&changes_json).ok(),
        Some(changes)
    );
    assert!(draft_json.contains(r#""times":{"kind":"timed","starts_at":1759937400"#));
    assert!(draft_json.contains(r#""every":"every_two_weeks""#));
    assert!(draft_json.contains(r#""end":{"kind":"until","date":"2025-12-31"}"#));
    assert!(changes_json.contains(r#""removed":[{"untrusted":"old.dana.reyes@example.com"}]"#));
}

#[test]
fn a_change_reads_with_its_absent_fields_empty() {
    let read = serde_json::from_str::<EventChanges>(r#"{"meeting":"teams"}"#).ok();

    let expected = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };
    assert_eq!(read, Some(expected));
}

/// `value` with a key no type here has, `"stray"`, added to the object at `pointer`.
fn with_stray(value: &Value, pointer: &str) -> Value {
    let mut stray = value.clone();
    let object = stray.pointer_mut(pointer).and_then(Value::as_object_mut);
    object.unwrap().insert("stray".into(), 1.into());
    stray
}

#[test]
fn an_unknown_field_is_refused_at_every_level() {
    let repeat = |end| Repeat {
        every: RepeatEvery::Weekly,
        end,
    };
    let all_day = EventDraft {
        times: EventTimes::AllDay {
            start_date: "2025-10-08".into(),
            end_date: "2025-10-09".into(),
        },
        repeat: Some(repeat(RepeatEnd::Times { count: 3 })),
        ..full_draft()
    };
    let never = EventDraft {
        repeat: Some(repeat(RepeatEnd::Never)),
        ..full_draft()
    };
    let draft = serde_json::to_value(full_draft()).unwrap();
    let all_day = serde_json::to_value(all_day).unwrap();
    let never = serde_json::to_value(never).unwrap();
    let changes = serde_json::to_value(full_changes()).unwrap();
    let drafts = [
        (&draft, ""),
        (&draft, "/guests/0"),
        (&draft, "/times"),
        (&draft, "/repeat"),
        (&draft, "/repeat/end"),
        (&all_day, "/times"),
        (&all_day, "/repeat/end"),
        (&never, "/repeat/end"),
    ];
    let change_levels = [
        "",
        "/title",
        "/times",
        "/times/before",
        "/times/after",
        "/added/0",
        "/role_changed/0",
    ];

    for (value, at) in drafts {
        let read = serde_json::from_value::<EventDraft>(with_stray(value, at));
        assert!(read.is_err(), "draft {at} {value}");
    }
    for at in change_levels {
        let read = serde_json::from_value::<EventChanges>(with_stray(&changes, at));
        assert!(read.is_err(), "changes {at}");
    }
}

#[test]
fn a_repeat_that_never_ends_takes_no_count_and_no_date() {
    let never = serde_json::from_str::<RepeatEnd>(r#"{"kind":"never"}"#).ok();

    assert_eq!(never, Some(RepeatEnd::Never));
    for text in [
        r#"{"kind":"never","count":3}"#,
        r#"{"kind":"never","date":"2026-06-30"}"#,
    ] {
        assert!(serde_json::from_str::<RepeatEnd>(text).is_err(), "{text}");
    }
}

#[test]
fn times_that_mix_an_instant_and_a_date_do_not_read() {
    let mixed = [
        r#"{"kind":"timed","starts_at":1759937400,"end_date":"2025-10-09"}"#,
        r#"{"kind":"all_day","start_date":"2025-10-08","ends_at":1759939200}"#,
        r#"{"kind":"timed","start_date":"2025-10-08","end_date":"2025-10-09"}"#,
    ];

    for text in mixed {
        assert!(serde_json::from_str::<EventTimes>(text).is_err(), "{text}");
    }
}

#[test]
fn an_empty_change_is_empty_and_any_one_field_makes_it_not() {
    let full = full_changes();
    let each = [
        EventChanges {
            title: full.title.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            place: full.place.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            times: full.times.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            description: full.description.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            added: full.added.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            removed: full.removed.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            role_changed: full.role_changed.clone(),
            ..EventChanges::default()
        },
        EventChanges {
            meeting: full.meeting,
            ..EventChanges::default()
        },
    ];

    assert!(EventChanges::default().is_empty());
    for (field, changes) in each.iter().enumerate() {
        assert!(!changes.is_empty(), "field {field}");
    }
}

#[test]
fn a_drafts_debug_shows_its_lengths_times_and_repeat_and_no_text() {
    let shown = format!("{:?}", full_draft());

    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    assert!(shown.contains("title_len: 17"), "{shown}");
    assert!(shown.contains("starts_at: 1759937400"), "{shown}");
    assert!(shown.contains("EveryTwoWeeks"), "{shown}");
    assert!(shown.contains("Meet"), "{shown}");
}

#[test]
fn a_guests_debug_shows_its_lengths_and_role_and_no_name_or_address() {
    let shown = format!("{:?}", guest(Role::Optional));

    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    assert!(shown.contains("address_len: 22"), "{shown}");
    assert!(shown.contains("name_len: Some(10)"), "{shown}");
    assert!(shown.contains("Optional"), "{shown}");
}

#[test]
fn a_changes_debug_shows_its_lengths_counts_and_times_and_no_text() {
    let shown = format!("{:?}", full_changes());

    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    assert!(!shown.contains("untrusted"), "{shown}");
    assert!(shown.contains("removed_count: 1"), "{shown}");
    assert!(shown.contains("start_date: \"2025-10-08\""), "{shown}");
    assert!(shown.contains("Teams"), "{shown}");
}

#[test]
fn a_text_changes_debug_shows_both_lengths_and_no_text() {
    let shown = format!("{:?}", text_change());

    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    assert!(!shown.contains("untrusted"), "{shown}");
    assert!(shown.contains("before_len: 23"), "{shown}");
    assert!(shown.contains("after_len: 17"), "{shown}");
}

#[test]
fn a_role_changes_debug_shows_the_address_length_and_role_and_no_address() {
    let shown = format!("{:?}", role_change());

    assert_eq!(leaked(&shown), Vec::<&str>::new(), "{shown}");
    assert!(!shown.contains("untrusted"), "{shown}");
    assert!(shown.contains("address_len: 22"), "{shown}");
    assert!(shown.contains("Optional"), "{shown}");
}

#[test]
fn shown_times_map_onto_event_times_without_their_zone() {
    let timed_when = EventWhen::Timed {
        starts_at: STARTS_AT,
        ends_at: ENDS_AT,
        time_zone: Some("America/Los_Angeles".into()),
    };
    let all_day_when = EventWhen::AllDay {
        start_date: "2025-10-08".into(),
        end_date: "2025-10-09".into(),
    };

    assert_eq!(EventTimes::from(&timed_when), timed());
    assert_eq!(
        EventTimes::from(&all_day_when),
        EventTimes::AllDay {
            start_date: "2025-10-08".into(),
            end_date: "2025-10-09".into(),
        }
    );
}

#[test]
fn stored_times_map_onto_event_times_with_their_seconds() {
    let stored = EventTime::Timed {
        start: Timestamp::from_second(STARTS_AT + 30).unwrap(),
        end: Timestamp::from_second(ENDS_AT).unwrap(),
        zone: Some("America/Los_Angeles".into()),
    };
    let all_day = EventTime::AllDay {
        start: date(2025, 10, 8),
        end: date(2025, 10, 9),
    };

    assert_eq!(
        EventTimes::from(&stored),
        EventTimes::Timed {
            starts_at: STARTS_AT + 30,
            ends_at: ENDS_AT,
        }
    );
    assert_eq!(
        EventTimes::from(&all_day),
        EventTimes::AllDay {
            start_date: "2025-10-08".into(),
            end_date: "2025-10-09".into(),
        }
    );
}
