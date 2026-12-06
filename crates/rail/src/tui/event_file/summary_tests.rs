//! The review box's rows for a new event: the calendar, then each header given in the file's
//! own forms, and the note on who is emailed. For a change, the event, then a row per changed
//! field and the notes; for a deletion, the event and who is told.

use rail_core::calendar::model::Role;
use rail_core::ops::{
    EventChanges, EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery,
    RoleChange, TextChange, TimesChange,
};

use super::FileMode;
use super::changes::draft;
use super::summary::{
    REVIEW_LIST, ReviewRow, create_note, create_rows, delete_rows, guests_told, update_notes,
    update_rows,
};
use super::tests::{OWN, ZONE, at, ctx};

const CALENDAR: &str = "Work (work)";
const WHEN: &str = "Wed 8 Oct 2025, 08:30 to 09:00";
const ROOM: &str = "room4@resource.example.com";
const PLAIN_TEXT: &str =
    "The description is saved as plain text: formatting and links made elsewhere are lost.";
const TWO_UPDATES: &str = "Microsoft 365 takes this as two updates, so guests may get two emails.";
/// No note at all.
const NO_NOTES: [&str; 0] = [];

/// A new event called `title` on 8 October 2025 from 08:30 to 09:00, with nothing else.
fn bare(title: &str) -> EventDraft {
    EventDraft {
        title: title.into(),
        place: String::new(),
        times: EventTimes::Timed {
            starts_at: at("2025-10-08T08:30:00"),
            ends_at: at("2025-10-08T09:00:00"),
        },
        description: String::new(),
        guests: Vec::new(),
        meeting: None,
        repeat: None,
    }
}

fn guest(address: &str, role: Role) -> Guest {
    Guest {
        address: address.into(),
        name: None,
        role,
    }
}

fn with_guests(guests: Vec<Guest>) -> EventDraft {
    EventDraft {
        guests,
        ..bare("Budget sync")
    }
}

#[test]
fn a_saved_file_gives_the_calendar_then_each_header_in_its_own_form() {
    let text = "Title: Budget sync\nStart: 2025-10-08 08:30\nEnd: 2025-10-08 09:00\n\
        Where: Room 4\nGuests: sam@example.com, Dana Reyes <dana@example.com>\nOptional:\n\
        Meeting: meet\nRepeat: weekly until 2025-12-31\n\nAgenda to follow.\n";
    let draft = draft(text, &ctx(FileMode::Create)).expect("the file is a new event");
    assert_eq!(
        create_rows(CALENDAR, &draft, ZONE),
        [
            "Calendar: Work (work)",
            "Title: Budget sync",
            "Start: 2025-10-08 08:30",
            "End: 2025-10-08 09:00",
            "Where: Room 4",
            "Guests: sam@example.com, Dana Reyes <dana@example.com>",
            "Meeting: Google Meet",
            "Repeat: weekly, until 2025-12-31",
            "Description: 1 line",
        ]
    );
}

#[test]
fn empty_headers_are_left_out() {
    assert_eq!(
        create_rows(CALENDAR, &bare("Lunch"), ZONE),
        [
            "Calendar: Work (work)",
            "Title: Lunch",
            "Start: 2025-10-08 08:30",
            "End: 2025-10-08 09:00",
        ]
    );
}

#[test]
fn an_all_day_event_shows_its_first_and_last_day() {
    let draft = EventDraft {
        times: EventTimes::AllDay {
            start_date: "2025-10-08".into(),
            end_date: "2025-10-10".into(),
        },
        ..bare("Offsite")
    };
    let rows = create_rows(CALENDAR, &draft, ZONE);
    assert_eq!(rows[2..], ["Start: 2025-10-08", "End: 2025-10-09"]);
}

#[test]
fn optional_guests_names_and_teams_have_their_rows() {
    let dana = Guest {
        name: Some("Reyes, Dana".into()),
        ..guest("dana@example.com", Role::Required)
    };
    let draft = EventDraft {
        meeting: Some(MeetingKind::Teams),
        ..with_guests(vec![dana, guest("kim@example.com", Role::Optional)])
    };
    let rows = create_rows(CALENDAR, &draft, ZONE);
    assert_eq!(
        rows[4..],
        [
            "Guests: \"Reyes, Dana\" <dana@example.com>",
            "Optional: kim@example.com",
            "Meeting: Microsoft Teams",
        ]
    );
}

