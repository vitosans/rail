//! The note chooser: its rows, what each key asks for, its height and scrolling with the hint
//! kept last, escaping and cutting, each part in its theme role, and its drawing at every size.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::config::FieldKeys;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::{Frame, Terminal};

use super::note_choice::{DayRow, KeptRow, NOTE_CHOICE_WIDTH, NoteChoice};
use super::{Command, Modal, ModalOutcome, NoteAnswer};
use crate::tui::test_util::{key, render_lines, snapshot};
use crate::tui::text::{expand_tabs, width};
use crate::tui::theme::Theme;

const TITLE: &str = "Notes on Wed 8 Oct";
const HINT: &str = "Enter edit   j/k move   Esc cancel";
const DAY_ROW: &str = "The note for this day: Call the plumber. …";
const VENDOR_ROW: &str = "11:00 Vendor sync (not in Rail now)";
const OFFSITE_ROW: &str = "all day Offsite (not in Rail now)";
/// The columns inside the box's border.
const TEXT_COLS: usize = 54;
/// Areas smaller than the box: no columns, one column, three rows, five rows, less than its
/// border, none.
const TINY: [(u16, u16); 7] = [(0, 24), (1, 24), (90, 3), (90, 5), (1, 1), (2, 2), (0, 0)];
const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];

fn kept(when: &str, title: &str) -> KeptRow {
    KeptRow {
        when: when.into(),
        title: title.into(),
    }
}

fn vendor() -> KeptRow {
    kept("11:00", "Vendor sync")
}

fn offsite() -> KeptRow {
    kept("all day", "Offsite")
}

fn noted_day() -> DayRow {
    DayRow::Note {
        first: "Call the plumber.".into(),
        more: true,
    }
}

fn choice(day: DayRow, kept: Vec<KeptRow>) -> NoteChoice {
    NoteChoice::new(TITLE.into(), day, kept)
}

/// What the box puts inside its border, `width` columns wide (the box's own width or less) and
/// `height` rows tall, trimmed, and the box's height with its border.
fn inside(choice: &NoteChoice, width: u16, height: u16) -> (Vec<String>, usize) {
    let rows = render_lines(width, height, |f| {
        choice.render(f, f.area(), &Theme::default());
    });
    let tall = rows.iter().filter(|r| r.starts_with(['│', '┌', '└']));
    let inner = rows.iter().filter(|row| row.starts_with('│'));
    let inner = inner.map(|row| row.trim_matches('│').trim_end().to_string());
    (inner.collect(), tall.count())
}

fn rows_of(choice: &NoteChoice) -> Vec<String> {
    inside(choice, NOTE_CHOICE_WIDTH, 24).0
}

fn press(choice: &mut NoteChoice, code: KeyCode) -> ModalOutcome {
    choice.key(key(code))
}

fn chosen(row: usize) -> ModalOutcome {
    ModalOutcome::Run(Command::Note(NoteAnswer::Choose(row)))
}

#[test]
fn the_first_row_shows_the_days_note_and_marks_more() {
    let rows = rows_of(&choice(noted_day(), vec![vendor()]));

    assert_eq!(rows, [DAY_ROW, VENDOR_ROW, "", HINT]);
    let single = DayRow::Note {
        first: "Call the plumber.".into(),
        more: false,
    };
    let rows = rows_of(&choice(single, vec![vendor()]));
    assert_eq!(rows[0], "The note for this day: Call the plumber.");
}

#[test]
fn with_no_day_note_the_first_row_says_none_yet() {
    let rows = rows_of(&choice(DayRow::NoneYet, vec![vendor()]));

    assert_eq!(rows[0], "The note for this day (none yet)");
}

#[test]
fn while_the_notes_are_not_read_the_first_row_claims_nothing() {
    let rows = rows_of(&choice(DayRow::NotRead, vec![vendor()]));

    assert_eq!(rows[0], "The note for this day");
}

#[test]
fn kept_rows_follow_with_their_time_or_all_day_and_the_mark() {
    let rows = rows_of(&choice(noted_day(), vec![offsite(), vendor()]));

    assert_eq!(rows, [DAY_ROW, OFFSITE_ROW, VENDOR_ROW, "", HINT]);
}

#[test]
fn it_opens_on_the_first_row_and_enter_chooses_it() {
    let mut choice = choice(noted_day(), vec![vendor()]);

    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(0));
}

