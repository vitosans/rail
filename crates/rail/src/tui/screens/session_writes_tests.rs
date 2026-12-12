//! A calendar change refused while mail is shown: mail's notice names the account and points
//! to the calendar's `:errors`, which lists the change after `C` though the calendar was never
//! shown before; while the calendar is in front, mail stays quiet.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::model::Answer;
use rail_core::ops::{
    AccountSyncStatus, CalendarQueueDepth, CalendarSyncStatus, QueuedWrite, RowToken, Untrusted,
    WriteKind, WriteScope, WriteState,
};
use rail_core::paths::Paths;

use super::{Fixture, press, synced, type_text};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{DaemonEvent, FakeCalendar, FakeCalendarCall, MailEvent};
use crate::tui::screen::Screen;
use crate::tui::screens::session::Session;
use crate::tui::test_util::{NOW, render_lines, session, settle};
use crate::tui::theme::Theme;

const WORK_NOTICE: &str = "Not sent: a calendar change for work. C, then :errors, says why.";
/// The refused change expires a day after now.
const DAY_SECS: i64 = 86_400;
/// Wide enough that neither screen cuts the notice.
const WIDE: (u16, u16) = (150, 40);

/// Work's answer to Budget sync, refused by Google Calendar.
fn refused() -> QueuedWrite {
    let error = "Google Calendar refused the request (HTTP 403)";
    QueuedWrite {
        row: RowToken {
            row: 7,
            client_token: "t7".into(),
        },
        account: "work".into(),
        kind: WriteKind::Respond,
        state: WriteState::Failed,
        scope: WriteScope::One,
        label: Untrusted::new("Budget sync".into()),
        starts: None,
        attempts: 1,
        not_before: NOW,
        expires_at: NOW + DAY_SECS,
        last_error: Some(Untrusted::new(error.into())),
        answer: Some(Answer::Accepted),
        editable: false,
    }
}

/// The session started over work's calendar, synced, nothing refused yet; the calendar's
/// `calendar.writes` answers with the refused change.
async fn synced_session() -> (Fixture, Arc<FakeCalendar>) {
    let tmp = tempfile::tempdir().unwrap();
    let (mut session, fake, calendar) = session(&Paths::all_in(tmp.path()));
    *fake.statuses.lock().unwrap() = vec![synced(1)];
    calendar.set_writes(vec![refused()], false);
    let effects = session.start();
    settle(&mut session, effects).await;
    let f = Fixture {
        _tmp: tmp,
        session,
        fake,
    };
    (f, calendar)
}

/// Work's status, synced, with `failed` changes refused, pushed as a sync would.
async fn push_failed(f: &mut Fixture, failed: u64) {
    let synced = synced(1);
    let writes = CalendarQueueDepth {
        failed,
        ..CalendarQueueDepth::default()
    };
    let calendar = (synced.calendar.clone()).map(|c| CalendarSyncStatus { writes, ..c });
    let status = AccountSyncStatus { calendar, ..synced };
    let event = MailEvent::Daemon(DaemonEvent::Progress(Box::new(status)));
    let effects = f.session.update(Msg::Task(TaskResult::Mail(event)));
    settle(&mut f.session, effects).await;
}

fn wide_text(session: &Session) -> String {
    let (width, height) = WIDE;
    let rows = render_lines(width, height, |frame| {
        session.view(frame, &Theme::default());
    });
    rows.join("\n")
}

#[tokio::test]
async fn a_change_refused_while_mail_is_shown_gives_the_notice_and_c_then_errors_lists_it() {
    let (mut f, _calendar) = synced_session().await;
    push_failed(&mut f, 1).await;
    let mail = wide_text(&f.session);
    assert!(mail.contains(WORK_NOTICE), "{mail}");
    press(&mut f, KeyCode::Char('C')).await;
    let shown = wide_text(&f.session).matches("Budget sync").count();
    press(&mut f, KeyCode::Char(':')).await;
    type_text(&mut f, "errors").await;
    press(&mut f, KeyCode::Enter).await;
    let errors = wide_text(&f.session);
    let listed = errors.matches("Budget sync").count();
    assert!(listed > shown, "the list adds the entry: {errors}");
}

#[tokio::test]
async fn a_change_refused_while_the_calendar_is_in_front_leaves_mail_quiet() {
    let (mut f, _calendar) = synced_session().await;
    press(&mut f, KeyCode::Char('C')).await;
    push_failed(&mut f, 1).await;
    press(&mut f, KeyCode::Char('C')).await;
    let mail = wide_text(&f.session);
    assert!(!mail.contains("Not sent: a calendar change"), "{mail}");
}

/// How many `calendar.writes` the calendar has sent so far.
fn writes_asked(calendar: &FakeCalendar) -> usize {
    let calls = calendar.calls.lock().unwrap();
    let writes = |call: &&FakeCalendarCall| matches!(call, FakeCalendarCall::Writes { .. });
    calls.iter().filter(writes).count()
}

#[tokio::test]
async fn a_read_that_failed_while_the_calendar_was_hidden_is_asked_again_when_c_shows_it() {
    let (mut f, calendar) = synced_session().await;
    calendar.fail_writes(Some("the daemon is busy"));
    push_failed(&mut f, 1).await;
    let asked = writes_asked(&calendar);
    assert!(asked > 0, "the rising push asked, and the read failed");
    calendar.fail_writes(None);

    press(&mut f, KeyCode::Char('C')).await;

    assert_eq!(
        writes_asked(&calendar),
        asked + 1,
        "showing the calendar asks again"
    );
    let shown = wide_text(&f.session).matches("Budget sync").count();
    press(&mut f, KeyCode::Char(':')).await;
    type_text(&mut f, "errors").await;
    press(&mut f, KeyCode::Enter).await;
    let errors = wide_text(&f.session);
    let listed = errors.matches("Budget sync").count();
    assert!(listed > shown, "the list adds the refused change: {errors}");
}