#[test]
fn a_long_list_stops_after_six_and_says_how_many_more() {
    assert_eq!(REVIEW_LIST, 6);
    let guests = (1..=10)
        .map(|n| guest(&format!("g{n}@example.com"), Role::Required))
        .collect();
    let rows = create_rows(CALENDAR, &with_guests(guests), ZONE);
    assert_eq!(
        rows[4],
        "Guests: g1@example.com, g2@example.com, g3@example.com, g4@example.com, \
         g5@example.com, g6@example.com and 4 more"
    );
}

#[test]
fn seven_guests_give_six_names_and_one_more() {
    let guests = (1..=7)
        .map(|n| guest(&format!("g{n}@example.com"), Role::Required))
        .collect();
    let rows = create_rows(CALENDAR, &with_guests(guests), ZONE);
    assert_eq!(
        rows[4],
        "Guests: g1@example.com, g2@example.com, g3@example.com, g4@example.com, \
         g5@example.com, g6@example.com and 1 more"
    );
}

/// `quoted` leaves an empty name as it is, so a blank or whitespace-only name is left out here
/// and the guest reads as the address alone.
#[test]
fn a_blank_name_shows_the_address_alone() {
    let named = |address: &str, name: &str| Guest {
        name: Some(name.into()),
        ..guest(address, Role::Required)
    };
    let draft = with_guests(vec![
        named("sam@example.com", ""),
        named("kim@example.com", "   "),
    ]);
    let rows = create_rows(CALENDAR, &draft, ZONE);
    assert_eq!(rows[4], "Guests: sam@example.com, kim@example.com");
}

#[test]
fn each_repeat_ends_as_the_file_wrote_it() {
    let cases = [
        (RepeatEvery::Daily, RepeatEnd::Never, "Repeat: daily"),
        (
            RepeatEvery::EveryTwoWeeks,
            RepeatEnd::Never,
            "Repeat: every 2 weeks",
        ),
        (
            RepeatEvery::Weekdays,
            RepeatEnd::Times { count: 5 },
            "Repeat: weekdays, 5 times",
        ),
        (
            RepeatEvery::Monthly,
            RepeatEnd::Times { count: 1 },
            "Repeat: monthly, 1 time",
        ),
    ];
    for (every, end, row) in cases {
        let draft = EventDraft {
            repeat: Some(Repeat { every, end }),
            ..bare("Standup")
        };
        assert_eq!(create_rows(CALENDAR, &draft, ZONE).last().unwrap(), row);
    }
}

#[test]
fn the_description_is_counted_in_lines_never_shown() {
    let draft = EventDraft {
        description: "First line\nsecond\nthird, the secret".into(),
        ..bare("Budget sync")
    };
    let rows = create_rows(CALENDAR, &draft, ZONE);
    assert_eq!(rows.last().unwrap(), "Description: 3 lines");
    assert!(!rows.iter().any(|row| row.contains("secret")), "{rows:?}");
}

#[test]
fn rows_stay_unescaped_for_each_front_end_to_escape() {
    let draft = EventDraft {
        place: "Room\u{1b}[31m 4".into(),
        ..bare("Budget\u{202e} sync")
    };
    let rows = create_rows("Work\u{7} (work)", &draft, ZONE);
    assert_eq!(rows[0], "Calendar: Work\u{7} (work)");
    assert_eq!(rows[1], "Title: Budget\u{202e} sync");
    assert_eq!(rows[4], "Where: Room\u{1b}[31m 4");
}

#[test]
fn the_note_counts_the_guests_an_invitation_goes_to() {
    let two = with_guests(vec![
        guest("sam@example.com", Role::Required),
        guest("kim@example.com", Role::Optional),
    ]);
    assert_eq!(
        create_note(&two, OWN).as_deref(),
        Some("Saving emails an invitation to 2 guests.")
    );
    let one = with_guests(vec![guest("sam@example.com", Role::Required)]);
    assert_eq!(
        create_note(&one, OWN).as_deref(),
        Some("Saving emails an invitation to 1 guest.")
    );
}