#[test]
fn j_and_down_move_and_stop_at_the_last_row() {
    let mut choice = choice(noted_day(), vec![offsite(), vendor()]);

    assert_eq!(press(&mut choice, KeyCode::Char('j')), ModalOutcome::Stay);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(1));
    assert_eq!(press(&mut choice, KeyCode::Down), ModalOutcome::Stay);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(2));
    press(&mut choice, KeyCode::Char('j'));
    press(&mut choice, KeyCode::Down);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(2));
}

#[test]
fn k_and_up_move_back_and_stop_at_the_first_row() {
    let mut choice = choice(noted_day(), vec![offsite(), vendor()]);
    press(&mut choice, KeyCode::Char('j'));
    press(&mut choice, KeyCode::Char('j'));

    assert_eq!(press(&mut choice, KeyCode::Char('k')), ModalOutcome::Stay);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(1));
    assert_eq!(press(&mut choice, KeyCode::Up), ModalOutcome::Stay);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(0));
    press(&mut choice, KeyCode::Char('k'));
    press(&mut choice, KeyCode::Up);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(0));
}

#[test]
fn esc_and_q_close() {
    let mut choice = choice(noted_day(), vec![vendor()]);

    assert_eq!(press(&mut choice, KeyCode::Esc), ModalOutcome::Close);
    assert_eq!(press(&mut choice, KeyCode::Char('q')), ModalOutcome::Close);
}

#[test]
fn other_keys_and_held_modifiers_stay() {
    let mut choice = choice(noted_day(), vec![vendor()]);

    for code in [
        KeyCode::Char('x'),
        KeyCode::Char('a'),
        KeyCode::Char(' '),
        KeyCode::Tab,
        KeyCode::Left,
    ] {
        assert_eq!(press(&mut choice, code), ModalOutcome::Stay, "{code:?}");
    }
    let ctrl = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL);
    let alt = KeyEvent::new(KeyCode::Down, KeyModifiers::ALT);
    let held_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
    for held in [ctrl, alt, held_enter] {
        assert_eq!(choice.key(held), ModalOutcome::Stay, "{held:?}");
    }
    let after = press(&mut choice, KeyCode::Enter);
    assert_eq!(after, chosen(0), "nothing moved");
}

#[test]
fn it_takes_no_text_and_no_field_keys() {
    let mut modal = Modal::NoteChoice(choice(noted_day(), vec![vendor()]));

    modal.use_field_keys(FieldKeys::Vi);

    assert!(!modal.captures_text());
    assert_eq!(modal.key(key(KeyCode::Char('j'))), ModalOutcome::Stay);
    assert_eq!(modal.key(key(KeyCode::Enter)), chosen(1));
}

#[test]
fn the_box_is_as_tall_as_its_rows_and_at_most_the_screen() {
    let two = choice(noted_day(), vec![offsite(), vendor()]);

    assert_eq!(inside(&two, NOTE_CHOICE_WIDTH, 24).1, 3 + 4);
    assert_eq!(inside(&two, NOTE_CHOICE_WIDTH, 5).1, 5);
}

/// Kept notes `Sync 1` to `Sync 6`, all at 09:00.
fn syncs() -> Vec<KeptRow> {
    (1..=6)
        .map(|n| kept("09:00", &format!("Sync {n}")))
        .collect()
}

/// `code` pressed `times` times.
fn pressed(choice: &mut NoteChoice, code: KeyCode, times: usize) {
    for _ in 0..times {
        press(choice, code);
    }
}

/// Six kept notes in a box of five rows above the hint: no blank row, the rows scroll only when
/// the cursor would leave them, and the hint stays last.
#[test]
fn rows_past_the_box_scroll_with_the_cursor_and_the_hint_stays_last() {
    let mut choice = choice(DayRow::NoneYet, syncs());
    let row = |n: usize| format!("09:00 Sync {n} (not in Rail now)");
    let view = |choice: &NoteChoice| inside(choice, NOTE_CHOICE_WIDTH, 8).0;
    let none_yet = "The note for this day (none yet)".to_string();
    let top = [none_yet, row(1), row(2), row(3), row(4), HINT.into()];
    let bottom = [row(2), row(3), row(4), row(5), row(6), HINT.into()];

    let (rows, tall) = inside(&choice, NOTE_CHOICE_WIDTH, 8);
    assert_eq!(tall, 8);
    assert_eq!(rows, top);
    pressed(&mut choice, KeyCode::Char('j'), 1);
    assert_eq!(view(&choice), top, "one row down, nothing scrolls");

    pressed(&mut choice, KeyCode::Char('j'), 6);
    assert_eq!(view(&choice), bottom);
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(6));
    pressed(&mut choice, KeyCode::Char('k'), 4);
    assert_eq!(
        view(&choice),
        bottom,
        "the cursor on Sync 2 is still in view"
    );
    assert_eq!(press(&mut choice, KeyCode::Enter), chosen(2));
}

