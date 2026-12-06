//! The scope and delete boxes: what each key asks for, their rows and heights, cutting with
//! the hint kept, and their drawing at every size, each part in its theme role.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::ops::WriteScope;
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Style};
use ratatui::{Frame, Terminal};

use super::event_boxes::{DeleteBox, ScopeBox};
use super::{Command, ModalOutcome};
use crate::tui::test_util::{key, render_lines};
use crate::tui::theme::Theme;

const WHEN_ROW: &str = "Wed 8 Oct 2025, 08:30 to 09:00";
const REPEATS: &str = "Wed 8 Oct 2025, 08:30 to 09:00, repeats";
const CALENDAR_ROW: &str = "Calendar: Work (work)";
const TOLD: &str = "3 guests are told it is cancelled.";
const DELETE_HINT: &str = "y delete   n or Esc keep";
const SCOPE_HINT: &str = "Enter edit   Esc cancel";
/// The boxes' own width.
const SMALL_WIDTH: u16 = 56;

/// What `draw` puts inside a box's border, trimmed, and the box's height with its border.
fn box_rows(width: u16, height: u16, draw: impl FnOnce(&mut Frame)) -> (Vec<String>, usize) {
    let rows = render_lines(width, height, draw);
    let tall = rows.iter().filter(|r| r.starts_with(['│', '┌', '└']));
    let inner = rows.iter().filter(|row| row.starts_with('│'));
    let inner = inner.map(|row| row.trim_matches('│').trim_end().to_string());
    (inner.collect(), tall.count())
}

fn scope_box() -> ScopeBox {
    ScopeBox::new("Budget sync".into(), vec![REPEATS.into()])
}

fn delete_box(recurring: bool, guests: bool) -> DeleteBox {
    let mut details = vec![REPEATS.to_string(), CALENDAR_ROW.into()];
    if guests {
        details.push(TOLD.into());
    }
    DeleteBox::new("Budget sync".into(), details, recurring)
}

fn provisional_box() -> DeleteBox {
    let status = "Rail has not confirmed it with Google Calendar yet.";
    let details = vec![WHEN_ROW.to_string(), CALENDAR_ROW.into(), status.into()];
    DeleteBox::provisional("Budget sync".into(), details)
}

fn scope_inside(scope: &ScopeBox, height: u16) -> Vec<String> {
    let draw = |f: &mut Frame| scope.render(f, f.area(), &Theme::default());
    box_rows(SMALL_WIDTH, height, draw).0
}

fn delete_inside(delete: &DeleteBox, height: u16) -> (Vec<String>, usize) {
    let draw = |f: &mut Frame| delete.render(f, f.area(), &Theme::default());
    box_rows(SMALL_WIDTH, height, draw)
}

fn titled(rows: &[String], title: &str) -> bool {
    rows.iter()
        .any(|row| row.starts_with(&format!("┌ {title} ─")))
}

fn edit(scope: WriteScope) -> ModalOutcome {
    ModalOutcome::Run(Command::EditScope(scope))
}

fn delete(scope: WriteScope) -> ModalOutcome {
    ModalOutcome::Run(Command::DeleteEvent(scope))
}

fn strings(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|row| (*row).to_string()).collect()
}

#[test]
fn the_scope_box_starts_at_this_occurrence_and_s_switches_it() {
    let mut scope = scope_box();
    let first = ["Budget sync", REPEATS, "", "s edit: this occurrence", ""];
    let mut expected = strings(&first);
    expected.push(SCOPE_HINT.into());
    assert_eq!(scope_inside(&scope, 24), expected);
    let drawn = render_lines(SMALL_WIDTH, 24, |f| {
        scope.render(f, f.area(), &Theme::default());
    });
    assert!(titled(&drawn, "Edit a repeating event"), "{drawn:?}");
    assert_eq!(scope.key(key(KeyCode::Enter)), edit(WriteScope::One));
    assert_eq!(scope.key(key(KeyCode::Char('e'))), edit(WriteScope::One));
    assert_eq!(scope.key(key(KeyCode::Char('s'))), ModalOutcome::Stay);
    assert_eq!(scope_inside(&scope, 24)[3], "s edit: the whole series");
    assert_eq!(scope.key(key(KeyCode::Enter)), edit(WriteScope::Series));
    assert_eq!(scope.key(key(KeyCode::Char('e'))), edit(WriteScope::Series));
    scope.key(key(KeyCode::Char('s')));
    assert_eq!(scope.key(key(KeyCode::Enter)), edit(WriteScope::One));
}

