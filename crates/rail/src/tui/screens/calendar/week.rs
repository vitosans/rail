//! The Week grid as lines: one column a day, the widths Month's, each a title naming its day
//! (`▸MON 6 today`, with the Month day line's marks) over the day's events down to the bottom
//! row, the vertical rules between the days while they fit. The titles name the days, so there
//! is no weekday row; one week has no week rules.

use super::cell::Look;
use super::dates::{GridView, WEEK_DAYS, grid};
use super::layout::{Drawn, columns};
use super::month::{GridDays, Week, week_lines};
use super::place::by_day;

/// The cursor's week in `width` × `height`, filling it: nothing when the days do not fit.
pub(super) fn week_grid(days: &GridDays<'_>, width: u16, height: u16, look: &Look<'_>) -> Drawn {
    let (Some(cols), Some((first, _))) = (columns(width), grid(days.cursor, GridView::Week)) else {
        return Drawn::default();
    };
    let placed = by_day(days.events, days.zone, first, WEEK_DAYS);
    let week = Week {
        offset: 0,
        height,
        placed: &placed,
    };
    let mut drawn = Drawn::default();
    drawn.joins.cols = cols.rule_cols();
    drawn.lines = week_lines(days, first, &week, &cols, look);
    drawn
}
