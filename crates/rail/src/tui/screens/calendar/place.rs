//! Where an event lands on the grid: on every local day, in the clock's zone and never the
//! event's own, where `[start, end)` overlaps `[day start, next day start)`. All-day dates are
//! taken as they are, end exclusive; a zero-length event lands on its start day. A timed event
//! shows its start on its first day only and joins the all-day group on later days. Within a
//! day the order is the one `calendar.events` gives: all-day first, then by start, then by id.

use jiff::Timestamp;
use jiff::ToSpan;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::ops::{EventSummary, EventWhen};

/// One event on one day of the grid.
pub(super) struct Placed<'a> {
    pub(super) event: &'a EventSummary,
    /// A timed event's start, Unix seconds, on its first day; `None` on later days and for an
    /// all-day event.
    pub(super) starts_at: Option<i64>,
    /// What the day's order sorts on after the group: the start, Unix seconds.
    order: i64,
}

/// The events on each of the `days` days from `from`, each day in the order `calendar.events`
/// gives. An event whose dates or instants jiff cannot read lands nowhere: the provider read
/// checked them before the sync stored them.
pub(super) fn by_day<'a>(
    events: &'a [EventSummary],
    zone: &TimeZone,
    from: Date,
    days: usize,
) -> Vec<Vec<Placed<'a>>> {
    let mut grid: Vec<Vec<Placed<'a>>> = (0..days).map(|_| Vec::new()).collect();
    for event in events {
        let Some(span) = local_days(event, zone) else {
            continue;
        };
        for (offset, day) in grid.iter_mut().enumerate() {
            let Some(date) = day_at(from, offset) else {
                break;
            };
            if span.first <= date && date <= span.last {
                let first = date == span.first;
                day.push(Placed {
                    event,
                    starts_at: span.timed_start.filter(|_| first),
                    order: span.order,
                });
            }
        }
    }
    for day in &mut grid {
        day.sort_by_key(|placed| (placed.starts_at.is_some(), placed.order, placed.event.id));
    }
    grid
}

/// The first and last local days `event` covers in `zone`, both included, by the rules above;
/// `None` for dates or instants jiff cannot read.
pub(super) fn days_of(event: &EventSummary, zone: &TimeZone) -> Option<(Date, Date)> {
    local_days(event, zone).map(|span| (span.first, span.last))
}

/// The local days an event covers, both included, and what it sorts on.
struct Span {
    first: Date,
    last: Date,
    /// A timed event's start, Unix seconds.
    timed_start: Option<i64>,
    order: i64,
}

fn local_days(event: &EventSummary, zone: &TimeZone) -> Option<Span> {
    match &event.when {
        EventWhen::AllDay {
            start_date,
            end_date,
        } => {
            let first = start_date.parse::<Date>().ok()?;
            let end = end_date.parse::<Date>().ok()?;
            let last = if end > first {
                end.yesterday().ok()?
            } else {
                first
            };
            let order = first
                .to_zoned_datetime(zone.clone())
                .ok()?
                .timestamp()
                .as_second();
            Some(Span {
                first,
                last,
                timed_start: None,
                order,
            })
        }
        EventWhen::Timed {
            starts_at, ends_at, ..
        } => {
            let first = local_date(*starts_at, zone)?;
            // `[start, end)`: the last instant inside is a second before the end, so an end at
            // local midnight leaves the next day alone.
            let last = if ends_at > starts_at {
                local_date(ends_at - 1, zone)?
            } else {
                first
            };
            Some(Span {
                first,
                last,
                timed_start: Some(*starts_at),
                order: *starts_at,
            })
        }
    }
}

fn local_date(second: i64, zone: &TimeZone) -> Option<Date> {
    let at = Timestamp::from_second(second).ok()?;
    Some(at.to_zoned_datetime(zone.clone()).date())
}

fn day_at(from: Date, offset: usize) -> Option<Date> {
    let days = i64::try_from(offset).ok()?;
    from.checked_add(days.days()).ok()
}