#[test]
fn the_scope_box_closes_on_esc_or_q_and_other_or_held_keys_stay() {
    for closes in [KeyCode::Esc, KeyCode::Char('q')] {
        let pressed = scope_box().key(key(closes));
        assert_eq!(pressed, ModalOutcome::Close, "{closes:?}");
    }
    let mut scope = scope_box();
    for stays in [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Char('x')] {
        assert_eq!(scope.key(key(stays)), ModalOutcome::Stay, "{stays:?}");
    }
    for held in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
        for code in [KeyCode::Char('e'), KeyCode::Char('s'), KeyCode::Enter] {
            let pressed = scope.key(KeyEvent::new(code, held));
            assert_eq!(pressed, ModalOutcome::Stay, "{held:?} {code:?}");
        }
    }
    assert_eq!(scope.key(key(KeyCode::Enter)), edit(WriteScope::One));
}

#[test]
fn the_delete_box_answers_as_a_confirmation_and_s_switches_only_for_a_series() {
    for yes in [KeyCode::Char('y'), KeyCode::Char('Y'), KeyCode::Enter] {
        let pressed = delete_box(true, true).key(key(yes));
        assert_eq!(pressed, delete(WriteScope::One), "{yes:?}");
    }
    let keeps = [
        KeyCode::Char('n'),
        KeyCode::Char('N'),
        KeyCode::Char('q'),
        KeyCode::Esc,
    ];
    for no in keeps {
        let pressed = delete_box(true, true).key(key(no));
        assert_eq!(pressed, ModalOutcome::Close, "{no:?}");
    }
    let mut series = delete_box(true, true);
    assert_eq!(series.key(key(KeyCode::Char('s'))), ModalOutcome::Stay);
    let rows = delete_inside(&series, 24).0;
    assert_eq!(rows[5], "s delete: the whole series");
    assert_eq!(series.key(key(KeyCode::Enter)), delete(WriteScope::Series));
    let mut one_off = delete_box(false, true);
    assert_eq!(one_off.key(key(KeyCode::Char('s'))), ModalOutcome::Stay);
    assert_eq!(
        one_off.key(key(KeyCode::Char('y'))),
        delete(WriteScope::One)
    );
    for held in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
        for code in [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Esc] {
            let pressed = series.key(KeyEvent::new(code, held));
            assert_eq!(pressed, ModalOutcome::Stay, "{held:?} {code:?}");
        }
    }
}

#[test]
fn the_delete_box_is_ten_nine_eight_or_seven_rows() {
    let scope = "s delete: this occurrence";
    let full = strings(&[
        "Budget sync",
        REPEATS,
        CALENDAR_ROW,
        TOLD,
        "",
        scope,
        "",
        DELETE_HINT,
    ]);
    assert_eq!(delete_inside(&delete_box(true, true), 24), (full, 10));
    let no_guests = strings(&["Budget sync", REPEATS, CALENDAR_ROW, "", scope, ""]);
    let (rows, tall) = delete_inside(&delete_box(true, false), 24);
    assert_eq!((rows[..6].to_vec(), tall), (no_guests, 9));
    let one_off = ["Budget sync", REPEATS, CALENDAR_ROW, TOLD, "", DELETE_HINT];
    let shown = delete_inside(&delete_box(false, true), 24);
    assert_eq!(shown, (strings(&one_off), 8));
    let bare = ["Budget sync", REPEATS, CALENDAR_ROW, "", DELETE_HINT];
    assert_eq!(
        delete_inside(&delete_box(false, false), 24),
        (strings(&bare), 7)
    );
    let drawn = render_lines(SMALL_WIDTH, 24, |f| {
        delete_box(true, true).render(f, f.area(), &Theme::default());
    });
    assert!(titled(&drawn, "Delete event"), "{drawn:?}");
}

#[test]
fn below_its_height_a_box_cuts_rows_from_the_bottom_and_keeps_the_hint() {
    let told = format!("{TOLD}…");
    let (rows, _) = delete_inside(&delete_box(true, true), 7);
    let cut = ["Budget sync", REPEATS, CALENDAR_ROW, &told, DELETE_HINT];
    assert_eq!(rows, strings(&cut));
    let (rows, _) = delete_inside(&delete_box(false, true), 7);
    let filled = ["Budget sync", REPEATS, CALENDAR_ROW, TOLD, DELETE_HINT];
    assert_eq!(rows, strings(&filled));
    let repeats = format!("{REPEATS}…");
    let rows = scope_inside(&scope_box(), 5);
    assert_eq!(rows, strings(&["Budget sync", &repeats, SCOPE_HINT]));
}

