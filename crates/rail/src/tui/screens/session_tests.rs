//! The session's routing: `C` and the palette entry switch both ways, a modal, a waiting chord
//! and a text field keep `C`, no session ask leaves the session, a new keymap reaches the
//! calendar, and the calendar's `Ctrl-r` reaches the daemon through mail.

use crossterm::event::KeyCode;
use rail_core::paths::Paths;

use super::session::{Session, Shown};
use crate::tui::app::{Effect, Msg};
use crate::tui::data::FakeCall;
use crate::tui::keys::Action;
use crate::tui::screen::Screen;
use crate::tui::test_util::{ctrl, key, render_lines, session, settle};
use crate::tui::theme::Theme;

struct Fixture {
    _tmp: tempfile::TempDir,
    session: Session,
    fake: std::sync::Arc<crate::tui::data::FakeDaemon>,
}

/// The session started and settled: mail shown, the daemon's statuses read.
async fn started() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (mut session, fake, _) = session(&paths);
    let effects = session.start();
    settle(&mut session, effects).await;
    Fixture {
        _tmp: tmp,
        session,
        fake,
    }
}

/// Every effect a key gave, after the jobs it started have settled.
async fn press(f: &mut Fixture, code: KeyCode) -> Vec<String> {
    let effects = f.session.update(Msg::Key(key(code)));
    let names = effects.iter().map(|e| format!("{e:?}")).collect();
    settle(&mut f.session, effects).await;
    names
}

async fn type_text(f: &mut Fixture, text: &str) {
    for c in text.chars() {
        press(f, KeyCode::Char(c)).await;
    }
}

fn screen_text(session: &Session) -> String {
    render_lines(90, 24, |frame| session.view(frame, &Theme::default())).join("\n")
}

#[tokio::test]
async fn shift_c_switches_to_the_calendar_and_back() {
    let mut f = started().await;
    assert_eq!(f.session.shown(), Shown::Mail);
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Calendar);
    let text = screen_text(&f.session);
    assert!(text.contains("Calendar"), "{text}");
    assert!(text.contains("No account has the calendar on."), "{text}");
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Mail);
    assert!(screen_text(&f.session).contains("Rail"));
}

#[tokio::test]
async fn the_palette_entry_switches_both_ways() {
    let mut f = started().await;
    press(&mut f, KeyCode::Char(':')).await;
    type_text(&mut f, "Switch between mail").await;
    press(&mut f, KeyCode::Enter).await;
    assert_eq!(f.session.shown(), Shown::Calendar);
    press(&mut f, KeyCode::Char(':')).await;
    type_text(&mut f, "Switch between mail").await;
    press(&mut f, KeyCode::Enter).await;
    assert_eq!(f.session.shown(), Shown::Mail);
}

#[tokio::test]
async fn an_open_modal_keeps_shift_c_on_either_screen() {
    let mut f = started().await;
    press(&mut f, KeyCode::Char('?')).await;
    assert!(f.session.claims_key(key(KeyCode::Char('C'))));
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Mail, "help stays open over mail");
    press(&mut f, KeyCode::Esc).await;
    press(&mut f, KeyCode::Char('C')).await;
    press(&mut f, KeyCode::Char('?')).await;
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(
        f.session.shown(),
        Shown::Calendar,
        "help stays open over the calendar"
    );
}

/// The waiting `g` keeps `C` with mail, which drops a chord that leads nowhere and reads the
/// key alone (`Keymap::resolve`), as it does for `q`: so `g C` still switches.
#[tokio::test]
async fn a_waiting_chord_keeps_shift_c_with_the_shown_screen() {
    let mut f = started().await;
    press(&mut f, KeyCode::Char('g')).await;
    assert!(f.session.claims_key(key(KeyCode::Char('C'))));
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Calendar);
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Mail);
}

#[tokio::test]
async fn a_text_field_takes_shift_c_as_text() {
    let mut f = started().await;
    press(&mut f, KeyCode::Char('/')).await;
    assert!(f.session.captures_text());
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Mail);
    assert!(
        screen_text(&f.session).contains("/C"),
        "typed into the filter"
    );
}

#[tokio::test]
async fn no_session_ask_reaches_the_loop() {
    let mut f = started().await;
    let mut seen = press(&mut f, KeyCode::Char('C')).await;
    let effects = f.session.update(Msg::Key(ctrl('r')));
    seen.extend(effects.iter().map(|e| format!("{e:?}")));
    settle(&mut f.session, effects).await;
    seen.extend(press(&mut f, KeyCode::Char('C')).await);
    assert!(!seen.iter().any(|e| e.starts_with("Session")), "{seen:?}");
}

#[tokio::test]
async fn a_new_keymap_reaches_the_calendar() {
    let mut f = started().await;
    press(&mut f, KeyCode::Char(':')).await;
    type_text(&mut f, "keymap").await;
    press(&mut f, KeyCode::Enter).await;
    type_text(&mut f, "vim").await;
    let effects = f.session.update(Msg::Key(key(KeyCode::Enter)));
    settle(&mut f.session, effects).await;
    assert_eq!(f.session.calendar().keymap().label(Action::GlobalUndo), "u");
}

#[tokio::test]
async fn the_calendars_refresh_reaches_the_daemon() {
    let mut f = started().await;
    press(&mut f, KeyCode::Char('C')).await;
    f.fake.calls.lock().unwrap().clear();
    let effects = f.session.update(Msg::Key(ctrl('r')));
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::CancelAll)),
        "{effects:?}"
    );
    settle(&mut f.session, effects).await;
    let calls = f.fake.calls.lock().unwrap().clone();
    assert!(calls.contains(&FakeCall::Refresh), "{calls:?}");
}

#[tokio::test]
async fn the_calendar_returns_no_cancel_all_while_turning_a_calendar_on() {
    let mut f = started().await;
    let mut seen = press(&mut f, KeyCode::Char('C')).await;
    seen.extend(press(&mut f, KeyCode::Char(':')).await);
    for c in "calendar-on home".chars() {
        seen.extend(press(&mut f, KeyCode::Char(c)).await);
    }
    seen.extend(press(&mut f, KeyCode::Enter).await);
    let text = screen_text(&f.session);
    assert!(text.contains("Calendar on for home"), "{text}");
    assert!(!seen.iter().any(|e| e == "CancelAll"), "{seen:?}");
}
