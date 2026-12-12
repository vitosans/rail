//! The session's routing: `C` and the palette entry switch both ways, a modal, a waiting chord
//! and a text field keep `C`, no session ask leaves the session, a new keymap reaches the
//! calendar, the calendar's `Ctrl-r` reaches the daemon through mail, a calendar pass while
//! mail is shown is read on the calendar's next showing, the calendar keeps its view and cursor
//! while mail is shown, mail's `:field-keys` reaches the calendar's fields at its next showing,
//! the calendar's go-to prompt takes the view, switch and quit keys as text, `q` in the
//! calendar's inspector goes back to the grid while `q` in the grid quits, mail's `z` and the
//! calendar's each undo their own, a paste reaches the calendar's note prompt, and a note read
//! answered after `C` showed mail opens no editor.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::model::{EventStatus, Response};
use rail_core::ops::{AccountSyncStatus, CalendarSyncStatus, EventSummary, EventWhen, SyncPhase};
use rail_core::paths::Paths;

use super::calendar::fixtures;
use super::session::{Session, Shown};
use crate::tui::app::{self, App, Effect, Msg, TaskResult};
use crate::tui::data::{
    CalendarEvent, DaemonEvent, FakeCall, FakeNoteRead, FakeRead, MailEvent, NoteEvent,
};
use crate::tui::keys::Action;
use crate::tui::screen::Screen;
use crate::tui::snooze::TRY_DAY;
use crate::tui::test_util::{
    NOW, RecordingClipboard, ctrl, key, render_lines, session, settle, status,
};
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

/// Work with its calendar synced `passes` times.
fn synced(passes: u64) -> AccountSyncStatus {
    AccountSyncStatus {
        calendar: Some(CalendarSyncStatus {
            calendars: 1,
            passes_completed: passes,
            last_success_at: Some(NOW - 60),
            ..CalendarSyncStatus::default()
        }),
        ..status("work", "w@example.com", SyncPhase::Idle)
    }
}

#[tokio::test]
async fn a_pass_while_mail_is_shown_reads_the_calendar_on_its_next_showing() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, calendar) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut f = Fixture {
        _tmp: tmp,
        session,
        fake,
    };
    let reads = || calendar.reads.lock().unwrap().len();
    assert_eq!(reads(), 0, "nothing before the first showing");
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(reads(), 2, "the calendars and the month");
    press(&mut f, KeyCode::Char('C')).await;
    let pass = DaemonEvent::Progress(Box::new(synced(2)));
    let effects = f
        .session
        .update(Msg::Task(TaskResult::Mail(MailEvent::Daemon(pass))));
    settle(&mut f.session, effects).await;
    assert_eq!(reads(), 2, "mail is shown: nothing read yet");
    press(&mut f, KeyCode::Char('C')).await;
    let after: Vec<FakeRead> = calendar.reads.lock().unwrap()[2..].to_vec();
    assert!(
        matches!(
            after.as_slice(),
            [FakeRead::List { id: 3 }, FakeRead::Events { id: 4, .. }]
        ),
        "{after:?}"
    );
}

/// `a` reads the cursor day's note; its answer comes after `C` showed mail, and opens no editor
/// over mail.
#[tokio::test]
async fn a_note_read_answered_after_c_opens_no_editor_over_mail() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, calendar) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut f = Fixture {
        _tmp: tmp,
        session,
        fake,
    };
    press(&mut f, KeyCode::Char('C')).await;
    calendar.hold_reads();
    press(&mut f, KeyCode::Char('a')).await;
    press(&mut f, KeyCode::Char('C')).await;
    let reads = calendar.note_reads.lock().unwrap().clone();
    let id = reads.iter().rev().find_map(|read| match read {
        FakeNoteRead::Note { id, .. } => Some(*id),
        FakeNoteRead::Notes { .. } => None,
    });
    let id = id.expect("a note read");

    let result = Ok(None);
    let answer = CalendarEvent::Notes(NoteEvent::Note { id, result });
    let effects = f.session.update(Msg::Task(TaskResult::Calendar(answer)));

    let editor = effects
        .iter()
        .any(|e| matches!(e, Effect::RunEditor { .. }));
    assert!(!editor, "{effects:?}");
    assert_eq!(f.session.shown(), Shown::Mail);
}

