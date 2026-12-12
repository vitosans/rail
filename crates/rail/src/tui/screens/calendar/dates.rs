//! The dates the grid shows: the month or week holding the cursor, in whole weeks from Monday
//! (Rail's week, as snooze's `next week` means Monday), the steps the cursor takes, and the
//! title the header gives the shown month or week. Then Day's and Agenda's: the days Agenda
//! lists and the titles of both.

use jiff::ToSpan;
use jiff::civil::Date;

/// The days of a week, a grid row.
pub(super) const WEEK_DAYS: usize = 7;
/// The days Agenda lists from its anchor. The list scrolls, so it holds a month where
/// `rail calendar agenda`, which prints everything at once, gives a week by default.
pub(super) const AGENDA_DAYS: usize = 30;
/// A short date with its year, `1 Jun 2026`.
const DAY_MONTH_YEAR: &str = "%-d %b %Y";
/// What Day's title puts before today's date.
const TODAY_FIRST: &str = "Today, ";

/// Which grid the calendar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum GridView {
    /// The month holding the cursor, in the 4 to 6 whole weeks that cover it.
    #[default]
    Month,
    /// The week holding the cursor.
    Week,
}

/// One move of the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Left,
    Right,
    Up,
    Down,
    PrevPeriod,
    NextPeriod,
    First,
    Last,
}

/// The Monday on or before `day` (`None` only at the first dates jiff handles, as for every
/// date sum here).
pub(super) fn week_start(day: Date) -> Option<Date> {
    let back = i64::from(day.weekday().to_monday_zero_offset());
    day.checked_sub(back.days()).ok()
}

/// The Sunday on or after `day`.
fn week_end(day: Date) -> Option<Date> {
    week_start(day)?
        .checked_add(1.week())
        .ok()?
        .yesterday()
        .ok()
}

/// The first day the grid shows and how many weeks it shows.
pub(super) fn grid(cursor: Date, view: GridView) -> Option<(Date, usize)> {
    match view {
        GridView::Week => Some((week_start(cursor)?, 1)),
        GridView::Month => {
            let first = week_start(cursor.first_of_month())?;
            let last = week_start(cursor.last_of_month())?;
            let days = usize::try_from(first.until(last).ok()?.get_days()).ok()?;
            Some((first, days / WEEK_DAYS + 1))
        }
    }
}

/// The days the grid shows, `[from, to)`: whole weeks, at most six.
pub(super) fn range(cursor: Date, view: GridView) -> Option<(Date, Date)> {
    let (from, weeks) = grid(cursor, view)?;
    let days = i64::try_from(weeks * WEEK_DAYS).ok()?;
    Some((from, from.checked_add(days.days()).ok()?))
}

/// Where `step` takes the cursor. A month step keeps the day inside the month: jiff turns
/// 31 January and a month into 28 February.
pub(super) fn step(cursor: Date, step: Step, view: GridView) -> Option<Date> {
    let span = match (step, view) {
        (Step::Left, _) => (-1).day(),
        (Step::Right, _) => 1.day(),
        (Step::Up, _) | (Step::PrevPeriod, GridView::Week) => (-1).week(),
        (Step::Down, _) | (Step::NextPeriod, GridView::Week) => 1.week(),
        (Step::PrevPeriod, GridView::Month) => (-1).month(),
        (Step::NextPeriod, GridView::Month) => 1.month(),
        (Step::First, GridView::Month) => return Some(cursor.first_of_month()),
        (Step::Last, GridView::Month) => return Some(cursor.last_of_month()),
        (Step::First, GridView::Week) => return week_start(cursor),
        (Step::Last, GridView::Week) => return week_end(cursor),
    };
    cursor.checked_add(span).ok()
}

/// The header's title: `October 2025` for a month; `6 Oct to 12 Oct 2025` for a week, or
/// `29 Dec 2025 to 4 Jan 2026` across a year.
pub(super) fn title(cursor: Date, view: GridView) -> String {
    let week = week_start(cursor).zip(week_end(cursor));
    match (view, week) {
        (GridView::Week, Some((from, to))) => span_title(from, to),
        _ => cursor.strftime("%B %Y").to_string(),
    }
}

/// The days `from` to `to`, both included, in the Week title's form: `6 Oct to 12 Oct 2025`,
/// `29 Dec 2025 to 4 Jan 2026` across a year, and `1 Jun 2026` for one day.
pub(super) fn span_title(from: Date, to: Date) -> String {
    if from == to {
        return from.strftime(DAY_MONTH_YEAR).to_string();
    }
    let start = if from.year() == to.year() {
        "%-d %b"
    } else {
        DAY_MONTH_YEAR
    };
    format!(
        "{} to {}",
        from.strftime(start),
        to.strftime(DAY_MONTH_YEAR)
    )
}

/// Agenda's days, `[anchor, anchor + AGENDA_DAYS)`.
pub(super) fn agenda_range(anchor: Date) -> Option<(Date, Date)> {
    let days = i64::try_from(AGENDA_DAYS).ok()?;
    Some((anchor, anchor.checked_add(days.days()).ok()?))
}

/// Day's title: `Friday 10 October 2025`, and `Today, Friday 10 October 2025` on today.
pub(super) fn day_title(day: Date, today: bool) -> String {
    let date = day.strftime("%A %-d %B %Y");
    if today {
        format!("{TODAY_FIRST}{date}")
    } else {
        date.to_string()
    }
}

/// Agenda's title: its first and last days, `8 Oct to 6 Nov 2025`, or
/// `20 Dec 2025 to 18 Jan 2026` across a year.
pub(super) fn agenda_title(anchor: Date) -> String {
    let last = agenda_range(anchor).and_then(|(_, end)| end.yesterday().ok());
    span_title(anchor, last.unwrap_or(anchor))
}
