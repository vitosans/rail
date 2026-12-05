//! An event file's values in the file's own forms: times, and the meeting and repeat words.

use std::fmt;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use rail_core::calendar::event_rules::MIXED_TIMES;
use rail_core::ops::{
    EventTimes, EventWhen, MeetingKind, Repeat, RepeatEnd, RepeatEvery, wall_instant,
};

use super::{DAYS_OUT_OF_RANGE, MEETING_FORM, REPEAT_FORM};

/// The word for no meeting and no repeat.
pub(super) const NO: &str = "no";
const MEET: &str = "meet";
const TEAMS: &str = "teams";
/// How often an event repeats, as the file writes it.
pub(super) const REPEAT_WORDS: [(&str, RepeatEvery); 6] = [
    ("daily", RepeatEvery::Daily),
    ("weekdays", RepeatEvery::Weekdays),
    ("weekly", RepeatEvery::Weekly),
    ("every 2 weeks", RepeatEvery::EveryTwoWeeks),
    ("monthly", RepeatEvery::Monthly),
    ("yearly", RepeatEvery::Yearly),
];
/// The words that end a repeat on a day, or after a count.
const UNTIL: &str = "until";
const TIMES: &str = "times";
/// The digits of a year, and of a month, a day, an hour or a minute.
const YEAR_DIGITS: usize = 4;
const PART_DIGITS: usize = 2;

/// A Start or an End as the file writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileTime {
    /// A wall time to the minute, in the file's zone.
    At(Date, Time),
    /// A whole day.
    Day(Date),
}

impl fmt::Display for FileTime {
    /// `YYYY-MM-DD HH:MM`, or `YYYY-MM-DD` for a day.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::At(date, time) => write!(f, "{date} {:02}:{:02}", time.hour(), time.minute()),
            Self::Day(date) => write!(f, "{date}"),
        }
    }
}

impl FileTime {
    pub(super) fn is_day(self) -> bool {
        matches!(self, Self::Day(_))
    }
}

/// `value` written `YYYY-MM-DD HH:MM` (any whitespace between) or `YYYY-MM-DD`, as a real day
/// and time.
pub(super) fn file_time(value: &str) -> Option<FileTime> {
    let mut parts = value.split_whitespace();
    let date = file_date(parts.next()?)?;
    let Some(clock) = parts.next() else {
        return Some(FileTime::Day(date));
    };
    let (hour, minute) = clock.split_once(':')?;
    let (hour, minute) = (digits(hour, PART_DIGITS)?, digits(minute, PART_DIGITS)?);
    let time = Time::new(hour, minute, 0, 0).ok()?;
    parts.next().is_none().then_some(FileTime::At(date, time))
}

/// `text` written `YYYY-MM-DD`, as a real day.
pub(super) fn file_date(text: &str) -> Option<Date> {
    let (year, rest) = text.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let (month, day) = (digits(month, PART_DIGITS)?, digits(day, PART_DIGITS)?);
    Date::new(digits(year, YEAR_DIGITS)?, month, day).ok()
}

/// `text` as a number when it is exactly `count` ASCII digits.
fn digits<T: std::str::FromStr>(text: &str, count: usize) -> Option<T> {
    let all_digits = text.len() == count && text.bytes().all(|b| b.is_ascii_digit());
    all_digits.then(|| text.parse().ok()).flatten()
}

/// The Start and End the file writes for `when` in the zone named `zone`, an all-day End being
/// its last day. `None` when they cannot be written: an unknown zone, or a stored value outside
/// the dates Rail handles.
pub(super) fn file_times(when: &EventWhen, zone: &str) -> Option<(FileTime, FileTime)> {
    match when {
        EventWhen::Timed {
            starts_at, ends_at, ..
        } => {
            let zone = TimeZone::get(zone).ok()?;
            Some((wall(*starts_at, &zone)?, wall(*ends_at, &zone)?))
        }
        EventWhen::AllDay {
            start_date,
            end_date,
        } => {
            let last = file_date(end_date)?.yesterday().ok()?;
            Some((FileTime::Day(file_date(start_date)?), FileTime::Day(last)))
        }
    }
}

