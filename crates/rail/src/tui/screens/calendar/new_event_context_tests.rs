//! `n` in its surroundings: before `calendar.list` has answered or after it gave nothing, with
//! keys bound elsewhere, in another zone, on a Microsoft 365 account named by its label, with
//! the account's own address as the guest, and under a sign-in that begins over the box.

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::KeyCode;
use jiff::tz::TimeZone;
use rail_core::config::AccountKind;
use rail_core::ops::{BeginResponse, CalendarInfo, EventTimes, PendingId, PendingKind};
use rail_core::paths::Paths;

use super::CalendarScreen;
use super::details_mark_tests::keymap_from;
use super::fixtures::{Answers, Setup, WIDE, at, calendar, october, press, rows, statuses};
use super::inspector_fixtures::{beside, inspector};
use super::new_event_tests::{Flow, HINT, NO_CALENDAR, Requests, TYPED, flow, flow_with, work};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::clock::Clock;
use crate::tui::data::{CalendarEvent, DaemonEvent, FakeCalendar, FakeRead};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::NOTICE_TICKS;
use crate::tui::screens::mail::{AccountEntry, UNDO_TICKS};
use crate::tui::test_util::{Editor, NOW, calendar_ctx_in, key, settle, work_and_home};
use crate::tui::text::wrap;

const UNREAD: &str = "Rail is still reading your calendars; try again in a moment.";
const LOS_ANGELES: &str = "America/Los_Angeles";
/// The columns the review box wraps its words in.
const BOX_COLS: usize = 70;

/// How many `calendar.list` reads the screen has sent.
fn list_reads(flow: &Flow) -> usize {
    let reads = flow.fake.reads.lock().unwrap();
    let is_list = |read: &&FakeRead| matches!(read, FakeRead::List { .. });
    reads.iter().filter(is_list).count()
}

/// The October screen with `calendars` listed, a Microsoft 365 account `o365` labelled
/// `Office` beside work and home, and its files under a new directory.
async fn with_office(calendars: Vec<CalendarInfo>) -> Flow {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeCalendar::default());
    fake.set_events(october(), false);
    fake.set_calendars(calendars);
    let office = AccountEntry {
        name: "o365".into(),
        label: "Office".into(),
        address: "o@example.com".into(),
        kind: AccountKind::M365,
        color: None,
    };
    let accounts = work_and_home().into_iter().chain([office]).collect();
    let ctx = calendar_ctx_in(Paths::all_in(tmp.path()), fake.clone());
    let mut screen = CalendarScreen::new(ctx, accounts);
    screen.daemon(&DaemonEvent::Connected(statuses()));
    let effects = screen.start();
    settle(&mut screen, effects).await;
    let dir = screen.ctx.paths.events_dir();
    Flow {
        _tmp: tmp,
        screen,
        fake,
        editor: Editor::default(),
        dir,
    }
}

fn office_calendar() -> CalendarInfo {
    calendar(3, "o365", None, WIDE)
}

#[tokio::test]
async fn n_while_the_calendars_are_read_says_so_and_writes_no_file() {
    let mut flow = flow_with(Setup {
        calendars: vec![work(None)],
        answers: Answers::Held,
        ..Setup::october()
    })
    .await;
    let seen = flow.editor_writes(TYPED, 0);
    let lists = list_reads(&flow);

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(UNREAD));
    assert!(seen.lock().unwrap().is_empty(), "no editor");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert_eq!(list_reads(&flow), lists, "the list asked for is still out");
}

#[tokio::test]
async fn n_after_the_first_list_failed_says_so_and_asks_for_the_list_again() {
    let mut flow = flow_with(Setup {
        calendars: vec![work(None)],
        answers: Answers::Failed("the store is busy"),
        ..Setup::october()
    })
    .await;
    let lists = list_reads(&flow);
    assert_eq!(lists, 1);

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('n'))));

    assert_eq!(flow.notice(), Some(UNREAD));
    settle(&mut flow.screen, effects).await;
    assert_eq!(list_reads(&flow), lists + 1);
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

/// A list that answered with no calendar is read: `n` says none takes new events and asks for
/// nothing.
#[tokio::test]
async fn n_after_an_empty_list_says_no_calendar_takes_events_and_asks_nothing() {
    let mut flow = flow(Vec::new()).await;
    let lists = list_reads(&flow);

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(NO_CALENDAR));
    assert_eq!(list_reads(&flow), lists, "no list asked for again");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

