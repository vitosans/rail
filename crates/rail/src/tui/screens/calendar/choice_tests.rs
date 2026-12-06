//! The chosen event through the screen's keys: `J`/`K` from nothing and at the day's ends, a
//! date move clears it while `m` and `w` keep it, `Esc` in the grid clears it, `Enter` chooses
//! the first event and focuses the inspector (on an empty day it only focuses), `Tab`, `q` and
//! `Esc` move focus and keep it, a re-read keeps a choice still on the day and drops one that is
//! gone, the inspector reads the Event view's keys, and none of it acts before there is a grid.
//! Then the chosen event's `calendar.event` read: on each new choice while the details show,
//! when they first show (opened, or a resize that puts them beside, or the calendar shown
//! again), again after a pass, a stale answer dropped, `NotFound` clearing the choice quietly
//! and a failure kept on the choice with the bar's error.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::ops::{
    AccountSyncStatus, CalendarSyncStatus, EventDetail, EventSummary, OpError, SyncPhase,
};

use super::CalendarScreen;
use super::fixtures::{Setup, october, press, rows};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{CalendarEvent, DaemonEvent, FakeCalendar, FakeRead};
use crate::tui::keys::View;
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, calendar_ctx, key, render_lines, settle, status, work_and_home};
use crate::tui::theme::Theme;

/// Today's events, a Friday, in the day's order: the standup, lunch, the retro and drinks.
const STANDUP: i64 = 20;
const LUNCH: i64 = 7;
const RETRO: i64 = 8;
const DRINKS: i64 = 9;

/// Terminal widths with `SPLIT_THRESHOLD` 140: the inspector beside the grid, and not.
const BESIDE_COLS: u16 = 150;
const NARROW_COLS: u16 = 90;
const ROWS: u16 = 40;

async fn keys(screen: &mut CalendarScreen, codes: &[KeyCode]) {
    for &code in codes {
        press(screen, code).await;
    }
}

/// Work's calendar pass number `passes` completes, and the reads it sends are answered.
pub(super) async fn pass_completes(screen: &mut CalendarScreen, passes: u64) {
    let work = AccountSyncStatus {
        calendar: Some(CalendarSyncStatus {
            calendars: 1,
            passes_completed: passes,
            last_success_at: Some(NOW - 60),
            ..CalendarSyncStatus::default()
        }),
        ..status("work", "w@example.com", SyncPhase::Idle)
    };
    let effects = screen.daemon(&DaemonEvent::Progress(Box::new(work)));
    settle(screen, effects).await;
}

/// The terminal resized to `width` columns, as the session passes it on.
async fn resize(screen: &mut CalendarScreen, width: u16) {
    let effects = screen.update(Msg::Resize(width, ROWS));
    settle(screen, effects).await;
}

/// The `calendar.event` reads sent, as (request, event) pairs.
fn event_reads(fake: &FakeCalendar) -> Vec<(u64, i64)> {
    let reads = fake.reads.lock().unwrap();
    reads
        .iter()
        .filter_map(|read| match read {
            FakeRead::Event { id, event } => Some((*id, *event)),
            _ => None,
        })
        .collect()
}

/// The events the reads asked for, in order.
fn events_asked(fake: &FakeCalendar) -> Vec<i64> {
    event_reads(fake)
        .into_iter()
        .map(|(_, event)| event)
        .collect()
}

/// Which event's details the screen holds.
fn held(screen: &CalendarScreen) -> Option<i64> {
    screen.choice.detail.held.as_ref().map(|held| held.event.id)
}

fn summary(id: i64) -> EventSummary {
    october()
        .into_iter()
        .find(|e| e.id == id)
        .expect("an October event")
}

/// `calendar.event`'s answer to request `request`: the event `id` with nothing more.
fn answer(request: u64, id: i64) -> Msg {
    let detail = EventDetail {
        event: summary(id),
        body: None,
        body_cut: false,
        attendees: Vec::new(),
        attendees_left_out: 0,
        etag: None,
    };
    Msg::Task(TaskResult::Calendar(CalendarEvent::Event {
        id: request,
        result: Ok::<_, OpError>(Box::new(detail)),
    }))
}