/// Scrolled to the last row of a box 8 rows tall: only Sync 6's row is selected, and `k` moves
/// the selection to Sync 5 with the view unchanged.
#[test]
fn the_selection_follows_the_cursor_while_scrolled() {
    let theme = Theme {
        selected: Style::new().bg(Color::Cyan),
        ..Theme::default()
    };
    let mut choice = choice(DayRow::NoneYet, syncs());
    pressed(&mut choice, KeyCode::Char('j'), 6);
    let inner = 1..NOTE_CHOICE_WIDTH - 1;

    let (buffer, row_of) = drawn(&choice, &theme, 8);
    let (six, five) = (row_of("Sync 6"), row_of("Sync 5"));
    for x in inner.clone() {
        assert_eq!(buffer[(x, six)].bg, Color::Cyan, "Sync 6, column {x}");
        assert_ne!(buffer[(x, five)].bg, Color::Cyan, "Sync 5, column {x}");
    }

    pressed(&mut choice, KeyCode::Char('k'), 1);
    let (buffer, row_of) = drawn(&choice, &theme, 8);
    assert_eq!(
        (row_of("Sync 6"), row_of("Sync 5")),
        (six, five),
        "the view stays"
    );
    for x in inner {
        assert_eq!(buffer[(x, five)].bg, Color::Cyan, "Sync 5, column {x}");
        assert_ne!(buffer[(x, six)].bg, Color::Cyan, "Sync 6, column {x}");
    }
}

/// 8 rows tall with Sync 1 to Sync 5 in view and the cursor on Sync 3, then 3 rows tall (no
/// room for a row), then 8 again: the view stays. Scrolled to the bottom 8 rows tall, then
/// drawn 24 rows tall: every row shows from the top, and Sync 6 is still selected.
#[test]
fn a_resize_keeps_the_view_and_a_taller_area_shows_every_row_from_the_top() {
    let theme = Theme {
        selected: Style::new().bg(Color::Cyan),
        ..Theme::default()
    };
    let mut choice = choice(DayRow::NoneYet, syncs());
    let row = |n: usize| format!("09:00 Sync {n} (not in Rail now)");
    let middle = [row(1), row(2), row(3), row(4), row(5), HINT.into()];
    pressed(&mut choice, KeyCode::Char('j'), 5);
    inside(&choice, NOTE_CHOICE_WIDTH, 8);
    pressed(&mut choice, KeyCode::Char('k'), 2);
    inside(&choice, NOTE_CHOICE_WIDTH, 3);
    let view = inside(&choice, NOTE_CHOICE_WIDTH, 8).0;
    assert_eq!(view, middle, "a draw with no room for a row keeps the view");

    pressed(&mut choice, KeyCode::Char('j'), 3);
    inside(&choice, NOTE_CHOICE_WIDTH, 8);
    let mut every = vec!["The note for this day (none yet)".to_string()];
    every.extend((1..=6).map(row));
    every.extend([String::new(), HINT.into()]);
    assert_eq!(inside(&choice, NOTE_CHOICE_WIDTH, 24).0, every);
    let (buffer, row_of) = drawn(&choice, &theme, 24);
    let six = row_of("Sync 6");
    let cyan = (1..NOTE_CHOICE_WIDTH - 1).all(|x| buffer[(x, six)].bg == Color::Cyan);
    assert!(cyan, "Sync 6 is selected");
}

