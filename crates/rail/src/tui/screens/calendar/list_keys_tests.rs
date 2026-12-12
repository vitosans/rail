//! Day's and Agenda's keys, view by view as the Day and Agenda table in `docs/calendar.md` has
//! them. In Day `h`/`l` and the period keys move a day, `j`/`k` move the chosen event within it,
//! the first and last keys choose its first and last events, and `t` goes to today. In Agenda
//! `j`/`k` (and `J`/`K`) cross days with the cursor's day following, `h`/`l` go to the day listed
//! before or after, choosing its first event, all of them stopping at the window's ends; with
//! nothing chosen `h`/`l` start from the cursor's day, the other move keys land on a row, and
//! `Enter` chooses what `j` would; the period keys, `t` and `g d` move the window and the cursor;
//! and the list scrolls to keep the chosen row in view.

use crossterm::event::KeyCode;
use jiff::civil::{Date, date};
use rail_core::ops::EventSummary;

use super::CalendarScreen;
use super::fixtures::{Setup, october, press, rows, timed};
use super::nav::ListView;
use crate::tui::data::FakeRead;

const WEDNESDAY: Date = date(2025, 10, 8);
const THURSDAY: Date = date(2025, 10, 9);
const FRIDAY: Date = date(2025, 10, 10);
const SATURDAY: Date = date(2025, 10, 11);
const MONDAY: Date = date(2025, 10, 13);
/// October's events by id, and Monday 13's standup added here.
const BUDGET_SYNC: i64 = 5;
const VENDOR_CALL: i64 = 6;
const LUNCH: i64 = 7;
const RETRO: i64 = 8;
const DRINKS: i64 = 9;
const WEDNESDAY_STANDUP: i64 = 18;
const FRIDAY_STANDUP: i64 = 20;
const MONDAY_STANDUP: i64 = 30;
/// The body's rows at 24 rows: the terminal's less the header and the hint bar.
const BODY_ROWS: usize = 22;

async fn keys(screen: &mut CalendarScreen, codes: &[KeyCode]) {
    for &code in codes {
        press(screen, code).await;
    }
}

async fn typed(screen: &mut CalendarScreen, text: &str) {
    for key in text.chars() {
        press(screen, KeyCode::Char(key)).await;
    }
}

/// The cursor's day and the chosen event.
fn at(screen: &CalendarScreen) -> (Option<Date>, Option<i64>) {
    (screen.nav.cursor, screen.choice.id)
}

/// A standup at 09:00 on `day` of October.
fn standup(id: i64, day: u8) -> EventSummary {
    let (start, end) = (
        format!("2025-10-{day:02}T09:00"),
        format!("2025-10-{day:02}T09:15"),
    );
    timed(id, "UTC", &start, &end, "Standup")
}

/// October with `more` events, in Agenda from Wednesday 8, nothing chosen.
async fn agenda_with(more: Vec<EventSummary>) -> CalendarScreen {
    let mut events = october();
    events.extend(more);
    let mut screen = Setup {
        events,
        ..Setup::october()
    }
    .shown()
    .await;
    typed(&mut screen, "hhA").await;
    screen
}

/// October and Monday 13's standup, in Agenda from Wednesday 8: Wednesday's Budget sync and
/// standup, Thursday's Vendor call and standup, Friday's four, then Monday's standup.
async fn agenda() -> CalendarScreen {
    agenda_with(vec![standup(MONDAY_STANDUP, 13)]).await
}

#[tokio::test]
async fn in_day_h_l_and_the_period_keys_move_a_day_and_clear_the_choice() {
    let mut screen = Setup::october().shown().await;
    typed(&mut screen, "Jd").await;
    assert_eq!(at(&screen), (Some(FRIDAY), Some(FRIDAY_STANDUP)));
    let moves = [
        (KeyCode::Char('l'), SATURDAY),
        (KeyCode::Char('h'), FRIDAY),
        (KeyCode::PageDown, SATURDAY),
        (KeyCode::PageUp, FRIDAY),
    ];
    for (code, day) in moves {
        typed(&mut screen, "J").await;
        keys(&mut screen, &[code]).await;
        assert_eq!(at(&screen), (Some(day), None), "{code:?}");
        assert_eq!(screen.nav.list, Some(ListView::Day), "{code:?}");
    }
}

