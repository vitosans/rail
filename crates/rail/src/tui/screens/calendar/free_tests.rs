//! The day's free spans: busy is a timed event not declined or cancelled, clipped to the day;
//! the spans lie between `DAY_FROM_HOUR` and `DAY_TO_HOUR`, widened for an earlier or later
//! event; overlapping events merge; a gap of no length is no span; and a gap across a clock
//! change is one span, its ends wall times.

use std::slice;

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::calendar::model::{EventStatus, Response};
use rail_core::ops::EventSummary;

use super::fixtures::{all_day, at, timed};
use super::free::{Free, free_spans};

const FRIDAY: Date = date(2025, 10, 10);
const LOS_ANGELES: &str = "America/Los_Angeles";

/// Friday's spans in UTC.
fn friday(events: &[EventSummary]) -> Vec<Free> {
    let events: Vec<&EventSummary> = events.iter().collect();
    free_spans(&events, FRIDAY, &TimeZone::UTC)
}

/// The span between two of Friday's wall times in UTC.
fn span(from: &str, to: &str) -> Free {
    let wall = |time: &str| at("UTC", &format!("2025-10-10T{time}"));
    Free {
        from: wall(from),
        to: wall(to),
    }
}

/// An event on Friday between two wall times in UTC.
fn busy(id: i64, from: &str, to: &str) -> EventSummary {
    let wall = |time: &str| format!("2025-10-10T{time}");
    timed(id, "UTC", &wall(from), &wall(to), "Busy")
}

fn with_response(mut event: EventSummary, response: Response) -> EventSummary {
    event.my_response = response;
    event
}

#[test]
fn overlapping_events_merge_into_one_busy_span() {
    let events = [busy(1, "09:00", "10:00"), busy(2, "09:30", "11:00")];
    assert_eq!(
        friday(&events),
        [span("07:00", "09:00"), span("11:00", "18:00")]
    );
}

#[test]
fn an_event_inside_a_longer_one_leaves_the_longer_one_busy() {
    let events = [busy(1, "09:00", "12:00"), busy(2, "10:00", "11:00")];
    assert_eq!(
        friday(&events),
        [span("07:00", "09:00"), span("12:00", "18:00")]
    );
}

#[test]
fn declined_cancelled_and_all_day_events_are_not_busy() {
    let mut cancelled = busy(2, "12:00", "13:00");
    cancelled.status = EventStatus::Cancelled;
    let events = [
        all_day(1, "2025-10-10", "2025-10-11", "Holiday"),
        cancelled,
        with_response(busy(3, "10:00", "11:00"), Response::Declined),
        busy(4, "14:00", "15:00"),
    ];
    assert_eq!(
        friday(&events),
        [span("07:00", "14:00"), span("15:00", "18:00")]
    );
}

#[test]
fn tentative_and_unanswered_events_are_busy() {
    let events = [
        with_response(busy(1, "09:00", "10:00"), Response::Tentative),
        with_response(busy(2, "11:00", "12:00"), Response::NeedsAction),
    ];
    assert_eq!(
        friday(&events),
        [
            span("07:00", "09:00"),
            span("10:00", "11:00"),
            span("12:00", "18:00")
        ]
    );
}

#[test]
fn an_event_from_yesterday_ending_at_half_past_ten_starts_the_first_span_then() {
    let overnight = timed(1, "UTC", "2025-10-09T22:00", "2025-10-10T10:30", "Flight");
    assert_eq!(friday(&[overnight]), [span("10:30", "18:00")]);
}

#[test]
fn an_event_running_into_tomorrow_is_busy_to_the_days_end() {
    let late = timed(1, "UTC", "2025-10-10T23:00", "2025-10-11T01:00", "Release");
    assert_eq!(friday(&[late]), [span("07:00", "23:00")]);
}

#[test]
fn the_bounds_widen_for_an_early_or_a_late_event() {
    let early = busy(1, "06:00", "06:30");
    let late = busy(2, "20:00", "21:00");
    assert_eq!(friday(slice::from_ref(&early)), [span("06:30", "18:00")]);
    assert_eq!(friday(slice::from_ref(&late)), [span("07:00", "20:00")]);
    assert_eq!(friday(&[early, late]), [span("06:30", "20:00")]);
}

#[test]
fn a_gap_of_no_length_is_no_span() {
    let back_to_back = [busy(1, "09:00", "10:00"), busy(2, "10:00", "11:00")];
    assert_eq!(
        friday(&back_to_back),
        [span("07:00", "09:00"), span("11:00", "18:00")]
    );
    let at_the_bounds = [busy(1, "07:00", "08:00"), busy(2, "17:00", "18:00")];
    assert_eq!(friday(&at_the_bounds), [span("08:00", "17:00")]);
}

#[test]
fn a_day_with_no_busy_time_has_no_spans() {
    let declined = with_response(busy(1, "09:00", "10:00"), Response::Declined);
    let holiday = all_day(2, "2025-10-10", "2025-10-11", "Holiday");
    assert_eq!(friday(&[]), []);
    assert_eq!(friday(&[declined]), [], "only declined");
    assert_eq!(friday(&[holiday]), [], "only all day");
}

/// A gap across a clock change is one span, its ends the wall times: an event from midnight to
/// half past, the next at 08:00, and the last span ending at 18:00 wall time, not 18 hours in.
#[test]
fn a_gap_across_either_2026_clock_change_in_los_angeles_is_one_span_in_wall_time() {
    let zone = TimeZone::get(LOS_ANGELES).expect("zone");
    for day in ["2026-03-08", "2026-11-01"] {
        let wall = |time: &str| format!("{day}T{time}");
        let events = [
            timed(1, LOS_ANGELES, &wall("00:00"), &wall("00:30"), "Late call"),
            timed(2, LOS_ANGELES, &wall("08:00"), &wall("09:00"), "Breakfast"),
        ];
        let events: Vec<&EventSummary> = events.iter().collect();
        let date: Date = day.parse().expect("date");
        let at_wall = |time: &str| at(LOS_ANGELES, &wall(time));
        assert_eq!(
            free_spans(&events, date, &zone),
            [
                Free {
                    from: at_wall("00:30"),
                    to: at_wall("08:00"),
                },
                Free {
                    from: at_wall("09:00"),
                    to: at_wall("18:00"),
                },
            ],
            "{day}"
        );
    }
}
