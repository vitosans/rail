//! Repeats in each provider's form: every repeat with every end, the local date a series starts
//! on, and the last day written as the provider reads it.

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::recurrence::{google_rule, graph_recurrence};
use crate::calendar::event::{EventTimes, Repeat, RepeatEnd, RepeatEvery};
use crate::calendar::event_rules::local_start_date;
use crate::ops::calendar::UNKNOWN_ZONE;

const LOS_ANGELES: &str = "America/Los_Angeles";
const PACIFIC: &str = "Pacific Standard Time";
/// 17:30 on Wednesday 2025-10-08 in Los Angeles: 00:30 on Thursday in UTC.
const WEDNESDAY_EVENING: i64 = 1_759_969_800;

const EVERY: [RepeatEvery; 6] = [
    RepeatEvery::Daily,
    RepeatEvery::Weekdays,
    RepeatEvery::Weekly,
    RepeatEvery::EveryTwoWeeks,
    RepeatEvery::Monthly,
    RepeatEvery::Yearly,
];

fn repeat(every: RepeatEvery, end: RepeatEnd) -> Repeat {
    Repeat { every, end }
}

fn until(day: &str) -> RepeatEnd {
    RepeatEnd::Until { date: day.into() }
}

/// The ends the tests try, the until day being 2025-12-31.
fn ends() -> [RepeatEnd; 3] {
    [
        RepeatEnd::Never,
        RepeatEnd::Times { count: 3 },
        until("2025-12-31"),
    ]
}

/// Google's line for `every`, without its end.
fn google_every(every: RepeatEvery) -> &'static str {
    match every {
        RepeatEvery::Daily => "RRULE:FREQ=DAILY",
        RepeatEvery::Weekdays => "RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR",
        RepeatEvery::Weekly => "RRULE:FREQ=WEEKLY",
        RepeatEvery::EveryTwoWeeks => "RRULE:FREQ=WEEKLY;INTERVAL=2",
        RepeatEvery::Monthly => "RRULE:FREQ=MONTHLY",
        RepeatEvery::Yearly => "RRULE:FREQ=YEARLY",
    }
}

/// Graph's pattern for `every` from a start on Wednesday 2025-10-08.
fn graph_pattern(every: RepeatEvery) -> Value {
    let weekly = |interval: u8, days: Value| {
        json!({"type": "weekly", "interval": interval, "daysOfWeek": days,
               "firstDayOfWeek": "sunday"})
    };
    match every {
        RepeatEvery::Daily => json!({"type": "daily", "interval": 1}),
        RepeatEvery::Weekdays => weekly(
            1,
            json!(["monday", "tuesday", "wednesday", "thursday", "friday"]),
        ),
        RepeatEvery::Weekly => weekly(1, json!(["wednesday"])),
        RepeatEvery::EveryTwoWeeks => weekly(2, json!(["wednesday"])),
        RepeatEvery::Monthly => json!({"type": "absoluteMonthly", "interval": 1, "dayOfMonth": 8}),
        RepeatEvery::Yearly => {
            json!({"type": "absoluteYearly", "interval": 1, "dayOfMonth": 8, "month": 10})
        }
    }
}

/// Graph's range for `end` from 2025-10-08, in Pacific Standard Time.
fn graph_range(end: &RepeatEnd) -> Value {
    let mut range = json!({"startDate": "2025-10-08", "recurrenceTimeZone": PACIFIC});
    match end {
        RepeatEnd::Never => range["type"] = json!("noEnd"),
        RepeatEnd::Times { count } => {
            range["type"] = json!("numbered");
            range["numberOfOccurrences"] = json!(count);
        }
        RepeatEnd::Until { date } => {
            range["type"] = json!("endDate");
            range["endDate"] = json!(date);
        }
    }
    range
}

/// The local date of the Wednesday evening start in Los Angeles.
fn wednesday() -> Date {
    let times = EventTimes::Timed {
        starts_at: WEDNESDAY_EVENING,
        ends_at: WEDNESDAY_EVENING + 3_600,
    };
    local_start_date(&times, &TimeZone::get(LOS_ANGELES).unwrap()).unwrap()
}

#[test]
fn a_start_late_in_the_evening_keeps_its_local_date_weekday_and_day() {
    let start = wednesday();
    assert_eq!(start, date(2025, 10, 8));

    let weekly = graph_recurrence(
        &repeat(RepeatEvery::Weekly, RepeatEnd::Never),
        start,
        PACIFIC,
    );
    let weekly = weekly.unwrap();
    assert_eq!(weekly["range"]["startDate"], json!("2025-10-08"));
    assert_eq!(weekly["pattern"]["daysOfWeek"], json!(["wednesday"]));

    let monthly = graph_recurrence(
        &repeat(RepeatEvery::Monthly, RepeatEnd::Never),
        start,
        PACIFIC,
    );
    assert_eq!(monthly.unwrap()["pattern"]["dayOfMonth"], json!(8));

    let yearly = graph_recurrence(
        &repeat(RepeatEvery::Yearly, RepeatEnd::Never),
        start,
        PACIFIC,
    );
    let yearly = yearly.unwrap();
    assert_eq!(yearly["pattern"]["month"], json!(10));
    assert_eq!(yearly["pattern"]["dayOfMonth"], json!(8));
}

#[test]
fn a_timed_until_is_the_last_second_of_that_day_in_the_zone_as_utc() {
    let rule = google_rule(
        &repeat(RepeatEvery::Weekly, until("2025-12-31")),
        false,
        LOS_ANGELES,
    );
    assert_eq!(rule.unwrap(), "RRULE:FREQ=WEEKLY;UNTIL=20260101T075959Z");
}