#[tokio::test]
async fn in_day_j_and_k_move_the_chosen_event_and_stop_at_the_days_ends() {
    let mut screen = Setup::october().shown().await;
    typed(&mut screen, "d").await;
    let steps = [
        ('j', FRIDAY_STANDUP),
        ('j', LUNCH),
        ('j', RETRO),
        ('j', DRINKS),
        ('j', DRINKS),
        ('k', RETRO),
        ('k', LUNCH),
        ('k', FRIDAY_STANDUP),
        ('k', FRIDAY_STANDUP),
    ];
    for (key, id) in steps {
        typed(&mut screen, &key.to_string()).await;
        assert_eq!(at(&screen), (Some(FRIDAY), Some(id)), "{key}");
    }
    keys(&mut screen, &[KeyCode::Esc]).await;
    typed(&mut screen, "k").await;
    assert_eq!(at(&screen), (Some(FRIDAY), Some(DRINKS)), "k from nothing");
}

#[tokio::test]
async fn in_day_the_first_and_last_keys_choose_the_days_ends_and_t_goes_to_today() {
    let mut screen = Setup::october().shown().await;
    typed(&mut screen, "d").await;
    keys(&mut screen, &[KeyCode::End]).await;
    assert_eq!(at(&screen), (Some(FRIDAY), Some(DRINKS)));
    keys(&mut screen, &[KeyCode::Home]).await;
    assert_eq!(at(&screen), (Some(FRIDAY), Some(FRIDAY_STANDUP)));
    typed(&mut screen, "llt").await;
    assert_eq!(at(&screen), (Some(FRIDAY), None));
}

/// Beside the list at 150 columns the details show, so `j` reads the event it chooses.
#[tokio::test]
async fn in_day_j_reads_the_chosen_events_details_beside_the_list() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    typed(&mut screen, "d").await;
    rows(&screen, 150, 40);
    typed(&mut screen, "j").await;
    let reads = fake.reads.lock().unwrap().clone();
    let read =
        |read: &FakeRead| matches!(read, FakeRead::Event { event, .. } if *event == FRIDAY_STANDUP);
    assert!(reads.iter().any(read), "{reads:?}");
}

#[tokio::test]
async fn in_agenda_j_and_k_cross_days_and_the_other_views_show_the_day_they_reach() {
    let mut screen = agenda().await;
    let steps = [
        ('j', WEDNESDAY, BUDGET_SYNC),
        ('j', WEDNESDAY, WEDNESDAY_STANDUP),
        ('j', THURSDAY, VENDOR_CALL),
        ('k', WEDNESDAY, WEDNESDAY_STANDUP),
        ('j', THURSDAY, VENDOR_CALL),
    ];
    for (key, day, id) in steps {
        typed(&mut screen, &key.to_string()).await;
        assert_eq!(at(&screen), (Some(day), Some(id)), "{key}");
    }
    assert_eq!(
        screen.nav.list,
        Some(ListView::Agenda(WEDNESDAY)),
        "the days stay"
    );
    typed(&mut screen, "m").await;
    assert_eq!(screen.nav.list, None);
    assert_eq!(at(&screen), (Some(THURSDAY), Some(VENDOR_CALL)));
    typed(&mut screen, "d").await;
    assert_eq!(screen.nav.list, Some(ListView::Day));
    assert_eq!(at(&screen), (Some(THURSDAY), Some(VENDOR_CALL)));
}

