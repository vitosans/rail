//! The grid's arithmetic: the inspector split, the size table row by row, what drops as space
//! shrinks, the time threshold in both formats, and the rule lines.

use rail_core::config::Icons;
use ratatui::layout::Rect;
use ratatui::symbols::line;

use super::layout::{columns, grid_lines, month_rows, shows_time, split};

#[test]
fn the_inspector_takes_44_columns_only_while_the_grid_keeps_64() {
    let body = Rect::new(0, 3, 150, 34);
    let (grid, inspector) = split(body, 140);
    assert_eq!(grid, Rect::new(0, 3, 106, 34));
    assert_eq!(inspector, Some(Rect::new(106, 3, 44, 34)));
    assert_eq!(
        split(Rect::new(0, 1, 139, 22), 140).1,
        None,
        "under the threshold"
    );
    let narrow = Rect::new(0, 3, 100, 20);
    assert_eq!(
        split(narrow, 90),
        (narrow, None),
        "56 columns left: no inspector"
    );
    assert!(split(Rect::new(0, 3, 108, 20), 90).1.is_some(), "64 left");
}

#[test]
fn cells_share_the_width_between_six_rules_and_the_left_cells_take_the_rest() {
    let at_90 = columns(90).expect("a grid");
    assert_eq!((at_90.widths, at_90.rules), ([12; 7], true));
    let at_104 = columns(104).expect("a grid");
    assert_eq!((at_104.widths, at_104.rules), ([14; 7], true));
    let at_93 = columns(93).expect("a grid");
    assert_eq!(at_93.widths, [13, 13, 13, 12, 12, 12, 12]);
}

#[test]
fn narrow_cells_drop_the_rules_then_everything() {
    let at_34 = columns(34).expect("a grid");
    assert_eq!(
        (at_34.widths, at_34.rules),
        ([4; 7], true),
        "the narrowest ruled"
    );
    let at_27 = columns(27).expect("a grid");
    assert_eq!((at_27.widths, at_27.rules), ([4, 4, 4, 4, 4, 4, 3], false));
    let at_14 = columns(14).expect("a grid");
    assert_eq!((at_14.widths, at_14.rules), ([2; 7], false));
    assert!(columns(13).is_none());
    assert!(columns(0).is_none());
}

#[test]
fn the_size_table_row_by_row() {
    // (inner rows, weeks, week heights, week rules)
    let table: [(u16, usize, &[u16], bool); 6] = [
        (22, 4, &[5, 5, 4, 4], true),
        (22, 5, &[4, 4, 3, 3, 3], true),
        (22, 6, &[4, 4, 4, 3, 3, 3], false),
        (32, 4, &[7, 7, 7, 7], true),
        (32, 5, &[6, 6, 5, 5, 5], true),
        (32, 6, &[5, 5, 4, 4, 4, 4], true),
    ];
    for (rows, weeks, heights, rules) in table {
        let plan = month_rows(rows, weeks, 0);
        assert!(plan.weekday_row, "{rows} rows, {weeks} weeks");
        assert_eq!(plan.heights, heights, "{rows} rows, {weeks} weeks");
        assert_eq!(plan.rules, rules, "{rows} rows, {weeks} weeks");
        assert_eq!(plan.first_week, 0);
    }
}

#[test]
fn short_grids_drop_the_weekday_row_then_the_weeks_far_from_the_cursor() {
    let five = month_rows(5, 5, 2);
    assert!(!five.weekday_row, "5 rows < 5 weeks + 1");
    assert_eq!((five.heights.as_slice(), five.rules), (&[1; 5][..], false));
    let three = month_rows(3, 5, 4);
    assert_eq!(
        (three.first_week, three.heights.len()),
        (2, 3),
        "the last three"
    );
    let middle = month_rows(3, 6, 3);
    assert_eq!(middle.first_week, 2, "the cursor's week in the middle");
    assert_eq!(month_rows(3, 6, 0).first_week, 0);
    let none = month_rows(0, 5, 0);
    assert!(none.heights.is_empty() && !none.weekday_row);
}

#[test]
fn a_time_shows_in_cells_of_13_columns_in_24h_and_14_in_12h() {
    assert!(shows_time(13, 5));
    assert!(!shows_time(12, 5), "Month at 90x24 shows summaries only");
    assert!(shows_time(14, 6));
    assert!(!shows_time(13, 6));
}

#[test]
fn the_rules_are_a_line_set_and_ascii_is_plus_minus_bar() {
    assert_eq!(grid_lines(Icons::Unicode), line::NORMAL);
    let ascii = grid_lines(Icons::Ascii);
    assert_eq!((ascii.vertical, ascii.horizontal), ("|", "-"));
    let joins = [
        ascii.top_right,
        ascii.top_left,
        ascii.bottom_right,
        ascii.bottom_left,
        ascii.vertical_left,
        ascii.vertical_right,
        ascii.horizontal_down,
        ascii.horizontal_up,
        ascii.cross,
    ];
    assert!(joins.iter().all(|join| *join == "+"), "{joins:?}");
}
