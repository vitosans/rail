//! The grid's dates: whole weeks from Monday, 4 to 6 of them for a month, month steps that keep
//! the day inside the month, and titles across a month and a year.

use jiff::ToSpan;
use jiff::civil::{Date, date};

use super::dates::{GridView, Step, WEEK_DAYS, grid, range, step, title, week_start};

#[test]
fn a_month_is_shown_in_the_whole_weeks_that_cover_it() {
    let cases = [
        // October 2025, the test clock's month: Monday 29 Sep to Sunday 2 Nov.
        (date(2025, 10, 10), date(2025, 9, 29), 5),
        // March 2026 starts on a Sunday and ends on a Tuesday.
        (date(2026, 3, 15), date(2026, 2, 23), 6),
        // February 2027 starts on a Monday and ends on a Sunday.
        (date(2027, 2, 1), date(2027, 2, 1), 4),
    ];
    for (cursor, first, weeks) in cases {
        assert_eq!(
            grid(cursor, GridView::Month),
            Some((first, weeks)),
            "{cursor}"
        );
        let days = i64::try_from(weeks * WEEK_DAYS).unwrap();
        let to = first.checked_add(days.days()).unwrap();
        assert_eq!(
            range(cursor, GridView::Month),
            Some((first, to)),
            "{cursor}"
        );
    }
}

#[test]
fn a_week_starts_on_monday_and_spans_seven_days() {
    let friday = date(2025, 10, 10);
    assert_eq!(week_start(friday), Some(date(2025, 10, 6)));
    assert_eq!(
        week_start(date(2025, 10, 6)),
        Some(date(2025, 10, 6)),
        "a Monday"
    );
    assert_eq!(
        week_start(date(2025, 10, 12)),
        Some(date(2025, 10, 6)),
        "a Sunday"
    );
    assert_eq!(grid(friday, GridView::Week), Some((date(2025, 10, 6), 1)));
    assert_eq!(
        range(friday, GridView::Week),
        Some((date(2025, 10, 6), date(2025, 10, 13)))
    );
}

#[test]
fn the_cursor_steps_by_day_week_and_period() {
    let friday = date(2025, 10, 10);
    let month = |s| step(friday, s, GridView::Month);
    let week = |s| step(friday, s, GridView::Week);
    assert_eq!(month(Step::Left), Some(date(2025, 10, 9)));
    assert_eq!(month(Step::Right), Some(date(2025, 10, 11)));
    assert_eq!(month(Step::Up), Some(date(2025, 10, 3)));
    assert_eq!(month(Step::Down), Some(date(2025, 10, 17)));
    assert_eq!(month(Step::PrevPeriod), Some(date(2025, 9, 10)));
    assert_eq!(month(Step::NextPeriod), Some(date(2025, 11, 10)));
    assert_eq!(month(Step::First), Some(date(2025, 10, 1)));
    assert_eq!(month(Step::Last), Some(date(2025, 10, 31)));
    assert_eq!(week(Step::PrevPeriod), Some(date(2025, 10, 3)));
    assert_eq!(week(Step::NextPeriod), Some(date(2025, 10, 17)));
    assert_eq!(week(Step::First), Some(date(2025, 10, 6)));
    assert_eq!(week(Step::Last), Some(date(2025, 10, 12)));
    assert_eq!(
        week(Step::Right),
        Some(date(2025, 10, 11)),
        "days step alike"
    );
}

#[test]
fn a_month_step_keeps_the_day_inside_the_month() {
    let next = |day: Date| step(day, Step::NextPeriod, GridView::Month);
    assert_eq!(next(date(2026, 1, 31)), Some(date(2026, 2, 28)));
    assert_eq!(
        next(date(2028, 1, 31)),
        Some(date(2028, 2, 29)),
        "a leap year"
    );
    assert_eq!(
        step(date(2026, 3, 31), Step::PrevPeriod, GridView::Month),
        Some(date(2026, 2, 28))
    );
}

#[test]
fn titles_name_the_month_or_the_week_and_a_week_across_a_year_names_both_years() {
    assert_eq!(title(date(2025, 10, 10), GridView::Month), "October 2025");
    assert_eq!(
        title(date(2025, 10, 10), GridView::Week),
        "6 Oct to 12 Oct 2025"
    );
    assert_eq!(
        title(date(2025, 10, 1), GridView::Week),
        "29 Sep to 5 Oct 2025"
    );
    assert_eq!(
        title(date(2026, 1, 1), GridView::Week),
        "29 Dec 2025 to 4 Jan 2026"
    );
    assert_eq!(
        grid(date(2026, 1, 1), GridView::Week),
        Some((date(2025, 12, 29), 1)),
        "the week holding New Year's Day starts in the old year"
    );
}
