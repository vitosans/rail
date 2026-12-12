//! Mail's notice when a calendar change fails while the calendar screen is not in front: a
//! rise in an account's failed count notifies once, naming the account's label (escaped) and
//! the key in force; an account's first status, a connection, a fall and the calendar in front
//! only record the count. And the hint after an invitation's waiting answer: an account whose
//! status has not come yet reads as calendar off. And the docs on answering from the reader.

use std::path::Path;
use std::sync::Arc;

use rail_core::calendar::invitation::InviteMethod;
use rail_core::ops::{
    AccountSyncStatus, CalendarQueueDepth, CalendarSyncStatus, InvitationAnswer, SyncPhase,
    Untrusted,
};
use rail_core::paths::Paths;
use rail_core::store::invitation_view::InvitationView;

use super::super::{AccountEntry, MailScreen};
use super::{NO_INVITATION, OUTDATED};
use crate::cmd::calendar::invitations::tests::docs_page;
use crate::tui::data::{DaemonEvent, FakeDaemon};
use crate::tui::keys::Keymap;
use crate::tui::screens::reader::AnswerHint;
use crate::tui::test_util::{mail_ctx, status, work_and_home};

/// What the notice says of work's failure with the default keys.
const WORK_NOTICE: &str = "Not sent: a calendar change for work. C, then :errors, says why.";
const HIDDEN: bool = false;
const IN_FRONT: bool = true;

/// The mail screen over an empty profile, not started: only its notices are read.
fn screen(accounts: Vec<AccountEntry>) -> (tempfile::TempDir, MailScreen) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let ctx = mail_ctx(&paths, Arc::new(FakeDaemon::default()));
    (tmp, MailScreen::new(ctx, accounts))
}

/// Work's status with its calendar on and `failed` changes refused.
fn work(failed: u64) -> AccountSyncStatus {
    let writes = CalendarQueueDepth {
        failed,
        ..CalendarQueueDepth::default()
    };
    let calendar = CalendarSyncStatus {
        writes,
        ..CalendarSyncStatus::default()
    };
    AccountSyncStatus {
        calendar: Some(calendar),
        ..status("work", "w@example.com", SyncPhase::Idle)
    }
}

/// The notice `event` gave, dismissed so the next call starts without one.
fn notice_of(screen: &mut MailScreen, event: &DaemonEvent, calendar_shown: bool) -> Option<String> {
    screen.calendar_writes(event, calendar_shown);
    let notice = screen.status.notice().map(str::to_string);
    if let Some(text) = &notice {
        screen.status.dismiss(text);
    }
    notice
}

/// The notice a push of work's status with `failed` refused changes gave.
fn pushed(screen: &mut MailScreen, failed: u64, calendar_shown: bool) -> Option<String> {
    let event = DaemonEvent::Progress(Box::new(work(failed)));
    notice_of(screen, &event, calendar_shown)
}

/// The notice a connection bringing work's status with `failed` refused changes gave.
fn connected(screen: &mut MailScreen, failed: u64) -> Option<String> {
    notice_of(screen, &DaemonEvent::Connected(vec![work(failed)]), HIDDEN)
}

#[test]
fn a_rise_from_none_to_one_notifies_once() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(connected(&mut screen, 0), None);
    assert_eq!(pushed(&mut screen, 1, HIDDEN).as_deref(), Some(WORK_NOTICE));
    assert_eq!(pushed(&mut screen, 1, HIDDEN), None, "the same count again");
}

#[test]
fn an_accounts_first_status_only_records_its_count() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(
        pushed(&mut screen, 2, HIDDEN),
        None,
        "the first status, at 2"
    );
    assert_eq!(pushed(&mut screen, 2, HIDDEN), None);
    assert_eq!(pushed(&mut screen, 3, HIDDEN).as_deref(), Some(WORK_NOTICE));
}

#[test]
fn a_connection_with_failures_waiting_says_nothing() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(pushed(&mut screen, 0, HIDDEN), None);
    assert_eq!(
        connected(&mut screen, 2),
        None,
        "a reconnect after two failed"
    );
    assert_eq!(
        pushed(&mut screen, 2, HIDDEN),
        None,
        "recorded by the connection"
    );
}

#[test]
fn with_the_calendar_in_front_mail_stays_quiet_and_records() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(connected(&mut screen, 0), None);
    assert_eq!(pushed(&mut screen, 1, IN_FRONT), None);
    assert_eq!(pushed(&mut screen, 1, HIDDEN), None, "seen while in front");
}

#[test]
fn a_fall_only_records_and_the_next_rise_notifies() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(connected(&mut screen, 2), None);
    assert_eq!(pushed(&mut screen, 1, HIDDEN), None, "a retry took one");
    assert_eq!(pushed(&mut screen, 2, HIDDEN).as_deref(), Some(WORK_NOTICE));
}

