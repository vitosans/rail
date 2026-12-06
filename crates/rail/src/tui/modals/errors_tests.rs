//! `:errors` rows of a calendar change `e` opens again, and of a new event Rail could not
//! confirm, which `Enter` checks first: what `e` and `Enter` ask for on each row, with Ctrl or
//! Alt held too, and the hint each row reads.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::config::Icons;
use rail_core::ops::RowToken;

use super::errors::{Check, ErrorList, ErrorRow};
use super::{Command, ModalOutcome};
use crate::tui::test_util::{key, render_lines};
use crate::tui::theme::Theme;

const RETRO: &str = "Not sent: your changes to \"Retro\".";
const LUNCH: &str = "Not sent: your answer to \"Lunch\".";
const NEW: &str = "Not sent: the new event \"Standup\".";

fn token(row: i64) -> RowToken {
    let client_token = format!("t{row}");
    RowToken { row, client_token }
}

/// A row reading `text` whose `Enter` retries `row`.
fn retry(text: &str, row: i64) -> ErrorRow {
    ErrorRow {
        text: text.into(),
        retry: Some(token(row)),
        edit: None,
        checks: None,
    }
}

/// `retry`, and `e` opens the change again.
fn edit(text: &str, row: i64) -> ErrorRow {
    ErrorRow {
        edit: Some(token(row)),
        ..retry(text, row)
    }
}

/// `retry` of a new event Rail could not confirm.
fn checks(text: &str, row: i64, check: Check) -> ErrorRow {
    ErrorRow {
        checks: Some(check),
        ..retry(text, row)
    }
}

fn list(rows: Vec<ErrorRow>) -> ErrorList {
    ErrorList::with_retries(rows, Icons::Ascii)
}

/// The list as drawn at 90x24.
fn drawn(list: &ErrorList) -> String {
    let rows = render_lines(90, 24, |f| list.render(f, f.area(), &Theme::default()));
    rows.join("\n")
}

#[test]
fn e_on_a_row_it_opens_again_answers_edit_change_and_on_any_other_row_stays() {
    let plain = ErrorRow {
        retry: None,
        ..retry("The store could not be read", 4)
    };
    let rows = vec![
        edit(RETRO, 1),
        retry(LUNCH, 2),
        checks(NEW, 3, Check::SendsAgain),
        plain,
    ];
    let mut list = list(rows);
    for held in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
        let pressed = KeyEvent::new(KeyCode::Char('e'), held);
        assert_eq!(list.key(pressed), ModalOutcome::Stay, "{held:?}");
    }
    assert_eq!(list.key(key(KeyCode::Char('E'))), ModalOutcome::Stay);
    let edits = ModalOutcome::Run(Command::EditChange(token(1)));
    assert_eq!(list.key(key(KeyCode::Char('e'))), edits);
    for below in 1..=3 {
        assert_eq!(list.key(key(KeyCode::Down)), ModalOutcome::Stay);
        let pressed = list.key(key(KeyCode::Char('e')));
        assert_eq!(pressed, ModalOutcome::Stay, "{below} below the newest");
    }
}

#[test]
fn enter_on_a_row_that_checks_first_retries_it_and_e_stays() {
    for check in [Check::SendsAgain, Check::Again] {
        let mut list = list(vec![checks(NEW, 3, check)]);
        let pressed = list.key(key(KeyCode::Char('e')));
        assert_eq!(pressed, ModalOutcome::Stay, "{check:?}");
        let retries = ModalOutcome::Run(Command::Retry(token(3)));
        assert_eq!(list.key(key(KeyCode::Enter)), retries, "{check:?}");
    }
}

#[test]
fn a_row_it_opens_again_reads_enter_retries_e_edits_and_any_other_enter_retries() {
    let shown = drawn(&list(vec![edit(RETRO, 1), retry(LUNCH, 2)]));
    assert!(
        shown.contains(&format!("{RETRO} (Enter retries, e edits)")),
        "{shown}"
    );
    assert!(
        shown.contains(&format!("{LUNCH} (Enter retries)")),
        "{shown}"
    );
    assert_eq!(shown.matches("e edits").count(), 1, "{shown}");
}

#[test]
fn a_gone_rows_hint_says_enter_checks_again() {
    let shown = drawn(&list(vec![checks(NEW, 3, Check::Again)]));
    assert!(
        shown.contains(&format!("{NEW} (Enter checks again)")),
        "{shown}"
    );
    assert!(!shown.contains("retries"), "{shown}");
}

#[test]
fn a_row_in_doubts_hint_says_enter_checks_and_sends_again() {
    let shown = drawn(&list(vec![checks(NEW, 3, Check::SendsAgain)]));
    assert!(
        shown.contains(&format!("{NEW} (Enter checks and sends again)")),
        "{shown}"
    );
    assert!(!shown.contains("retries"), "{shown}");
}
