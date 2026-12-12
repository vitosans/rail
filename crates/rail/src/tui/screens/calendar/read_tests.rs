//! The grid's reads against the scripted daemon: what the first showing reads, a read per
//! range change and none within a range, a stale answer dropped, a pass or a change in the
//! changes waiting to be sent re-reading when shown and marking stale when hidden, the failure,
//! truncated and empty answers, a zone with no IANA name reading nothing, and no read without a
//! grid (any other `Body`, a lost daemon) until the grid comes.

use std::sync::Arc;

use crossterm::event::KeyCode;
use jiff::civil::{Date, date};
use jiff::tz::{Offset, TimeZone};
use rail_core::ops::{
    AccountSyncStatus, CalendarEventsResponse, CalendarQueueDepth, CalendarSyncStatus, OpError,
    SyncPhase,
};

use super::CalendarScreen;
use super::fixtures::all_day;
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::clock::Clock;
use crate::tui::data::{CalendarEvent, DaemonEvent, FakeCalendar, FakeRead};
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, calendar_ctx, key, settle, status, work_and_home};

/// The test clock's month as the grid shows it: Monday 29 September to Sunday 2 November,
/// the end the Monday after. November's five weeks end on Sunday 30 November.
const OCTOBER: (Date, Date) = (date(2025, 9, 29), date(2025, 11, 3));
const NOVEMBER: (Date, Date) = (date(2025, 10, 27), date(2025, 12, 1));
const DECEMBER: (Date, Date) = (date(2025, 12, 1), date(2026, 1, 5));

/// Work's calendar synced, `passes` passes in; home's off.
fn statuses(passes: u64) -> Vec<AccountSyncStatus> {
    vec![
        AccountSyncStatus {
            calendar: Some(CalendarSyncStatus {
                calendars: 1,
                passes_completed: passes,
                last_success_at: Some(NOW - 60),
                ..CalendarSyncStatus::default()
            }),
            ..status("work", "w@example.com", SyncPhase::Idle)
        },
        status("home", "h@example.com", SyncPhase::Idle),
    ]
}

/// Work's calendar on with one pass in but none synced yet; home's off.
fn first_sync() -> Vec<AccountSyncStatus> {
    vec![
        AccountSyncStatus {
            calendar: Some(CalendarSyncStatus {
                calendars: 1,
                passes_completed: 1,
                ..CalendarSyncStatus::default()
            }),
            ..status("work", "w@example.com", SyncPhase::Idle)
        },
        status("home", "h@example.com", SyncPhase::Idle),
    ]
}

/// A screen with no statuses yet, not shown.
fn bare() -> (CalendarScreen, Arc<FakeCalendar>) {
    let fake = Arc::new(FakeCalendar::default());
    let screen = CalendarScreen::new(calendar_ctx(fake.clone()), work_and_home());
    (screen, fake)
}

async fn daemon(screen: &mut CalendarScreen, event: DaemonEvent) {
    let effects = screen.daemon(&event);
    settle(screen, effects).await;
}

/// A screen the daemon has sent one pass to, not shown yet.
fn screen() -> (CalendarScreen, Arc<FakeCalendar>) {
    let fake = Arc::new(FakeCalendar::default());
    let mut screen = CalendarScreen::new(calendar_ctx(fake.clone()), work_and_home());
    screen.daemon(&DaemonEvent::Connected(statuses(1)));
    (screen, fake)
}

fn events_read(id: u64, range: (Date, Date)) -> FakeRead {
    FakeRead::Events {
        id,
        range,
        time_zone: "UTC".into(),
    }
}

fn reads(fake: &FakeCalendar) -> Vec<FakeRead> {
    fake.reads.lock().unwrap().clone()
}

async fn press(screen: &mut CalendarScreen, code: KeyCode) {
    let effects = screen.update(Msg::Key(key(code)));
    settle(screen, effects).await;
}

async fn passes(screen: &mut CalendarScreen, passes: u64) {
    let status = statuses(passes).remove(0);
    let effects = screen.daemon(&DaemonEvent::Progress(Box::new(status)));
    settle(screen, effects).await;
}

#[tokio::test]
async fn the_first_showing_reads_the_calendars_and_the_shown_month() {
    let (mut screen, fake) = screen();
    assert_eq!(reads(&fake), [], "nothing is read before the first showing");
    let effects = screen.start();
    settle(&mut screen, effects).await;
    assert_eq!(
        reads(&fake),
        [FakeRead::List { id: 1 }, events_read(2, OCTOBER)]
    );
}

