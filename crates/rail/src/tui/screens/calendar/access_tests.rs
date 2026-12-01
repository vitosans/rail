//! Turning an account's calendar on and off from the calendar's palette, against a scripted
//! daemon: the sign-in box and its outcome, a sign-in that cannot begin or fails, `Esc`
//! cancelling it, `c` copying its address, and the off question's yes and no.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::config::Icons;
use rail_core::ops::{
    AccountSyncStatus, BeginResponse, CalendarSyncStatus, OpError, PendingId, PendingKind,
    PendingState, SyncPhase, WaitResponse,
};

use super::{CalendarContext, CalendarScreen};
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::data::{CalendarEvent, DaemonEvent, FakeCalendar, FakeCalendarCall};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::{
    NOW, calendar_ctx, key, render_lines, settle, snapshot, status, work_and_home,
};
use crate::tui::theme::Theme;

const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];
const ICONS: [(Icons, &str); 2] = [(Icons::Unicode, "unicode"), (Icons::Ascii, "ascii")];
const URL: &str = "https://accounts.example.com/o/oauth2/auth?client_id=rail&scope=calendar";

/// Work's calendar on and synced; home's off.
fn screen(icons: Icons) -> (CalendarScreen, Arc<FakeCalendar>) {
    let fake = Arc::new(FakeCalendar::default());
    let ctx = CalendarContext {
        icons,
        ..calendar_ctx(fake.clone())
    };
    let mut screen = CalendarScreen::new(ctx, work_and_home());
    let work = AccountSyncStatus {
        calendar: Some(CalendarSyncStatus {
            last_success_at: Some(NOW - 60),
            ..CalendarSyncStatus::default()
        }),
        ..status("work", "w@example.com", SyncPhase::Idle)
    };
    let home = status("home", "h@example.com", SyncPhase::Idle);
    screen.daemon(&DaemonEvent::Connected(vec![work, home]));
    (screen, fake)
}

fn begun(opened: bool) -> BeginResponse {
    BeginResponse {
        id: PendingId("p1".into()),
        kind: PendingKind::Login,
        url: URL.into(),
        opened,
    }
}

fn finished(state: PendingState) -> WaitResponse {
    WaitResponse {
        id: PendingId("p1".into()),
        kind: PendingKind::Login,
        state,
    }
}

async fn press(screen: &mut CalendarScreen, code: KeyCode) -> Vec<Effect> {
    let effects = screen.update(Msg::Key(key(code)));
    let kept: Vec<Effect> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Copy(text) => Some(Effect::Copy(text.clone())),
            Effect::CancelAll => Some(Effect::CancelAll),
            _ => None,
        })
        .collect();
    settle(screen, effects).await;
    kept
}

async fn run_palette(screen: &mut CalendarScreen, entry: &str) {
    press(screen, KeyCode::Char(':')).await;
    for c in entry.chars() {
        press(screen, KeyCode::Char(c)).await;
    }
    press(screen, KeyCode::Enter).await;
}

/// The sign-in box open for home, its wait not started.
fn signing_in(screen: &mut CalendarScreen) {
    screen.update(Msg::Task(TaskResult::Calendar(CalendarEvent::Begun {
        account: "home".into(),
        result: Ok(begun(true)),
    })));
}

fn calls(fake: &FakeCalendar) -> Vec<FakeCalendarCall> {
    fake.calls.lock().unwrap().clone()
}

fn text(screen: &CalendarScreen) -> String {
    render_lines(90, 24, |frame| screen.view(frame, &Theme::default())).join("\n")
}

#[tokio::test]
async fn the_palette_offers_on_for_an_account_without_and_off_for_one_with() {
    let (mut screen, _) = screen(Icons::Unicode);
    press(&mut screen, KeyCode::Char(':')).await;
    // The grid's actions come first in the palette, so the filter brings the commands up. It
    // matches the commands' ids (`calendar-on`, `calendar-off`), which their search holds.
    for c in "calendar-o".chars() {
        press(&mut screen, KeyCode::Char(c)).await;
    }
    let shown = render_lines(150, 40, |frame| screen.view(frame, &Theme::default())).join("\n");
    assert!(shown.contains("Turn the calendar off for work"), "{shown}");
    assert!(shown.contains("Turn the calendar on for home"), "{shown}");
    assert!(!shown.contains("Turn the calendar on for work"), "{shown}");
}

#[tokio::test]
async fn typing_the_words_shown_finds_the_calendar_on_and_off_entries() {
    let (mut screen, _) = screen(Icons::Unicode);
    press(&mut screen, KeyCode::Char(':')).await;
    for c in "turn the calendar".chars() {
        press(&mut screen, KeyCode::Char(c)).await;
    }
    let shown = render_lines(150, 40, |frame| screen.view(frame, &Theme::default())).join("\n");
    assert!(shown.contains("Turn the calendar off for work"), "{shown}");
    assert!(shown.contains("Turn the calendar on for home"), "{shown}");
}

#[tokio::test]
async fn turning_the_calendar_on_signs_in_waits_and_says_so() {
    let (mut screen, fake) = screen(Icons::Unicode);
    run_palette(&mut screen, "calendar-on home").await;
    assert_eq!(
        calls(&fake),
        [
            FakeCalendarCall::EnableBegin {
                account: "home".into()
            },
            FakeCalendarCall::Wait {
                id: PendingId("p1".into())
            },
        ]
    );
    assert!(screen.sign_in.is_none(), "the outcome closed the box");
    assert!(
        text(&screen).contains("Calendar on for home; its calendars appear after the next sync."),
        "{}",
        text(&screen)
    );
}