#[test]
fn a_timed_until_on_the_day_the_clocks_go_back_takes_that_evening_s_offset() {
    let rule = google_rule(
        &repeat(RepeatEvery::Daily, until("2026-11-01")),
        false,
        LOS_ANGELES,
    );
    assert_eq!(rule.unwrap(), "RRULE:FREQ=DAILY;UNTIL=20261102T075959Z");
}

#[test]
fn a_timed_until_whose_last_second_the_clocks_skip_ends_at_the_last_second_before_the_gap() {
    // America/Nuuk skips 23:00 to 23:59:59 on 2026-03-28: the series ends at 22:59:59 (-02).
    for zone in ["America/Nuuk", "America/Godthab"] {
        let rule = google_rule(
            &repeat(RepeatEvery::Daily, until("2026-03-28")),
            false,
            zone,
        );
        assert_eq!(
            rule.unwrap(),
            "RRULE:FREQ=DAILY;UNTIL=20260329T005959Z",
            "{zone}"
        );
    }
}

#[test]
fn an_all_day_until_is_the_date() {
    let rule = google_rule(
        &repeat(RepeatEvery::Weekly, until("2025-12-31")),
        true,
        LOS_ANGELES,
    );
    assert_eq!(rule.unwrap(), "RRULE:FREQ=WEEKLY;UNTIL=20251231");
}

#[test]
fn every_google_repeat_with_every_end_is_one_line() {
    for every in EVERY {
        for (all_day, until_words) in [(false, "20260101T075959Z"), (true, "20251231")] {
            let expected = [
                google_every(every).to_string(),
                format!("{};COUNT=3", google_every(every)),
                format!("{};UNTIL={until_words}", google_every(every)),
            ];
            for (end, line) in ends().into_iter().zip(expected) {
                let rule = google_rule(&repeat(every, end.clone()), all_day, LOS_ANGELES);
                assert_eq!(rule, Ok(line), "{every:?} {end:?} all day {all_day}");
            }
        }
    }
}

#[test]
fn every_graph_repeat_with_every_end_is_its_pattern_and_range() {
    for every in EVERY {
        for end in ends() {
            let recurrence = graph_recurrence(&repeat(every, end.clone()), wednesday(), PACIFIC);
            let expected = json!({"pattern": graph_pattern(every), "range": graph_range(&end)});
            assert_eq!(recurrence, Ok(expected), "{every:?} {end:?}");
        }
    }
}

#[test]
fn a_weekly_series_repeats_on_the_weekday_it_starts() {
    let days = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    for (offset, day) in (0_i8..).zip(days) {
        let start = date(2025, 10, 6 + offset);
        let weekly = repeat(RepeatEvery::Weekly, RepeatEnd::Never);
        let recurrence = graph_recurrence(&weekly, start, PACIFIC).unwrap();
        assert_eq!(recurrence["pattern"]["daysOfWeek"], json!([day]), "{start}");
    }
}

#[test]
fn a_count_is_sent_as_given() {
    let end = RepeatEnd::Times { count: 999 };
    let rule = google_rule(
        &repeat(RepeatEvery::Monthly, end.clone()),
        false,
        LOS_ANGELES,
    );
    assert_eq!(rule.unwrap(), "RRULE:FREQ=MONTHLY;COUNT=999");
    let recurrence = graph_recurrence(&repeat(RepeatEvery::Monthly, end), wednesday(), PACIFIC);
    assert_eq!(
        recurrence.unwrap()["range"]["numberOfOccurrences"],
        json!(999)
    );
}

#[test]
fn a_timed_until_in_a_zone_jiff_cannot_load_gives_the_zone_words() {
    let rule = google_rule(
        &repeat(RepeatEvery::Weekly, until("2025-12-31")),
        false,
        "Mars/Olympus_Mons",
    );
    assert_eq!(rule, Err(UNKNOWN_ZONE.to_string()));
}

#[test]
fn an_all_day_until_and_an_endless_timed_repeat_need_no_zone() {
    let all_day = google_rule(
        &repeat(RepeatEvery::Weekly, until("2025-12-31")),
        true,
        "Mars/Olympus_Mons",
    );
    assert_eq!(all_day.unwrap(), "RRULE:FREQ=WEEKLY;UNTIL=20251231");
    let endless = google_rule(
        &repeat(RepeatEvery::Daily, RepeatEnd::Never),
        false,
        "Mars/Olympus_Mons",
    );
    assert_eq!(endless.unwrap(), "RRULE:FREQ=DAILY");
}

#[test]
fn an_until_that_is_not_a_date_is_refused_on_both() {
    let words = "The repeat's end is not a date written YYYY-MM-DD".to_string();
    let bad = repeat(RepeatEvery::Weekly, until("2025-12-31T00:00"));
    assert_eq!(google_rule(&bad, false, LOS_ANGELES), Err(words.clone()));
    assert_eq!(google_rule(&bad, true, LOS_ANGELES), Err(words.clone()));
    assert_eq!(graph_recurrence(&bad, wednesday(), PACIFIC), Err(words));
}

#[test]
fn a_series_starting_on_the_31st_names_that_day() {
    let start = date(2026, 1, 31);
    let recurrence = graph_recurrence(
        &repeat(RepeatEvery::Yearly, RepeatEnd::Never),
        start,
        PACIFIC,
    );
    let recurrence = recurrence.unwrap();
    assert_eq!(recurrence["pattern"]["dayOfMonth"], json!(31));
    assert_eq!(recurrence["pattern"]["month"], json!(1));
    assert_eq!(recurrence["range"]["startDate"], json!("2026-01-31"));
}