#[tokio::test]
async fn each_step_to_another_month_or_week_reads_once_and_a_step_inside_reads_nothing() {
    let (mut screen, fake) = screen();
    let effects = screen.start();
    settle(&mut screen, effects).await;
    press(&mut screen, KeyCode::Char('l')).await;
    press(&mut screen, KeyCode::Char('j')).await;
    assert_eq!(reads(&fake).len(), 2, "still October: {:?}", reads(&fake));
    press(&mut screen, KeyCode::PageDown).await;
    press(&mut screen, KeyCode::PageDown).await;
    press(&mut screen, KeyCode::Char('w')).await;
    let week = (date(2025, 12, 15), date(2025, 12, 22));
    assert_eq!(
        reads(&fake)[2..],
        [
            events_read(3, NOVEMBER),
            events_read(4, DECEMBER),
            events_read(5, week)
        ]
    );
}

#[tokio::test]
async fn an_answer_to_an_older_request_is_dropped() {
    let (mut screen, fake) = screen();
    fake.hold_reads();
    let effects = screen.start();
    settle(&mut screen, effects).await;
    press(&mut screen, KeyCode::PageDown).await;
    assert_eq!(
        reads(&fake)[1..],
        [events_read(2, OCTOBER), events_read(3, NOVEMBER)]
    );
    let answer = |id, range, summary| {
        let events = vec![all_day(id, "2025-10-30", "2025-10-31", summary)];
        let response = CalendarEventsResponse {
            events,
            truncated: false,
        };
        Msg::Task(TaskResult::Calendar(CalendarEvent::Events {
            id: u64::try_from(id).unwrap(),
            range,
            result: Ok(response),
        }))
    };
    screen.update(answer(2, OCTOBER, "October's"));
    assert!(
        screen.drawn_events().is_empty(),
        "October's answer is stale"
    );
    assert_eq!(screen.read_note(), Some("reading…"));
    screen.update(answer(3, NOVEMBER, "November's"));
    assert_eq!(screen.drawn_events().len(), 1);
    assert_eq!(screen.read_note(), None);
    screen.update(answer(2, OCTOBER, "October's"));
    let drawn = screen.drawn_events();
    assert_eq!(
        drawn[0].summary.get(),
        "November's",
        "a late older answer too"
    );
}

#[tokio::test]
async fn a_pass_reads_again_when_shown_and_on_the_next_showing_when_hidden() {
    let (mut screen, fake) = screen();
    let effects = screen.start();
    settle(&mut screen, effects).await;
    passes(&mut screen, 1).await;
    assert_eq!(reads(&fake).len(), 2, "no new pass");
    passes(&mut screen, 2).await;
    assert_eq!(
        reads(&fake)[2..],
        [FakeRead::List { id: 3 }, events_read(4, OCTOBER)]
    );
    screen.hidden();
    passes(&mut screen, 3).await;
    assert_eq!(reads(&fake).len(), 4, "hidden: marked stale only");
    let effects = screen.showing();
    settle(&mut screen, effects).await;
    assert_eq!(
        reads(&fake)[4..],
        [FakeRead::List { id: 5 }, events_read(6, OCTOBER)]
    );
    screen.hidden();
    assert!(screen.showing().is_empty(), "nothing new while hidden");
}

/// Work's status with `passes` passes in and `queued` changes waiting to be sent.
async fn queued(screen: &mut CalendarScreen, passes: u64, queued: u64) {
    let mut status = statuses(passes).remove(0);
    if let Some(calendar) = status.calendar.as_mut() {
        calendar.writes = CalendarQueueDepth {
            queued,
            ..CalendarQueueDepth::default()
        };
    }
    let effects = screen.daemon(&DaemonEvent::Progress(Box::new(status)));
    settle(screen, effects).await;
}

fn events_reads(fake: &FakeCalendar) -> usize {
    let reads = reads(fake);
    reads
        .iter()
        .filter(|r| matches!(r, FakeRead::Events { .. }))
        .count()
}

#[tokio::test]
async fn a_change_in_the_waiting_changes_reads_again_once_and_hidden_on_the_next_showing() {
    let (mut screen, fake) = screen();
    let effects = screen.start();
    settle(&mut screen, effects).await;
    queued(&mut screen, 1, 1).await;
    assert_eq!(events_reads(&fake), 2, "a change waiting reads again");
    queued(&mut screen, 1, 1).await;
    assert_eq!(events_reads(&fake), 2, "unchanged: no read");
    queued(&mut screen, 2, 0).await;
    assert_eq!(
        events_reads(&fake),
        3,
        "a pass and a change together read once"
    );
    screen.hidden();
    queued(&mut screen, 2, 1).await;
    assert_eq!(events_reads(&fake), 3, "hidden: marked stale only");
    let effects = screen.showing();
    settle(&mut screen, effects).await;
    assert_eq!(events_reads(&fake), 4, "the next showing reads once");
    assert!(screen.showing().is_empty());
}

