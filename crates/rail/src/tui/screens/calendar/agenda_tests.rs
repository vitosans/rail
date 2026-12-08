//! Agenda's rows: a heading per day with events, after the cursor column, and the days without
//! left out unless they hold the cursor with nothing chosen (days with only notes are in
//! `agenda_notes_tests.rs`); an event over several days on each of them, with its range there;
//! days not synced collapsed into run lines, one not synced but with events breaking the run; a
//! window with no events giving the cursor heading, its runs and then why; and the chosen event
//! marked on the cursor's day only.

use crossterm::event::KeyCode;
use rail_core::ops::EventSummary;

use super::CalendarScreen;
use super::fixtures::{Answers, BLUE, Setup, calendar, october, press, rows, timed};

/// The body's rows at 24 rows: the terminal's less the header and the hint bar.
const BODY_ROWS: usize = 22;
/// Friday 10 October, the test clock's day, in Agenda with nothing chosen and the cursor on
/// another day.
const FRIDAY: [&str; 5] = [
    " FRI 10 OCT, TODAY",
    " ●  09:00-09:15 Standup",
    " ●  12:00-13:00 Lunch",
    " ●  14:00-15:00 Retro",
    " ●  16:00-17:00 Drinks",
];

async fn keys(screen: &mut CalendarScreen, text: &str) {
    for key in text.chars() {
        press(screen, KeyCode::Char(key)).await;
    }
}

/// The body's rows at 90 × 24, trimmed, the blank rows under the list left out.
fn agenda(screen: &CalendarScreen) -> Vec<String> {
    let rows = rows(screen, 90, 24);
    let body = rows.iter().skip(1).take(BODY_ROWS);
    let trimmed = body.map(|row| row.trim_end().to_string());
    trimmed.filter(|row| !row.is_empty()).collect()
}

/// October's events and one more.
fn october_and(event: EventSummary) -> Vec<EventSummary> {
    let mut events = october();
    events.push(event);
    events
}

/// A night shift from Monday 20 October at 22:00 to Wednesday at 01:00.
fn night_shift() -> EventSummary {
    timed(
        40,
        "UTC",
        "2025-10-20T22:00",
        "2025-10-22T01:00",
        "Night shift",
    )
}

#[tokio::test]
async fn days_with_events_get_a_heading_and_the_days_without_are_left_out() {
    let monday = timed(30, "UTC", "2025-10-13T09:00", "2025-10-13T09:15", "Standup");
    let mut screen = Setup {
        events: october_and(monday),
        ..Setup::october()
    }
    .shown()
    .await;
    keys(&mut screen, "hhA").await;
    let mut expected = vec![
        "▸WED 8 OCT",
        " ?  08:00-08:45 Budget sync",
        " ●  09:00-09:15 Standup",
        " THU 9 OCT",
        " ✗  08:00-08:45 Vendor call",
        " ●  09:00-09:15 Standup",
    ];
    expected.extend(FRIDAY);
    expected.extend([" MON 13 OCT", " ●  09:00-09:15 Standup"]);
    assert_eq!(agenda(&screen), expected);
}

#[tokio::test]
async fn an_event_over_three_days_shows_on_each_with_its_range_there() {
    let mut screen = Setup::on("2025-10-20", vec![night_shift()]).shown().await;
    keys(&mut screen, "A").await;
    assert_eq!(
        agenda(&screen),
        [
            "▸MON 20 OCT, TODAY",
            " ●  from 22:00  Night shift",
            " TUE 21 OCT",
            " ●  all day     Night shift",
            " WED 22 OCT",
            " ●  to 01:00    Night shift",
        ]
    );
}

/// Work's first calendar holds up to Saturday 11 October and its second 13 to 19 October, so
/// Sunday 12 is one day not synced and 20 October on a run, broken by the fair on the 25th.
#[tokio::test]
async fn days_not_synced_collapse_into_runs_and_one_with_events_breaks_the_run() {
    let fair = timed(31, "UTC", "2025-10-25T10:00", "2025-10-25T11:00", "Fair");
    let mut screen = Setup {
        events: october_and(fair),
        calendars: vec![
            calendar(1, "work", Some(BLUE), ("2025-01-01", "2025-10-12")),
            calendar(2, "work", Some(BLUE), ("2025-10-13", "2025-10-20")),
        ],
        ..Setup::october()
    }
    .shown()
    .await;
    keys(&mut screen, "A").await;
    let mut expected = vec!["▸FRI 10 OCT, TODAY"];
    expected.extend(&FRIDAY[1..]);
    expected.extend([
        "Rail has not synced 12 Oct 2025.",
        "Rail has not synced 20 Oct to 24 Oct 2025.",
        " SAT 25 OCT",
        "Rail has not synced this day.",
        " ●  10:00-11:00 Fair",
        "Rail has not synced 26 Oct to 8 Nov 2025.",
    ]);
    assert_eq!(agenda(&screen), expected);
}

#[tokio::test]
async fn a_window_with_no_events_gives_its_runs_then_why() {
    let held = Setup {
        answers: Answers::Held,
        ..Setup::on("2025-10-10", Vec::new())
    };
    let failed = Setup {
        answers: Answers::Failed("the store is busy"),
        ..Setup::on("2025-10-10", Vec::new())
    };
    let short = Setup {
        calendars: vec![calendar(
            1,
            "work",
            Some(BLUE),
            ("2025-01-01", "2025-10-20"),
        )],
        ..Setup::on("2025-10-10", Vec::new())
    };
    let cases = [
        (held, vec!["▸FRI 10 OCT, TODAY", "Reading…"]),
        (failed, vec!["▸FRI 10 OCT, TODAY", "Not read."]),
        (
            Setup::on("2025-10-10", Vec::new()),
            vec!["▸FRI 10 OCT, TODAY", "No events in these 30 days."],
        ),
        (
            short,
            vec![
                "▸FRI 10 OCT, TODAY",
                "Rail has not synced 20 Oct to 8 Nov 2025.",
                "No events in these 30 days.",
            ],
        ),
    ];
    for (setup, expected) in cases {
        let mut screen = setup.shown().await;
        keys(&mut screen, "A").await;
        assert_eq!(agenda(&screen), expected);
    }
}

/// The night shift shows on three days, chosen on Monday, the cursor's day: only that row has
/// the mark.
#[tokio::test]
async fn the_chosen_event_is_marked_on_the_cursors_day_only() {
    let mut screen = Setup::on("2025-10-20", vec![night_shift()]).shown().await;
    keys(&mut screen, "JA").await;
    let shown = agenda(&screen);
    assert_eq!(
        shown.get(1..4),
        Some(
            &[
                "▸●  from 22:00  Night shift".to_string(),
                " TUE 21 OCT".to_string(),
                " ●  all day     Night shift".to_string(),
            ][..]
        )
    );
}
