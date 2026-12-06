//! The file a new event opens on: every header a new event takes, its Start and End filled in
//! on the chosen date and the rest empty.

use jiff::civil::{Date, DateTime, Time, time};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Timestamp, ZonedDateTime};

use super::values::NO;
use super::{FileTime, HEADERS, Header, line};

/// How long a new event lasts, in minutes: Microsoft 365's default length for a new meeting.
pub const NEW_EVENT_MINUTES: i64 = 30;
/// Where a new event starts when the next whole hour is not on its date.
const FIRST_START: Time = time(9, 0, 0, 0);

/// Where a new event on `date` starts: the first whole hour of the wall clock after `now` that,
/// read back as the file reads a Start, falls after `now`, when `date` is `now`'s date and that
/// hour is still on it; else 09:00. So the Start is never an hour the clocks skip, nor the
/// first of an hour they repeat once that has passed.
#[must_use]
pub fn default_start(date: Date, now: &ZonedDateTime) -> Time {
    if now.date() != date {
        return FIRST_START;
    }
    let hour = date.to_datetime(time(now.time().hour(), 0, 0, 0));
    let later = (1..).map_while(|hours| hour.checked_add(SignedDuration::from_hours(hours)).ok());
    let mut today = later.take_while(|wall| wall.date() == date);
    let after =
        |wall: &DateTime| earliest(now.time_zone(), *wall).is_some_and(|at| at > now.timestamp());
    today.find(after).map_or(FIRST_START, DateTime::time)
}

/// The instant `wall` names in `zone` as the file reads a Start: the earlier of the two when
/// the clocks repeat it, none when they skip it.
fn earliest(zone: &TimeZone, wall: DateTime) -> Option<Timestamp> {
    let offset = match zone.to_ambiguous_timestamp(wall).offset() {
        AmbiguousOffset::Gap { .. } => return None,
        AmbiguousOffset::Fold { before, .. } => before,
        AmbiguousOffset::Unambiguous { offset } => offset,
    };
    offset.to_timestamp(wall).ok()
}

/// A new event's file on `date` from `start` for `minutes`, offering `Meeting: no` only when
/// the calendar makes meetings (`can_meet` is `Some(true)`). Every other header is empty, but
/// `Repeat: no`, and so is the description.
#[must_use]
pub fn template(date: Date, start: Time, minutes: i64, can_meet: Option<bool>) -> String {
    let from = date.to_datetime(start);
    let to = (from.checked_add(SignedDuration::from_mins(minutes))).unwrap_or(from);
    let lines = HEADERS.into_iter().filter_map(|header| {
        let value = match header {
            Header::Start => FileTime::At(from.date(), from.time()).to_string(),
            Header::End => FileTime::At(to.date(), to.time()).to_string(),
            Header::Meeting if can_meet != Some(true) => return None,
            Header::Meeting | Header::Repeat => NO.to_string(),
            Header::Title | Header::Where | Header::Guests | Header::Optional => String::new(),
        };
        Some(line(header, &value))
    });
    format!("{}\n\n", lines.collect::<Vec<_>>().join("\n"))
}
