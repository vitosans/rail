//! The answer box: what each key sends, Ctrl and Alt keys sending nothing, the scope switch,
//! and its drawing at every height, each part in its theme role.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::calendar::model::Answer;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;

use super::*;
use crate::tui::test_util::{ctrl, key, render_lines};
use crate::tui::theme::Theme;

const SUMMARY: &str = "Budget sync";
const WHEN: &str = "Wed 8 Oct 2025, 08:30 to 09:00, repeats";
const CALENDAR: &str = "Calendar: Work (work)";
const ANSWERED: &str = "Your answer: needs reply";
const HINT: &str = "Esc cancel";
/// The box's own size: 56 wide, 12 tall with the scope row.
const BOX_WIDTH: u16 = 56;
const BOX_HEIGHT: u16 = 12;

fn answer_box(recurring: bool) -> AnswerBox {
    let details = [WHEN, CALENDAR, ANSWERED].map(String::from).to_vec();
    AnswerBox::new(SUMMARY.to_string(), details, recurring)
}

fn press(answer_box: &mut AnswerBox, c: char) -> ModalOutcome {
    answer_box.key(key(KeyCode::Char(c)))
}

fn drawn(answer_box: &AnswerBox, width: u16, height: u16) -> Vec<String> {
    render_lines(width, height, |frame| {
        answer_box.render(frame, frame.area(), &Theme::default());
    })
}

/// The box drawn alone, its rows inside the border with the border cut off.
fn inside(answer_box: &AnswerBox, height: u16) -> Vec<String> {
    drawn(answer_box, BOX_WIDTH, height)
        .iter()
        .skip(1)
        .take(usize::from(height.saturating_sub(2)))
        .map(|row| row.trim_matches('│').trim_end().to_string())
        .collect()
}

fn buffer(answer_box: &AnswerBox, width: u16, height: u16, theme: &Theme) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| answer_box.render(frame, frame.area(), theme))
        .unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn a_t_and_d_answer_for_this_occurrence_without_a_note() {
    for (c, answer) in [
        ('a', Answer::Accepted),
        ('t', Answer::Tentative),
        ('d', Answer::Declined),
    ] {
        let outcome = press(&mut answer_box(true), c);
        let sent = Command::Answer {
            answer,
            series: false,
            note: None,
        };
        assert_eq!(outcome, ModalOutcome::Run(sent), "{c}");
    }
}

#[test]
fn capital_a_t_and_d_ask_for_a_note_first() {
    for (c, answer) in [
        ('A', Answer::Accepted),
        ('T', Answer::Tentative),
        ('D', Answer::Declined),
    ] {
        let outcome = press(&mut answer_box(true), c);
        let asked = Command::AnswerNote {
            answer,
            series: false,
        };
        assert_eq!(outcome, ModalOutcome::Run(asked), "{c}");
    }
}

#[test]
fn s_switches_a_repeating_event_to_the_whole_series_and_back() {
    let mut repeating = answer_box(true);
    assert_eq!(press(&mut repeating, 's'), ModalOutcome::Stay);
    let series = Command::Answer {
        answer: Answer::Declined,
        series: true,
        note: None,
    };
    assert_eq!(press(&mut repeating, 'd'), ModalOutcome::Run(series));
    let noted = Command::AnswerNote {
        answer: Answer::Tentative,
        series: true,
    };
    assert_eq!(press(&mut repeating, 'T'), ModalOutcome::Run(noted));
    assert_eq!(press(&mut repeating, 's'), ModalOutcome::Stay);
    let one = Command::Answer {
        answer: Answer::Accepted,
        series: false,
        note: None,
    };
    assert_eq!(press(&mut repeating, 'a'), ModalOutcome::Run(one));
}

#[test]
fn s_leaves_a_single_event_answering_for_itself() {
    let mut single = answer_box(false);
    assert_eq!(press(&mut single, 's'), ModalOutcome::Stay);
    let one = Command::Answer {
        answer: Answer::Accepted,
        series: false,
        note: None,
    };
    assert_eq!(press(&mut single, 'a'), ModalOutcome::Run(one));
}

