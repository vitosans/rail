//! Day and Agenda in the calendar's frame: the inspector holding the details alone, how to choose
//! in Agenda from a day without events, the hint bar's other view, the chosen row's and the
//! headings' styles, every calendar and event description whole in `?`, and sizes too small for
//! the lists.

use crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier};

use super::CalendarScreen;
use super::fixtures::{BLUE, Setup, buffer, calendar, october, press, rows, timed};
use super::inspector_fixtures::{
    INNER_TOP, NARROW_TEXT, RULE, beside, budget_sync, inspector, text_of,
};
use super::notes_tests::noted;
use crate::tui::keys::{Action, View};
use crate::tui::theme::Theme;

/// Budget sync's first two lines of details, as `calendar.event` gives it.
const BUDGET_SYNC: [&str; 2] = ["Budget sync", "Wed 8 Oct 2025, 08:00 to 08:45, repeats"];
/// The hint bar over Week, Day and Agenda, 62 columns unboxed and 84 boxed.
const MONTH_HINTS: &str = "C mail  Enter open  n new  m month  t today  g d go to  ? help";
const BOXED_MONTH_HINTS: &str =
    "│ C │ mail │ Enter │ open │ n │ new │ m │ month │ t │ today │ g d │ go to │ ? │ help ";
/// The hint bar over Month.
const WEEK_HINTS: &str = "C mail  Enter open  n new  w week  t today  g d go to  ? help";
/// At 150×40 the list's text starts in column 1, and Wednesday's second row is row 5.
const LIST_LEFT: u16 = 1;
const SECOND_ROW: u16 = 5;
/// A screen tall enough that `?` shows all its rows without scrolling.
const HELP_COLS: u16 = 150;
const HELP_ROWS: u16 = 80;

async fn typed(screen: &mut CalendarScreen, text: &str) {
    for key in text.chars() {
        press(screen, KeyCode::Char(key)).await;
    }
}

/// The hint bar's row at 90×24 and at 150×40.
fn hints(screen: &CalendarScreen) -> (String, String) {
    let narrow = rows(screen, 90, 24).swap_remove(23);
    let wide = rows(screen, 150, 40).swap_remove(38);
    (narrow, wide)
}

/// October's events and Monday 13's standup.
fn october_and_monday() -> Setup {
    let mut events = october();
    events.push(timed(
        30,
        "UTC",
        "2025-10-13T09:00",
        "2025-10-13T09:15",
        "Standup",
    ));
    Setup {
        events,
        ..Setup::october()
    }
}

#[tokio::test]
async fn beside_day_and_agenda_the_inspector_holds_the_details_alone() {
    for view in ["d", "A"] {
        let (mut screen, fake) = beside(Setup::october()).await;
        fake.set_event(budget_sync());
        typed(&mut screen, &format!("hh{view}j")).await;

        let shown = inspector(&screen);
        let rule_row = rows(&screen, 150, 40).swap_remove(INNER_TOP + RULE);

        assert_eq!(
            shown.get(..2),
            Some(&BUDGET_SYNC.map(String::from)[..]),
            "{view}"
        );
        assert_eq!(text_of(&rule_row, 106, 1), "│", "no rule in {view}");
    }
}

#[tokio::test]
async fn opened_over_day_and_agenda_the_inspector_holds_the_details_alone() {
    for view in ["d", "A"] {
        let (mut screen, fake) = Setup::october().shown_with_fake().await;
        fake.set_event(budget_sync());
        typed(&mut screen, &format!("hh{view}")).await;
        press(&mut screen, KeyCode::Enter).await;

        let drawn = rows(&screen, 90, 24);

        let body = drawn.iter().skip(1).take(2);
        let texts: Vec<String> = body.map(|row| text_of(row, 0, NARROW_TEXT)).collect();
        assert_eq!(texts, BUDGET_SYNC, "{view}");
    }
}

/// From Saturday 11 October, which has no events, `J` takes Monday's standup: the details say
/// so as they do on a day with events.
#[tokio::test]
async fn in_agenda_from_a_day_without_events_the_details_say_how_to_choose() {
    let (mut screen, _) = beside(october_and_monday()).await;
    typed(&mut screen, "lA").await;

    let shown = inspector(&screen);

    assert_eq!(
        shown.first().map(String::as_str),
        Some("J or K chooses an event; Enter opens it.")
    );
}

#[tokio::test]
async fn the_hints_offer_week_over_month_and_month_over_week_day_and_agenda() {
    let mut screen = Setup::october().shown().await;
    assert!(
        hints(&screen).0.starts_with(WEEK_HINTS),
        "{:?}",
        hints(&screen)
    );
    for keys in ["d", "A", "w", "md", "mA"] {
        typed(&mut screen, keys).await;

        let (narrow, wide) = hints(&screen);

        assert!(narrow.starts_with(MONTH_HINTS), "{keys}: {narrow}");
        assert!(wide.starts_with(BOXED_MONTH_HINTS), "{keys}: {wide}");
    }
}