#[tokio::test]
async fn a_sign_in_that_cannot_begin_says_why_and_opens_no_box() {
    let (mut screen, fake) = screen(Icons::Unicode);
    *fake.begin.lock().unwrap() = Some(Err(OpError::internal("no such account")));
    run_palette(&mut screen, "calendar-on home").await;
    assert!(screen.sign_in.is_none());
    assert!(
        text(&screen).contains("no such account"),
        "{}",
        text(&screen)
    );
    assert_eq!(calls(&fake).len(), 1, "no wait after a failed begin");
}

#[tokio::test]
async fn a_failed_sign_in_closes_the_box_with_its_error() {
    let (mut screen, fake) = screen(Icons::Unicode);
    let error = OpError::internal("the browser said no");
    *fake.finish.lock().unwrap() = Some(Ok(finished(PendingState::Failed { error })));
    run_palette(&mut screen, "calendar-on home").await;
    assert!(screen.sign_in.is_none());
    assert!(
        text(&screen).contains("the browser said no"),
        "{}",
        text(&screen)
    );
}

#[tokio::test]
async fn esc_cancels_the_sign_in_and_closes_the_box() {
    let (mut screen, fake) = screen(Icons::Unicode);
    signing_in(&mut screen);
    assert!(screen.sign_in.is_some());
    press(&mut screen, KeyCode::Esc).await;
    assert!(screen.sign_in.is_none());
    assert_eq!(
        calls(&fake),
        [FakeCalendarCall::Cancel {
            id: PendingId("p1".into())
        }]
    );
    screen.update(Msg::Task(TaskResult::Calendar(CalendarEvent::Waited {
        account: "home".into(),
        result: Ok(finished(PendingState::Cancelled)),
    })));
    assert!(
        text(&screen).contains("Sign-in cancelled."),
        "{}",
        text(&screen)
    );
}

#[tokio::test]
async fn the_sign_in_box_takes_every_key_and_c_copies_the_address() {
    let (mut screen, _) = screen(Icons::Unicode);
    signing_in(&mut screen);
    for c in ['C', 'q', 'z', ':'] {
        assert!(screen.claims_key(key(KeyCode::Char(c))), "{c}");
    }
    let effects = screen.update(Msg::Key(key(KeyCode::Char('C'))));
    assert!(
        effects.is_empty(),
        "no switch while signing in: {effects:?}"
    );
    let copied = press(&mut screen, KeyCode::Char('c')).await;
    assert!(matches!(copied.as_slice(), [Effect::Copy(url)] if url == URL));
    assert!(screen.sign_in.is_some(), "copying keeps the box");
}

#[tokio::test]
async fn turning_off_asks_first_and_yes_disables() {
    let (mut screen, fake) = screen(Icons::Unicode);
    run_palette(&mut screen, "calendar-off work").await;
    let Some(Modal::Confirm(confirm)) = &screen.modal else {
        panic!("a question");
    };
    assert_eq!(
        confirm.lines(),
        ["Its stored calendars and events leave Rail; your notes stay."]
    );
    press(&mut screen, KeyCode::Char('y')).await;
    assert_eq!(
        calls(&fake),
        [FakeCalendarCall::Disable {
            account: "work".into()
        }]
    );
    assert!(
        text(&screen).contains("Calendar off for work."),
        "{}",
        text(&screen)
    );
}

#[tokio::test]
async fn no_keeps_the_calendar_on() {
    let (mut screen, fake) = screen(Icons::Unicode);
    run_palette(&mut screen, "calendar-off work").await;
    press(&mut screen, KeyCode::Char('n')).await;
    assert!(screen.modal.is_none());
    assert_eq!(calls(&fake), Vec::<FakeCalendarCall>::new());
}

#[tokio::test]
async fn a_failed_disable_says_why() {
    let (mut screen, fake) = screen(Icons::Unicode);
    *fake.disable.lock().unwrap() = Some(Err(OpError::internal("the store is locked")));
    run_palette(&mut screen, "calendar-off work").await;
    press(&mut screen, KeyCode::Char('y')).await;
    assert!(
        text(&screen).contains("the store is locked"),
        "{}",
        text(&screen)
    );
}

#[test]
fn the_sign_in_box_and_the_off_question_in_both_glyph_sets_at_both_sizes() {
    for (icons, set) in ICONS {
        let (mut signing, _) = screen(icons);
        signing.update(Msg::Task(TaskResult::Calendar(CalendarEvent::Begun {
            account: "home".into(),
            result: Ok(begun(false)),
        })));
        let (mut asking, _) = screen(icons);
        asking.run_palette(crate::tui::modals::Target::CalendarOff {
            account: "work".into(),
        });
        for (width, height) in SIZES {
            insta::assert_snapshot!(
                format!("calendar_sign_in_{set}_{width}x{height}"),
                snapshot(width, height, |f| signing.view(f, &Theme::default()))
            );
            insta::assert_snapshot!(
                format!("calendar_disable_confirm_{set}_{width}x{height}"),
                snapshot(width, height, |f| asking.view(f, &Theme::default()))
            );
        }
    }
}

#[test]
fn the_sign_in_box_draws_at_sizes_too_small_for_it() {
    let (mut screen, _) = screen(Icons::Unicode);
    signing_in(&mut screen);
    for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (0, 0)] {
        render_lines(width, height, |frame| screen.view(frame, &Theme::default()));
    }
}

#[test]
fn the_sign_in_box_names_the_account_and_where_to_sign_in() {
    let (mut screen, _) = screen(Icons::Unicode);
    signing_in(&mut screen);
    let shown = text(&screen);
    assert!(
        shown.contains("Sign in as h@example.com in the browser that opened."),
        "{shown}"
    );
    assert!(
        shown.contains("If none opened, open this address:"),
        "{shown}"
    );
    assert!(shown.contains("c copy address · Esc cancel"), "{shown}");
}
