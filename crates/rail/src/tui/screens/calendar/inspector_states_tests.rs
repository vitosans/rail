//! The inspector's states beside the grid: how to choose with nothing chosen, the chosen event
//! while it is read, when its read failed and while the daemon is away, and the list's notes for
//! a day with no rows (none, reading, not read), a day not synced and a failed notes read over it;
//! then each state's snapshots.

use crossterm::event::KeyCode;
use rail_core::ops::OpError;
use ratatui::style::Color;

use super::fixtures::{Answers, BLUE, Setup, buffer, calendar, press, rows};
use super::inspector_fixtures::{
    INNER_TOP, RULE, SIZES, Shot, TEXT_LEFT, beside, details, inspector,
};
use super::notes_tests::{noted, pass};
use crate::tui::data::DaemonEvent;
use crate::tui::theme::Theme;

#[tokio::test]
async fn with_nothing_chosen_the_details_say_how_to_choose() {
    let (mut screen, _) = beside(Setup::october()).await;
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);
    let first_detail = u16::try_from(INNER_TOP + RULE + 1).unwrap_or_default();

    let grid = details(&inspector(&screen));
    let style = buffer(&screen, 150, 40)[(107, first_detail)].fg;
    press(&mut screen, KeyCode::Tab).await;
    let focused = details(&inspector(&screen));

    assert_eq!(
        grid,
        [
            "a writes a note for this day.",
            "",
            "J or K chooses an event; Enter opens it."
        ]
    );
    assert_eq!(style, muted);
    assert_eq!(
        focused,
        [
            "a writes a note for this day.",
            "",
            "J or K chooses an event."
        ]
    );
}

/// How to choose stays muted beside the grid, with the grid focused and with the inspector.
#[tokio::test]
async fn how_to_choose_is_muted_with_either_pane_focused() {
    let (mut screen, _) = beside(Setup::october()).await;
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);
    let at = RULE + 1 + 2;
    let cell = (
        u16::try_from(TEXT_LEFT).unwrap_or_default(),
        u16::try_from(INNER_TOP + at).unwrap_or_default(),
    );

    let grid = (
        inspector(&screen)[at].clone(),
        buffer(&screen, 150, 40)[cell].fg,
    );
    press(&mut screen, KeyCode::Tab).await;
    let focused = (
        inspector(&screen)[at].clone(),
        buffer(&screen, 150, 40)[cell].fg,
    );

    let open = "J or K chooses an event; Enter opens it.".to_string();
    assert_eq!(grid, (open, muted));
    assert_eq!(focused, ("J or K chooses an event.".to_string(), muted));
}

#[tokio::test]
async fn while_the_event_is_read_its_details_say_so_in_muted() {
    let (mut screen, fake) = beside(Setup::october()).await;
    fake.hold_reads();
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);

    press(&mut screen, KeyCode::Char('J')).await;

    let reading = "Reading the attendees and description…";
    assert_eq!(
        details(&inspector(&screen)),
        [
            "Standup",
            "Fri 10 Oct 2025, 09:00 to 09:15",
            "Calendar: work calendar (work)",
            "Your answer: accepted",
            reading,
        ]
    );
    let drawn = buffer(&screen, 150, 40);
    let row = |at: usize| u16::try_from(INNER_TOP + RULE + 1 + at).unwrap_or_default();
    assert_eq!(drawn[(107, row(4))].fg, muted, "the note");
    assert_eq!(drawn[(107, row(0))].fg, Color::Reset, "the summary");
}

#[tokio::test]
async fn a_failed_event_read_says_so_and_the_bar_carries_the_error() {
    let (mut screen, fake) = beside(Setup::october()).await;
    fake.fail_event("the store is busy");

    press(&mut screen, KeyCode::Char('J')).await;

    let shown = details(&inspector(&screen));
    // The note is wider than the details' 41 columns, so it wraps at a space.
    let note = ["Could not read the attendees and", "description."];
    assert_eq!(shown[shown.len().saturating_sub(2)..], note);
    // The boxed bar's notice is on its middle row, the next to last.
    let mut drawn = rows(&screen, 150, 40);
    drawn.pop();
    let bar = drawn.pop().unwrap_or_default();
    assert!(bar.contains("Could not read the event:"), "{bar}");
}

