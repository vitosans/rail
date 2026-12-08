//! The inspector's details as lines, before wrapping: Budget sync line by line, each form of the
//! when line, the organizer and answer lines, a join link kept to one row, and the notes while
//! the read is out or after it failed. `details_body_tests.rs` has the rest.

use jiff::tz::TimeZone;
use rail_core::calendar::model::{EventStatus, Response, Role};
use rail_core::config::TimeFormat;
use rail_core::ops::{CalendarInfo, EventDetail, EventSummary, Organizer};

use super::details::{ChangeKeys, DetailLine, Read, Source, detail_lines};
use super::fixtures::{BLUE, WIDE, all_day, attendee, calendar, detail, timed};
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;
use crate::tui::text::width;

/// The details' text columns at 150×40: the inspector's 42 inner columns but the scrollbar's.
pub(super) const COLS: usize = 41;
/// The when line of `plain()`.
pub(super) const PLAIN_WHEN: &str = "Wed 8 Oct 2025, 08:30 to 09:00";
const READING: &str = "Reading the attendees and description…";

pub(super) fn utc() -> Clock {
    Clock::fixed(NOW, TimeZone::UTC)
}

/// Budget sync on Wednesday morning, with no answer to give: its lines are the summary and the
/// when line alone.
pub(super) fn plain() -> EventSummary {
    EventSummary {
        my_response: Response::None,
        ..timed(
            5,
            "UTC",
            "2025-10-08T08:30",
            "2025-10-08T09:00",
            "Budget sync",
        )
    }
}

pub(super) fn texts(lines: &[DetailLine]) -> Vec<String> {
    lines.iter().map(|line| line.text.clone()).collect()
}

pub(super) fn muted(lines: &[DetailLine]) -> Vec<String> {
    let muted = lines.iter().filter(|line| line.muted);
    muted.map(|line| line.text.clone()).collect()
}

/// The lines of `event` while its read is out, with no calendar.
fn pending(event: &EventSummary, clock: &Clock) -> Vec<String> {
    let source = Source {
        event,
        read: Read::Pending,
        calendar: None,
        clock,
        cols: COLS,
        answer_key: "y".into(),
        change_keys: ChangeKeys::default(),
        note: None,
    };
    texts(&detail_lines(&source))
}

/// The first line starting with `label`.
fn labelled(lines: &[String], label: &str) -> Option<String> {
    lines.iter().find(|line| line.starts_with(label)).cloned()
}

/// Line `at`, if there is one.
pub(super) fn line(lines: &[String], at: usize) -> Option<&str> {
    lines.get(at).map(String::as_str)
}

/// The lines from `at` on.
pub(super) fn from(lines: &[String], at: usize) -> Vec<&str> {
    lines.iter().skip(at).map(String::as_str).collect()
}

/// Budget sync, read, as the details show it at 150×40.
fn budget_sync() -> EventDetail {
    let event = EventSummary {
        recurring: true,
        location: Some("Room 4".into()),
        my_response: Response::NeedsAction,
        organizer: Some(Organizer {
            address: "dana@example.com".into(),
            name: Some("Dana Lee".into()),
        }),
        join_url: Some("https://meet.example.com/abc-defg".into()),
        ..plain()
    };
    let attendees = vec![
        attendee(
            "ana@example.com",
            Some("Ana Diaz"),
            Response::Accepted,
            Role::Required,
        ),
        attendee(
            "kim@example.com",
            Some("Kim Park"),
            Response::NeedsAction,
            Role::Required,
        ),
        attendee(
            "sam@example.com",
            Some("Sam Roe"),
            Response::Declined,
            Role::Optional,
        ),
    ];
    detail(event, Some("Q4 numbers first, then hiring."), attendees)
}

