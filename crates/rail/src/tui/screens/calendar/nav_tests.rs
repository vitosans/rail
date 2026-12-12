//! The grid's keys through the screen: the cursor starts on today, each key moves it as its row
//! in `docs/keys.md` says, `m` and `w` switch the view and keep it, `g d` asks for a day,
//! refuses one it cannot read and edits with `general.field_keys`, and none of them acts before
//! a calendar has synced.

use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::civil::{Date, date};
use rail_core::config::FieldKeys;
use rail_core::ops::{AccountSyncStatus, CalendarSyncStatus, SyncPhase};

use super::CalendarScreen;
use super::dates::GridView;
use crate::tui::app::Msg;
use crate::tui::data::{DaemonEvent, FakeCalendar};
use crate::tui::screen::Screen;
use crate::tui::snooze::TRY_DAY;
use crate::tui::test_util::{NOW, calendar_ctx, ctrl, key, render_lines, status, work_and_home};
use crate::tui::theme::Theme;

/// The test clock's day, a Friday.
const TODAY: Date = date(2025, 10, 10);

/// Work's calendar synced a minute ago; home's off.
fn synced() -> Vec<AccountSyncStatus> {
    vec![
        AccountSyncStatus {
            calendar: Some(CalendarSyncStatus {
                calendars: 1,
                passes_completed: 1,
                last_success_at: Some(NOW - 60),
                ..CalendarSyncStatus::default()
            }),
            ..status("work", "w@example.com", SyncPhase::Idle)
        },
        status("home", "h@example.com", SyncPhase::Idle),
    ]
}

/// A started screen with `statuses` from the daemon.
fn shown(statuses: Option<Vec<AccountSyncStatus>>) -> CalendarScreen {
    let mut screen = CalendarScreen::new(
        calendar_ctx(Arc::new(FakeCalendar::default())),
        work_and_home(),
    );
    screen.start();
    if let Some(statuses) = statuses {
        screen.daemon(&DaemonEvent::Connected(statuses));
    }
    screen
}

fn press(screen: &mut CalendarScreen, keys: &[KeyEvent]) {
    for &k in keys {
        screen.update(Msg::Key(k));
    }
}

fn char_key(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

#[test]
fn the_cursor_starts_on_today_in_the_month() {
    let screen = shown(Some(synced()));
    assert_eq!(screen.nav.cursor, Some(TODAY));
    assert_eq!(screen.nav.view, GridView::Month);
}

#[test]
fn each_grid_key_moves_the_cursor_as_its_row_says() {
    let capital_g = KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT);
    let cases: [(&str, Vec<KeyEvent>, Date); 16] = [
        ("h", vec![char_key('h')], date(2025, 10, 9)),
        ("left", vec![key(KeyCode::Left)], date(2025, 10, 9)),
        ("l", vec![char_key('l')], date(2025, 10, 11)),
        ("right", vec![key(KeyCode::Right)], date(2025, 10, 11)),
        ("k", vec![char_key('k')], date(2025, 10, 3)),
        ("up", vec![key(KeyCode::Up)], date(2025, 10, 3)),
        ("j", vec![char_key('j')], date(2025, 10, 17)),
        ("down", vec![key(KeyCode::Down)], date(2025, 10, 17)),
        ("pageup", vec![key(KeyCode::PageUp)], date(2025, 9, 10)),
        ("ctrl-u", vec![ctrl('u')], date(2025, 9, 10)),
        ("pagedown", vec![key(KeyCode::PageDown)], date(2025, 11, 10)),
        ("ctrl-d", vec![ctrl('d')], date(2025, 11, 10)),
        ("home", vec![key(KeyCode::Home)], date(2025, 10, 1)),
        ("g g", vec![char_key('g'), char_key('g')], date(2025, 10, 1)),
        ("end", vec![key(KeyCode::End)], date(2025, 10, 31)),
        ("G", vec![capital_g], date(2025, 10, 31)),
    ];
    for (name, keys, want) in cases {
        let mut screen = shown(Some(synced()));
        press(&mut screen, &keys);
        assert_eq!(screen.nav.cursor, Some(want), "{name}");
    }
}

#[test]
fn t_goes_back_to_today() {
    let mut screen = shown(Some(synced()));
    press(&mut screen, &[key(KeyCode::PageDown), char_key('l')]);
    assert_eq!(screen.nav.cursor, Some(date(2025, 11, 11)));
    press(&mut screen, &[char_key('t')]);
    assert_eq!(screen.nav.cursor, Some(TODAY));
}

#[test]
fn w_and_m_switch_the_view_and_keep_the_cursor_and_a_period_follows_the_view() {
    let mut screen = shown(Some(synced()));
    press(&mut screen, &[char_key('w')]);
    assert_eq!(screen.nav.view, GridView::Week);
    assert_eq!(screen.nav.cursor, Some(TODAY));
    press(&mut screen, &[key(KeyCode::PageDown)]);
    assert_eq!(screen.nav.cursor, Some(date(2025, 10, 17)), "a week on");
    press(&mut screen, &[key(KeyCode::Home)]);
    assert_eq!(
        screen.nav.cursor,
        Some(date(2025, 10, 13)),
        "the week's Monday"
    );
    press(&mut screen, &[char_key('m')]);
    assert_eq!(screen.nav.view, GridView::Month);
    assert_eq!(screen.nav.cursor, Some(date(2025, 10, 13)));
    press(&mut screen, &[key(KeyCode::PageDown)]);
    assert_eq!(screen.nav.cursor, Some(date(2025, 11, 13)), "a month on");
}