#[tokio::test]
async fn the_calendar_keeps_its_view_and_cursor_while_mail_is_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, _) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut f = Fixture {
        _tmp: tmp,
        session,
        fake,
    };
    type_text(&mut f, "Cwl").await;
    assert!(screen_text(&f.session).contains("▸SAT 11"));
    type_text(&mut f, "CC").await;
    assert_eq!(f.session.shown(), Shown::Calendar);
    let text = screen_text(&f.session);
    assert!(text.contains("Calendar · 6 Oct to 12 Oct 2025"), "{text}");
    assert!(text.contains("▸SAT 11"), "{text}");
}

/// The calendar was shown with readline's keys; mail's `:field-keys` then switches to vi's, and
/// at the calendar's next showing its palette edits with them, as mail's does: the first `Esc`
/// goes to normal mode and only the second closes it.
#[tokio::test]
async fn mails_field_keys_reach_the_calendars_palette_at_its_next_showing() {
    let mut f = started().await;
    type_text(&mut f, "CC:field-keys").await;
    press(&mut f, KeyCode::Enter).await;
    press(&mut f, KeyCode::Char('C')).await;
    assert_eq!(f.session.shown(), Shown::Calendar);
    press(&mut f, KeyCode::Char(':')).await;
    press(&mut f, KeyCode::Esc).await;
    assert!(
        f.session.captures_text(),
        "the first Esc goes to normal mode"
    );
    press(&mut f, KeyCode::Esc).await;
    assert!(!f.session.captures_text(), "the second closes the palette");
}

/// In the calendar's inspector `q` goes back to the grid: the screen claims it, so the shell
/// does not quit. In the grid `q` quits, as it does in mail's list.
#[tokio::test]
async fn q_in_the_calendars_inspector_goes_back_and_q_in_the_grid_quits() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, _) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut shell = App::new(session, Box::new(RecordingClipboard(Arc::default())));
    shell_text(&mut shell, "C").await;
    shell_key(&mut shell, KeyCode::Enter).await;
    let q = key(KeyCode::Char('q'));
    assert!(shell.screen.claims_key(q), "the inspector has focus");
    let seen = shell_key(&mut shell, KeyCode::Char('q')).await;
    assert!(!shell.quit, "q goes back to the grid: {seen:?}");
    assert_eq!(shell.screen.shown(), Shown::Calendar);
    assert!(!shell.screen.claims_key(q), "the grid has focus");
    let seen = shell_key(&mut shell, KeyCode::Char('q')).await;
    assert!(shell.quit, "q in the grid quits: {seen:?}");
}

/// Work's standup today, 09:00 to 09:15 UTC: an invitation the account accepted.
fn standup_today() -> EventSummary {
    let nine = NOW - (3 * 60 + 40) * 60;
    EventSummary {
        id: 20,
        calendar_id: 1,
        summary: "Standup".to_string().into(),
        location: None,
        when: EventWhen::Timed {
            starts_at: nine,
            ends_at: nine + 15 * 60,
            time_zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::Accepted,
        organizer: None,
        join_url: None,
        recurring: false,
        write: None,
    }
}

/// The calendar's queued answer is its own: mail's `z` says mail has nothing to undo and
/// sends no `calendar.undo`; the calendar's `z` sends it.
#[tokio::test]
async fn mails_z_leaves_the_calendars_answer_to_the_calendars_z() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, calendar) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    calendar.set_events(vec![standup_today()], false);
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut f = Fixture {
        _tmp: tmp,
        session,
        fake,
    };
    type_text(&mut f, "CJyd").await;
    assert_eq!(calendar.respond_requests().len(), 1, "declined, queued");
    type_text(&mut f, "Cz").await;
    assert_eq!(f.session.shown(), Shown::Mail);
    assert!(screen_text(&f.session).contains("Nothing to undo."));
    assert!(calendar.undo_requests().is_empty(), "mail's z is mail's");
    type_text(&mut f, "Cz").await;
    assert_eq!(calendar.undo_requests().len(), 1, "the calendar's z");
}

/// The calendar's `n` gives the loop `RunEditor`, and the editor's answer, which the session
/// hands to the screen shown, reaches the calendar: the untouched file adds nothing.
#[tokio::test]
async fn the_editors_answer_reaches_the_calendar_that_opened_it() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (mut session, fake, calendar) = session(&paths);
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    calendar.set_calendars(vec![fixtures::calendar(1, "work", None, fixtures::WIDE)]);
    let effects = session.start();
    settle(&mut session, effects).await;
    let effects = session.update(Msg::Key(key(KeyCode::Char('C'))));
    settle(&mut session, effects).await;
    let effects = session.update(Msg::Key(key(KeyCode::Char('n'))));
    let [Effect::RunEditor { path, .. }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert!(path.starts_with(paths.events_dir()), "{path:?}");
    let effects = session.update(Msg::Task(TaskResult::EditorDone(Ok(0))));
    settle(&mut session, effects).await;
    assert!(screen_text(&session).contains("Nothing written, so no event was added."));
    assert!(!path.exists());
}