/// Wednesday's Budget sync, chosen in Day and in Agenda, is the list's second row.
#[tokio::test]
async fn the_chosen_row_stays_selected_whichever_pane_has_focus() {
    let selected = Theme::default().selected;
    let expected = (
        selected.fg.unwrap_or(Color::Reset),
        selected.bg.unwrap_or(Color::Reset),
    );
    for view in ["d", "A"] {
        let (mut screen, fake) = beside(Setup::october()).await;
        fake.set_event(budget_sync());
        typed(&mut screen, &format!("hh{view}j")).await;

        let list_first = buffer(&screen, 150, 40);
        press(&mut screen, KeyCode::Tab).await;
        let inspector_first = buffer(&screen, 150, 40);

        for drawn in [list_first, inspector_first] {
            let mark = &drawn[(LIST_LEFT, SECOND_ROW)];
            assert_eq!(mark.symbol(), "▸", "{view}");
            assert_eq!((mark.fg, mark.bg), expected, "{view}");
        }
    }
}

/// Monday's heading in Agenda, under the line for Sunday 12, which is not synced.
#[tokio::test]
async fn agenda_headings_are_muted_and_bold_and_a_run_line_muted() {
    let mut screen = Setup {
        calendars: vec![calendar(
            1,
            "work",
            Some(BLUE),
            ("2025-01-01", "2025-10-12"),
        )],
        ..october_and_monday()
    }
    .shown()
    .await;
    typed(&mut screen, "A").await;
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);

    let drawn = buffer(&screen, 90, 24);

    let (heading, run) = (&drawn[(1, 7)], &drawn[(0, 6)]);
    assert_eq!((heading.symbol(), run.symbol()), ("M", "R"));
    assert_eq!((heading.fg, run.fg), (muted, muted));
    assert!(heading.modifier.contains(Modifier::BOLD));
    assert!(!run.modifier.contains(Modifier::BOLD));
}

/// `?` over the grid lists the Calendar view's keys and over the focused inspector the Event
/// view's: every one of their descriptions shows whole, in the columns the help box leaves it.
#[tokio::test]
async fn help_shows_every_calendar_and_event_description_whole() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Char('?')).await;
    let mut drawn = rows(&screen, HELP_COLS, HELP_ROWS);
    press(&mut screen, KeyCode::Esc).await;
    press(&mut screen, KeyCode::Tab).await;
    press(&mut screen, KeyCode::Char('?')).await;
    drawn.extend(rows(&screen, HELP_COLS, HELP_ROWS));

    let cut: Vec<&str> = Action::ALL
        .iter()
        .filter(|action| {
            let views = action.views();
            views.contains(&View::Calendar) || views.contains(&View::Event)
        })
        .map(|action| action.description())
        .filter(|text| !drawn.iter().any(|row| row.contains(text)))
        .collect();

    assert_eq!(cut, Vec::<&str>::new());
}

/// Both lists, chosen and not, with either pane focused: nothing panics, and at 20×5 the list's
/// first row fits, Day's without its range or `free` rows.
#[tokio::test]
async fn both_lists_draw_at_sizes_too_small_for_them() {
    for (view, first) in [("d", " ●  Standup"), ("A", "▸FRI 10 OCT, TODAY")] {
        let mut screen = Setup::october().shown().await;
        typed(&mut screen, view).await;

        let small = rows(&screen, 20, 5);

        assert_eq!(
            small.get(1).map(|row| row.trim_end()),
            Some(first),
            "{view}"
        );
        let steps = [
            None,
            Some(KeyCode::Char('j')),
            Some(KeyCode::Tab),
            Some(KeyCode::Tab),
        ];
        for step in steps {
            if let Some(code) = step {
                press(&mut screen, code).await;
            }
            for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5), (0, 0)] {
                rows(&screen, width, height);
            }
        }
    }
}

/// The same over October's notes, Saturday's note row and Lunch's note mark among the rows: the
/// first row is the same, and nothing panics.
#[tokio::test]
async fn both_lists_draw_notes_at_sizes_too_small_for_them() {
    for (view, first) in [("d", " ●  Standup"), ("A", "▸FRI 10 OCT, TODAY")] {
        let mut screen = noted().shown().await;
        typed(&mut screen, view).await;

        let small = rows(&screen, 20, 5);

        assert_eq!(
            small.get(1).map(|row| row.trim_end()),
            Some(first),
            "{view}"
        );
        let steps = [
            None,
            Some(KeyCode::Char('j')),
            Some(KeyCode::Tab),
            Some(KeyCode::Tab),
        ];
        for step in steps {
            if let Some(code) = step {
                press(&mut screen, code).await;
            }
            for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5), (0, 0)] {
                rows(&screen, width, height);
            }
        }
    }
}

/// Day with notes over its rows, Saturday's `No events. n adds one.` and Friday's and
/// Saturday's `Rail has not synced this day.`, in fewer rows than the notes: nothing panics.
#[tokio::test]
async fn days_with_notes_draw_in_fewer_rows_than_their_notes() {
    let not_synced = || Setup {
        calendars: vec![calendar(
            1,
            "work",
            Some(BLUE),
            ("2025-01-01", "2025-10-10"),
        )],
        ..Setup::october()
    };
    let days = [
        (Setup::october(), "ld"),
        (not_synced(), "d"),
        (not_synced(), "ld"),
    ];
    for (setup, keys) in days {
        let mut screen = setup.shown().await;
        typed(&mut screen, keys).await;
        for width in [0, 1, 20, 90] {
            for height in 0..=5 {
                rows(&screen, width, height);
            }
        }
    }
}