/// No read goes out while the daemon is away, so nothing says one is out.
#[tokio::test]
async fn with_the_daemon_away_a_choice_shows_its_summary_lines_alone() {
    let (mut screen, _) = beside(Setup::october()).await;
    screen.daemon(&DaemonEvent::Lost(OpError::internal("gone")));

    press(&mut screen, KeyCode::Char('J')).await;

    assert_eq!(
        details(&inspector(&screen)),
        [
            "Standup",
            "Fri 10 Oct 2025, 09:00 to 09:15",
            "Calendar: work calendar (work)",
            "Your answer: accepted",
        ]
    );
}

#[tokio::test]
async fn the_list_says_why_a_day_has_no_rows_and_the_details_offer_the_note_key() {
    let (mut screen, _) = beside(Setup::october()).await;
    press(&mut screen, KeyCode::Char('l')).await;
    let empty = inspector(&screen);
    assert_eq!(
        empty.get(..2),
        Some(&["SAT 11 OCT".into(), "No events. n adds one.".into()][..])
    );
    assert_eq!(
        details(&empty),
        ["a writes a note for this day."],
        "{empty:?}"
    );
    let cases = [
        (Answers::Held, "Reading…", &[][..]),
        (
            Answers::Failed("the store is busy"),
            "Not read.",
            &["a writes a note for this day."][..],
        ),
    ];
    for (answers, expected, want) in cases {
        let (screen, _) = beside(Setup {
            answers,
            ..Setup::october()
        })
        .await;
        let shown = inspector(&screen);
        assert_eq!(shown.get(1).map(String::as_str), Some(expected));
        assert_eq!(details(&shown), want, "{shown:?}");
    }
}

#[tokio::test]
async fn a_day_not_synced_says_so_above_its_rows() {
    let (screen, _) = beside(Setup {
        calendars: vec![calendar(
            1,
            "work",
            Some(BLUE),
            ("2025-10-06", "2025-10-09"),
        )],
        ..Setup::october()
    })
    .await;

    let shown = inspector(&screen);

    assert_eq!(
        shown.get(..3),
        Some(
            &[
                "FRI 10 OCT, TODAY".to_string(),
                "Rail has not synced this day.".to_string(),
                " ●  09:00-09:15 Standup".to_string(),
            ][..]
        )
    );
}

/// A notes read that failed heads the day's rows, before `Rail has not synced this day.`
#[tokio::test]
async fn notes_not_read_heads_the_rows_before_a_day_not_synced() {
    let window = ("2025-10-06", "2025-10-09");
    let setup = Setup {
        calendars: vec![calendar(1, "work", Some(BLUE), window)],
        ..noted()
    };
    let (mut screen, fake) = beside(setup).await;
    fake.fail_notes("the store is busy");

    pass(&mut screen, 2).await;

    let shown = inspector(&screen);
    let rows = [
        "FRI 10 OCT, TODAY",
        "Notes not read.",
        "Rail has not synced this day.",
        " ●  09:00-09:15 Standup",
    ];
    assert_eq!(shown.get(..4), Some(&rows.map(String::from)[..]));
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);
    let line = u16::try_from(INNER_TOP + 1).unwrap_or_default();
    assert_eq!(buffer(&screen, 150, 40)[(107, line)].fg, muted);
}

/// Each state with the inspector focused, opened at 90×24 and beside the grid at 150×40.
#[tokio::test]
async fn the_inspector_in_each_state_at_both_sizes() {
    for (width, height) in SIZES {
        for (name, shot) in states() {
            insta::assert_snapshot!(
                format!("calendar_inspector_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}

/// A day with no events, today not synced, a range read that failed, nothing chosen, the
/// chosen event while it is read, and its read failed.
fn states() -> [(&'static str, Shot); 6] {
    let enter = [KeyCode::Enter];
    let not_synced = Setup {
        calendars: vec![calendar(
            1,
            "work",
            Some(BLUE),
            ("2025-10-06", "2025-10-09"),
        )],
        ..Setup::october()
    };
    let not_read = Setup {
        answers: Answers::Failed("the store is busy"),
        ..Setup::october()
    };
    let saturday = [KeyCode::Char('l'), KeyCode::Enter];
    [
        ("no_events", Shot::new(Setup::october(), &saturday)),
        ("not_synced", Shot::new(not_synced, &enter)),
        ("not_read", Shot::new(not_read, &enter)),
        ("no_choice", Shot::new(Setup::october(), &[KeyCode::Tab])),
        (
            "reading_event",
            Shot {
                prepare: |fake| fake.hold_reads(),
                ..Shot::new(Setup::october(), &enter)
            },
        ),
        (
            "event_failed",
            Shot {
                prepare: |fake| fake.fail_event("the store is busy"),
                ..Shot::new(Setup::october(), &enter)
            },
        ),
    ]
}
