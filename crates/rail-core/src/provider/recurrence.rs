//! How a new event repeats, in each provider's form: Google's `RRULE` line, and Graph's
//! `pattern` and `range`. Every value comes from Start's local date in the zone the event was
//! entered in, never from its UTC instant: 17:30 on a Wednesday in Los Angeles repeats on
//! Wednesdays, though it is Thursday in UTC.

use jiff::civil::{Date, DateTime, Time, Weekday};
use serde_json::{Value, json};

use crate::calendar::event::{Repeat, RepeatEnd, RepeatEvery};
use crate::calendar::event_rules::{REPEAT_END, event_zone};
use crate::ops::calendar::{out_of_range, parse_date};

/// The last second of a repeat's last day: Google's `UNTIL` for a timed event.
const LAST_SECOND: Time = Time::constant(23, 59, 59, 0);
/// A pattern that comes back every period, and one that skips every other.
const EVERY_PERIOD: u8 = 1;
const EVERY_OTHER_PERIOD: u8 = 2;
/// The week start Graph's weekly patterns name: its documentation disagrees on the default, and
/// with one weekday or Monday to Friday the week start changes no occurrence.
const WEEK_START: &str = "sunday";
/// Graph's names for Monday to Friday.
const WORKDAYS: [&str; 5] = ["monday", "tuesday", "wednesday", "thursday", "friday"];

/// Google's recurrence line for `repeat`. Google takes the weekday and the day of the month
/// from the event's start (RFC 5545 derives them from its DTSTART), so only a weekdays repeat
/// lists days. A last day ends the series at 23:59:59 on that day in `zone`, written in UTC, for
/// a timed event, and as the date itself for an all-day one, as RFC 5545 asks for each.
///
/// # Errors
/// A last day that is not a date, a zone jiff cannot load for a timed last day, or a day
/// outside the range Rail handles, in Rail's words for each.
pub(crate) fn google_rule(repeat: &Repeat, all_day: bool, zone: &str) -> Result<String, String> {
    let every = match repeat.every {
        RepeatEvery::Daily => "FREQ=DAILY",
        RepeatEvery::Weekdays => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR",
        RepeatEvery::Weekly => "FREQ=WEEKLY",
        RepeatEvery::EveryTwoWeeks => "FREQ=WEEKLY;INTERVAL=2",
        RepeatEvery::Monthly => "FREQ=MONTHLY",
        RepeatEvery::Yearly => "FREQ=YEARLY",
    };
    let end = match &repeat.end {
        RepeatEnd::Never => String::new(),
        RepeatEnd::Times { count } => format!(";COUNT={count}"),
        RepeatEnd::Until { date } => format!(";UNTIL={}", google_until(date, all_day, zone)?),
    };
    Ok(format!("RRULE:{every}{end}"))
}

/// Graph's `patternedRecurrence` for `repeat`: the pattern from Start's local date `start`, and
/// the range from that date, in the Windows zone `windows`, to the repeat's end. Only the
/// properties each pattern type takes are sent, because Graph refuses others.
///
/// # Errors
/// A last day that is not a date, in Rail's words.
pub(crate) fn graph_recurrence(
    repeat: &Repeat,
    start: Date,
    windows: &str,
) -> Result<Value, String> {
    let mut range = match &repeat.end {
        RepeatEnd::Never => json!({"type": "noEnd"}),
        RepeatEnd::Times { count } => json!({"type": "numbered", "numberOfOccurrences": count}),
        RepeatEnd::Until { date } => {
            json!({"type": "endDate", "endDate": until_date(date)?.to_string()})
        }
    };
    range["startDate"] = json!(start.to_string());
    range["recurrenceTimeZone"] = json!(windows);
    Ok(json!({"pattern": graph_pattern(repeat.every, start), "range": range}))
}

/// Graph's pattern for `every`, its weekday and day taken from `start`.
fn graph_pattern(every: RepeatEvery, start: Date) -> Value {
    let weekly = |interval: u8, days: Vec<&str>| {
        json!({"type": "weekly", "interval": interval, "daysOfWeek": days,
               "firstDayOfWeek": WEEK_START})
    };
    let weekday = day_name(start.weekday());
    match every {
        RepeatEvery::Daily => json!({"type": "daily", "interval": EVERY_PERIOD}),
        RepeatEvery::Weekdays => weekly(EVERY_PERIOD, WORKDAYS.to_vec()),
        RepeatEvery::Weekly => weekly(EVERY_PERIOD, vec![weekday]),
        RepeatEvery::EveryTwoWeeks => weekly(EVERY_OTHER_PERIOD, vec![weekday]),
        RepeatEvery::Monthly => {
            json!({"type": "absoluteMonthly", "interval": EVERY_PERIOD, "dayOfMonth": start.day()})
        }
        RepeatEvery::Yearly => json!({"type": "absoluteYearly", "interval": EVERY_PERIOD,
                                      "dayOfMonth": start.day(), "month": start.month()}),
    }
}

/// Graph's lower-case name of `day`.
fn day_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "monday",
        Weekday::Tuesday => "tuesday",
        Weekday::Wednesday => "wednesday",
        Weekday::Thursday => "thursday",
        Weekday::Friday => "friday",
        Weekday::Saturday => "saturday",
        Weekday::Sunday => "sunday",
    }
}

/// Google's `UNTIL` for the last day `text`: `YYYYMMDD` for an all-day event, else the last
/// second of that day in `zone` as `YYYYMMDDTHHMMSSZ`: the earlier one should it happen twice,
/// and the last second before the gap should the clocks skip it, so the series never runs into
/// the next day.
fn google_until(text: &str, all_day: bool, zone: &str) -> Result<String, String> {
    let last = until_date(text)?;
    if all_day {
        return Ok(format!(
            "{:04}{:02}{:02}",
            last.year(),
            last.month(),
            last.day()
        ));
    }
    let tz = event_zone(zone)?;
    let instant = (tz.to_ambiguous_timestamp(last.to_datetime(LAST_SECOND)))
        .earlier()
        .map_err(|_| out_of_range().message)?;
    let utc: DateTime = jiff::tz::TimeZone::UTC.to_datetime(instant);
    Ok(format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        utc.year(),
        utc.month(),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    ))
}

/// A repeat's last day, written `YYYY-MM-DD`.
fn until_date(text: &str) -> Result<Date, String> {
    parse_date(text, REPEAT_END).map_err(|refused| refused.message)
}
