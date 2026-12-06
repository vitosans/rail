//! The review box's rows for a new event: the calendar, then each header given in the file's
//! own forms, and the note on who is emailed.

use rail_core::calendar::model::Role;
use rail_core::ops::{EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery};

use super::FileMode;
use super::changes::draft;
use super::summary::{REVIEW_LIST, create_note, create_rows};
use super::tests::{OWN, ZONE, at, ctx};

const CALENDAR: &str = "Work (work)";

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
