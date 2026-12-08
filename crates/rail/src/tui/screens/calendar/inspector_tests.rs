//! The inspector in the calendar's frame: beside the grid at split widths and over the whole
//! body when opened below them, the breakpoint, which pane's box and joins carry the focus, the
//! details' scroll keys and their ASCII scrollbar, the chosen event's line in the grid, the
//! hint bar by focus, sizes too small for the inspector, and the October screen's snapshots. Its
//! states are in `inspector_states_tests.rs`.

use crossterm::event::KeyCode;
use jiff::tz::TimeZone;
use rail_core::config::{Icons, TimeFormat};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier};

use super::CalendarScreen;
use super::fixtures::{Setup, buffer, note_body, press, rows};
use super::inspector_fixtures::{
    INNER_TOP, NARROW_RULE, NARROW_TEXT, RULE, SIZES, Shot, beside, budget_sync, details,
    inspector, keys, long_standup, narrow_details, text_of,
};
use super::notes_tests::noted;
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;
use crate::tui::theme::Theme;

#[tokio::test]
async fn beside_the_grid_the_inspector_draws_the_day_list_a_rule_and_the_details() {
    let (mut screen, fake) = beside(Setup::october()).await;
    fake.set_event(budget_sync());
    let wednesday = [KeyCode::Char('h'), KeyCode::Char('h')];
    keys(&mut screen, &wednesday).await;
    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Tab]).await;

    let shown = inspector(&screen);

    assert_eq!(
        shown.get(..3),
        Some(
            &[
                "WED 8 OCT".to_string(),
                "▸?  08:00-08:45 Budget sync".to_string(),
                " ●  09:00-09:15 Standup".to_string(),
            ][..]
        )
    );
    assert!(shown.iter().take(RULE).skip(3).all(String::is_empty));
    let rule = rows(&screen, 150, 40).get(INNER_TOP + RULE).cloned();
    let joined = format!("├{}┤", "─".repeat(42));
    assert_eq!(rule.map(|row| text_of(&row, 106, 44)), Some(joined));
    assert_eq!(
        details(&shown),
        [
            "Budget sync",
            "Wed 8 Oct 2025, 08:00 to 08:45, repeats",
            "Calendar: work calendar (work)",
            "Where: Room 4",
            "Organizer: Dana Lee <dana@example.com>",
            "Your answer: needs reply (y answers)",
            "Join: https://meet.example.com/abc-defg",
            "Attendees: 3 (1 accepted, 1 declined, 1",
            "needs reply)",
            "accepted    Ana Diaz",
            "needs reply Kim Park",
            "declined    Sam Roe (optional)",
            "",
            "Q4 numbers first, then hiring.",
        ]
    );
}

#[tokio::test]
async fn below_the_split_the_inspector_opens_over_the_whole_body_unboxed() {
    let mut screen = Setup::october().shown().await;
    let closed = rows(&screen, 90, 24).join("\n");
    assert!(!closed.contains("FRI 10 OCT"), "{closed}");

    press(&mut screen, KeyCode::Enter).await;
    let opened = rows(&screen, 90, 24);

    let row = |at: usize| opened.get(at).map(|row| text_of(row, 0, 90));
    assert_eq!(row(1).as_deref(), Some("FRI 10 OCT, TODAY"));
    assert_eq!(row(2).as_deref(), Some("▸●  09:00-09:15 Standup"));
    assert_eq!(row(5).as_deref(), Some(" ●  16:00-17:00 Drinks"));
    assert_eq!(row(NARROW_RULE), Some("─".repeat(90)));
    assert_eq!(
        narrow_details(&screen).first().map(String::as_str),
        Some("Standup")
    );
    press(&mut screen, KeyCode::Char('q')).await;
    let back = rows(&screen, 90, 24).join("\n");
    assert!(!back.contains("FRI 10 OCT"), "q closes it: {back}");
}

#[tokio::test]
async fn at_threshold_100_the_inspector_sits_beside_at_108_and_opens_boxed_at_107() {
    let mut screen = Setup::october().shown().await;
    screen.ctx.split_threshold = 100;

    let wide = rows(&screen, 108, 40);
    let narrow = rows(&screen, 107, 40);
    press(&mut screen, KeyCode::Tab).await;
    let opened = rows(&screen, 107, 40);

    let heading = wide.get(INNER_TOP).map(|row| text_of(row, 65, 17));
    assert_eq!(heading.as_deref(), Some("FRI 10 OCT, TODAY"), "beside");
    let hidden = narrow.join("\n");
    assert!(!hidden.contains("FRI 10 OCT"), "{hidden}");
    assert_eq!(opened.get(3).and_then(|row| row.chars().next()), Some('┌'));
    let inside = opened.get(INNER_TOP).map(|row| text_of(row, 0, 18));
    assert_eq!(inside.as_deref(), Some("│FRI 10 OCT, TODAY"));
}