#[tokio::test]
async fn in_agenda_the_first_and_last_keys_choose_the_windows_ends_where_j_and_k_stop() {
    let mut screen = agenda().await;
    keys(&mut screen, &[KeyCode::End]).await;
    assert_eq!(at(&screen), (Some(MONDAY), Some(MONDAY_STANDUP)));
    typed(&mut screen, "j").await;
    assert_eq!(at(&screen), (Some(MONDAY), Some(MONDAY_STANDUP)), "j stops");
    keys(&mut screen, &[KeyCode::Home]).await;
    assert_eq!(at(&screen), (Some(WEDNESDAY), Some(BUDGET_SYNC)));
    typed(&mut screen, "k").await;
    assert_eq!(at(&screen), (Some(WEDNESDAY), Some(BUDGET_SYNC)), "k stops");
}

#[tokio::test]
async fn in_agenda_h_and_l_jump_to_the_first_event_of_the_day_before_or_after_with_events() {
    let mut screen = agenda().await;
    typed(&mut screen, "jj").await;
    assert_eq!(at(&screen), (Some(WEDNESDAY), Some(WEDNESDAY_STANDUP)));
    let steps = [
        ('l', THURSDAY, VENDOR_CALL),
        ('l', FRIDAY, FRIDAY_STANDUP),
        ('l', MONDAY, MONDAY_STANDUP),
        ('l', MONDAY, MONDAY_STANDUP),
        ('h', FRIDAY, FRIDAY_STANDUP),
        ('h', THURSDAY, VENDOR_CALL),
        ('h', WEDNESDAY, BUDGET_SYNC),
        ('h', WEDNESDAY, BUDGET_SYNC),
    ];
    for (key, day, id) in steps {
        typed(&mut screen, &key.to_string()).await;
        assert_eq!(at(&screen), (Some(day), Some(id)), "{key}");
    }
}

/// On entry the cursor's day is the window's first: `j` and `J` take its first event, and `k` and
/// `K`, with nothing before it, the nearest the other way, the same; `l` goes to Thursday, the day
/// listed after, and `h`, with no day listed before, does nothing. After `Esc` on Thursday `j` and
/// `J` take Thursday's first event and `k` and `K` Wednesday's last, while `l` goes to Friday's
/// first and `h` to Wednesday's first.
#[tokio::test]
async fn in_agenda_with_nothing_chosen_the_move_keys_start_from_the_cursors_day() {
    let on_entry = [
        ('j', WEDNESDAY, Some(BUDGET_SYNC)),
        ('J', WEDNESDAY, Some(BUDGET_SYNC)),
        ('l', THURSDAY, Some(VENDOR_CALL)),
        ('k', WEDNESDAY, Some(BUDGET_SYNC)),
        ('K', WEDNESDAY, Some(BUDGET_SYNC)),
        ('h', WEDNESDAY, None),
    ];
    for (key, day, id) in on_entry {
        let mut screen = agenda().await;
        typed(&mut screen, &key.to_string()).await;
        assert_eq!(at(&screen), (Some(day), id), "{key}");
    }
    let after_esc = [
        ('j', THURSDAY, VENDOR_CALL),
        ('J', THURSDAY, VENDOR_CALL),
        ('l', FRIDAY, FRIDAY_STANDUP),
        ('k', WEDNESDAY, WEDNESDAY_STANDUP),
        ('K', WEDNESDAY, WEDNESDAY_STANDUP),
        ('h', WEDNESDAY, BUDGET_SYNC),
    ];
    for (key, day, id) in after_esc {
        let mut screen = agenda().await;
        typed(&mut screen, "jjj").await;
        keys(&mut screen, &[KeyCode::Esc]).await;
        assert_eq!(at(&screen), (Some(THURSDAY), None), "Esc keeps the day");
        typed(&mut screen, &key.to_string()).await;
        assert_eq!(at(&screen), (Some(day), Some(id)), "{key} after Esc");
    }
}