#[test]
fn budget_sync_reads_line_by_line() {
    let detail = budget_sync();
    let work = CalendarInfo {
        name: "Work".into(),
        ..calendar(1, "work", Some(BLUE), WIDE)
    };
    let clock = utc();
    let lines = detail_lines(&Source {
        event: &detail.event,
        read: Read::Held(&detail),
        calendar: Some(&work),
        clock: &clock,
        cols: COLS,
        answer_key: "y".into(),
        change_keys: ChangeKeys::default(),
        note: None,
    });

    assert_eq!(
        texts(&lines),
        vec![
            "Budget sync",
            "Wed 8 Oct 2025, 08:30 to 09:00, repeats",
            "Calendar: Work (work)",
            "Where: Room 4",
            "Organizer: Dana Lee <dana@example.com>",
            "Your answer: needs reply (y answers)",
            "Join: https://meet.example.com/abc-defg",
            "Attendees: 3 (1 accepted, 1 declined, 1 needs reply)",
            "accepted    Ana Diaz",
            "needs reply Kim Park",
            "declined    Sam Roe (optional)",
            "",
            "Q4 numbers first, then hiring.",
        ]
    );
    assert!(muted(&lines).is_empty(), "nothing is muted");
}

#[test]
fn the_when_line_covers_each_kind_of_event() {
    let cases = [
        (plain(), PLAIN_WHEN),
        (
            timed(2, "UTC", "2025-10-10T22:00", "2025-10-11T01:00", "Late"),
            "Fri 10 Oct 2025, 22:00 to Sat 11 Oct 2025, 01:00",
        ),
        (
            timed(
                3,
                "UTC",
                "2025-10-10T23:00",
                "2025-10-11T00:00",
                "To midnight",
            ),
            "Fri 10 Oct 2025, 23:00 to 00:00",
        ),
        (
            all_day(4, "2025-10-10", "2025-10-11", "Holiday"),
            "Fri 10 Oct 2025, all day",
        ),
        (
            all_day(5, "2025-10-01", "2025-10-03", "Offsite"),
            "Wed 1 Oct 2025 to Thu 2 Oct 2025, all day",
        ),
        (
            timed(6, "UTC", "2025-12-31T23:00", "2026-01-01T01:00", "New year"),
            "Wed 31 Dec 2025, 23:00 to Thu 1 Jan 2026, 01:00",
        ),
        (
            all_day(7, "2025-12-31", "2026-01-02", "Break"),
            "Wed 31 Dec 2025 to Thu 1 Jan 2026, all day",
        ),
        (
            EventSummary {
                recurring: true,
                ..all_day(8, "2025-10-10", "2025-10-11", "Weekly")
            },
            "Fri 10 Oct 2025, all day, repeats",
        ),
    ];
    for (event, expected) in cases {
        let event = EventSummary {
            my_response: Response::None,
            ..event
        };
        let lines = pending(&event, &utc());
        assert_eq!(line(&lines, 1), Some(expected), "event {}", event.id);
    }
}

#[test]
fn in_12_hour_time_the_when_line_says_am_and_pm() {
    let clock = Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12);
    let event = EventSummary {
        when: timed(1, "UTC", "2025-10-08T08:30", "2025-10-08T13:00", "s").when,
        ..plain()
    };

    let lines = pending(&event, &clock);

    assert_eq!(line(&lines, 1), Some("Wed 8 Oct 2025, 8:30 am to 1:00 pm"));
}

#[test]
fn the_when_line_is_in_the_clocks_zone_and_not_the_events() {
    let zone = TimeZone::get("America/Los_Angeles").expect("zone");
    let clock = Clock::fixed(NOW, zone);
    let event = EventSummary {
        when: timed(1, "UTC", "2025-10-08T16:00", "2025-10-08T17:00", "s").when,
        ..plain()
    };

    let lines = pending(&event, &clock);

    assert_eq!(line(&lines, 1), Some("Wed 8 Oct 2025, 09:00 to 10:00"));
}

#[test]
fn a_cancelled_event_says_so_under_its_summary() {
    let event = EventSummary {
        status: EventStatus::Cancelled,
        ..plain()
    };

    let lines = pending(&event, &utc());

    assert_eq!(
        lines,
        vec!["Budget sync", "Cancelled.", PLAIN_WHEN, READING]
    );
}

