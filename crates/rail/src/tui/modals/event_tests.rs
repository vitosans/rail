//! The review box for a new event or for changes: what each key asks for in each state, and
//! its drawing at every size, each part in its theme role.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::config::Icons;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Style};

use super::event_review::{EventReview, ReviewKey};
use crate::tui::event_file::summary::ReviewRow;
use crate::tui::test_util::{key, render_lines};
use crate::tui::theme::Theme;

const ROWS: [&str; 4] = [
    "Calendar: Work (work)",
    "Title: Budget sync",
    "Start: 2025-10-08 08:30",
    "End: 2025-10-08 09:00",
];
const NOTE: &str = "Saving emails an invitation to 2 guests.";
const HINT: &str = "y save   e edit   Esc discard";
const ERROR_HINT: &str = "e edit   Esc discard";
const QUESTION: &str = "Discard this new event? y discards, n keeps";
const FILE_ERROR: &str = "Line 3: unknown header \"Zone\"";
const REFUSAL: &str = "Google Calendar does not offer Meet on Work (work).";
/// The box's own width.
const BOX_WIDTH: u16 = 72;

fn ready() -> EventReview {
    let rows = ROWS.map(String::from).to_vec();
    EventReview::new(rows, Some(NOTE.into()), Icons::Unicode)
}

fn refused() -> EventReview {
    let mut review = ready();
    review.set_error(REFUSAL.into());
    review
}

fn file_error() -> EventReview {
    EventReview::file_error(FILE_ERROR, Icons::Unicode)
}

fn press(review: &mut EventReview, code: KeyCode) -> ReviewKey {
    review.key(key(code))
}

fn drawn(review: &EventReview, width: u16, height: u16) -> Vec<String> {
    render_lines(width, height, |frame| {
        review.render(frame, frame.area(), &Theme::default());
    })
}

/// The box drawn alone in its own width, its rows inside the border, trimmed.
fn inside(review: &EventReview, height: u16) -> Vec<String> {
    let rows = drawn(review, BOX_WIDTH, height);
    let inner = rows.iter().filter(|row| row.starts_with('│'));
    inner
        .map(|row| row.trim_matches('│').trim_end().to_string())
        .collect()
}

fn buffer(review: &EventReview, width: u16, height: u16, theme: &Theme) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| review.render(frame, frame.area(), theme))
        .unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn ready_y_saves_e_edits_and_other_keys_stay() {
    let mut review = ready();
    assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Save);
    assert_eq!(press(&mut review, KeyCode::Char('e')), ReviewKey::Edit);
    for code in [KeyCode::Char('j'), KeyCode::Char('x'), KeyCode::Enter] {
        assert_eq!(press(&mut review, code), ReviewKey::Stay, "{code:?}");
    }
    assert_eq!(inside(&review, 24).last().map(String::as_str), Some(HINT));
}

#[test]
fn esc_and_q_ask_first_then_y_discards() {
    for asks in [KeyCode::Esc, KeyCode::Char('q')] {
        let mut review = ready();
        assert_eq!(press(&mut review, asks), ReviewKey::Stay);
        assert_eq!(
            inside(&review, 24).last().map(String::as_str),
            Some(QUESTION)
        );
        for waits in [KeyCode::Char('e'), KeyCode::Char('x')] {
            assert_eq!(press(&mut review, waits), ReviewKey::Stay, "{waits:?}");
        }
        assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Discard);
    }
}

#[test]
fn n_esc_and_q_in_the_question_keep_the_box() {
    for keeps in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Char('q')] {
        let mut review = ready();
        press(&mut review, KeyCode::Esc);
        assert_eq!(press(&mut review, keeps), ReviewKey::Stay, "{keeps:?}");
        assert_eq!(inside(&review, 24).last().map(String::as_str), Some(HINT));
        assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Save);
    }
}

#[test]
fn with_an_error_y_does_nothing_and_e_still_edits() {
    for mut review in [refused(), file_error()] {
        assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Stay);
        assert_eq!(
            inside(&review, 24).last().map(String::as_str),
            Some(ERROR_HINT)
        );
        assert_eq!(press(&mut review, KeyCode::Char('e')), ReviewKey::Edit);
        assert_eq!(press(&mut review, KeyCode::Esc), ReviewKey::Stay);
        assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Discard);
    }
}

#[test]
fn ctrl_or_alt_y_in_the_ready_box_stays_and_saves_nothing() {
    for held in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
        let mut review = ready();
        let pressed = review.key(KeyEvent::new(KeyCode::Char('y'), held));
        assert_eq!(pressed, ReviewKey::Stay, "{held:?}");
        assert_eq!(inside(&review, 24).last().map(String::as_str), Some(HINT));
        assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Save);
    }
}

#[test]
fn after_a_refusal_esc_asks_the_question_in_the_hint() {
    let mut review = refused();
    assert_eq!(press(&mut review, KeyCode::Esc), ReviewKey::Stay);
    assert_eq!(
        inside(&review, 24).last().map(String::as_str),
        Some(QUESTION)
    );
}

