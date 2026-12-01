//! The grid's rectangle and its row and column arithmetic. Widths and heights depend on the
//! area only, so nothing moves when the content changes. As space shrinks, parts drop in this
//! order: week rules, event lines (a week of one row is its day line), the weekday row, weeks
//! far from the cursor's week, vertical rules, and under two columns a day everything but the
//! frame.

use rail_core::config::Icons;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::symbols::line;
use ratatui::text::Line;

use super::dates::WEEK_DAYS;
use crate::tui::theme::Theme;

/// The inspector's width beside the grid. A fixed width rather than mail's `LIST_SHARE`
/// percentage: a wider terminal widens the days, and the inspector's lines keep one width.
pub(super) const INSPECTOR_COLS: u16 = 44;
/// The inspector goes beside the grid only while the grid keeps this many columns.
pub(super) const MIN_GRID_COLS: u16 = 64;
/// The inspector's day list takes this share of its rows, in percent: the heading and 7 rows
/// at 90×24, 11 at 150×40, and the larger part, below the rule, goes to the details.
pub(super) const INSPECTOR_LIST_PERCENT: u32 = 40;
/// Under this many inspector rows a list would show its heading and at most one event, so the
/// list and the rule drop and the chosen event's details take the rows.
pub(super) const MIN_LIST_ROWS: u16 = 6;
/// Week rules draw only while every week keeps this many rows: a day line and two event lines.
pub(super) const MIN_ROWS_WITH_RULES: u16 = 3;
/// A cell shows times only with room for this much summary after the slot and the time.
pub(super) const MIN_SUMMARY_COLS: usize = 6;
/// Under this many columns a cell drops the vertical rules beside it.
pub(super) const MIN_CELL_COLS: u16 = 4;
/// An event line's slot glyph, and the space between its time and its summary.
const SLOT_COLS: usize = 1;
const GAP_COLS: usize = 1;
/// Under this many columns a day draws nothing but the frame.
const MIN_DAY_COLS: u16 = 2;
/// The vertical rules between seven days.
const DAY_RULES: u16 = 6;
/// Seven days, as columns.
const DAYS: u16 = 7;

/// The days' widths, left to right, and whether rules stand between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Columns {
    pub(super) widths: [u16; WEEK_DAYS],
    pub(super) rules: bool,
}

impl Columns {
    /// The vertical rules' columns, counted from the grid's left edge; none without rules.
    pub(super) fn rule_cols(&self) -> Vec<u16> {
        if !self.rules {
            return Vec::new();
        }
        let mut at = 0;
        let mut cols = Vec::new();
        for width in &self.widths[..WEEK_DAYS - 1] {
            at += width;
            cols.push(at);
            at += 1;
        }
        cols
    }
}

/// Where a grid's rules would meet a box around it, counted from the grid's corner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Joins {
    /// The vertical rules' columns: each meets the top and bottom lines.
    pub(super) cols: Vec<u16>,
    /// The week rules' rows: each meets the two sides.
    pub(super) rows: Vec<u16>,
}

/// A grid as lines, and where its rules meet a box around it.
#[derive(Debug, Default)]
pub(super) struct Drawn {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) joins: Joins,
}

/// The weeks a month grid draws, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rows {
    pub(super) weekday_row: bool,
    /// The first week drawn, counted from the grid's first.
    pub(super) first_week: usize,
    /// Each drawn week's rows, top to bottom.
    pub(super) heights: Vec<u16>,
    pub(super) rules: bool,
}

/// Whether the inspector sits beside the grid in a body `width` columns wide: at or above
/// `split_threshold`, while the grid keeps `MIN_GRID_COLS`.
pub(super) fn beside(width: u16, split_threshold: u16) -> bool {
    width >= split_threshold && width.saturating_sub(INSPECTOR_COLS) >= MIN_GRID_COLS
}

/// The grid's rectangle and the inspector's: when `beside`, the inspector takes
/// `INSPECTOR_COLS` on the right.
pub(super) fn split(body: Rect, split_threshold: u16) -> (Rect, Option<Rect>) {
    if !beside(body.width, split_threshold) {
        return (body, None);
    }
    let grid_cols = body.width - INSPECTOR_COLS;
    let grid = Rect {
        width: grid_cols,
        ..body
    };
    let inspector = Rect {
        x: body.x + grid_cols,
        width: INSPECTOR_COLS,
        ..body
    };
    (grid, Some(inspector))
}