#[test]
fn the_grid_keys_do_nothing_before_a_calendar_has_synced() {
    let first_sync = vec![
        AccountSyncStatus {
            calendar: Some(CalendarSyncStatus::default()),
            ..status("work", "w@example.com", SyncPhase::Idle)
        },
        status("home", "h@example.com", SyncPhase::Idle),
    ];
    let none_on = vec![
        status("work", "w@example.com", SyncPhase::Idle),
        status("home", "h@example.com", SyncPhase::Idle),
    ];
    for (name, statuses) in [
        ("loading", None),
        ("first_sync", Some(first_sync)),
        ("none_on", Some(none_on)),
    ] {
        let mut screen = shown(statuses);
        press(
            &mut screen,
            &[
                char_key('l'),
                char_key('j'),
                key(KeyCode::PageDown),
                char_key('w'),
            ],
        );
        assert_eq!(screen.nav.cursor, Some(TODAY), "{name}");
        assert_eq!(screen.nav.view, GridView::Month, "{name}");
    }
}

/// `text` key by key.
fn type_text(screen: &mut CalendarScreen, text: &str) {
    let keys: Vec<KeyEvent> = text.chars().map(char_key).collect();
    press(screen, &keys);
}

fn screen_text(screen: &CalendarScreen) -> String {
    render_lines(90, 24, |frame| screen.view(frame, &Theme::default())).join("\n")
}

#[test]
fn g_d_asks_for_a_day_and_enter_goes_there_in_the_view_shown() {
    let mut screen = shown(Some(synced()));
    press(&mut screen, &[char_key('g'), char_key('d')]);
    assert!(screen.captures_text(), "the prompt takes text");
    let text = screen_text(&screen);
    assert!(text.contains("Go to a date"), "{text}");
    assert!(text.contains("Enter go · Esc cancel"), "{text}");
    press(&mut screen, &[key(KeyCode::Esc)]);
    assert!(!screen.captures_text(), "Esc closes it");
    assert_eq!(screen.nav.cursor, Some(TODAY), "and goes nowhere");
    press(&mut screen, &[char_key('w'), char_key('g'), char_key('d')]);
    type_text(&mut screen, "2026-03-08");
    press(&mut screen, &[key(KeyCode::Enter)]);
    assert!(!screen.captures_text(), "Enter closes it");
    assert_eq!(screen.nav.cursor, Some(date(2026, 3, 8)));
    assert_eq!(screen.nav.view, GridView::Week, "the view stays");
}

#[test]
fn a_day_the_prompt_cannot_read_is_refused_in_place_with_examples() {
    let mut screen = shown(Some(synced()));
    press(&mut screen, &[char_key('g'), char_key('d')]);
    type_text(&mut screen, "feb 30");
    press(&mut screen, &[key(KeyCode::Enter)]);
    assert!(screen.captures_text(), "the prompt stays open");
    assert_eq!(screen.nav.cursor, Some(TODAY));
    let text = screen_text(&screen);
    assert!(text.contains(TRY_DAY), "{text}");
}

/// The go-to line edits with the field keys in force, as mail's filter does: `Ctrl-w` takes
/// the last word with readline's keys and keeps it with basic's, and with vi's the first `Esc`
/// goes to normal mode, where `bdw` takes the word, and the prompt stays open.
#[test]
fn the_go_to_prompt_edits_with_the_field_keys_in_force() {
    let tomorrow = date(2025, 10, 11);
    for (keys, cursor) in [(FieldKeys::Readline, tomorrow), (FieldKeys::Basic, TODAY)] {
        let mut screen = shown(Some(synced()));
        screen.ctx.field_keys = keys;
        press(&mut screen, &[char_key('g'), char_key('d')]);
        type_text(&mut screen, "tomorrow junk");
        press(&mut screen, &[ctrl('w'), key(KeyCode::Enter)]);
        assert_eq!(screen.nav.cursor, Some(cursor), "{keys:?}");
        let refused = keys == FieldKeys::Basic;
        assert_eq!(screen.captures_text(), refused, "{keys:?}");
    }
    let mut screen = shown(Some(synced()));
    screen.ctx.field_keys = FieldKeys::Vi;
    press(&mut screen, &[char_key('g'), char_key('d')]);
    type_text(&mut screen, "tomorrow junk");
    press(&mut screen, &[key(KeyCode::Esc)]);
    assert!(screen.captures_text(), "the first Esc goes to normal mode");
    type_text(&mut screen, "bdw");
    press(&mut screen, &[key(KeyCode::Enter)]);
    assert_eq!(screen.nav.cursor, Some(tomorrow));
    assert_eq!(screen.nav.view, GridView::Month, "w was typed, not read");
}

#[test]
fn g_d_opens_nothing_before_a_calendar_has_synced() {
    let mut screen = shown(None);
    press(&mut screen, &[char_key('g'), char_key('d')]);
    assert!(!screen.captures_text());
}