#[test]
fn the_organizer_is_named_with_the_address_or_is_you() {
    let dana = |name: Option<&str>| {
        Some(Organizer {
            address: "dana@example.com".into(),
            name: name.map(Into::into),
        })
    };
    let cases = [
        (
            dana(Some("Dana Lee")),
            Response::None,
            "Organizer: Dana Lee <dana@example.com>",
        ),
        (dana(None), Response::None, "Organizer: dana@example.com"),
        (
            dana(Some("")),
            Response::None,
            "Organizer: dana@example.com",
        ),
        (
            dana(Some("Dana Lee")),
            Response::Organizer,
            "Organizer: you",
        ),
        (None, Response::Organizer, "Organizer: you"),
    ];
    for (organizer, my_response, expected) in cases {
        let event = EventSummary {
            organizer,
            my_response,
            ..plain()
        };
        let lines = pending(&event, &utc());
        assert_eq!(labelled(&lines, "Organizer:").as_deref(), Some(expected));
    }
    let nobody = pending(&plain(), &utc());
    assert_eq!(labelled(&nobody, "Organizer:"), None);
}

#[test]
fn your_answer_is_left_out_for_the_organizer_and_for_none() {
    let cases = [
        (
            Response::NeedsAction,
            Some("Your answer: needs reply (y answers)"),
        ),
        (Response::Accepted, Some("Your answer: accepted")),
        (Response::Tentative, Some("Your answer: tentative")),
        (Response::Declined, Some("Your answer: declined")),
        (Response::Organizer, None),
        (Response::None, None),
    ];
    for (my_response, expected) in cases {
        let event = EventSummary {
            my_response,
            ..plain()
        };
        let lines = pending(&event, &utc());
        assert_eq!(labelled(&lines, "Your answer:").as_deref(), expected);
    }
}

#[test]
fn an_empty_summary_reads_no_title_and_an_empty_location_is_left_out() {
    let event = EventSummary {
        summary: "".into(),
        location: Some("".into()),
        ..plain()
    };

    let lines = pending(&event, &utc());

    assert_eq!(lines, vec!["(no title)", PLAIN_WHEN, READING]);
}

#[test]
fn a_long_join_link_is_cut_to_one_row() {
    let link = format!(
        "https://teams.example.com/l/meetup-join/{}",
        "a".repeat(160)
    );
    assert_eq!(link.len(), 200, "the link is 200 characters");
    let event = EventSummary {
        join_url: Some(link.into()),
        ..plain()
    };

    let lines = pending(&event, &utc());

    let join = labelled(&lines, "Join:").unwrap_or_default();
    assert_eq!(width(&join), COLS, "{join}");
    assert!(
        join.starts_with("Join: https://teams.example.com/l/"),
        "{join}"
    );
    assert!(join.ends_with('…'), "{join}");
}

#[test]
fn until_the_read_answers_the_summary_lines_show_with_a_note() {
    let event = plain();
    let clock = utc();
    let source = |read| Source {
        event: &event,
        read,
        calendar: None,
        clock: &clock,
        cols: COLS,
        answer_key: "y".into(),
        change_keys: ChangeKeys::default(),
        note: None,
    };

    let reading = detail_lines(&source(Read::Pending));
    let failed = detail_lines(&source(Read::Failed));

    assert_eq!(texts(&reading), vec!["Budget sync", PLAIN_WHEN, READING]);
    assert_eq!(muted(&reading), vec![READING]);
    let not_read = "Could not read the attendees and description.";
    assert_eq!(texts(&failed), vec!["Budget sync", PLAIN_WHEN, not_read]);
    assert_eq!(muted(&failed), vec![not_read]);
}

#[test]
fn the_read_event_replaces_the_summary_in_hand() {
    let in_hand = plain();
    let read = detail(
        EventSummary {
            summary: "Budget sync, moved".into(),
            ..plain()
        },
        None,
        Vec::new(),
    );
    let clock = utc();

    let lines = detail_lines(&Source {
        event: &in_hand,
        read: Read::Held(&read),
        calendar: None,
        clock: &clock,
        cols: COLS,
        answer_key: "y".into(),
        change_keys: ChangeKeys::default(),
        note: None,
    });

    assert_eq!(texts(&lines), vec!["Budget sync, moved", PLAIN_WHEN]);
}