/// Scrolled to the bottom 8 rows tall, then `k` five times: the cursor on Sync 1 is above the
/// view's top row, so the view moves up to start at Sync 1, selected. One more `k` shows the
/// day's row at the top.
#[test]
fn moving_above_the_view_scrolls_it_up_to_the_cursor() {
    let theme = Theme {
        selected: Style::new().bg(Color::Cyan),
        ..Theme::default()
    };
    let mut choice = choice(DayRow::NoneYet, syncs());
    let row = |n: usize| format!("09:00 Sync {n} (not in Rail now)");
    let view = |choice: &NoteChoice| inside(choice, NOTE_CHOICE_WIDTH, 8).0;
    pressed(&mut choice, KeyCode::Char('j'), 6);
    view(&choice);

    pressed(&mut choice, KeyCode::Char('k'), 5);
    let up = [row(1), row(2), row(3), row(4), row(5), HINT.into()];
    assert_eq!(view(&choice), up, "the cursor on Sync 1 is in view");
    let (buffer, row_of) = drawn(&choice, &theme, 8);
    let one = row_of("Sync 1");
    let cyan = (1..NOTE_CHOICE_WIDTH - 1).all(|x| buffer[(x, one)].bg == Color::Cyan);
    assert!(cyan, "Sync 1 is selected");

    pressed(&mut choice, KeyCode::Char('k'), 1);
    let none_yet = "The note for this day (none yet)".to_string();
    let top = [none_yet, row(1), row(2), row(3), row(4), HINT.into()];
    assert_eq!(view(&choice), top);
}

#[test]
fn text_is_escaped_then_cut_to_the_boxs_width() {
    let day = DayRow::Note {
        first: "Ask\u{1b}[2J now".into(),
        more: false,
    };
    let rows = rows_of(&choice(day, vec![kept("11:00", "Off\u{202e}site")]));

    assert_eq!(rows[0], "The note for this day: Ask\\u{1b}[2J now");
    assert_eq!(rows[1], "11:00 Off\\u{202e}site (not in Rail now)");
    let long = DayRow::Note {
        first: "Bring the contract, the budget sheet and the vendor list.".into(),
        more: false,
    };
    let rows = rows_of(&choice(long, vec![vendor()]));
    assert!(rows[0].ends_with('…'), "{rows:?}");
    assert_eq!(width(&rows[0]), TEXT_COLS);
}

/// A title too long for the row is cut, and the time and `(not in Rail now)` stay.
#[test]
fn a_long_kept_title_is_cut_and_keeps_its_time_and_mark() {
    let title = "Quarterly planning with the vendor team and legal";
    let rows = rows_of(&choice(noted_day(), vec![kept("11:00", title)]));

    let row = &rows[1];
    assert!(row.starts_with("11:00 Quarterly planning"), "{row}");
    assert!(row.ends_with("… (not in Rail now)"), "{row}");
    assert_eq!(width(row), TEXT_COLS);
    let wide = rows.iter().find(|row| width(row) > TEXT_COLS);
    assert_eq!(wide, None);
}

/// With no room for one character of the title, the whole row is cut, as any row is.
#[test]
fn a_box_too_narrow_for_a_title_character_cuts_the_whole_row() {
    let choice = choice(noted_day(), vec![vendor()]);

    let rows = inside(&choice, 27, 24).0;
    assert_eq!(rows[1], "11:00 Vendor sync (not i…");
    let rows = inside(&choice, 28, 24).0;
    assert_eq!(rows[1], "11:00 V… (not in Rail now)");
}

/// 26 columns wide, the title has no room at all: the whole row is cut, not drawn without it.
#[test]
fn a_box_with_no_room_for_the_title_cuts_the_whole_row() {
    let choice = choice(noted_day(), vec![vendor()]);

    let rows = inside(&choice, 26, 24).0;

    assert_eq!(rows[1], "11:00 Vendor sync (not …");
}

/// A box narrower than the hint cuts it with `…`, and no row passes the border.
#[test]
fn a_narrow_box_cuts_its_hint() {
    let choice = choice(noted_day(), vec![vendor()]);

    let rows = inside(&choice, 27, 24).0;

    assert_eq!(
        rows.last().map(String::as_str),
        Some("Enter edit   j/k move   …")
    );
    let wide = rows.iter().find(|row| width(row) > 27 - 2);
    assert_eq!(wide, None);
}

/// A tab inside the day note's first line is expanded as the day's list expands it, not
/// escaped.
#[test]
fn a_tab_in_the_days_note_is_expanded() {
    let first = "Call\tthe plumber.";
    let day = DayRow::Note {
        first: first.into(),
        more: false,
    };

    let rows = rows_of(&choice(day, vec![vendor()]));

    let expanded = format!("The note for this day: {}", expand_tabs(first));
    assert_eq!(rows[0], expanded);
    assert!(!rows[0].contains(['\t', '\\']), "{}", rows[0]);
}