#[test]
fn rooms_and_the_organizer_get_no_invitation_and_none_leaves_the_note_out() {
    let none = with_guests(vec![
        guest("room4@resource.example.com", Role::Resource),
        guest(&OWN.to_ascii_uppercase(), Role::Required),
    ]);
    assert_eq!(create_note(&none, OWN), None);
    assert_eq!(create_note(&bare("Lunch"), OWN), None);
}

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: before.to_string().into(),
        after: after.into(),
    }
}

fn timed(start: &str, end: &str) -> EventTimes {
    EventTimes::Timed {
        starts_at: at(start),
        ends_at: at(end),
    }
}

fn addresses(of: &[&str]) -> Vec<rail_core::ops::Untrusted<String>> {
    of.iter()
        .map(|address| address.to_string().into())
        .collect()
}

#[test]
fn an_update_gives_the_event_then_a_row_per_changed_field() {
    let changes = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        place: Some(text("", "Room 5")),
        times: Some(TimesChange {
            before: timed("2025-10-08T08:30:00", "2025-10-08T09:00:00"),
            after: timed("2025-10-09T08:30:00", "2025-10-09T09:00:00"),
        }),
        description: Some(text("Old", "One\nTwo\nThree\nFour")),
        added: vec![guest("kim@example.com", Role::Required)],
        removed: addresses(&["sam@example.com"]),
        role_changed: vec![
            RoleChange {
                address: "dana@example.com".to_string().into(),
                role: Role::Optional,
            },
            RoleChange {
                address: "lee@example.com".to_string().into(),
                role: Role::Required,
            },
        ],
        meeting: Some(MeetingKind::Meet),
    };
    let rows = update_rows("Budget sync", Some(WHEN), false, &changes, ZONE);
    assert_eq!(
        rows.iter().map(ReviewRow::joined).collect::<Vec<_>>(),
        [
            "Budget sync",
            WHEN,
            "",
            "Title: Budget review (was Budget sync)",
            "Start: 2025-10-09 08:30 (was 2025-10-08 08:30)",
            "End: 2025-10-09 09:00 (was 2025-10-08 09:00)",
            "Where: Room 5",
            "Adds: kim@example.com",
            "Removes: sam@example.com",
            "Makes optional: dana@example.com",
            "Makes required: lee@example.com",
            "Meeting: adds Google Meet",
            "Description: changed, 4 lines",
        ]
    );
    let parts = |row: &ReviewRow| (row.text.clone(), row.muted.clone());
    assert_eq!(parts(&rows[0]), ("Budget sync".into(), String::new()));
    assert_eq!(parts(&rows[1]), (String::new(), WHEN.into()));
    let was = (" (was Budget sync)").to_string();
    assert_eq!(parts(&rows[3]), ("Title: Budget review".into(), was));
    assert_eq!(parts(&rows[6]), ("Where: Room 5".into(), String::new()));
}

#[test]
fn a_series_says_so_and_an_emptied_field_says_removed() {
    let changes = EventChanges {
        place: Some(text("Room 4", "")),
        description: Some(text("Agenda", "")),
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };
    let when = "Mon 6 Oct 2025, 09:00 to 09:15, repeats";
    let rows = update_rows("Standup", Some(when), true, &changes, ZONE);
    assert_eq!(
        rows.iter().map(ReviewRow::joined).collect::<Vec<_>>(),
        [
            "Standup",
            when,
            "For: the whole series",
            "",
            "Where: removed (was Room 4)",
            "Meeting: adds Microsoft Teams",
            "Description: removed",
        ]
    );
    assert_eq!(rows[4].muted, " (was Room 4)");
}

#[test]
fn only_the_time_that_moved_has_a_row_and_one_line_is_singular() {
    let changes = EventChanges {
        times: Some(TimesChange {
            before: timed("2025-10-08T08:30:00", "2025-10-08T09:00:00"),
            after: timed("2025-10-08T08:30:00", "2025-10-08T09:30:00"),
        }),
        description: Some(text("", "Agenda")),
        ..EventChanges::default()
    };
    let rows = update_rows("Lunch", None, false, &changes, ZONE);
    assert_eq!(
        rows.iter().map(ReviewRow::joined).collect::<Vec<_>>(),
        [
            "Lunch",
            "",
            "End: 2025-10-08 09:30 (was 2025-10-08 09:00)",
            "Description: changed, 1 line",
        ]
    );
}

