//! The calendar screen's frame in each state (loading, none on, the first sync, a login needed,
//! the daemon lost, changes waiting, `:errors` offering a retry), in both glyph sets at the two
//! snapshot sizes, at sizes too small for any part, and its own keys: `z`, `?` and `q`.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::config::Icons;
use rail_core::ops::{
    AccountSyncStatus, CalendarQueueDepth, CalendarSyncStatus, OpError, RowToken, SyncPhase,
};

use super::{CalendarContext, CalendarScreen};
use crate::tui::app::Msg;
use crate::tui::data::{DaemonEvent, FakeCalendar};
use crate::tui::keys::View;
use crate::tui::modals::{Modal, Target};
use crate::tui::screen::Screen;
use crate::tui::test_util::{
    NOW, SPLIT_THRESHOLD, calendar_ctx, key, render_lines, snapshot, status, work_and_home,
};
use crate::tui::theme::Theme;

/// The full-screen pair every calendar snapshot is taken at.
const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];
const ICONS: [(Icons, &str); 2] = [(Icons::Unicode, "unicode"), (Icons::Ascii, "ascii")];

fn screen(icons: Icons) -> CalendarScreen {
    CalendarScreen::new(
        CalendarContext {
            icons,
            ..calendar_ctx(Arc::new(FakeCalendar::default()))
        },
        work_and_home(),
    )
}

fn draw(screen: &CalendarScreen, width: u16, height: u16) -> String {
    snapshot(width, height, |frame| screen.view(frame, &Theme::default()))
}

fn text(screen: &CalendarScreen) -> String {
    render_lines(90, 24, |frame| screen.view(frame, &Theme::default())).join("\n")
}

fn with_calendar(name: &str, address: &str, calendar: CalendarSyncStatus) -> AccountSyncStatus {
    AccountSyncStatus {
        calendar: Some(calendar),
        ..status(name, address, SyncPhase::Idle)
    }
}

fn synced() -> CalendarSyncStatus {
    CalendarSyncStatus {
        calendars: 2,
        events: 40,
        passes_completed: 3,
        last_success_at: Some(NOW - 60),
        ..CalendarSyncStatus::default()
    }
}

/// Work's calendar on and never synced; home's off.
fn first_sync() -> Vec<AccountSyncStatus> {
    vec![
        with_calendar("work", "w@example.com", CalendarSyncStatus::default()),
        status("home", "h@example.com", SyncPhase::Idle),
    ]
}

fn connected(screen: &mut CalendarScreen, statuses: Vec<AccountSyncStatus>) {
    screen.daemon(&DaemonEvent::Connected(statuses));
}

/// Each state by name, set on a new screen.
fn states(icons: Icons) -> Vec<(&'static str, CalendarScreen)> {
    let loading = screen(icons);
    let mut none_on = screen(icons);
    connected(
        &mut none_on,
        vec![
            status("work", "w@example.com", SyncPhase::Idle),
            status("home", "h@example.com", SyncPhase::Idle),
        ],
    );
    let mut waiting = screen(icons);
    connected(&mut waiting, first_sync());
    let mut needs_login = screen(icons);
    let broken = CalendarSyncStatus {
        needs_auth: true,
        ..synced()
    };
    connected(
        &mut needs_login,
        vec![
            with_calendar("work", "w@example.com", broken),
            with_calendar("home", "h@example.com", synced()),
        ],
    );
    let mut lost = screen(icons);
    connected(&mut lost, first_sync());
    lost.daemon(&DaemonEvent::Lost(OpError::internal("gone")));
    vec![
        ("loading", loading),
        ("none_on", none_on),
        ("first_sync", waiting),
        ("needs_login", needs_login),
        ("daemon_lost", lost),
        ("hints_queued", hints_queued(icons)),
        ("errors_retry", errors_retry(icons)),
    ]
}

/// Work synced with one change queued and one refused.
fn hints_queued(icons: Icons) -> CalendarScreen {
    let mut screen = screen(icons);
    let waiting = CalendarSyncStatus {
        writes: CalendarQueueDepth {
            queued: 1,
            failed: 1,
            ..CalendarQueueDepth::default()
        },
        ..synced()
    };
    connected(
        &mut screen,
        vec![with_calendar("work", "w@example.com", waiting)],
    );
    screen
}

/// `:errors` open over a refused change it offers to send again.
fn errors_retry(icons: Icons) -> CalendarScreen {
    let mut screen = screen(icons);
    connected(&mut screen, first_sync());
    let row = RowToken {
        row: 12,
        client_token: "t12".into(),
    };
    let text = "Not sent: your answer to \"Budget sync\". Google Calendar refused the request";
    screen.status.error_with_retry(text.into(), NOW, 0, row);
    screen.run_palette(Target::Errors);
    screen
}

