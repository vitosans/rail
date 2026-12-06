//! The file a new event opens on: where its Start falls, how long it lasts, and which headers
//! it offers.

use jiff::ZonedDateTime;
use jiff::civil::{Date, date, time};

use super::template::{NEW_EVENT_MINUTES, default_start, template};
use super::tests::{ZONE, ctx};
use super::{FileMode, parse};

/// The zoned time `wall` (`"2025-10-10T14:20"`) in `ZONE`.
fn now(wall: &str) -> ZonedDateTime {
    wall.parse::<jiff::civil::DateTime>()
        .expect("wall time")
        .in_tz(ZONE)
        .expect("zone")
}

const TODAY: Date = date(2025, 10, 10);

#[test]
fn a_new_event_today_starts_at_the_next_whole_hour() {
    assert_eq!(
        default_start(TODAY, &now("2025-10-10T14:20")),
        time(15, 0, 0, 0)
    );
}

#[test]
fn a_new_event_on_the_hour_starts_an_hour_later() {
    assert_eq!(
        default_start(TODAY, &now("2025-10-10T14:00")),
        time(15, 0, 0, 0)
    );
}

#[test]
fn a_new_event_on_another_day_starts_at_nine() {
    let tomorrow = date(2025, 10, 11);
    assert_eq!(
        default_start(tomorrow, &now("2025-10-10T14:20")),
        time(9, 0, 0, 0)
    );
    let yesterday = date(2025, 10, 9);
    assert_eq!(
        default_start(yesterday, &now("2025-10-10T14:20")),
        time(9, 0, 0, 0)
    );
}

#[test]
fn a_new_event_late_today_starts_at_nine() {
    assert_eq!(
        default_start(TODAY, &now("2025-10-10T23:30")),
        time(9, 0, 0, 0)
    );
}

#[test]
fn a_new_event_never_starts_in_an_hour_the_clocks_skip() {
    // The clocks go from 02:00 to 03:00 here, so the hour after 01:20 is 03:00.
    let spring = date(2025, 3, 9);
    assert_eq!(
        default_start(spring, &now("2025-03-09T01:20")),
        time(3, 0, 0, 0)
    );
}

#[test]
fn a_new_event_in_the_hour_the_clocks_repeat_starts_after_now() {
    // The clocks go from 02:00 back to 01:00 here, and the file reads 01:00 as the first one.
    for pass in ["-04:00", "-05:00"] {
        let wall = format!("2025-11-02T01:20{pass}[America/New_York]");
        let start = default_start(date(2025, 11, 2), &wall.parse().expect("zoned time"));
        assert_eq!(start, time(2, 0, 0, 0), "{wall}");
    }
}

#[test]
fn a_new_event_in_a_two_hour_repeat_starts_after_now() {
    // The clocks go from 03:00 back to 01:00 here, so 02:00 repeats too. On the second 01:20 the
    // first 02:00, which the file reads, is past, so the Start is 03:00.
    let passes = [("+02:00", time(2, 0, 0, 0)), ("+00:00", time(3, 0, 0, 0))];
    for (pass, start) in passes {
        let wall = format!("2025-10-26T01:20{pass}[Antarctica/Troll]");
        let now = wall.parse().expect("zoned time");
        assert_eq!(default_start(date(2025, 10, 26), &now), start, "{wall}");
    }
}

#[test]
fn the_template_is_the_headers_with_a_half_hour_on_the_date() {
    let text = template(TODAY, time(15, 0, 0, 0), NEW_EVENT_MINUTES, None);
    assert_eq!(
        text,
        "Title:\nStart: 2025-10-10 15:00\nEnd: 2025-10-10 15:30\nWhere:\nGuests:\nOptional:\n\
         Repeat: no\n\n"
    );
}

#[test]
fn the_template_offers_a_meeting_only_where_the_calendar_makes_one() {
    let start = time(9, 0, 0, 0);
    let offers = template(TODAY, start, NEW_EVENT_MINUTES, Some(true));
    assert!(
        offers.contains("\nOptional:\nMeeting: no\nRepeat: no\n"),
        "{offers}"
    );
    for can_meet in [Some(false), None] {
        let text = template(TODAY, start, NEW_EVENT_MINUTES, can_meet);
        assert!(!text.contains("Meeting"), "{can_meet:?}: {text}");
    }
}

#[test]
fn the_template_reads_back_as_a_new_event_file() {
    let text = template(TODAY, time(15, 0, 0, 0), NEW_EVENT_MINUTES, Some(true));
    let file = parse(&text, &ctx(FileMode::Create), false).expect("the template parses");
    assert_eq!(
        file.start.map(|t| t.to_string()).as_deref(),
        Some("2025-10-10 15:00")
    );
    assert_eq!(
        file.end.map(|t| t.to_string()).as_deref(),
        Some("2025-10-10 15:30")
    );
    assert_eq!(file.title.as_deref(), Some(""));
}