/// Opened at 90 columns the inspector's inner rows are the body's, the terminal's less two.
/// Under six the list and the rule drop and the details show alone; from six the list keeps
/// its 40%.
#[tokio::test]
async fn under_six_rows_the_inspector_shows_the_details_alone() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Enter).await;

    let five = rows(&screen, 90, 7);
    let six = rows(&screen, 90, 8);
    let ten = rows(&screen, 90, 12);

    let first = |drawn: &[String]| drawn.get(1).map(|row| text_of(row, 0, NARROW_TEXT));
    assert_eq!(first(&five).as_deref(), Some("Standup"));
    assert_eq!(first(&six).as_deref(), Some("FRI 10 OCT, TODAY"));
    let rule = |drawn: &[String]| drawn.iter().position(|row| row.starts_with('─'));
    assert_eq!(rule(&five), None);
    assert_eq!(rule(&six), Some(3), "the heading and a row, 40% of 6");
    assert_eq!(rule(&ten), Some(5), "the heading and three rows, 40% of 10");
}

#[tokio::test]
async fn the_focused_panes_box_and_joins_carry_the_focus_colour() {
    let mut screen = Setup::october().shown().await;
    let theme = Theme::default();
    let (focus, plain) = (
        theme.border_focus.fg.unwrap_or(Color::Reset),
        theme.border.fg.unwrap_or(Color::Reset),
    );
    let rule_row = u16::try_from(INNER_TOP + RULE).unwrap_or_default();

    let grid_first = buffer(&screen, 150, 40);
    press(&mut screen, KeyCode::Tab).await;
    let inspector_first = buffer(&screen, 150, 40);

    let colours = |drawn: &ratatui::buffer::Buffer| {
        [(0, 3), (15, 3), (106, 3), (106, rule_row), (149, rule_row)].map(|at| drawn[at].fg)
    };
    assert_eq!(colours(&grid_first), [focus, focus, plain, plain, plain]);
    assert_eq!(
        colours(&inspector_first),
        [plain, plain, focus, focus, focus]
    );
    assert_eq!(inspector_first[(106, rule_row)].symbol(), "├");
    assert_eq!(inspector_first[(149, rule_row)].symbol(), "┤");
}

/// The Event view's hints while the inspector has focus, 43 columns unboxed and 59 boxed; the
/// grid's, with `Enter open` after `C mail`, are 94 boxed.
#[tokio::test]
async fn the_hint_bar_gives_the_focused_panes_keys() {
    let mut screen = Setup::october().shown().await;
    let event = "J/K event  a note  g j join  q back  ? help ";
    let boxed_event = "│ J/K │ event │ a │ note │ g j │ join │ q │ back │ ? │ help ";
    let boxed_grid = "│ C │ mail │ Enter │ open │ n │ new │ a │ note │ w │ week │ t │ today │ g d │ go to │ ? │ help ";

    press(&mut screen, KeyCode::Enter).await;
    let opened = rows(&screen, 90, 24);
    let beside = rows(&screen, 150, 40);
    press(&mut screen, KeyCode::Tab).await;
    let grid = rows(&screen, 150, 40);

    assert!(opened[23].starts_with(event), "{}", opened[23]);
    assert!(beside[38].starts_with(boxed_event), "{}", beside[38]);
    assert!(grid[38].starts_with(boxed_grid), "{}", grid[38]);
}

#[tokio::test]
async fn the_details_scroll_by_the_event_keys() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    fake.set_event(long_standup());
    press(&mut screen, KeyCode::Enter).await;
    let first = |screen: &CalendarScreen| narrow_details(screen).first().cloned();
    let last = |screen: &CalendarScreen| narrow_details(screen).last().cloned();

    assert_eq!(first(&screen).as_deref(), Some("Standup"));
    press(&mut screen, KeyCode::Char('j')).await;
    assert_eq!(
        first(&screen).as_deref(),
        Some("Fri 10 Oct 2025, 09:00 to 09:15")
    );
    press(&mut screen, KeyCode::Char('G')).await;
    assert_eq!(last(&screen).as_deref(), Some("line 40"));
    keys(&mut screen, &[KeyCode::Char('g'), KeyCode::Char('g')]).await;
    assert_eq!(first(&screen).as_deref(), Some("Standup"));
    press(&mut screen, KeyCode::Char(' ')).await;
    assert_eq!(first(&screen).as_deref(), Some("line 9"), "a page of 13");
}