/// The wall time of Unix second `second` in `zone`, to the minute.
fn wall(second: i64, zone: &TimeZone) -> Option<FileTime> {
    let wall = zone.to_datetime(Timestamp::from_second(second).ok()?);
    let minute = Time::new(wall.hour(), wall.minute(), 0, 0).ok()?;
    Some(FileTime::At(wall.date(), minute))
}

/// The times a file's `start` and `end` give in the zone named `zone`: instants for wall times
/// (a time the clocks skip is refused, one they repeat is the earlier), or days with the
/// inclusive End made the day after.
///
/// # Errors
/// A Start and an End of two forms, a wall time `wall_instant` refuses, or an End with no day
/// after it, which is outside the range Rail handles.
pub(super) fn event_times(
    start: FileTime,
    end: FileTime,
    zone: &str,
) -> Result<EventTimes, String> {
    match (start, end) {
        (FileTime::At(start_day, start_time), FileTime::At(end_day, end_time)) => {
            Ok(EventTimes::Timed {
                starts_at: wall_instant(start_day, start_time, zone)?,
                ends_at: wall_instant(end_day, end_time, zone)?,
            })
        }
        (FileTime::Day(first), FileTime::Day(last)) => Ok(EventTimes::AllDay {
            start_date: first.to_string(),
            end_date: last.tomorrow().map_err(|_| DAYS_OUT_OF_RANGE)?.to_string(),
        }),
        _ => Err(MIXED_TIMES.to_string()),
    }
}

/// The meeting `value` asks for, `None` for `no` or nothing. ASCII case is ignored.
///
/// # Errors
/// A value that is no meeting word, with the words that list them.
pub(super) fn meeting(value: &str) -> Result<Option<MeetingKind>, &'static str> {
    match value.to_ascii_lowercase().as_str() {
        "" | NO => Ok(None),
        MEET => Ok(Some(MeetingKind::Meet)),
        TEAMS => Ok(Some(MeetingKind::Teams)),
        _ => Err(MEETING_FORM),
    }
}

pub(super) fn meeting_word(kind: MeetingKind) -> &'static str {
    match kind {
        MeetingKind::Meet => MEET,
        MeetingKind::Teams => TEAMS,
    }
}

/// The repeat `value` asks for, `None` for `no` or nothing. ASCII case and runs of whitespace
/// are ignored.
///
/// # Errors
/// A value that is not one of the repeat words, then optionally `until YYYY-MM-DD` or
/// `N times`, with the words that list them.
pub(super) fn repeat(value: &str) -> Result<Option<Repeat>, &'static str> {
    let words = (value.split_whitespace())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_empty() || words == NO {
        return Ok(None);
    }
    repeat_words(&words).map(Some).ok_or(REPEAT_FORM)
}

/// The repeat that lower-case, single-spaced `words` name. A count too large to hold is the
/// largest one held, so the count's own rule refuses it.
fn repeat_words(words: &str) -> Option<Repeat> {
    let (every, rest) = REPEAT_WORDS.iter().find_map(|&(name, every)| {
        let rest = words.strip_prefix(name)?;
        (rest.is_empty() || rest.starts_with(' ')).then_some((every, rest.trim_start()))
    })?;
    let end = match rest.split(' ').collect::<Vec<_>>().as_slice() {
        [""] => RepeatEnd::Never,
        [UNTIL, day] => RepeatEnd::Until {
            date: file_date(day)?.to_string(),
        },
        [count, TIMES] if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) => {
            RepeatEnd::Times {
                count: count.parse().unwrap_or(u16::MAX),
            }
        }
        _ => return None,
    };
    Some(Repeat { every, end })
}