#[test]
fn long_lists_in_a_change_stop_after_six() {
    let many = |n: usize| (1..=n).map(|i| format!("g{i}@example.com"));
    let changes = EventChanges {
        added: many(10).map(|a| guest(&a, Role::Optional)).collect(),
        removed: many(7).map(Into::into).collect(),
        ..EventChanges::default()
    };
    let rows = update_rows("Lunch", None, false, &changes, ZONE);
    let rows: Vec<String> = rows.iter().map(ReviewRow::joined).collect();
    let six = "g1@example.com, g2@example.com, g3@example.com, g4@example.com, \
               g5@example.com, g6@example.com";
    assert_eq!(rows[2], format!("Adds: {six} and 4 more"));
    assert_eq!(rows[3], format!("Removes: {six} and 1 more"));
}

#[test]
fn update_rows_stay_unescaped_for_each_front_end_to_escape() {
    let changes = EventChanges {
        title: Some(text("Old\u{7}", "New\u{202e}")),
        ..EventChanges::default()
    };
    let rows = update_rows("Old\u{7}", Some(WHEN), false, &changes, ZONE);
    assert_eq!(rows[0].text, "Old\u{7}");
    assert_eq!(rows[3].joined(), "Title: New\u{202e} (was Old\u{7})");
}

#[test]
fn the_change_note_counts_each_guest_before_and_after_once() {
    let before = [
        (OWN, Role::Required),
        ("sam@example.com", Role::Required),
        ("dana@example.com", Role::Optional),
        (ROOM, Role::Resource),
    ];
    let changes = EventChanges {
        added: vec![
            guest("kim@example.com", Role::Required),
            guest("SAM@example.com", Role::Optional),
        ],
        removed: addresses(&["dana@example.com"]),
        ..EventChanges::default()
    };
    let notes = update_notes(before, &changes, OWN);
    assert_eq!(notes, ["Saving sends the change to 3 guests."]);
    let one = [(OWN, Role::Required), ("sam@example.com", Role::Required)];
    let notes = update_notes(one, &EventChanges::default(), OWN);
    assert_eq!(notes, ["Saving sends the change to 1 guest."]);
    let none = [(OWN, Role::Required), (ROOM, Role::Resource)];
    assert_eq!(update_notes(none, &EventChanges::default(), OWN), NO_NOTES);
}

#[test]
fn the_plain_text_note_comes_only_with_a_description_change() {
    let described = EventChanges {
        description: Some(text("Old", "New")),
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };
    assert_eq!(update_notes([], &described, OWN), [PLAIN_TEXT]);
    let titled = EventChanges {
        title: Some(text("Old", "New")),
        ..EventChanges::default()
    };
    assert_eq!(update_notes([], &titled, OWN), NO_NOTES);
}

#[test]
fn the_two_update_note_comes_only_with_teams_and_a_description_change() {
    let both = EventChanges {
        description: Some(text("Old", "New")),
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };
    let guests = [("sam@example.com", Role::Required)];
    let notes = update_notes(guests, &both, OWN);
    let count = "Saving sends the change to 1 guest.";
    assert_eq!(notes, [count, PLAIN_TEXT, TWO_UPDATES]);
    let teams = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };
    assert_eq!(update_notes([], &teams, OWN), NO_NOTES);
}

#[test]
fn delete_rows_name_the_event_its_calendar_and_who_is_told() {
    let three = delete_rows("Budget sync", Some(WHEN), CALENDAR, 3);
    let told = "3 guests are told it is cancelled.";
    assert_eq!(three, ["Budget sync", WHEN, "Calendar: Work (work)", told]);
    let one = delete_rows("Budget sync", Some(WHEN), CALENDAR, 1);
    assert_eq!(one[3], "1 guest is told it is cancelled.");
    let none = delete_rows("Lunch\u{7}", None, CALENDAR, 0);
    assert_eq!(none, ["Lunch\u{7}", "Calendar: Work (work)"]);
}

#[test]
fn the_guests_told_are_counted_once_without_rooms_or_the_organizer() {
    let entries = [
        (OWN, Role::Required),
        ("sam@example.com", Role::Required),
        ("Sam@Example.com", Role::Optional),
        ("dana@example.com", Role::Optional),
        (ROOM, Role::Resource),
        ("ME@example.com", Role::Optional),
    ];
    assert_eq!(guests_told(entries, OWN), 2);
    assert_eq!(guests_told([], OWN), 0);
}