/// The box drawn at its own width and `height` rows over `theme`, and the row holding `text`.
fn drawn(
    choice: &NoteChoice,
    theme: &Theme,
    height: u16,
) -> (Buffer, impl Fn(&str) -> u16 + use<>) {
    let mut terminal = Terminal::new(TestBackend::new(NOTE_CHOICE_WIDTH, height)).unwrap();
    terminal
        .draw(|f: &mut Frame| choice.render(f, f.area(), theme))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let lines: Vec<String> = (0..height)
        .map(|y| {
            let cells = (0..NOTE_CHOICE_WIDTH).map(|x| buffer[(x, y)].symbol().to_string());
            cells.collect()
        })
        .collect();
    let row_of = move |text: &str| {
        let found = lines.iter().position(|line| line.contains(text));
        u16::try_from(found.unwrap()).unwrap()
    };
    (buffer, row_of)
}

#[test]
fn the_cursor_row_is_selected_on_every_cell_and_the_hint_is_muted() {
    let theme = Theme {
        text: Style::new().fg(Color::Green),
        muted: Style::new().fg(Color::DarkGray),
        selected: Style::new().fg(Color::Black).bg(Color::Cyan),
        ..Theme::default()
    };
    let mut choice = choice(noted_day(), vec![vendor()]);
    let inner = 1..NOTE_CHOICE_WIDTH - 1;

    let (buffer, row_of) = drawn(&choice, &theme, 24);
    let (day, kept, hint) = (row_of("this day"), row_of("Vendor"), row_of("Esc"));
    for x in inner.clone() {
        assert_eq!(buffer[(x, day)].bg, Color::Cyan, "day row, column {x}");
        assert_eq!(buffer[(x, day)].fg, Color::Black, "day row, column {x}");
    }
    assert_eq!(buffer[(1, kept)].fg, Color::Green);
    assert_eq!(buffer[(1, hint)].fg, Color::DarkGray);

    press(&mut choice, KeyCode::Char('j'));
    let (buffer, _) = drawn(&choice, &theme, 24);
    for x in inner {
        assert_eq!(buffer[(x, kept)].bg, Color::Cyan, "kept row, column {x}");
    }
    assert_eq!(buffer[(1, day)].fg, Color::Green);
}

#[test]
fn the_chooser_draws_in_tiny_areas_without_spilling() {
    let choice = choice(noted_day(), vec![offsite(), vendor()]);

    for (cols, rows) in TINY {
        let spilt = inset(&choice, cols, rows).1;
        assert_eq!(spilt, Vec::<(u16, u16)>::new(), "{cols}x{rows}");
    }
    assert_eq!(inset(&choice, 2, 2).0, ["┌┐", "└┘"]);
    let three = inset(&choice, 90, 3).0;
    assert!(three[1].contains("Esc"), "{three:?}");
}

/// The chooser drawn into a `cols`×`rows` area two cells in from each edge of a larger screen:
/// that area's rows, and each cell around it that is no longer blank.
fn inset(choice: &NoteChoice, cols: u16, rows: u16) -> (Vec<String>, Vec<(u16, u16)>) {
    let mut terminal = Terminal::new(TestBackend::new(cols + 4, rows + 4)).unwrap();
    let area = Rect::new(2, 2, cols, rows);
    terminal
        .draw(|f: &mut Frame| choice.render(f, area, &Theme::default()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let line = |y| {
        (area.left()..area.right())
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    };
    let lines = (area.top()..area.bottom()).map(line).collect();
    let around = buffer.area.positions().filter(|at| !area.contains(*at));
    let spilt = around.filter(|at| buffer[*at] != Cell::default());
    (lines, spilt.map(|at| (at.x, at.y)).collect())
}

#[test]
fn note_choice_snapshots() {
    let modal = Modal::NoteChoice(choice(noted_day(), vec![offsite(), vendor()]));
    for (width, height) in SIZES {
        let text = snapshot(width, height, |frame| {
            modal.render(frame, frame.area(), &Theme::default());
        });
        insta::assert_snapshot!(format!("note_choice_{width}x{height}"), text);
    }
}