/// `[keys] "calendar.new" = "a"` and `"calendar.note" = "N"`: the empty day says so, in the Day
/// view and the inspector.
#[tokio::test]
async fn an_empty_day_names_the_key_calendar_new_has() {
    let keymap = Arc::new(keymap_from(
        "[keys]\n\"calendar.new\" = \"a\"\n\"calendar.note\" = \"N\"\n",
    ));
    let mut day = Setup::october().shown().await;
    day.set_keymap(keymap.clone());
    let (mut beside_grid, _) = beside(Setup::october()).await;
    beside_grid.set_keymap(keymap);

    for code in [KeyCode::Char('l'), KeyCode::Char('d')] {
        press(&mut day, code).await;
    }
    press(&mut beside_grid, KeyCode::Char('l')).await;

    let words = "No events. a adds one.";
    let shown = rows(&day, 90, 24);
    let said = |row: &String| row.trim_end() == words;
    assert!(shown.iter().any(said), "{shown:#?}");
    let listed = inspector(&beside_grid);
    assert_eq!(listed.get(1).map(String::as_str), Some(words));
}

/// `[keys] "global.undo" = "U"`: the added notice names it.
#[tokio::test]
async fn the_added_notice_names_the_key_undo_has() {
    let mut flow = flow(vec![work(None)]).await;
    let keymap = keymap_from("[keys]\n\"global.undo\" = \"U\"\n");
    flow.screen.set_keymap(Arc::new(keymap));
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;

    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.notice(), Some("added \"Budget sync\" · U undoes"));
}

/// The added notice lasts as long as `z` can take the event back, past a plain notice's life.
#[tokio::test]
async fn the_added_notice_lasts_as_long_as_undo_does() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    flow.press(KeyCode::Char('y')).await;

    for _ in 0..NOTICE_TICKS {
        flow.screen.update(Msg::Tick);
    }
    assert_eq!(flow.notice(), Some("added \"Budget sync\" · z undoes"));
    for _ in NOTICE_TICKS..UNDO_TICKS {
        flow.screen.update(Msg::Tick);
    }
    assert_eq!(flow.notice(), None);
}

#[tokio::test]
async fn in_another_zone_the_new_event_is_read_in_it() {
    let zone = TimeZone::get(LOS_ANGELES).unwrap();
    let mut flow = flow_with(Setup {
        clock: Clock::fixed(NOW, zone),
        calendars: vec![work(None)],
        ..Setup::october()
    })
    .await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;

    flow.press(KeyCode::Char('y')).await;

    let requests = flow.fake.create_requests();
    let [request] = requests.as_slice() else {
        panic!("{requests:?}");
    };
    assert_eq!(request.zone, LOS_ANGELES);
    let times = EventTimes::Timed {
        starts_at: at(LOS_ANGELES, "2025-10-10T13:00"),
        ends_at: at(LOS_ANGELES, "2025-10-10T13:30"),
    };
    assert_eq!(request.draft.times, times);
}

#[tokio::test]
async fn the_picker_names_an_account_by_its_label() {
    let mut flow = with_office(vec![work(None), office_calendar()]).await;

    flow.press(KeyCode::Char('n')).await;

    let shown = flow.shown();
    assert!(shown.contains("o365 calendar · Office"), "{shown}");
}

#[tokio::test]
async fn meet_on_a_microsoft_365_calendar_gets_its_words() {
    let mut flow = with_office(vec![office_calendar()]).await;
    flow.editor_writes(TYPED.replace("Repeat: no", "Meeting: meet\nRepeat: no"), 0);

    flow.press(KeyCode::Char('n')).await;

    let refusal =
        "meet is for Google calendars; o365 calendar (o365) is Microsoft 365, so use teams.";
    let shown = flow.shown();
    for row in wrap(refusal, BOX_COLS) {
        assert!(shown.contains(&row), "{row}: {shown}");
    }
}

#[tokio::test]
async fn the_accounts_own_address_as_the_only_guest_gets_no_invitation_note() {
    let mut flow = flow(vec![work(None)]).await;
    let own = TYPED.replace("sam@example.com", "w@example.com");
    flow.editor_writes(own, 0);

    flow.press(KeyCode::Char('n')).await;

    let shown = flow.shown();
    assert!(shown.contains("Title: Budget sync"), "no box: {shown}");
    assert!(!shown.contains("Saving emails an invitation"), "{shown}");
}

/// A sign-in asked for before `n` begins once the box is open: its box is drawn over the
/// review box and takes the keys first, so `y` saves nothing.
#[tokio::test]
async fn a_sign_in_begun_over_the_box_is_drawn_on_top_and_takes_the_keys() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    assert!(flow.shown().contains(HINT), "no box: {}", flow.shown());

    let begun = BeginResponse {
        id: PendingId("p1".into()),
        kind: PendingKind::Login,
        url: "https://accounts.example.com/sign-in".into(),
        opened: true,
    };
    let account = "home".into();
    let event = CalendarEvent::Begun {
        account,
        result: Ok(begun),
    };
    flow.screen.update(Msg::Task(TaskResult::Calendar(event)));

    let shown = flow.shown();
    let asks = "Sign in as h@example.com in the browser that opened.";
    assert!(shown.contains(asks), "{shown}");
    assert!(shown.contains("c copy address · Esc cancel"), "{shown}");
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(flow.fake.create_requests(), Requests::new());
}