#[test]
fn esc_and_q_close_without_answering_and_other_keys_stay() {
    let mut open = answer_box(true);
    assert_eq!(open.key(key(KeyCode::Esc)), ModalOutcome::Close);
    assert_eq!(press(&mut open, 'q'), ModalOutcome::Close);
    for other in [
        key(KeyCode::Enter),
        key(KeyCode::Char('x')),
        key(KeyCode::Char('y')),
        key(KeyCode::Down),
    ] {
        assert_eq!(open.key(other), ModalOutcome::Stay, "{other:?}");
    }
}

/// Ctrl-d is the calendar's next period: with Ctrl or Alt held, a letter stays, `s` leaves
/// the scope alone and `q` keeps the box. Shift is how the capital letters come.
#[test]
fn ctrl_and_alt_letters_stay_and_shift_still_asks_for_a_note() {
    let mut open = answer_box(true);
    let alt = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT);
    for modified in [
        ctrl('d'),
        alt('d'),
        ctrl('a'),
        alt('a'),
        ctrl('t'),
        ctrl('s'),
        ctrl('q'),
    ] {
        assert_eq!(open.key(modified), ModalOutcome::Stay, "{modified:?}");
    }
    let one = Command::Answer {
        answer: Answer::Accepted,
        series: false,
        note: None,
    };
    assert_eq!(press(&mut open, 'a'), ModalOutcome::Run(one));
    let shifted = KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT);
    let noted = Command::AnswerNote {
        answer: Answer::Declined,
        series: false,
    };
    assert_eq!(open.key(shifted), ModalOutcome::Run(noted));
}

#[test]
fn the_box_shows_the_event_the_keys_and_the_scope_of_a_repeating_event() {
    let mut repeating = answer_box(true);
    let rows = inside(&repeating, BOX_HEIGHT);
    let expected = [
        SUMMARY,
        WHEN,
        CALENDAR,
        ANSWERED,
        "",
        "a accept   t tentative   d decline",
        "A, T or D: the same, with a note",
        "s answer for: this occurrence",
        "",
        HINT,
    ];
    assert_eq!(rows, expected);
    assert!(drawn(&repeating, BOX_WIDTH, BOX_HEIGHT)[0].starts_with("┌ Answer "));
    press(&mut repeating, 's');
    let rows = inside(&repeating, BOX_HEIGHT);
    assert_eq!(rows[7], "s answer for: the whole series");
}

#[test]
fn a_single_event_has_no_scope_row_and_is_a_row_shorter() {
    let rows = inside(&answer_box(false), BOX_HEIGHT - 1);
    let expected = [
        SUMMARY,
        WHEN,
        CALENDAR,
        ANSWERED,
        "",
        "a accept   t tentative   d decline",
        "A, T or D: the same, with a note",
        "",
        HINT,
    ];
    assert_eq!(rows, expected);
    let drawn = drawn(&answer_box(false), BOX_WIDTH, BOX_HEIGHT + 2);
    let top = drawn.iter().position(|row| row.starts_with('┌')).unwrap();
    let bottom = drawn.iter().position(|row| row.starts_with('└')).unwrap();
    assert_eq!(bottom - top + 1, usize::from(BOX_HEIGHT - 1));
}

