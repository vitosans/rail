//! The times of an invitation's event: DTSTART, DTEND and RECURRENCE-ID in their DATE and
//! DATE-TIME forms, placed in time when the zone is UTC or one jiff knows.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;

use super::{Line, MAX_TZID_BYTES};
use crate::calendar::invitation::InviteStart;

/// `YYYYMMDD`.
const DATE_LEN: usize = 8;
/// `YYYYMMDDTHHMMSS`.
const DATE_TIME_LEN: usize = 15;
/// Where `YYYY` ends in a date.
const YEAR_END: usize = 4;
/// Where `MM` ends in a date.
const MONTH_END: usize = 6;
/// Where `HH` ends in a clock.
const HOUR_END: usize = 2;
/// Where `MM` ends in a clock.
const MINUTE_END: usize = 4;

/// A zone name Rail shows beside a start: 1 to `MAX_TZID_BYTES` bytes, no control character.
fn shown_tzid(zone: &str) -> bool {
    !zone.is_empty() && zone.len() <= MAX_TZID_BYTES && !zone.chars().any(char::is_control)
}

/// A zone name Rail writes back in a RECURRENCE-ID: one it shows, without the `"` `;` `:` `,`
/// that would break the property it is written into.
fn valid_tzid(zone: &str) -> bool {
    shown_tzid(zone) && !zone.contains(['"', ';', ':', ','])
}

/// RECURRENCE-ID as written after its name, keeping only `VALUE` and `TZID`: a DATE with
/// `VALUE=DATE`, else a DATE-TIME; any `TZID` a valid zone name.
pub(super) fn recurrence_id(line: &Line) -> Option<String> {
    let value = line.value;
    let mut written = String::new();
    match line.param("VALUE") {
        Some(kind) if kind.eq_ignore_ascii_case("DATE") => {
            date_form(value)?;
            written.push_str(";VALUE=DATE");
        }
        Some(kind) if kind.eq_ignore_ascii_case("DATE-TIME") => {
            date_time_form(value)?;
            written.push_str(";VALUE=DATE-TIME");
        }
        Some(_) => return None,
        None => {
            date_time_form(value)?;
        }
    }
    if let Some(zone) = line.param("TZID") {
        if !valid_tzid(zone) {
            return None;
        }
        written.push_str(";TZID=");
        written.push_str(zone);
    }
    written.push(':');
    written.push_str(value);
    Some(written)
}

/// A DTSTART or DTEND.
pub(super) enum Moment {
    /// UTC, or a zone jiff knows.
    At(Timestamp),
    /// `VALUE=DATE`.
    Day(Date),
    /// A wall clock in a zone jiff does not know (`zone`), or in none at all.
    Wall { at: DateTime, zone: Option<String> },
}

/// The time a DTSTART or DTEND gives; `None` when it cannot be read.
pub(super) fn moment(line: &Line) -> Option<Moment> {
    match line.param("VALUE") {
        Some(kind) if kind.eq_ignore_ascii_case("DATE") => {
            return date_form(line.value).map(Moment::Day);
        }
        Some(kind) if !kind.eq_ignore_ascii_case("DATE-TIME") => return None,
        _ => {}
    }
    let (civil, utc) = date_time_form(line.value)?;
    if utc {
        return TimeZone::UTC.to_timestamp(civil).ok().map(Moment::At);
    }
    let Some(zone) = line.param("TZID") else {
        return Some(Moment::Wall {
            at: civil,
            zone: None,
        });
    };
    if !shown_tzid(zone) {
        return None;
    }
    match TimeZone::get(zone) {
        // jiff's `Etc/Unknown` places a time as UTC: a zone it does not know, kept as text.
        Ok(tz) if !tz.is_unknown() => tz.to_timestamp(civil).ok().map(Moment::At),
        _ => Some(Moment::Wall {
            at: civil,
            zone: Some(zone.to_string()),
        }),
    }
}

/// The digits of `text`, which must all be ASCII digits.
fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// `YYYYMMDD` as a date.
fn date_form(value: &str) -> Option<Date> {
    if value.len() != DATE_LEN {
        return None;
    }
    let year = value.get(..YEAR_END)?;
    let (month, day) = (value.get(YEAR_END..MONTH_END)?, value.get(MONTH_END..)?);
    Date::new(number(year)?, number(month)?, number(day)?).ok()
}

/// `YYYYMMDDTHHMMSS`, and whether a `Z` (UTC) follows it.
fn date_time_form(value: &str) -> Option<(DateTime, bool)> {
    let (civil, utc) = match value.strip_suffix('Z') {
        Some(civil) => (civil, true),
        None => (value, false),
    };
    if civil.len() != DATE_TIME_LEN || civil.as_bytes().get(DATE_LEN) != Some(&b'T') {
        return None;
    }
    let date = date_form(civil.get(..DATE_LEN)?)?;
    let clock = civil.get(DATE_LEN + 1..)?;
    let hour = clock.get(..HOUR_END)?;
    let (minute, second) = (clock.get(HOUR_END..MINUTE_END)?, clock.get(MINUTE_END..)?);
    let time = Time::new(number(hour)?, number(minute)?, number(second)?, 0).ok()?;
    Some((date.to_datetime(time), utc))
}

/// The start and end as Rail keeps them. An end of another form than the start, or before it,
/// counts as missing, and a missing end is the start.
pub(super) fn starts(start: Option<Moment>, end: Option<&Moment>) -> Option<InviteStart> {
    Some(match start? {
        Moment::At(start) => {
            let end = match end {
                Some(Moment::At(end)) if *end >= start => *end,
                _ => start,
            };
            InviteStart::Instant { start, end }
        }
        Moment::Day(start) => {
            let end = match end {
                Some(Moment::Day(end)) if *end >= start => *end,
                _ => start,
            };
            InviteStart::Date { start, end }
        }
        Moment::Wall { at, zone } => {
            let clock = at.strftime("%Y-%m-%d %H:%M").to_string();
            InviteStart::Text {
                text: match zone {
                    Some(zone) => format!("{clock} {zone}"),
                    None => clock,
                },
            }
        }
    })
}