#[tokio::test]
async fn in_agenda_enter_chooses_what_j_would_then_focuses_the_inspector() {
    let mut screen = agenda().await;
    keys(&mut screen, &[KeyCode::Enter]).await;
    assert_eq!(at(&screen), (Some(WEDNESDAY), Some(BUDGET_SYNC)));
    assert!(screen.choice.focused);
    let mut screen = agenda().await;
    typed(&mut screen, "jjj").await;
    keys(&mut screen, &[KeyCode::Esc, KeyCode::Enter]).await;
    assert_eq!(at(&screen), (Some(THURSDAY), Some(VENDOR_CALL)));
    assert!(screen.choice.focused);
}

#[tokio::test]
async fn shift_j_from_the_focused_inspector_in_agenda_crosses_a_day_and_moves_the_cursor() {
    let mut screen = agenda().await;
    keys(&mut screen, &[KeyCode::Enter]).await;
    let steps = [
        ('J', WEDNESDAY, WEDNESDAY_STANDUP),
        ('J', THURSDAY, VENDOR_CALL),
        ('K', WEDNESDAY, WEDNESDAY_STANDUP),
    ];
    for (key, day, id) in steps {
        typed(&mut screen, &key.to_string()).await;
        assert_eq!(at(&screen), (Some(day), Some(id)), "{key}");
        assert!(screen.choice.focused, "{key}");
    }
}

#[tokio::test]
async fn in_agenda_the_period_keys_move_the_window_30_days_and_clear_the_choice() {
    let mut screen = agenda().await;
    typed(&mut screen, "j").await;
    let november = date(2025, 11, 7);
    keys(&mut screen, &[KeyCode::PageDown]).await;
    assert_eq!(screen.nav.list, Some(ListView::Agenda(november)));
    assert_eq!(at(&screen), (Some(november), None));
    typed(&mut screen, "j").await;
    keys(&mut screen, &[KeyCode::PageUp]).await;
    assert_eq!(screen.nav.list, Some(ListView::Agenda(WEDNESDAY)));
    assert_eq!(at(&screen), (Some(WEDNESDAY), None));
}

#[tokio::test]
async fn in_agenda_t_and_g_d_start_the_window_on_today_and_on_the_date_typed() {
    let mut screen = agenda().await;
    typed(&mut screen, "jt").await;
    assert_eq!(screen.nav.list, Some(ListView::Agenda(FRIDAY)));
    assert_eq!(at(&screen), (Some(FRIDAY), None));
    typed(&mut screen, "gd2025-12-01").await;
    keys(&mut screen, &[KeyCode::Enter]).await;
    let first = date(2025, 12, 1);
    assert_eq!(screen.nav.list, Some(ListView::Agenda(first)));
    assert_eq!(at(&screen), (Some(first), None));
}

/// A standup each day from 13 to 24 October makes 35 lines from Wednesday 8, more than the 22
/// rows: the last row chosen shows on the last line, and the first chosen brings the top back.
#[tokio::test]
async fn in_agenda_the_list_scrolls_to_keep_the_chosen_row_in_view() {
    let more = (13..=24)
        .map(|day| standup(i64::from(day) + 40, day))
        .collect();
    let mut screen = agenda_with(more).await;
    let body = |screen: &CalendarScreen| {
        let rows = rows(screen, 90, 24);
        let body = rows.iter().skip(1).take(BODY_ROWS);
        body.map(|row| row.trim_end().to_string())
            .collect::<Vec<_>>()
    };
    keys(&mut screen, &[KeyCode::End]).await;
    let end = body(&screen);
    assert_eq!(
        end.last().map(String::as_str),
        Some("▸●  09:00-09:15 Standup")
    );
    assert_eq!(
        end.get(BODY_ROWS - 2).map(String::as_str),
        Some(" FRI 24 OCT")
    );
    keys(&mut screen, &[KeyCode::Home]).await;
    let home = body(&screen);
    assert_eq!(
        home.get(..2),
        Some(
            &[
                " WED 8 OCT".to_string(),
                "▸?  08:00-08:45 Budget sync".to_string()
            ][..]
        )
    );
}