#[tokio::test]
async fn showing_reads_nothing_without_a_grid_and_the_statuses_bringing_one_read() {
    let (mut loading, fake) = bare();
    let effects = loading.start();
    settle(&mut loading, effects).await;
    assert_eq!(reads(&fake), [], "Loading");
    daemon(&mut loading, DaemonEvent::Connected(statuses(1))).await;
    assert_eq!(
        reads(&fake),
        [FakeRead::List { id: 1 }, events_read(2, OCTOBER)]
    );
    let (mut none_on, fake) = bare();
    let off = vec![
        status("work", "w@example.com", SyncPhase::Idle),
        status("home", "h@example.com", SyncPhase::Idle),
    ];
    daemon(&mut none_on, DaemonEvent::Connected(off)).await;
    let effects = none_on.start();
    settle(&mut none_on, effects).await;
    assert_eq!(reads(&fake), [], "no calendar on");
}

#[tokio::test]
async fn the_first_sync_completing_reads_once() {
    let (mut screen, fake) = bare();
    daemon(&mut screen, DaemonEvent::Connected(first_sync())).await;
    let effects = screen.start();
    settle(&mut screen, effects).await;
    assert_eq!(reads(&fake), [], "waiting for the first sync");
    passes(&mut screen, 1).await;
    assert_eq!(
        reads(&fake),
        [FakeRead::List { id: 1 }, events_read(2, OCTOBER)],
        "synced, with no new pass"
    );
    passes(&mut screen, 1).await;
    assert_eq!(reads(&fake).len(), 2, "once: {:?}", reads(&fake));
}

#[tokio::test]
async fn nothing_is_read_while_the_daemon_is_lost_and_its_return_reads() {
    let (mut screen, fake) = screen();
    let effects = screen.start();
    settle(&mut screen, effects).await;
    daemon(&mut screen, DaemonEvent::Lost(OpError::internal("gone"))).await;
    press(&mut screen, KeyCode::PageDown).await;
    assert_eq!(reads(&fake).len(), 2, "lost: {:?}", reads(&fake));
    daemon(&mut screen, DaemonEvent::Connected(statuses(1))).await;
    assert_eq!(
        reads(&fake)[2..],
        [FakeRead::List { id: 3 }, events_read(4, NOVEMBER)]
    );
}

#[test]
fn a_resize_reads_nothing() {
    let (mut screen, _) = screen();
    screen.start();
    let effects = screen.update(Msg::Resize(200, 60));
    assert!(effects.is_empty(), "{effects:?}");
}

#[test]
fn a_zone_without_an_iana_name_reads_nothing() {
    let fake = Arc::new(FakeCalendar::default());
    let mut ctx = calendar_ctx(fake);
    let offset = Offset::from_hours(2).unwrap();
    ctx.clock = Clock::fixed(NOW, TimeZone::fixed(offset));
    let mut screen = CalendarScreen::new(ctx, work_and_home());
    screen.daemon(&DaemonEvent::Connected(statuses(1)));
    assert_eq!(screen.zone_name(), None);
    let effects: Vec<Effect> = screen.start();
    assert!(effects.is_empty(), "{effects:?}");
}

#[tokio::test]
async fn a_failed_read_keeps_the_same_ranges_events_and_leaves_a_new_range_empty() {
    let (mut screen, fake) = screen();
    fake.set_events(
        vec![all_day(1, "2025-10-10", "2025-10-11", "Offsite")],
        false,
    );
    let effects = screen.start();
    settle(&mut screen, effects).await;
    assert_eq!(screen.drawn_events().len(), 1);
    fake.fail_reads("the store is busy");
    passes(&mut screen, 2).await;
    assert_eq!(screen.drawn_events().len(), 1, "October keeps its events");
    assert_eq!(screen.read_note(), Some("not read"));
    let notice = screen.status.notice().map(str::to_string);
    assert_eq!(
        notice.as_deref(),
        Some("Could not read the calendar: the store is busy")
    );
    assert!(screen.status.notice_is_error());
    press(&mut screen, KeyCode::PageDown).await;
    assert!(screen.drawn_events().is_empty(), "November stays empty");
    assert_eq!(screen.read_note(), Some("not read"));
}

#[tokio::test]
async fn a_truncated_answer_says_how_many_came_and_an_empty_range_says_no_events() {
    let (mut screen, fake) = screen();
    let two = vec![
        all_day(1, "2025-10-10", "2025-10-11", "Offsite"),
        all_day(2, "2025-10-11", "2025-10-12", "Offsite"),
    ];
    fake.set_events(two, true);
    let effects = screen.start();
    settle(&mut screen, effects).await;
    assert_eq!(screen.status.notice(), Some("Showing the first 2 events"));
    assert!(!screen.status.notice_is_error());
    fake.set_events(Vec::new(), false);
    press(&mut screen, KeyCode::PageDown).await;
    assert_eq!(screen.read_note(), Some("no events"));
}