#[tokio::test]
async fn j_and_k_from_nothing_take_the_days_first_and_last_event() {
    let mut screen = Setup::october().shown().await;
    assert_eq!(screen.choice.id, None);
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(screen.choice.id, Some(STANDUP));
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Char('K')).await;
    assert_eq!(screen.choice.id, Some(DRINKS));
}

#[tokio::test]
async fn j_and_k_step_through_the_day_and_stop_at_its_ends() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Char('J')]).await;
    assert_eq!(screen.choice.id, Some(LUNCH));
    keys(&mut screen, &[KeyCode::Char('J'); 4]).await;
    assert_eq!(screen.choice.id, Some(DRINKS), "J stops at the last");
    press(&mut screen, KeyCode::Char('K')).await;
    assert_eq!(screen.choice.id, Some(RETRO));
    keys(&mut screen, &[KeyCode::Char('K'); 4]).await;
    assert_eq!(screen.choice.id, Some(STANDUP), "K stops at the first");
}

#[tokio::test]
async fn a_date_move_clears_the_choice_and_m_and_w_keep_it() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Char('J')).await;
    press(&mut screen, KeyCode::Char('w')).await;
    assert_eq!(screen.choice.id, Some(STANDUP), "w keeps the date");
    press(&mut screen, KeyCode::Char('m')).await;
    assert_eq!(screen.choice.id, Some(STANDUP), "m keeps the date");
    press(&mut screen, KeyCode::Char('t')).await;
    assert_eq!(screen.choice.id, Some(STANDUP), "t on today keeps the date");
    press(&mut screen, KeyCode::Char('l')).await;
    assert_eq!(screen.choice.id, None, "a new day");
    press(&mut screen, KeyCode::Char('h')).await;
    assert_eq!(screen.choice.id, None, "coming back does not restore it");
}

/// While `w`'s range is read the day lists nothing: `J` and a frame keep the choice.
#[tokio::test]
async fn the_choice_waits_out_the_read_of_a_new_range() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    press(&mut screen, KeyCode::Char('J')).await;
    fake.hold_reads();
    keys(&mut screen, &[KeyCode::Char('w'), KeyCode::Char('J')]).await;
    rows(&screen, BESIDE_COLS, ROWS);
    assert_eq!(
        screen.choice.id,
        Some(STANDUP),
        "J waits for the day's events"
    );
    let Some(FakeRead::Events { id, range, .. }) = fake.reads.lock().unwrap().last().cloned()
    else {
        panic!("the week is read");
    };
    let result = Ok(rail_core::ops::CalendarEventsResponse {
        events: october(),
        truncated: false,
    });
    screen.update(Msg::Task(TaskResult::Calendar(CalendarEvent::Events {
        id,
        range,
        result,
    })));
    assert_eq!(screen.choice.id, Some(STANDUP));
}

#[tokio::test]
async fn esc_in_the_grid_clears_the_choice() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(screen.choice.id, Some(STANDUP));
    press(&mut screen, KeyCode::Esc).await;
    assert_eq!(screen.choice.id, None);
    assert!(!screen.choice.focused);
}

#[tokio::test]
async fn enter_chooses_the_first_event_and_focuses_the_inspector() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Enter).await;
    assert_eq!(screen.choice.id, Some(STANDUP));
    assert!(screen.choice.focused);
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(
        screen.choice.id,
        Some(LUNCH),
        "J still chooses from the inspector"
    );
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &[KeyCode::Char('K'), KeyCode::Enter]).await;
    assert_eq!(screen.choice.id, Some(DRINKS), "Enter keeps a choice");
    assert!(screen.choice.focused);
}

#[tokio::test]
async fn enter_on_an_empty_day_focuses_the_inspector_with_nothing_chosen() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &[KeyCode::Char('l'), KeyCode::Enter]).await;
    assert_eq!(screen.choice.id, None);
    assert!(screen.choice.focused);
}