#[test]
fn while_saving_every_key_waits() {
    let mut review = ready();
    review.set_saving();
    for code in [
        KeyCode::Char('y'),
        KeyCode::Char('e'),
        KeyCode::Esc,
        KeyCode::Char('q'),
        KeyCode::Char('n'),
    ] {
        assert_eq!(press(&mut review, code), ReviewKey::Stay, "{code:?}");
    }
    assert_eq!(
        inside(&review, 24).last().map(String::as_str),
        Some("Saving…")
    );
}

#[test]
fn a_failed_save_ends_the_wait_and_shows_why() {
    let mut review = ready();
    review.set_saving();
    review.set_error("Could not save: the daemon is not running".into());
    assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Stay);
    assert_eq!(press(&mut review, KeyCode::Char('e')), ReviewKey::Edit);
    let rows = inside(&review, 24);
    assert_eq!(
        rows[rows.len() - 3],
        "Could not save: the daemon is not running"
    );
}

#[test]
fn the_rows_then_a_blank_the_note_a_blank_and_the_hint() {
    let mut expected: Vec<&str> = ROWS.to_vec();
    expected.extend(["", NOTE, "", HINT]);
    assert_eq!(inside(&ready(), 24), expected);
    let rows = drawn(&ready(), BOX_WIDTH, 24);
    let height = rows
        .iter()
        .filter(|row| row.starts_with(['│', '┌', '└']))
        .count();
    assert_eq!(height, ROWS.len() + 2 + 4, "{rows:?}");
    assert!(
        rows.iter().any(|row| row.starts_with("┌ New event ─")),
        "{rows:?}"
    );
}

#[test]
fn without_a_note_the_rows_meet_the_hint_after_one_blank() {
    let review = EventReview::new(ROWS.map(String::from).to_vec(), None, Icons::Unicode);
    let mut expected: Vec<&str> = ROWS.to_vec();
    expected.extend(["", HINT]);
    assert_eq!(inside(&review, 24), expected);
}

#[test]
fn a_file_error_shows_alone_and_any_other_error_follows_the_rows() {
    assert_eq!(inside(&file_error(), 24), [FILE_ERROR, "", ERROR_HINT]);
    let mut expected: Vec<&str> = ROWS.to_vec();
    expected.extend(["", NOTE, "", REFUSAL, "", ERROR_HINT]);
    assert_eq!(inside(&refused(), 24), expected);
}

/// The text role is given a colour of its own, so a part drawn with no style at all cannot
/// pass for it.
#[test]
fn each_part_is_drawn_in_its_theme_role() {
    let theme = Theme {
        text: Style::new().fg(Color::Green),
        ..Theme::default()
    };
    let review = refused();
    let buffer = buffer(&review, BOX_WIDTH, 24, &theme);
    let row_of = |text: &str| {
        (0..24)
            .find(|&y| {
                let line: String = (0..BOX_WIDTH).map(|x| buffer[(x, y)].symbol()).collect();
                line.contains(text)
            })
            .unwrap()
    };
    assert_eq!(buffer[(1, row_of("Title:"))].fg, theme.text.fg.unwrap());
    assert_eq!(buffer[(1, row_of(NOTE))].fg, theme.muted.fg.unwrap());
    assert_eq!(buffer[(1, row_of(REFUSAL))].fg, theme.error.fg.unwrap());
    let hint = row_of(ERROR_HINT);
    assert_eq!(buffer[(1, hint)].fg, theme.accent.fg.unwrap());
    assert_eq!(buffer[(3, hint)].fg, theme.text.fg.unwrap());
    assert_eq!(buffer[(10, hint)].fg, theme.accent.fg.unwrap());
}

#[test]
fn rows_are_escaped_and_cut_to_the_box() {
    let long = format!("Title: {}", "Quarterly planning ".repeat(6));
    let rows = vec!["Where: Room\u{1b}[31m 4".to_string(), long];
    let review = EventReview::new(rows, Some(format!("{NOTE}\u{7}")), Icons::Unicode);
    let shown = inside(&review, 24);
    assert_eq!(shown[0], "Where: Room\\u{1b}[31m 4");
    assert!(shown[1].ends_with('…'), "{shown:?}");
    assert_eq!(
        crate::tui::text::width(&shown[1]),
        usize::from(BOX_WIDTH - 2)
    );
    assert_eq!(shown[3], format!("{NOTE}\\u{{7}}"));
}

#[test]
fn a_long_note_or_error_wraps_inside_the_box() {
    let long = "Could not save: ".to_string() + &"the daemon said no ".repeat(6);
    let mut review = ready();
    review.set_error(long.clone());
    let shown = inside(&review, 30);
    let error_rows: Vec<&String> = shown.iter().filter(|r| r.contains("daemon")).collect();
    assert!(error_rows.len() > 1, "{shown:?}");
    assert_eq!(shown.last().map(String::as_str), Some(ERROR_HINT));
}