#[test]
fn every_state_in_both_glyph_sets_at_both_sizes() {
    for (icons, set) in ICONS {
        for (state, screen) in states(icons) {
            for (width, height) in SIZES {
                insta::assert_snapshot!(
                    format!("calendar_{state}_{set}_{width}x{height}"),
                    draw(&screen, width, height)
                );
            }
        }
    }
}

#[test]
fn every_state_draws_at_sizes_too_small_for_any_part() {
    for (_, screen) in states(Icons::Unicode) {
        for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (0, 0)] {
            render_lines(width, height, |frame| screen.view(frame, &Theme::default()));
        }
    }
}

#[test]
fn the_header_names_the_worst_calendar_and_the_bar_each_one_on() {
    let states = states(Icons::Unicode);
    let needs_login = &states[3].1;
    // Unsplit at 90×24: the header is the first row and the hint bar the last.
    let rows = render_lines(90, 24, |frame| needs_login.view(frame, &Theme::default()));
    let (header, bar) = (&rows[0], &rows[rows.len() - 1]);
    assert!(header.contains("work ! needs login"), "{header}");
    assert!(bar.contains("work ! needs login"), "{bar}");
    assert!(bar.contains("home ✓"), "{bar}");
    let lost = text(&states[4].1);
    assert!(
        lost.contains("daemon unreachable (Ctrl-r retries)"),
        "{lost}"
    );
    assert!(
        lost.contains("Waiting for the first calendar sync…"),
        "the body keeps what it last read: {lost}"
    );
}

#[test]
fn a_synced_calendar_says_when_and_a_running_pass_says_syncing() {
    let mut screen = screen(Icons::Unicode);
    connected(
        &mut screen,
        vec![with_calendar("work", "w@example.com", synced())],
    );
    assert!(
        text(&screen).contains("● Synced 12:39"),
        "{}",
        text(&screen)
    );
    let running = CalendarSyncStatus {
        pass_running: true,
        ..synced()
    };
    screen.daemon(&DaemonEvent::Progress(Box::new(with_calendar(
        "work",
        "w@example.com",
        running,
    ))));
    let shown = text(&screen);
    assert!(shown.contains("⟳ Syncing work"), "{shown}");
    assert!(shown.contains("work ⟳"), "{shown}");
}

#[test]
fn z_says_there_is_nothing_to_undo() {
    let mut screen = screen(Icons::Unicode);
    screen.update(Msg::Key(key(KeyCode::Char('z'))));
    assert!(text(&screen).contains("Nothing to undo"));
}

#[test]
fn question_mark_lists_the_calendar_and_global_keys() {
    let mut screen = screen(Icons::Unicode);
    screen.update(Msg::Key(key(KeyCode::Char('?'))));
    assert!(matches!(screen.modal, Some(Modal::Help(_))));
    let shown = render_lines(150, 40, |frame| screen.view(frame, &Theme::default())).join("\n");
    assert!(shown.contains(View::Calendar.title()), "{shown}");
    assert!(
        shown.contains("Switch between mail and calendar"),
        "{shown}"
    );
    assert!(shown.contains("Quit Rail"), "{shown}");
}

#[test]
fn q_is_left_to_the_shell_which_quits() {
    let screen = screen(Icons::Unicode);
    assert!(!screen.claims_key(key(KeyCode::Char('q'))));
    assert!(screen.claims_key(key(KeyCode::Char('C'))));
}

/// The frame boxes exactly when mail's does: one column under the split threshold it is mail's
/// unsplit frame (a one-row header with mail's bar, an unboxed body and a one-row hint bar); at
/// the threshold the header, the body pane and the keys are boxed.
#[test]
fn the_frame_boxes_from_the_split_threshold_as_mail_does() {
    let mut screen = screen(Icons::Unicode);
    connected(&mut screen, first_sync());
    let rows_at = |width| render_lines(width, 24, |frame| screen.view(frame, &Theme::default()));
    let unsplit = rows_at(SPLIT_THRESHOLD - 1);
    let boxes = |rows: &[String]| rows.iter().any(|r| r.contains('┌') || r.contains('└'));
    assert!(!boxes(&unsplit), "{unsplit:#?}");
    assert!(unsplit[0].contains("Calendar"), "{unsplit:#?}");
    assert!(
        unsplit[1].contains("Waiting for the first calendar sync…"),
        "{unsplit:#?}"
    );
    assert!(unsplit[23].contains("mail"), "{unsplit:#?}");
    let split = rows_at(SPLIT_THRESHOLD);
    assert!(split[0].starts_with('┌'), "{split:#?}");
    assert!(split[1].contains("Calendar"), "{split:#?}");
    assert!(split[23].starts_with('└'), "{split:#?}");
}