#[tokio::test]
async fn tab_q_and_esc_move_focus_and_keep_the_choice() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Tab]).await;
    assert!(screen.choice.focused);
    press(&mut screen, KeyCode::Tab).await;
    assert!(!screen.choice.focused, "Tab goes back");
    keys(&mut screen, &[KeyCode::Tab, KeyCode::Char('q')]).await;
    assert!(!screen.choice.focused, "q goes back");
    keys(&mut screen, &[KeyCode::Tab, KeyCode::Esc]).await;
    assert!(!screen.choice.focused, "Esc goes back");
    assert_eq!(
        screen.choice.id,
        Some(STANDUP),
        "going back keeps the choice"
    );
}

#[tokio::test]
async fn a_reread_keeps_a_choice_still_on_the_day_and_drops_one_that_is_gone() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    press(&mut screen, KeyCode::Char('J')).await;
    pass_completes(&mut screen, 2).await;
    assert_eq!(screen.choice.id, Some(STANDUP), "still on the day");
    let without = october().into_iter().filter(|e| e.id != STANDUP).collect();
    fake.set_events(without, false);
    pass_completes(&mut screen, 3).await;
    assert_eq!(screen.choice.id, None, "gone from the day");
    assert_eq!(screen.status.notice(), None, "without a notice");
}

#[tokio::test]
async fn the_inspector_reads_the_event_views_keys() {
    let mut screen = Setup::october().shown().await;
    press(&mut screen, KeyCode::Enter).await;
    let cursor = screen.nav.cursor;
    keys(&mut screen, &[KeyCode::Char('j'), KeyCode::Char('l')]).await;
    assert_eq!(screen.nav.cursor, cursor, "the grid's keys wait");
    assert!(screen.claims_key(key(KeyCode::Char('q'))), "q goes back");
    press(&mut screen, KeyCode::Char('?')).await;
    assert!(matches!(screen.modal, Some(Modal::Help(_))));
    let shown = render_lines(150, 40, |frame| screen.view(frame, &Theme::default())).join("\n");
    assert!(shown.contains(View::Event.title()), "{shown}");
    assert!(shown.contains("Back to the grid"), "{shown}");
    assert!(shown.contains("Quit Rail"), "{shown}");
    assert!(!shown.contains("Previous day"), "no grid keys: {shown}");
}

/// A guard, so it passed before the choice was built: before a calendar has synced there is no
/// day to choose from, and `J` and `Enter` do nothing.
#[test]
fn the_choice_keys_wait_for_the_grid() {
    let fake = Arc::new(FakeCalendar::default());
    let mut screen = CalendarScreen::new(calendar_ctx(fake), work_and_home());
    screen.start();
    for code in [KeyCode::Char('J'), KeyCode::Enter] {
        screen.update(Msg::Key(key(code)));
    }
    assert_eq!(screen.choice.id, None);
    assert!(!screen.choice.focused);
}

#[tokio::test]
async fn beside_the_grid_each_new_choice_is_read() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    resize(&mut screen, BESIDE_COLS).await;
    assert!(events_asked(&fake).is_empty(), "nothing chosen yet");
    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Char('J')]).await;
    assert_eq!(events_asked(&fake), [STANDUP, LUNCH]);
    assert_eq!(held(&screen), Some(LUNCH));
    keys(&mut screen, &[KeyCode::Tab, KeyCode::Tab]).await;
    assert_eq!(
        events_asked(&fake),
        [STANDUP, LUNCH],
        "focus alone reads nothing"
    );
}

/// A terminal sends no resize before the first key: the frame drawn gives the width.
#[tokio::test]
async fn the_frame_drawn_tells_whether_the_details_sit_beside() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    rows(&screen, BESIDE_COLS, ROWS);
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(events_asked(&fake), [STANDUP]);
}

