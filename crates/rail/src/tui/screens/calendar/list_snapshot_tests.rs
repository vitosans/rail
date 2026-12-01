//! Day's and Agenda's snapshots at 90×24 and 150×40: each look, and the states that do not look
//! alike. Day shows Friday 10 October with nothing chosen, as the mock-up does; Agenda opens on
//! Wednesday 8 October with Budget sync chosen.

use crossterm::event::KeyCode;
use jiff::tz::TimeZone;
use rail_core::config::{Icons, TimeFormat};
use rail_core::ops::EventSummary;

use super::fixtures::{BLUE, Setup, all_day, calendar, october, timed};
use super::inspector_fixtures::{SIZES, Shot, budget_sync};
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;

/// `text`'s characters as keys.
fn keys(text: &str) -> Vec<KeyCode> {
    text.chars().map(KeyCode::Char).collect()
}

/// October's events and Monday 13's standup, as the Agenda mock-up has them.
fn october_and_monday() -> Vec<EventSummary> {
    let mut events = october();
    events.push(timed(
        30,
        "UTC",
        "2025-10-13T09:00",
        "2025-10-13T09:15",
        "Standup",
    ));
    events
}

/// The October screen with `events`, in Unicode, in ASCII, and with the 12-hour clock.
fn looks(events: fn() -> Vec<EventSummary>) -> [(&'static str, Setup); 3] {
    let unicode = Setup {
        events: events(),
        ..Setup::october()
    };
    let ascii = Setup {
        icons: Icons::Ascii,
        events: events(),
        ..Setup::october()
    };
    let twelve = Setup {
        clock: Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12),
        events: events(),
        ..Setup::october()
    };
    [("unicode", unicode), ("ascii", ascii), ("12h", twelve)]
}

/// Friday not synced: work's window ends the day before.
fn friday_not_synced() -> Setup {
    let window = ("2025-01-01", "2025-10-10");
    Setup {
        calendars: vec![calendar(1, "work", Some(BLUE), window)],
        ..Setup::october()
    }
}

/// Work's first calendar holds up to Saturday 11 October and its second 13 to 19 October; a
/// fair on the 25th, which neither holds.
fn runs_not_synced() -> Setup {
    let mut events = october();
    events.push(timed(
        31,
        "UTC",
        "2025-10-25T10:00",
        "2025-10-25T11:00",
        "Fair",
    ));
    Setup {
        events,
        calendars: vec![
            calendar(1, "work", Some(BLUE), ("2025-01-01", "2025-10-12")),
            calendar(2, "work", Some(BLUE), ("2025-10-13", "2025-10-20")),
        ],
        ..Setup::october()
    }
}

/// From Saturday 20 December 2025: a party, a countdown into the new year, New Year's Day and a
/// kickoff.
fn year_end() -> Setup {
    let events = vec![
        timed(50, "UTC", "2025-12-24T18:00", "2025-12-24T21:00", "Party"),
        timed(
            51,
            "UTC",
            "2025-12-31T23:00",
            "2026-01-01T00:30",
            "Countdown",
        ),
        all_day(52, "2026-01-01", "2026-01-02", "New Year's Day"),
        timed(53, "UTC", "2026-01-05T09:00", "2026-01-05T10:00", "Kickoff"),
    ];
    Setup::on("2025-12-20", events)
}

#[tokio::test]
async fn day_in_each_look_at_both_sizes() {
    for (width, height) in SIZES {
        for (name, setup) in looks(october) {
            let shot = Shot::new(setup, &keys("d"));
            insta::assert_snapshot!(
                format!("calendar_day_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}

/// Saturday 11 October, read and empty; Friday, not synced, its events with no `free` rows.
#[tokio::test]
async fn day_empty_and_not_synced_at_both_sizes() {
    for (width, height) in SIZES {
        let states = [
            ("empty", Setup::october(), "ld"),
            ("not_synced", friday_not_synced(), "d"),
        ];
        for (name, setup, typed) in states {
            let shot = Shot::new(setup, &keys(typed));
            insta::assert_snapshot!(
                format!("calendar_day_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}

#[tokio::test]
async fn agenda_in_each_look_at_both_sizes() {
    for (width, height) in SIZES {
        let [unicode, ascii, _] = looks(october_and_monday);
        for (name, setup) in [unicode, ascii] {
            let shot = Shot {
                prepare: |fake| fake.set_event(budget_sync()),
                ..Shot::new(setup, &keys("hhAj"))
            };
            insta::assert_snapshot!(
                format!("calendar_agenda_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}

/// A window read and empty, runs not synced broken by a day with events, and a window across
/// the new year.
#[tokio::test]
async fn agenda_empty_not_synced_and_across_a_year_at_both_sizes() {
    for (width, height) in SIZES {
        let states = [
            ("empty", Setup::on("2025-10-10", Vec::new())),
            ("not_synced_run", runs_not_synced()),
            ("across_year", year_end()),
        ];
        for (name, setup) in states {
            let shot = Shot::new(setup, &keys("A"));
            insta::assert_snapshot!(
                format!("calendar_agenda_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}