#[tokio::test]
async fn in_ascii_the_details_scrollbar_avoids_the_rule_characters() {
    let (mut screen, fake) = Setup {
        icons: Icons::Ascii,
        ..Setup::october()
    }
    .shown_with_fake()
    .await;
    fake.set_event(long_standup());
    press(&mut screen, KeyCode::Enter).await;

    let drawn = rows(&screen, 90, 24);
    let bar: String = (NARROW_RULE + 1..23)
        .filter_map(|row| drawn.get(row)?.chars().nth(NARROW_TEXT))
        .collect();

    assert!(bar.starts_with("^#"), "{bar}");
    assert!(bar.ends_with(":v"), "{bar}");
    assert!(!bar.contains(['|', '-', '+']), "{bar}");
}

#[tokio::test]
async fn the_chosen_event_is_bold_in_the_cursors_cell_only() {
    let mut screen = Setup::october().shown().await;
    let second = [KeyCode::Char('k'), KeyCode::Char('h'), KeyCode::Char('J')];
    keys(&mut screen, &second).await;
    let accent = Theme::default().accent.fg.unwrap_or(Color::Reset);

    let drawn = buffer(&screen, 90, 24);

    let (first_day, second_day) = (&drawn[(27, 3)], &drawn[(40, 3)]);
    assert_eq!((first_day.symbol(), second_day.symbol()), ("O", "O"));
    assert_eq!(second_day.fg, accent);
    assert!(second_day.modifier.contains(Modifier::BOLD));
    assert!(
        !first_day.modifier.contains(Modifier::BOLD),
        "Offsite on the 1st"
    );
}

#[tokio::test]
async fn the_inspector_draws_at_sizes_too_small_for_it() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Char('J')).await;
    let theme = Theme::default();
    for boxed in [false, true] {
        for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|frame| screen.render_inspector(frame, frame.area(), &theme, boxed))
                .expect("draw");
            let blank = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .all(|c| c.symbol() == " ");
            assert_eq!(blank, width <= 1, "{width}×{height}, boxed {boxed}");
        }
    }
    press(&mut screen, KeyCode::Tab).await;
    for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5), (0, 0)] {
        rows(&screen, width, height);
    }
}

/// The inspector alone in `width`×`height`, `boxed` or not; whether every cell is blank.
fn inspector_blank(screen: &CalendarScreen, (width, height): (u16, u16), boxed: bool) -> bool {
    let theme = Theme::default();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| screen.render_inspector(frame, frame.area(), &theme, boxed))
        .expect("draw");
    let cells = &terminal.backend().buffer().content;
    cells.iter().all(|c| c.symbol() == " ")
}

/// Wednesday with its note, nothing chosen and then Budget sync chosen, at the sizes above. With
/// fewer than six rows inside only the details draw, from their top: `Your note for Wed 8 Oct:`
/// and the note's lines with nothing chosen, Budget sync's summary lines once chosen, each cut to
/// the width beside the scrollbar; 3×2 holds the start of the first row, and 0 or 1 columns
/// nothing.
#[tokio::test]
async fn the_inspector_draws_a_noted_day_at_sizes_too_small_for_it() {
    let (mut screen, fake) = beside(noted()).await;
    let note = note_body("Bring the budget sheet.\nAnd the pens.", None, None);
    fake.set_note(Some(note));
    keys(&mut screen, &[KeyCode::Char('h'), KeyCode::Char('h')]).await;
    for choose in [false, true] {
        if choose {
            press(&mut screen, KeyCode::Char('J')).await;
        }
        for boxed in [false, true] {
            for size in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5)] {
                let blank = inspector_blank(&screen, size, boxed);
                assert_eq!(
                    blank,
                    size.0 <= 1,
                    "{size:?}, boxed {boxed}, chosen {choose}"
                );
            }
        }
        press(&mut screen, KeyCode::Tab).await;
        for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5), (0, 0)] {
            rows(&screen, width, height);
        }
        press(&mut screen, KeyCode::Tab).await;
    }
}

/// The chosen event in each look: Wednesday's Budget sync, by `Enter`, opened at 90×24 and
/// beside the grid at 150×40.
#[tokio::test]
async fn the_inspector_in_each_look_at_both_sizes() {
    let wednesday = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Enter];
    for (width, height) in SIZES {
        let ascii = Setup {
            icons: Icons::Ascii,
            ..Setup::october()
        };
        let twelve = Setup {
            clock: Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12),
            ..Setup::october()
        };
        let looks = [
            ("unicode", Setup::october()),
            ("ascii", ascii),
            ("12h", twelve),
        ];
        for (name, setup) in looks {
            let shot = Shot {
                prepare: |fake| fake.set_event(budget_sync()),
                ..Shot::new(setup, &wednesday)
            };
            insta::assert_snapshot!(
                format!("calendar_inspector_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}