#[tokio::test]
async fn at_narrow_widths_the_event_is_read_when_the_inspector_opens() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    resize(&mut screen, NARROW_COLS).await;
    press(&mut screen, KeyCode::Char('J')).await;
    assert!(events_asked(&fake).is_empty(), "the details are hidden");
    press(&mut screen, KeyCode::Enter).await;
    assert_eq!(events_asked(&fake), [STANDUP]);
    assert_eq!(held(&screen), Some(STANDUP));
    keys(&mut screen, &[KeyCode::Char('q'), KeyCode::Char('J')]).await;
    assert_eq!(events_asked(&fake), [STANDUP], "hidden again");
    assert_eq!(held(&screen), None, "a new choice drops the old details");
    press(&mut screen, KeyCode::Tab).await;
    assert_eq!(events_asked(&fake), [STANDUP, LUNCH]);
}

#[tokio::test]
async fn a_resize_that_puts_the_inspector_beside_reads_the_chosen_event() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    resize(&mut screen, NARROW_COLS).await;
    press(&mut screen, KeyCode::Char('J')).await;
    resize(&mut screen, BESIDE_COLS).await;
    assert_eq!(events_asked(&fake), [STANDUP]);
    resize(&mut screen, BESIDE_COLS + 1).await;
    assert_eq!(events_asked(&fake), [STANDUP], "read once");
}

#[tokio::test]
async fn a_hidden_calendar_reads_the_chosen_event_when_shown_again() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    resize(&mut screen, NARROW_COLS).await;
    press(&mut screen, KeyCode::Char('J')).await;
    screen.hidden();
    resize(&mut screen, BESIDE_COLS).await;
    assert!(events_asked(&fake).is_empty(), "hidden: nothing read");
    let effects = screen.showing();
    settle(&mut screen, effects).await;
    assert_eq!(events_asked(&fake), [STANDUP]);
}

#[tokio::test]
async fn an_answer_to_an_older_event_request_is_dropped() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    resize(&mut screen, BESIDE_COLS).await;
    fake.hold_reads();
    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Char('J')]).await;
    let [(first, STANDUP), (second, LUNCH)] = event_reads(&fake)[..] else {
        panic!("two reads: {:?}", event_reads(&fake));
    };
    screen.update(answer(first, STANDUP));
    assert_eq!(held(&screen), None, "the standup's answer is stale");
    screen.update(answer(second, LUNCH));
    assert_eq!(held(&screen), Some(LUNCH));
    screen.update(answer(first, STANDUP));
    assert_eq!(held(&screen), Some(LUNCH), "a late older answer too");
}

#[tokio::test]
async fn a_completed_pass_reads_the_chosen_event_again() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    resize(&mut screen, BESIDE_COLS).await;
    press(&mut screen, KeyCode::Char('J')).await;
    pass_completes(&mut screen, 1).await;
    assert_eq!(events_asked(&fake), [STANDUP], "no new pass");
    pass_completes(&mut screen, 2).await;
    assert_eq!(events_asked(&fake), [STANDUP, STANDUP]);
    assert_eq!(held(&screen), Some(STANDUP));
}

#[tokio::test]
async fn an_event_the_daemon_no_longer_has_clears_the_choice_without_a_notice() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    fake.missing_event();
    resize(&mut screen, BESIDE_COLS).await;
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(events_asked(&fake), [STANDUP]);
    assert_eq!(screen.choice.id, None);
    assert_eq!(screen.status.notice(), None);
}

#[tokio::test]
async fn a_failed_event_read_keeps_the_choice_and_says_so_in_the_bar() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    fake.fail_event("the store is busy");
    resize(&mut screen, BESIDE_COLS).await;
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(screen.choice.id, Some(STANDUP));
    assert!(screen.choice.detail.failed);
    assert_eq!(held(&screen), None);
    assert!(screen.status.notice_is_error());
    let notice = screen.status.notice().unwrap_or_default();
    assert!(notice.starts_with("Could not read the event: "), "{notice}");
}