/// The text role is given a colour of its own, so a part drawn with no style at all cannot
/// pass for it.
#[test]
fn the_key_letters_are_accent_and_their_words_text() {
    let theme = Theme {
        text: Style::new().fg(Color::Green),
        ..Theme::default()
    };
    let buffer = buffer(&answer_box(true), BOX_WIDTH, BOX_HEIGHT, &theme);
    // Inside the border: the keys row is the sixth, the note row the seventh, the scope the
    // eighth.
    let (keys, note, scope) = (6, 7, 8);
    for (x, y) in [
        (1, keys),
        (12, keys),
        (26, keys),
        (1, note),
        (4, note),
        (9, note),
    ] {
        assert_eq!(buffer[(x, y)].fg, theme.accent.fg.unwrap(), "({x}, {y})");
    }
    assert_eq!(buffer[(1, scope)].fg, theme.accent.fg.unwrap());
    for (x, y) in [(3, keys), (14, keys), (28, keys), (11, note), (3, scope)] {
        assert_eq!(buffer[(x, y)].fg, Color::Green, "({x}, {y})");
    }
    let summary_fg = buffer[(1, 1)].fg;
    assert_eq!(summary_fg, Color::Green);
    for y in 2..=4 {
        assert_eq!(buffer[(1, y)].fg, theme.muted.fg.unwrap(), "row {y}");
    }
    assert_eq!(buffer[(1, 10)].fg, theme.muted.fg.unwrap());
}

/// Eight rows tall, the blank row above the keys is the last row shown, and its `…` is drawn
/// muted, as the hint is.
#[test]
fn a_cut_blank_row_draws_its_ellipsis_muted() {
    let theme = Theme::default();
    let buffer = buffer(&answer_box(true), BOX_WIDTH, 8, &theme);
    assert_eq!(buffer[(1, 5)].symbol(), "…");
    assert_eq!(buffer[(1, 5)].fg, theme.muted.fg.unwrap());
}

#[test]
fn a_long_summary_is_cut_to_the_box_with_an_ellipsis() {
    let long = "Quarterly planning ".repeat(5);
    let details = vec![ANSWERED.to_string()];
    let cut = AnswerBox::new(long, details, false);
    let rows = drawn(&cut, BOX_WIDTH, BOX_HEIGHT);
    let summary = rows.iter().find(|row| row.contains("Quarterly")).unwrap();
    assert!(summary.ends_with("…│"), "{summary}");
    assert_eq!(crate::tui::text::width(summary), usize::from(BOX_WIDTH));
}

#[test]
fn below_its_height_the_box_cuts_rows_from_the_bottom_and_keeps_the_hint_last() {
    let repeating = answer_box(true);
    for height in 3..BOX_HEIGHT {
        let rows = inside(&repeating, height);
        assert_eq!(
            rows.last().map(String::as_str),
            Some(HINT),
            "{height}: {rows:?}"
        );
    }
    // Two rows inside: the summary, cut, above the hint.
    assert_eq!(inside(&repeating, 4), ["Budget sync…", HINT]);
    // One row short: the blank above the hint goes first, and nothing is cut.
    let rows = inside(&repeating, BOX_HEIGHT - 1);
    assert_eq!(rows[7], "s answer for: this occurrence");
    // Two short: the scope row goes, and the row left above the hint ends in `…`.
    let rows = inside(&repeating, BOX_HEIGHT - 2);
    assert_eq!(rows.len(), 8);
    assert!(rows[6].ends_with('…'), "{rows:?}");
    assert!(rows[6].starts_with("A, T or D"), "{rows:?}");
}

#[test]
fn the_box_draws_in_tiny_areas_without_panicking() {
    let repeating = answer_box(true);
    for (width, height) in [(0, 24), (1, 24), (90, 3), (1, 1), (2, 2), (0, 0)] {
        let rows = drawn(&repeating, width, height);
        assert_eq!(rows.len(), usize::from(height), "{width}x{height}");
    }
    // With no room inside the border, nothing but the border is drawn.
    for (width, height) in [(1, 24), (1, 1), (2, 2)] {
        let rows = drawn(&repeating, width, height);
        let text = rows.concat();
        let border = |c: char| c == ' ' || "┌┐└┘─│".contains(c);
        assert!(text.chars().all(border), "{width}x{height}: {rows:?}");
    }
    assert_eq!(drawn(&repeating, 2, 2), ["┌┐", "└┘"]);
    let three = drawn(&repeating, 90, 3);
    assert!(three[1].contains(HINT), "{three:?}");
}
