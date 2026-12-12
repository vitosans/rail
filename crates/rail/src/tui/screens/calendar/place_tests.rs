//! Where an event lands: all-day ends exclusive, a timed end at local midnight, a three-day
//! event, the 23- and 25-hour days in Los Angeles, a Tokyo event placed by the clock's zone, a
//! zero-length event, and the order within a day.

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::ops::EventSummary;

use super::fixtures::{all_day, timed};
use super::place::by_day;

const LOS_ANGELES: &str = "America/Los_Angeles";

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).expect("a zone jiff knows")
}

/// The ids on each day from `from`, and whether each shows its start time there.
fn landed(events: &[EventSummary], tz: &str, from: Date, days: usize) -> Vec<Vec<(i64, bool)>> {
    by_day(events, &zone(tz), from, days)
        .iter()
        .map(|day| {
            day.iter()
                .map(|placed| (placed.event.id, placed.starts_at.is_some()))
                .collect()
        })
        .collect()
}

#[test]
fn an_all_day_event_ends_before_its_end_date() {
    let events = [all_day(1, "2025-10-01", "2025-10-03", "Offsite")];
    let days = landed(&events, "UTC", date(2025, 9, 30), 4);
    assert_eq!(days, [vec![], vec![(1, false)], vec![(1, false)], vec![]]);
}

#[test]
fn a_timed_event_ending_at_local_midnight_stays_on_its_day() {
    let events = [timed(
        1,
        LOS_ANGELES,
        "2025-10-01T22:00",
        "2025-10-02T00:00",
        "Late",
    )];
    let days = landed(&events, LOS_ANGELES, date(2025, 10, 1), 2);
    assert_eq!(days, [vec![(1, true)], vec![]]);
}

#[test]
fn a_three_day_event_shows_its_time_on_its_first_day_only() {
    let events = [timed(
        1,
        "UTC",
        "2025-10-01T10:00",
        "2025-10-03T11:00",
        "Trip",
    )];
    let days = landed(&events, "UTC", date(2025, 10, 1), 4);
    assert_eq!(
        days,
        [vec![(1, true)], vec![(1, false)], vec![(1, false)], vec![]]
    );
}

#[test]
fn the_short_and_long_days_in_los_angeles_hold_their_own_hours() {
    let events = [
        // 2026-03-08 has 23 hours, 2026-11-01 has 25.
        timed(
            1,
            LOS_ANGELES,
            "2026-03-08T00:00",
            "2026-03-09T00:00",
            "Short day",
        ),
        timed(
            2,
            LOS_ANGELES,
            "2026-03-08T23:30",
            "2026-03-09T00:30",
            "Across",
        ),
        timed(
            3,
            LOS_ANGELES,
            "2026-11-01T00:00",
            "2026-11-02T00:00",
            "Long day",
        ),
        timed(
            4,
            LOS_ANGELES,
            "2026-11-01T23:30",
            "2026-11-01T23:45",
            "Last hour",
        ),
    ];
    let march = landed(&events, LOS_ANGELES, date(2026, 3, 8), 2);
    assert_eq!(march, [vec![(1, true), (2, true)], vec![(2, false)]]);
    let november = landed(&events, LOS_ANGELES, date(2026, 11, 1), 2);
    assert_eq!(november, [vec![(3, true), (4, true)], vec![]]);
}

#[test]
fn a_tokyo_event_lands_by_the_clocks_zone() {
    // 08:00 in Tokyo on 2 October is 23:00 UTC on 1 October.
    let events = [timed(
        1,
        "Asia/Tokyo",
        "2025-10-02T08:00",
        "2025-10-02T09:00",
        "Tokyo call",
    )];
    assert_eq!(
        landed(&events, "UTC", date(2025, 10, 1), 2),
        [vec![(1, true)], vec![]]
    );
    assert_eq!(
        landed(&events, "Asia/Tokyo", date(2025, 10, 1), 2),
        [vec![], vec![(1, true)]]
    );
}

#[test]
fn a_zero_length_event_lands_on_its_start_day() {
    let events = [
        timed(1, "UTC", "2025-10-02T00:00", "2025-10-02T00:00", "Reminder"),
        all_day(2, "2025-10-02", "2025-10-01", "Backwards"),
    ];
    assert_eq!(
        landed(&events, "UTC", date(2025, 10, 1), 3),
        [vec![], vec![(2, false), (1, true)], vec![]]
    );
}

#[test]
fn a_day_lists_all_day_events_first_then_by_start_then_by_id() {
    let events = [
        timed(5, "UTC", "2025-10-02T09:00", "2025-10-02T10:00", "Standup"),
        timed(
            4,
            "UTC",
            "2025-10-02T09:00",
            "2025-10-02T09:30",
            "Also nine",
        ),
        timed(3, "UTC", "2025-10-02T08:00", "2025-10-02T08:30", "Early"),
        timed(
            2,
            "UTC",
            "2025-10-01T20:00",
            "2025-10-02T02:00",
            "Overnight",
        ),
        all_day(1, "2025-10-02", "2025-10-03", "Offsite"),
    ];
    let day = landed(&events, "UTC", date(2025, 10, 2), 1);
    assert_eq!(
        day,
        [vec![
            (2, false),
            (1, false),
            (3, true),
            (4, true),
            (5, true)
        ]]
    );
}

#[test]
fn days_before_the_grid_and_bad_dates_land_nowhere() {
    let events = [
        all_day(1, "2025-09-01", "2025-09-03", "Before"),
        all_day(2, "not a date", "2025-10-03", "Broken"),
    ];
    assert_eq!(
        landed(&events, "UTC", date(2025, 10, 1), 2),
        [vec![], vec![]]
    );
}
