//! Day's free time. Busy is a timed event not declined or cancelled, clipped to the local day;
//! an event with no time of day is not busy, and Rail does not store the providers' show-as
//! setting, so `free` claims no more than that. The free spans are the gaps in the union of the
//! busy spans between the day's bounds: from the earlier of `DAY_FROM_HOUR` and the first busy
//! start to the later of `DAY_TO_HOUR` and the last busy end. Gaps are found on instants, so one
//! across a clock change is one span. A day with no busy time has no spans.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::ops::{EventSummary, EventWhen};

use super::cell::faded;

/// Where Day's free time starts unless an event starts earlier: clin's first hour, a working
/// morning's start, so the night before it does not show as free.
pub(super) const DAY_FROM_HOUR: i8 = 7;
/// Where Day's free time ends unless an event ends later: a working day's end, so the evening
/// after it does not show as free.
pub(super) const DAY_TO_HOUR: i8 = 18;

/// A span of the day with no busy time, Unix seconds, `[from, to)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Free {
    pub(super) from: i64,
    pub(super) to: i64,
}

/// The free spans of `day` in `zone` among its `events`, earliest first.
pub(super) fn free_spans(events: &[&EventSummary], day: Date, zone: &TimeZone) -> Vec<Free> {
    let start = midnight(day, zone);
    let end = day.tomorrow().ok().and_then(|next| midnight(next, zone));
    let bounds = wall_time(day, DAY_FROM_HOUR, zone).zip(wall_time(day, DAY_TO_HOUR, zone));
    let (Some(start), Some(end), Some((from, to))) = (start, end, bounds) else {
        return Vec::new();
    };
    let mut busy: Vec<(i64, i64)> = (events.iter())
        .filter_map(|event| busy_span(event, start, end))
        .collect();
    busy.sort_unstable();
    let (Some(&(first, _)), Some(last)) = (busy.first(), busy.iter().map(|span| span.1).max())
    else {
        return Vec::new();
    };
    gaps(&busy, from.min(first), to.max(last))
}

/// The instant `day` starts in `zone`, which is midnight unless a clock change skips it.
fn midnight(day: Date, zone: &TimeZone) -> Option<i64> {
    let zoned = day.to_zoned_datetime(zone.clone()).ok()?;
    Some(zoned.timestamp().as_second())
}

/// The instant of `hour` o'clock on `day` in `zone`.
fn wall_time(day: Date, hour: i8, zone: &TimeZone) -> Option<i64> {
    let zoned = day.at(hour, 0, 0, 0).to_zoned_datetime(zone.clone()).ok()?;
    Some(zoned.timestamp().as_second())
}

/// `event`'s busy time inside `[start, end)`: a timed event not declined or cancelled, clipped.
fn busy_span(event: &EventSummary, start: i64, end: i64) -> Option<(i64, i64)> {
    let EventWhen::Timed {
        starts_at, ends_at, ..
    } = &event.when
    else {
        return None;
    };
    let (from, to) = ((*starts_at).max(start), (*ends_at).min(end));
    (!faded(event) && from < to).then_some((from, to))
}

/// The gaps between `from` and `to` that no span of `busy` (sorted by start) covers; a gap of
/// no length is none.
fn gaps(busy: &[(i64, i64)], from: i64, to: i64) -> Vec<Free> {
    let mut free = Vec::new();
    let mut at = from;
    for &(start, end) in busy {
        if start > at {
            free.push(Free {
                from: at,
                to: start,
            });
        }
        at = at.max(end);
    }
    if to > at {
        free.push(Free { from: at, to });
    }
    free
}