/// A cell is (width − 6 rules) ÷ 7 wide, the left cells taking what is left over. Under
/// `MIN_CELL_COLS` the rules go; under `MIN_DAY_COLS` a day, `None`.
pub(super) fn columns(width: u16) -> Option<Columns> {
    let ruled = width.saturating_sub(DAY_RULES);
    if width >= DAY_RULES && ruled / DAYS >= MIN_CELL_COLS {
        return Some(Columns {
            widths: shares(ruled),
            rules: true,
        });
    }
    (width / DAYS >= MIN_DAY_COLS).then(|| Columns {
        widths: shares(width),
        rules: false,
    })
}

fn shares(total: u16) -> [u16; WEEK_DAYS] {
    let (base, extra) = (total / DAYS, total % DAYS);
    let mut widths = [base; WEEK_DAYS];
    for width in widths.iter_mut().take(usize::from(extra)) {
        *width += 1;
    }
    widths
}

/// A month grid in `height` rows: the weekday row while every week keeps a row, the weeks
/// nearest the cursor's week when not all fit, and rules while every week keeps
/// `MIN_ROWS_WITH_RULES`. Leftover rows go to the top weeks.
pub(super) fn month_rows(height: u16, weeks: usize, cursor_week: usize) -> Rows {
    let wanted = u16::try_from(weeks).unwrap_or(u16::MAX);
    let weekday_row = weeks > 0 && height > wanted;
    let rows = height - u16::from(weekday_row);
    let shown = wanted.min(rows);
    let first_week = cursor_week
        .saturating_sub(usize::from(shown / 2))
        .min(weeks - usize::from(shown));
    let rule_rows = shown.saturating_sub(1);
    let with_rules = share_rows(rows.saturating_sub(rule_rows), shown);
    let rules = shown > 1 && with_rules.iter().all(|&h| h >= MIN_ROWS_WITH_RULES);
    let heights = if rules {
        with_rules
    } else {
        share_rows(rows, shown)
    };
    Rows {
        weekday_row,
        first_week,
        heights,
        rules,
    }
}

fn share_rows(total: u16, weeks: u16) -> Vec<u16> {
    if weeks == 0 {
        return Vec::new();
    }
    let (base, extra) = (total / weeks, total % weeks);
    (0..weeks).map(|i| base + u16::from(i < extra)).collect()
}

/// A cell shows an event's time only when it holds the slot, the time, a space and
/// `MIN_SUMMARY_COLS` of summary: 13 columns in 24h, 14 in 12h. So Month at 90×24 shows
/// summaries only.
pub(super) fn shows_time(cell: u16, compact_cols: usize) -> bool {
    usize::from(cell) >= SLOT_COLS + compact_cols + GAP_COLS + MIN_SUMMARY_COLS
}

/// Join a grid's rules to the box `pane` drawn around it, in the box's `style`: `┬` and `┴`
/// where a vertical rule meets the top and bottom lines, `├` and `┤` where a week rule meets
/// the sides. A join outside the buffer is skipped.
pub(super) fn join_box(
    buf: &mut Buffer,
    pane: Rect,
    joins: &Joins,
    rules: &line::Set<'_>,
    style: Style,
) {
    let mut put = |x: u16, y: u16, symbol: &str| {
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_symbol(symbol).set_style(style);
        }
    };
    let (right, bottom) = (
        pane.right().saturating_sub(1),
        pane.bottom().saturating_sub(1),
    );
    for &col in &joins.cols {
        let x = pane.x.saturating_add(1).saturating_add(col);
        put(x, pane.y, rules.horizontal_down);
        put(x, bottom, rules.horizontal_up);
    }
    for &row in &joins.rows {
        let y = pane.y.saturating_add(1).saturating_add(row);
        put(pane.x, y, rules.vertical_right);
        put(right, y, rules.vertical_left);
    }
}

/// The style of a pane's box and of the joins on it, as mail's `pane_block` draws it: the focus
/// colour on the focused pane.
pub(super) fn box_style(theme: &Theme, focused: bool) -> Style {
    if focused {
        theme.border_focus
    } else {
        theme.border
    }
}

/// The rules between days and weeks: mail's box lines, ASCII `+ - |` like its ASCII box.
pub(super) fn grid_lines(icons: Icons) -> line::Set<'static> {
    match icons {
        Icons::Unicode => line::NORMAL,
        Icons::Ascii => line::Set {
            vertical: "|",
            horizontal: "-",
            top_right: "+",
            top_left: "+",
            bottom_right: "+",
            bottom_left: "+",
            vertical_left: "+",
            vertical_right: "+",
            horizontal_down: "+",
            horizontal_up: "+",
            cross: "+",
        },
    }
}