#[test]
fn the_provisional_box_removes_the_new_event_and_offers_no_scope() {
    let status = "Rail has not confirmed it with Google Calendar yet.";
    let hint = "y remove   n or Esc keep";
    let expected = ["Budget sync", WHEN_ROW, CALENDAR_ROW, status, "", hint];
    assert_eq!(
        delete_inside(&provisional_box(), 24),
        (strings(&expected), 8)
    );
    let drawn = render_lines(SMALL_WIDTH, 24, |f| {
        provisional_box().render(f, f.area(), &Theme::default());
    });
    assert!(titled(&drawn, "Remove the new event"), "{drawn:?}");
    for yes in [KeyCode::Char('y'), KeyCode::Char('Y'), KeyCode::Enter] {
        let pressed = provisional_box().key(key(yes));
        assert_eq!(pressed, ModalOutcome::Run(Command::RemoveNew), "{yes:?}");
    }
    let mut new = provisional_box();
    assert_eq!(new.key(key(KeyCode::Char('s'))), ModalOutcome::Stay);
    assert_eq!(delete_inside(&new, 24).0, strings(&expected));
    let held = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(new.key(held), ModalOutcome::Stay);
    assert_eq!(new.key(key(KeyCode::Esc)), ModalOutcome::Close);
}

#[test]
fn the_small_boxes_draw_each_part_in_its_theme_role() {
    let theme = Theme {
        text: Style::new().fg(Color::Green),
        ..Theme::default()
    };
    let mut terminal = Terminal::new(TestBackend::new(SMALL_WIDTH, 24)).unwrap();
    let draw = |f: &mut Frame| delete_box(true, true).render(f, f.area(), &theme);
    terminal.draw(draw).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let row_of = |text: &str| {
        let line = |y| {
            let cells = (0..SMALL_WIDTH).map(|x| buffer[(x, y)].symbol());
            cells.collect::<String>()
        };
        (0..24).find(|&y| line(y).contains(text)).unwrap()
    };
    let fg = |x: u16, y: u16| buffer[(x, y)].fg;
    assert_eq!(fg(1, row_of("Budget sync")), theme.text.fg.unwrap());
    assert_eq!(fg(1, row_of(REPEATS)), theme.muted.fg.unwrap());
    assert_eq!(fg(1, row_of(TOLD)), theme.muted.fg.unwrap());
    let scope = row_of("s delete:");
    assert_eq!(fg(1, scope), theme.accent.fg.unwrap());
    assert_eq!(fg(3, scope), theme.text.fg.unwrap());
    let hint = row_of("y delete");
    assert_eq!(fg(1, hint), theme.accent.fg.unwrap());
    assert_eq!(fg(3, hint), theme.text.fg.unwrap());
    assert_eq!(fg(12, hint), theme.accent.fg.unwrap());
    assert_eq!(fg(17, hint), theme.accent.fg.unwrap());
    assert_eq!(fg(21, hint), theme.text.fg.unwrap());
}

#[test]
fn the_small_boxes_escape_their_rows_and_cut_them_to_the_box() {
    let long = "Quarterly planning ".repeat(4);
    let delete = DeleteBox::new("Budget\u{1b}[31m sync".into(), vec![long], false);
    let (rows, _) = delete_inside(&delete, 24);
    assert_eq!(rows[0], "Budget\\u{1b}[31m sync");
    assert!(rows[1].ends_with('…'), "{rows:?}");
    let cols = usize::from(SMALL_WIDTH - 2);
    assert_eq!(crate::tui::text::width(&rows[1]), cols);
    let scope = ScopeBox::new("Lunch\u{7}".into(), vec!["9:00\u{202e}".into()]);
    let rows = scope_inside(&scope, 24);
    assert_eq!(rows[..2], ["Lunch\\u{7}", "9:00\\u{202e}"]);
}

#[test]
fn the_small_boxes_draw_in_tiny_areas_without_panicking() {
    let theme = Theme::default();
    let draws: [&dyn Fn(&mut Frame); 3] = [
        &|f| scope_box().render(f, f.area(), &theme),
        &|f| delete_box(true, true).render(f, f.area(), &theme),
        &|f| provisional_box().render(f, f.area(), &theme),
    ];
    for draw in draws {
        for (width, height) in [(0, 24), (1, 24), (90, 3), (1, 1), (2, 2), (0, 0)] {
            let rows = render_lines(width, height, draw);
            assert_eq!(rows.len(), usize::from(height), "{width}x{height}");
        }
        assert_eq!(render_lines(2, 2, draw), ["┌┐", "└┘"]);
        let three = render_lines(90, 3, draw);
        assert!(three[1].contains("Esc"), "{three:?}");
    }
}
