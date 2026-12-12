//! Day and Agenda as views: `d` and `A` open them and `m`/`w` go back, every switch keeping the
//! cursor's day and the chosen event; Agenda's 30 days start on the cursor's day; the header
//! names the day or the 30 days; Day reads the cursor's week and Agenda its 30 days.

use crossterm::event::KeyCode;
use jiff::civil::{Date, date};

use super::CalendarScreen;
use super::dates::GridView;
use super::fixtures::{Setup, press, rows};
use super::nav::ListView;
use crate::tui::data::{FakeCalendar, FakeRead};

/// The test clock's day, a Friday, and its first event, the standup.
const TODAY: Date = date(2025, 10, 10);
const STANDUP: i64 = 20;
/// The test clock's month as the grid shows it.
const OCTOBER: (Date, Date) = (date(2025, 9, 29), date(2025, 11, 3));

async fn keys(screen: &mut CalendarScreen, codes: &[KeyCode]) {
    for &code in codes {
        press(screen, code).await;
    }
}

fn char_keys(text: &str) -> Vec<KeyCode> {
    text.chars().map(KeyCode::Char).collect()
}

/// The header's row, which holds `Calendar · `.
fn header(screen: &CalendarScreen) -> String {
    let rows = rows(screen, 90, 24);
    let header = rows.iter().find(|row| row.contains("Calendar · "));
    header.cloned().unwrap_or_default()
}

fn events_reads(fake: &FakeCalendar) -> Vec<(Date, Date)> {
    let reads = fake.reads.lock().unwrap().clone();
    let ranges = reads.into_iter().filter_map(|read| match read {
        FakeRead::Events { range, .. } => Some(range),
        FakeRead::List { .. } | FakeRead::Event { .. } => None,
    });
    ranges.collect()
}

#[tokio::test]
async fn d_and_shift_a_open_day_and_agenda_and_every_switch_keeps_the_day_and_the_choice() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &[KeyCode::Char('J')]).await;
    assert_eq!(screen.choice.id, Some(STANDUP));
    let views = [
        ('d', Some(ListView::Day), GridView::Month),
        ('A', Some(ListView::Agenda(TODAY)), GridView::Month),
        ('w', None, GridView::Week),
        ('d', Some(ListView::Day), GridView::Week),
        ('m', None, GridView::Month),
        ('A', Some(ListView::Agenda(TODAY)), GridView::Month),
        ('d', Some(ListView::Day), GridView::Month),
    ];
    for (key, list, grid) in views {
        keys(&mut screen, &[KeyCode::Char(key)]).await;
        assert_eq!(screen.nav.list, list, "{key}");
        assert_eq!(screen.nav.view, grid, "{key}");
        assert_eq!(screen.nav.cursor, Some(TODAY), "{key}");
        assert_eq!(screen.choice.id, Some(STANDUP), "{key}");
    }
}

#[tokio::test]
async fn agenda_starts_on_the_cursors_day() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &char_keys("llA")).await;
    let sunday = date(2025, 10, 12);
    assert_eq!(screen.nav.list, Some(ListView::Agenda(sunday)));
    assert_eq!(screen.nav.cursor, Some(sunday));
}

#[tokio::test]
async fn the_header_names_the_day_with_today_and_the_agendas_thirty_days() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &char_keys("d")).await;
    assert!(
        header(&screen).contains("Calendar · Today, Friday 10 October 2025"),
        "{}",
        header(&screen)
    );
    keys(&mut screen, &[KeyCode::Char('m'), KeyCode::Char('l')]).await;
    keys(&mut screen, &char_keys("d")).await;
    let saturday = header(&screen);
    assert!(
        saturday.contains("Calendar · Saturday 11 October 2025"),
        "{saturday}"
    );
    assert!(!saturday.contains("Today"), "{saturday}");
    keys(&mut screen, &char_keys("A")).await;
    assert!(
        header(&screen).contains("Calendar · 11 Oct to 9 Nov 2025"),
        "{}",
        header(&screen)
    );
}

#[tokio::test]
async fn the_agendas_title_names_both_years_across_a_year() {
    let mut screen = Setup::on("2025-12-20", Vec::new()).shown().await;
    keys(&mut screen, &char_keys("A")).await;
    assert!(
        header(&screen).contains("Calendar · 20 Dec 2025 to 18 Jan 2026"),
        "{}",
        header(&screen)
    );
}

#[tokio::test]
async fn day_reads_the_cursors_week_and_agenda_its_thirty_days() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    keys(&mut screen, &char_keys("d")).await;
    let week = (date(2025, 10, 6), date(2025, 10, 13));
    assert_eq!(events_reads(&fake), [OCTOBER, week]);
    keys(&mut screen, &char_keys("ll")).await;
    assert_eq!(screen.nav.cursor, Some(date(2025, 10, 12)));
    assert_eq!(events_reads(&fake), [OCTOBER, week], "inside the week");
    keys(&mut screen, &char_keys("l")).await;
    let next_week = (date(2025, 10, 13), date(2025, 10, 20));
    assert_eq!(events_reads(&fake), [OCTOBER, week, next_week]);
    keys(&mut screen, &char_keys("A")).await;
    let agenda = (date(2025, 10, 13), date(2025, 11, 12));
    assert_eq!(events_reads(&fake), [OCTOBER, week, next_week, agenda]);
}