/// Through the shell, a paste reaches the calendar's note prompt as one paste, its lines
/// joined, and sends nothing; the answer box before it takes none.
#[tokio::test]
async fn a_paste_reaches_the_calendars_note_prompt_as_one_line() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, calendar) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    calendar.set_events(vec![standup_today()], false);
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut shell = App::new(session, Box::new(RecordingClipboard(Arc::default())));
    shell_text(&mut shell, "CJy").await;
    assert!(!shell.screen.bracketed_paste(), "the box takes no text");
    shell_text(&mut shell, "A").await;
    assert!(shell.screen.bracketed_paste(), "the note prompt does");

    let pasted = "line one\r\nline two".to_owned();
    let effects = app::update(&mut shell, Msg::Paste(pasted.into()));
    settle(&mut shell.screen, effects).await;

    assert_eq!(
        calendar.respond_requests(),
        Vec::new(),
        "a paste sends nothing"
    );
    shell_key(&mut shell, KeyCode::Enter).await;
    let requests = calendar.respond_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].note.as_deref(), Some("line one line two"));
}

/// One key through the shell, as the terminal sends it, so its quit check runs: every effect,
/// after the jobs it started have settled.
async fn shell_key(shell: &mut App<Session>, code: KeyCode) -> Vec<String> {
    let effects = app::update(shell, Msg::Key(key(code)));
    let names = effects.iter().map(|e| format!("{e:?}")).collect();
    settle(&mut shell.screen, effects).await;
    names
}

async fn shell_text(shell: &mut App<Session>, text: &str) -> Vec<String> {
    let mut seen = Vec::new();
    for c in text.chars() {
        seen.extend(shell_key(shell, KeyCode::Char(c)).await);
    }
    seen
}

/// `g d`, then `word` key by key: the prompt keeps every key, so nothing quits or switches.
async fn ask_day(shell: &mut App<Session>, word: &str) {
    shell_text(shell, "gd").await;
    let seen = shell_text(shell, word).await;
    assert!(shell.screen.captures_text(), "{word:?}: the prompt is open");
    assert!(!shell.quit, "{word:?}: {seen:?}");
    assert!(!seen.iter().any(|e| e == "Quit"), "{word:?}: {seen:?}");
    assert_eq!(shell.screen.shown(), Shown::Calendar, "{word:?}");
}

/// The go-to words hold the view keys (`m` in `mar 8` and `tomorrow`, `w` in `tomorrow` and
/// `next week`), and `qC` the quit key and the switch to mail: typed into the prompt, none
/// switches the view or the screen or quits, and `Enter` moves the cursor to the day read.
#[tokio::test]
async fn the_go_to_prompt_takes_view_screen_and_quit_keys_as_text() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, _) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    let effects = session.start();
    settle(&mut session, effects).await;
    let mut shell = App::new(session, Box::new(RecordingClipboard(Arc::default())));
    shell_text(&mut shell, "Cw").await;
    for (word, week, cursor) in [
        ("mar 8", "Calendar · 2 Mar to 8 Mar 2026", "▸SUN 8"),
        ("tomorrow", "Calendar · 6 Oct to 12 Oct 2025", "▸SAT 11"),
    ] {
        ask_day(&mut shell, word).await;
        shell_key(&mut shell, KeyCode::Enter).await;
        let text = screen_text(&shell.screen);
        assert!(text.contains(week), "{word:?}, still Week: {text}");
        assert!(text.contains(cursor), "{word:?}: {text}");
    }
    shell_text(&mut shell, "m").await;
    ask_day(&mut shell, "next week").await;
    shell_key(&mut shell, KeyCode::Enter).await;
    let text = screen_text(&shell.screen);
    assert!(
        text.contains("Calendar · October 2025"),
        "still Month: {text}"
    );
    assert!(text.contains("▸13"), "{text}");
    ask_day(&mut shell, "qC").await;
    shell_key(&mut shell, KeyCode::Enter).await;
    assert!(shell.screen.captures_text(), "not a day: the prompt stays");
    assert!(screen_text(&shell.screen).contains(TRY_DAY));
    shell_key(&mut shell, KeyCode::Esc).await;
    assert!(!shell.screen.captures_text());
    let seen = shell_text(&mut shell, "q").await;
    assert!(shell.quit, "with the prompt closed, q quits: {seen:?}");
}

#[path = "session_writes_tests.rs"]
mod writes;