#[test]
fn the_notice_names_the_accounts_label_escaped_and_the_key_in_force() {
    let mut accounts = work_and_home();
    accounts[0].label = "Work \u{1b}[2J".into();
    let (_tmp, mut screen) = screen(accounts);
    let text = "[keys]\n\"calendar.switch\" = \"f5\"\n";
    let path = Path::new("/home/me/.config/rail/config.toml");
    let config = rail_core::config::parse(text, path).unwrap();
    let keymap = Keymap::from_config(&config.keys, config.general.keymap, text, path).unwrap();
    screen.ctx.keymap = Arc::new(keymap);
    connected(&mut screen, 0);
    let expected = "Not sent: a calendar change for Work \\u{1b}[2J. F5, then :errors, says why.";
    assert_eq!(pushed(&mut screen, 1, HIDDEN).as_deref(), Some(expected));
}

#[test]
fn a_lost_daemon_records_nothing() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(connected(&mut screen, 0), None);
    let lost = DaemonEvent::Lost(rail_core::ops::OpError::internal("gone"));
    assert_eq!(notice_of(&mut screen, &lost, HIDDEN), None);
    assert_eq!(pushed(&mut screen, 1, HIDDEN).as_deref(), Some(WORK_NOTICE));
}

#[test]
fn a_restart_with_a_refusal_stored_stays_quiet_until_a_new_one() {
    let (_tmp, mut screen) = screen(work_and_home());
    assert_eq!(connected(&mut screen, 1), None);
    let engine_first = status("work", "w@example.com", SyncPhase::Idle);
    assert_eq!(engine_first.calendar, None);
    let event = DaemonEvent::Progress(Box::new(engine_first));
    assert_eq!(
        notice_of(&mut screen, &event, HIDDEN),
        None,
        "the engine's status, before its calendar's"
    );
    assert_eq!(
        pushed(&mut screen, 1, HIDDEN),
        None,
        "the calendar's first status"
    );
    assert_eq!(pushed(&mut screen, 1, HIDDEN), None, "the same count again");
    assert_eq!(pushed(&mut screen, 2, HIDDEN).as_deref(), Some(WORK_NOTICE));
    assert_eq!(pushed(&mut screen, 2, HIDDEN), None, "told once");
}

#[test]
fn an_account_whose_status_has_not_come_reads_as_calendar_off_until_it_does() {
    let (_tmp, mut screen) = screen(work_and_home());
    screen.account_ids = vec![Some(1), Some(2)];

    let before = screen.answer_hint(1);
    screen.status.connected(vec![work(0)]);
    let after = screen.answer_hint(1);

    assert_eq!(before, Some(AnswerHint::CalendarOff("work".into())));
    assert_eq!(after, Some(AnswerHint::Key("y".into())));
}

/// The calendar page says how the reader answers, with the notices' words; the keys page
/// names the reader for `calendar.answer`; README and the changelog say mail answers too.
#[test]
fn the_docs_say_how_the_reader_answers_an_invitation() {
    let calendar = docs_page("calendar.md");
    let keys = docs_page("keys.md");
    let readme = docs_page("../README.md");
    let changelog = docs_page("../CHANGELOG.md");
    let calendar_off =
        "Calendar off for work: C, then : and choose \"Turn the calendar on for work\".";
    let words = [
        "[Answering from the reader](#answering-from-the-reader)",
        "### Answering from the reader",
        NO_INVITATION,
        OUTDATED,
        calendar_off,
        "If Google Calendar does not have this event, Rail emails your answer to:",
        "accepted · z undoes",
        "(calendar off for work)",
    ];
    for words in words {
        assert!(calendar.contains(words), "docs/calendar.md lacks `{words}`");
    }
    assert!(keys.contains("| `calendar.answer` | calendar, event, reader |"));
    assert!(keys.contains("(calendar.md#answering-from-the-reader)"));
    assert!(readme.contains("mail's reader"), "README.md");
    assert!(
        changelog.contains("**Answer meeting invitations from mail.**"),
        "CHANGELOG.md"
    );
}

/// Budget sync, a request still open, with nothing else Rail knows of it.
fn open_request() -> InvitationView {
    InvitationView {
        method: InviteMethod::Request,
        summary: Untrusted::new("Budget sync".to_string()),
        when: None,
        recurring: false,
        organizer: None,
        organizer_unverified: false,
        outdated: false,
        answer: InvitationAnswer::NotRecorded,
        event: None,
        event_summary: None,
        event_starts: None,
        email_to: None,
        warning: None,
    }
}

#[test]
fn the_calendar_off_notice_escapes_the_accounts_label() {
    let mut accounts = work_and_home();
    accounts[0].label = "Work \u{1b}[2J".into();
    let (_tmp, mut screen) = screen(accounts);
    screen.account_ids = vec![Some(1), Some(2)];

    let notice = screen.refusal(Some(&open_request()), 1);

    let expected = "Calendar off for Work \\u{1b}[2J: C, then : and choose \"Turn the calendar \
                    on for Work \\u{1b}[2J\".";
    assert_eq!(notice.as_deref(), Some(expected));
}