#[test]
fn a_box_taller_than_the_screen_scrolls_its_rows_and_keeps_the_hint_last() {
    let rows: Vec<String> = (1..=20).map(|n| format!("Row {n}")).collect();
    let mut review = EventReview::new(rows, Some(NOTE.into()), Icons::Unicode);
    let before = inside(&review, 12);
    assert_eq!(before.last().map(String::as_str), Some(HINT));
    assert_eq!(before[0], "Row 1");
    assert!(before.iter().any(|row| row == "↓ more"), "{before:?}");
    for _ in 0..30 {
        assert_eq!(press(&mut review, KeyCode::Char('j')), ReviewKey::Stay);
    }
    let after = inside(&review, 12);
    assert_eq!(after.last().map(String::as_str), Some(HINT));
    assert!(after.iter().any(|row| row == NOTE), "{after:?}");
    assert!(after.iter().any(|row| row == "↑ more"), "{after:?}");
    press(&mut review, KeyCode::Char('k'));
    press(&mut review, KeyCode::Up);
    assert_ne!(inside(&review, 12), after);
}

const WHEN_ROW: &str = "Wed 8 Oct 2025, 08:30 to 09:00";
const CHANGES_QUESTION: &str = "Discard these changes? y discards, n keeps";

fn changes_review() -> EventReview {
    let row = |text: &str, muted: &str| ReviewRow {
        text: text.into(),
        muted: muted.into(),
    };
    let rows = vec![
        row("Budget sync", ""),
        row("", WHEN_ROW),
        row("", ""),
        row("Title: Budget review", " (was Budget sync)"),
    ];
    let notes = vec![
        "Saving sends the change to 4 guests.".into(),
        "The description is saved as plain text: formatting and links made elsewhere are lost."
            .into(),
    ];
    EventReview::changes(rows, notes, Icons::Unicode)
}

#[test]
fn the_changes_form_is_titled_save_changes_with_its_notes_and_question() {
    let mut review = changes_review();
    let expected = [
        "Budget sync",
        WHEN_ROW,
        "",
        "Title: Budget review (was Budget sync)",
        "",
        "Saving sends the change to 4 guests.",
        "The description is saved as plain text: formatting and links made",
        "elsewhere are lost.",
        "",
        HINT,
    ];
    assert_eq!(inside(&review, 24), expected);
    let rows = drawn(&review, BOX_WIDTH, 24);
    assert!(
        rows.iter().any(|r| r.starts_with("┌ Save changes ─")),
        "{rows:?}"
    );
    assert_eq!(press(&mut review, KeyCode::Esc), ReviewKey::Stay);
    let last = inside(&review, 24).last().cloned();
    assert_eq!(last.as_deref(), Some(CHANGES_QUESTION));
    assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Discard);
}

#[test]
fn a_changes_file_error_is_titled_save_changes_and_draws_only_the_error() {
    let mut review = EventReview::changes_error(FILE_ERROR, Icons::Unicode);

    assert_eq!(inside(&review, 24), [FILE_ERROR, "", ERROR_HINT]);
    let rows = drawn(&review, BOX_WIDTH, 24);
    let titled = rows.iter().any(|r| r.starts_with("┌ Save changes ─"));
    assert!(titled, "{rows:?}");
    assert_eq!(press(&mut review, KeyCode::Char('y')), ReviewKey::Stay);
    assert_eq!(press(&mut review, KeyCode::Esc), ReviewKey::Stay);
    let last = inside(&review, 24).last().cloned();
    assert_eq!(last.as_deref(), Some(CHANGES_QUESTION));
}

#[test]
fn the_changes_form_draws_the_when_line_and_what_a_field_was_muted() {
    let theme = Theme {
        text: Style::new().fg(Color::Green),
        ..Theme::default()
    };
    let buffer = buffer(&changes_review(), BOX_WIDTH, 24, &theme);
    let at = |text: &str| {
        let rows = (0..24).map(|y| (0..BOX_WIDTH).map(|x| buffer[(x, y)].symbol()).collect());
        let found = rows.enumerate().find_map(|(y, line): (usize, String)| {
            let x = line.find(text)?;
            Some((line[..x].chars().count(), y))
        });
        let (x, y) = found.unwrap();
        (u16::try_from(x).unwrap(), u16::try_from(y).unwrap())
    };
    assert_eq!(buffer[at("Budget sync")].fg, theme.text.fg.unwrap());
    assert_eq!(buffer[at(WHEN_ROW)].fg, theme.muted.fg.unwrap());
    assert_eq!(
        buffer[at("Title: Budget review")].fg,
        theme.text.fg.unwrap()
    );
    assert_eq!(buffer[at("(was Budget sync)")].fg, theme.muted.fg.unwrap());
}

#[test]
fn the_box_draws_in_tiny_areas_without_panicking() {
    for review in [ready(), refused(), file_error()] {
        for (width, height) in [(0, 24), (1, 24), (90, 3), (1, 1), (2, 2), (0, 0)] {
            let rows = drawn(&review, width, height);
            assert_eq!(rows.len(), usize::from(height), "{width}x{height}");
        }
        assert_eq!(drawn(&review, 2, 2), ["┌┐", "└┘"]);
        let three = drawn(&review, 90, 3);
        assert!(three[1].contains("discard"), "{three:?}");
    }
}
