//! An answer refused while mail is shown: the status push that brings the rise in the
//! account's failed count turns the open invitation's mark to `not sent` and gives mail's
//! notice, delivered as the session delivers a push while the calendar is hidden.

use rail_core::calendar::change::{CalendarChange, ChangeScope, InvitationReply};
use rail_core::calendar::model::Answer;
use rail_core::ops::{AccountSyncStatus, CalendarQueueDepth, CalendarSyncStatus};
use rail_core::store::Store;
use rail_core::store::calendar::CalendarWrite;
use rail_core::store::calendar_outbox::{CalendarOutboxWrite, NewCalendarWrite};

use super::{Fixture, Setup, draw, opened, rows, work_status};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{DaemonEvent, MailEvent};
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, settle};

const NOTICE: &str = "Not sent: a calendar change for work. C, then :errors, says why.";
const CALENDAR_HIDDEN: bool = false;

/// Work's answer to the invitation, declined and queued from its message.
pub(super) fn queue_answer(f: &Fixture) {
    let mut store = Store::open(&f.paths.db_file()).unwrap();
    let sql = "SELECT id FROM messages WHERE remote_id = 'm1'";
    let message: i64 = store.conn().query_row(sql, [], |r| r.get(0)).unwrap();
    let reply = InvitationReply {
        message_remote: "m1".into(),
        thread_remote: Some("t1".into()),
        invitation_id: None,
        uid: Some("uid-1@example.com".into()),
        sequence: 0,
        recurrence_id: None,
        organizer: Some("sam@example.com".into()),
        attendee: Some("w@example.com".into()),
        summary: Some("Budget sync".into()),
        event_remote: None,
        reply_id: "<r1@example.com>".into(),
    };
    let change = CalendarChange::Respond {
        answer: Answer::Declined,
        comment: None,
        notify: true,
        invitation: Some(reply),
    };
    let new = NewCalendarWrite {
        account_id: 1,
        change,
        scope: ChangeScope::One,
        calendar_remote: "w@example.com".into(),
        event_id: None,
        event_remote: None,
        series_remote: None,
        label: "Budget sync".into(),
        starts_at: None,
        start_date: None,
        not_before: NOW,
        client_token: "t1".into(),
        message_id: Some(message),
        ical_uid: Some("uid-1@example.com".into()),
        create_key: None,
    };
    let write = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(new)));
    store.calendar_write(&write, NOW).unwrap();
}

/// The queued answer refused, as the account's calendar task marks it.
fn refuse_answer(f: &Fixture) {
    let store = Store::open(&f.paths.db_file()).unwrap();
    let sql = "UPDATE calendar_outbox SET state = 'failed', last_error = 'refused'";
    store.conn().execute(sql, []).unwrap();
}

/// Work's status with `failed` changes refused, delivered as the session delivers it while
/// the calendar is hidden: mail's count first, then the push itself.
async fn push_failed(f: &mut Fixture, failed: u64) {
    let writes = CalendarQueueDepth {
        failed,
        ..CalendarQueueDepth::default()
    };
    let calendar = CalendarSyncStatus {
        writes,
        ..CalendarSyncStatus::default()
    };
    let status = AccountSyncStatus {
        calendar: Some(calendar),
        ..work_status(true)
    };
    let event = DaemonEvent::Progress(Box::new(status));
    f.screen.calendar_writes(&event, CALENDAR_HIDDEN);
    let effects = (f.screen).update(Msg::Task(TaskResult::Mail(MailEvent::Daemon(event))));
    settle(&mut f.screen, effects).await;
}

#[tokio::test]
async fn a_refused_answer_reads_not_sent_on_the_push_that_gives_the_notice() {
    let mut f = opened(Setup::plain()).await;
    queue_answer(&f);
    push_failed(&mut f, 0).await;
    assert_eq!(rows(&f)[3], "Your answer: declined (queued)");
    refuse_answer(&f);
    push_failed(&mut f, 1).await;
    let refused = "Your answer: declined (not sent, see :errors in the calendar)";
    assert_eq!(rows(&f)[3], refused);
    let text = draw(&f, 150, 40);
    assert!(text.contains(NOTICE), "{text}");
}
