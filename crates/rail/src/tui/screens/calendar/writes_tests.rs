//! The calendar's changes waiting to be sent, against the scripted daemon: the hint bar's
//! counts, `calendar.writes` asked for when a failure may be unlisted (before the first showing
//! too, one at a time, until it answers), each failed change listed once in `:errors` with a
//! retry and the notice, in its words, and listed again after a retry fails or a reconnect.

use std::sync::Arc;

use crossterm::event::KeyCode;
use jiff::tz::TimeZone;
use rail_core::calendar::model::Answer;
use rail_core::config::Icons;
use rail_core::ops::{
    AccountSyncStatus, CalendarDisableResponse, CalendarQueueDepth, CalendarRetryResponse,
    CalendarSyncStatus, OpError, QueuedWrite, RowToken, SnoozeWoke, SyncPhase, Untrusted,
    WriteKind, WriteScope, WriteState,
};

use super::CalendarScreen;
use super::status::account_part;
use crate::tui::app::Msg;
use crate::tui::clock::Clock;
use crate::tui::data::{DaemonEvent, FakeCalendar, FakeCalendarCall, FakeRead};
use crate::tui::modals::{Modal, Target};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::Glyphs;
use crate::tui::screens::mail::status::MAX_ERRORS;
use crate::tui::test_util::{NOW, calendar_ctx, key, render_lines, settle, status, work_and_home};
use crate::tui::text::{escape, outside};
use crate::tui::theme::Theme;

/// The notice and `:errors` entry of work's failed answer to "Budget sync".
pub(super) const BUDGET: &str =
    "Not sent: your answer to \"Budget sync\". Google Calendar refused the request (HTTP 403)";
/// The start of `BUDGET`, short enough that the errors box draws it on one line.
const BUDGET_START: &str = "Not sent: your answer to \"Budget sync\".";
/// The notice and `:errors` entry of work's failed changes to "Retro".
pub(super) const RETRO: &str =
    "Not sent: your changes to \"Retro\". Microsoft 365 no longer has this event";
/// What a retry the daemon took says.
pub(super) const SENDING_AGAIN: &str = "sending again";
pub(super) const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
/// How long a change may wait unsent.
const WRITE_DAYS: i64 = 7;

/// A screen with no statuses yet, not shown.
pub(super) fn bare() -> (CalendarScreen, Arc<FakeCalendar>) {
    let fake = Arc::new(FakeCalendar::default());
    let screen = CalendarScreen::new(calendar_ctx(fake.clone()), work_and_home());
    (screen, fake)
}

pub(super) async fn daemon(screen: &mut CalendarScreen, event: DaemonEvent) {
    let effects = screen.daemon(&event);
    settle(screen, effects).await;
}

fn depth(queued: u64, sending: u64, failed: u64) -> CalendarQueueDepth {
    CalendarQueueDepth {
        queued,
        sending,
        failed,
    }
}

/// Work's calendar synced, one pass in, with `writes`.
fn work(writes: CalendarQueueDepth) -> AccountSyncStatus {
    AccountSyncStatus {
        calendar: Some(CalendarSyncStatus {
            calendars: 1,
            passes_completed: 1,
            last_success_at: Some(NOW - 60),
            writes,
            ..CalendarSyncStatus::default()
        }),
        ..status("work", "w@example.com", SyncPhase::Idle)
    }
}

/// Work's statuses with `failed` changes refused; home's calendar off.
pub(super) fn connected_with(failed: u64) -> DaemonEvent {
    DaemonEvent::Connected(vec![
        work(depth(0, 0, failed)),
        status("home", "h@example.com", SyncPhase::Idle),
    ])
}

pub(super) fn progress(failed: u64) -> DaemonEvent {
    DaemonEvent::Progress(Box::new(work(depth(0, 0, failed))))
}

fn token(row: i64) -> RowToken {
    RowToken {
        row,
        client_token: format!("t{row}"),
    }
}

/// Work's answer to `label`, row `row`, in `state`, with `error`.
fn write(row: i64, state: WriteState, label: &str, error: Option<&str>) -> QueuedWrite {
    QueuedWrite {
        row: token(row),
        account: "work".into(),
        kind: WriteKind::Respond,
        state,
        scope: WriteScope::One,
        label: Untrusted::new(label.into()),
        starts: None,
        attempts: 1,
        not_before: NOW,
        expires_at: NOW + WRITE_DAYS * DAY,
        last_error: error.map(|e| Untrusted::new(e.into())),
        answer: Some(Answer::Accepted),
        editable: false,
    }
}

pub(super) fn budget(row: i64) -> QueuedWrite {
    let error = "Google Calendar refused the request (HTTP 403)";
    write(row, WriteState::Failed, "Budget sync", Some(error))
}

pub(super) fn retro(row: i64) -> QueuedWrite {
    let error = "Microsoft 365 no longer has this event";
    QueuedWrite {
        kind: WriteKind::Update,
        answer: None,
        ..write(row, WriteState::Failed, "Retro", Some(error))
    }
}

/// How many `calendar.writes` were asked for every account; one for a single account fails.
pub(super) fn writes_asked(fake: &FakeCalendar) -> usize {
    let calls = fake.calls.lock().unwrap();
    let writes = calls.iter().filter_map(|c| match c {
        FakeCalendarCall::Writes { account } => Some(account),
        _ => None,
    });
    writes
        .inspect(|account| assert_eq!(**account, None, "asked for every account"))
        .count()
}

/// `:errors`, oldest first: each entry's text and the row it retries.
pub(super) fn entries(screen: &CalendarScreen) -> Vec<(String, Option<i64>)> {
    let rows = screen.status.errors();
    rows.map(|e| (e.text.clone(), e.retry.as_ref().map(|t| t.row)))
        .collect()
}

pub(super) fn notice(screen: &CalendarScreen) -> Option<String> {
    screen.status.notice().map(str::to_string)
}

fn events_reads(fake: &FakeCalendar) -> usize {
    let reads = fake.reads.lock().unwrap();
    let events = reads
        .iter()
        .filter(|r| matches!(r, FakeRead::Events { .. }));
    events.count()
}

fn shown(screen: &CalendarScreen) -> String {
    render_lines(150, 40, |frame| screen.view(frame, &Theme::default())).join("\n")
}

#[test]
fn the_bar_adds_sending_then_queued_then_failed_after_the_state() {
    let glyphs = Glyphs::of(Icons::Unicode);
    let synced = |writes| CalendarSyncStatus {
        last_success_at: Some(NOW),
        writes,
        ..CalendarSyncStatus::default()
    };
    let part = |c: &CalendarSyncStatus| account_part("work", c, &glyphs);
    assert_eq!(part(&synced(depth(0, 0, 0))), "work ✓");
    assert_eq!(part(&synced(depth(0, 1, 0))), "work ✓ sending…");
    assert_eq!(part(&synced(depth(2, 0, 0))), "work ✓ 2 queued");
    assert_eq!(part(&synced(depth(0, 0, 1))), "work ✓ 1 failed");
    assert_eq!(
        part(&synced(depth(2, 1, 3))),
        "work ✓ sending… 2 queued 3 failed"
    );
    let broken = CalendarSyncStatus {
        needs_auth: true,
        ..synced(depth(2, 0, 0))
    };
    assert_eq!(part(&broken), "work ! needs login 2 queued");
}

#[tokio::test]
async fn a_failure_at_the_first_connect_is_listed_before_the_first_showing() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    assert_eq!(
        *fake.calls.lock().unwrap(),
        [FakeCalendarCall::Writes { account: None }]
    );
    assert_eq!(entries(&screen), [(BUDGET.to_string(), Some(1))]);
    assert_eq!(notice(&screen).as_deref(), Some(BUDGET));
    assert!(screen.status.notice_is_error());
    assert!(fake.reads.lock().unwrap().is_empty(), "nothing is read yet");
    let effects = screen.start();
    settle(&mut screen, effects).await;
    assert!(
        shown(&screen).contains("work ✓ 1 failed"),
        "{}",
        shown(&screen)
    );
    let effects = screen.run_palette(Target::Errors);
    settle(&mut screen, effects).await;
    let errors = shown(&screen);
    assert!(errors.contains("Recent errors"), "{errors}");
    // Only the box's row starts with its time: the notice below it has none.
    let row = format!("{}  {BUDGET_START}", screen.ctx.clock.short(NOW));
    assert!(BUDGET.starts_with(BUDGET_START));
    assert!(errors.contains(&row), "{errors}");
}

#[tokio::test]
async fn a_rise_lists_only_the_failed_changes_in_row_order() {
    let (mut screen, fake) = bare();
    daemon(&mut screen, connected_with(0)).await;
    assert_eq!(writes_asked(&fake), 0, "nothing has failed");
    let queued = write(
        2,
        WriteState::Queued,
        "Standup",
        Some("Google Calendar is busy"),
    );
    let sent = write(1, WriteState::Sent, "Lunch", None);
    fake.set_writes(vec![sent, queued, budget(3), retro(4)], false);
    daemon(&mut screen, progress(2)).await;
    assert_eq!(writes_asked(&fake), 1);
    assert_eq!(
        entries(&screen),
        [(BUDGET.to_string(), Some(3)), (RETRO.to_string(), Some(4))]
    );
    assert_eq!(
        notice(&screen).as_deref(),
        Some(RETRO),
        "the last one listed"
    );
}

#[tokio::test]
async fn a_status_asks_again_only_while_a_failure_may_be_unlisted() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    let effects = screen.start();
    settle(&mut screen, effects).await;
    let reads = events_reads(&fake);
    daemon(&mut screen, progress(1)).await;
    assert_eq!(writes_asked(&fake), 1, "the same failures");
    daemon(&mut screen, connected_with(1)).await;
    assert_eq!(writes_asked(&fake), 2, "a reconnect asks again");
    assert_eq!(entries(&screen).len(), 1, "r1 is listed already");
    assert_eq!(events_reads(&fake), reads, "nothing changed to read");
}

#[tokio::test]
async fn a_fall_in_the_failed_count_asks_nothing() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    assert_eq!(writes_asked(&fake), 1);
    assert_eq!(entries(&screen), [(BUDGET.to_string(), Some(1))]);
    fake.set_writes(Vec::new(), false);
    daemon(&mut screen, progress(0)).await;
    assert_eq!(writes_asked(&fake), 1, "a fall owes no read");
}

#[tokio::test]
async fn a_listed_change_is_not_listed_again_when_another_fails() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    fake.set_writes(vec![budget(1), retro(5)], false);
    daemon(&mut screen, progress(2)).await;
    assert_eq!(
        entries(&screen),
        [(BUDGET.to_string(), Some(1)), (RETRO.to_string(), Some(5))]
    );
}

#[tokio::test]
async fn statuses_sent_while_the_queue_is_read_ask_nothing_more() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    let mut effects = screen.daemon(&connected_with(1));
    effects.extend(screen.daemon(&progress(2)));
    effects.extend(screen.daemon(&connected_with(2)));
    settle(&mut screen, effects).await;
    assert_eq!(writes_asked(&fake), 1, "one in flight at a time");
    daemon(&mut screen, progress(2)).await;
    assert_eq!(
        writes_asked(&fake),
        2,
        "a failure that rose while the first was out is read again"
    );
    daemon(&mut screen, progress(2)).await;
    assert_eq!(writes_asked(&fake), 2);
}

#[tokio::test]
async fn only_a_status_asks_for_an_owed_read() {
    let woke = SnoozeWoke {
        account: "work".into(),
        threads: vec![1],
    };
    let others = [
        ("lost", DaemonEvent::Lost(OpError::internal("gone"))),
        ("refreshed", DaemonEvent::Refreshed(Ok(()))),
        ("woke", DaemonEvent::Woke(woke)),
    ];
    for (name, other) in others {
        let (mut screen, fake) = bare();
        fake.set_writes(vec![budget(1)], false);
        fake.fail_writes(Some("the store is busy"));
        daemon(&mut screen, connected_with(1)).await;
        assert_eq!(writes_asked(&fake), 1);
        fake.fail_writes(None);
        daemon(&mut screen, other).await;
        assert_eq!(writes_asked(&fake), 1, "{name} asks nothing");
        daemon(&mut screen, progress(1)).await;
        assert_eq!(
            writes_asked(&fake),
            2,
            "after {name} the read is still owed"
        );
    }
}

#[test]
fn the_palette_offers_errors_while_there_are_none() {
    let (screen, _) = bare();
    assert_eq!(screen.status.errors().count(), 0);
    let entries = screen.palette_entries();
    let errors = entries.iter().find(|e| e.target == Target::Errors);
    assert_eq!(errors.map(|e| e.text.as_str()), Some("Show recent errors"));
}

#[tokio::test]
async fn a_retried_change_that_fails_again_after_a_dip_is_listed_again() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    retry_newest(&mut screen).await;
    fake.set_writes(
        vec![write(1, WriteState::Queued, "Budget sync", None)],
        false,
    );
    daemon(&mut screen, progress(0)).await;
    assert_eq!(writes_asked(&fake), 2, "the retry's answer owes a read");
    assert_eq!(entries(&screen), [(BUDGET.to_string(), None)]);
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, progress(1)).await;
    assert_eq!(writes_asked(&fake), 3, "the failure rose again");
    assert_eq!(
        entries(&screen),
        [(BUDGET.to_string(), None), (BUDGET.to_string(), Some(1))]
    );
}

async fn press(screen: &mut CalendarScreen, code: KeyCode) {
    let effects = screen.update(Msg::Key(key(code)));
    settle(screen, effects).await;
}

/// `:errors` from the palette, then `Enter` on the newest entry.
async fn retry_newest(screen: &mut CalendarScreen) {
    retry_at(screen, 0).await;
}

/// `:errors` from the palette.
pub(super) async fn open_errors(screen: &mut CalendarScreen) {
    press(screen, KeyCode::Char(':')).await;
    for c in "errors".chars() {
        press(screen, KeyCode::Char(c)).await;
    }
    press(screen, KeyCode::Enter).await;
    assert!(
        matches!(screen.modal, Some(Modal::Errors(_))),
        "the palette opens the errors list"
    );
}

/// `:errors` from the palette, then `Enter` on the entry `below` the newest.
async fn retry_at(screen: &mut CalendarScreen, below: usize) {
    open_errors(screen).await;
    for _ in 0..below {
        press(screen, KeyCode::Down).await;
    }
    press(screen, KeyCode::Enter).await;
}

#[tokio::test]
async fn errors_from_the_palette_retries_the_change_with_enter() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    retry_newest(&mut screen).await;
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls[1..], [FakeCalendarCall::Retry { row: token(1) }]);
    assert_eq!(entries(&screen), [(BUDGET.to_string(), None)]);
    assert!(!screen.status.offers_retry(1));
    assert_eq!(notice(&screen).as_deref(), Some("sending again"));
    assert!(screen.modal.is_none());
}

#[tokio::test]
async fn a_retry_no_longer_waiting_or_refused_says_so() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1), retro(2)], false);
    daemon(&mut screen, connected_with(2)).await;
    let answer = CalendarRetryResponse { retried: false };
    *fake.retry.lock().unwrap() = Some(Ok(answer));
    retry_newest(&mut screen).await;
    assert_eq!(
        notice(&screen).as_deref(),
        Some("That change is no longer waiting for a retry.")
    );
    assert!(!screen.status.notice_is_error());
    *fake.retry.lock().unwrap() = Some(Err(OpError::internal("the daemon is busy")));
    // Newest first: r2's entry, retried, then r1's.
    retry_at(&mut screen, 1).await;
    assert_eq!(
        notice(&screen).as_deref(),
        Some("Could not retry: the daemon is busy")
    );
    assert!(screen.status.notice_is_error());
    let calls = fake.calls.lock().unwrap().clone();
    let retried = [token(2), token(1)].map(|row| FakeCalendarCall::Retry { row });
    assert_eq!(calls[1..], retried);
}

#[tokio::test]
async fn after_a_refused_retry_a_reconnect_lists_the_change_again() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    *fake.retry.lock().unwrap() = Some(Err(OpError::internal("the daemon is busy")));
    retry_newest(&mut screen).await;
    daemon(&mut screen, DaemonEvent::Lost(OpError::internal("gone"))).await;
    daemon(&mut screen, connected_with(1)).await;
    let listed = entries(&screen);
    assert_eq!(
        listed.last(),
        Some(&(BUDGET.to_string(), Some(1))),
        "{listed:?}"
    );
    assert_eq!(writes_asked(&fake), 2);
}

#[tokio::test]
async fn a_queue_that_cannot_be_read_says_so_and_is_asked_again_until_it_answers() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    fake.fail_writes(Some("the store is busy"));
    daemon(&mut screen, connected_with(1)).await;
    let words = "Could not read the calendar's waiting changes: the store is busy";
    assert_eq!(entries(&screen), [(words.to_string(), None)]);
    assert!(screen.status.notice_is_error());
    fake.fail_writes(None);
    daemon(&mut screen, progress(1)).await;
    daemon(&mut screen, progress(1)).await;
    assert_eq!(writes_asked(&fake), 2, "once more, then answered");
    assert_eq!(entries(&screen)[1..], [(BUDGET.to_string(), Some(1))]);
    let effects = screen.run_palette(Target::CalendarOff {
        account: "work".into(),
    });
    settle(&mut screen, effects).await;
    let Some(Modal::Confirm(confirm)) = &screen.modal else {
        panic!("the off question");
    };
    assert_eq!(confirm.lines()[1..], ["1 change not sent yet is dropped."]);
}

/// Fifty errors that push every older entry out of `:errors`.
pub(super) fn fill_errors(screen: &mut CalendarScreen) {
    for i in 0..MAX_ERRORS {
        let now = screen.ctx.clock.now();
        screen.status.error(format!("filler {i}"), now, screen.tick);
    }
}

#[tokio::test]
async fn a_change_pushed_out_of_errors_stays_unlisted_until_retried_and_failed_again() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1), retro(2)], false);
    daemon(&mut screen, connected_with(2)).await;
    retry_newest(&mut screen).await;
    let resent = QueuedWrite {
        state: WriteState::Queued,
        ..retro(2)
    };
    fake.set_writes(vec![budget(1), resent], false);
    daemon(&mut screen, progress(1)).await;
    let later = NOW + HOUR;
    screen.ctx.clock = Clock::fixed(later, TimeZone::UTC);
    fill_errors(&mut screen);
    fake.set_writes(vec![budget(1), retro(2)], false);
    daemon(&mut screen, progress(2)).await;
    let listed = entries(&screen);
    assert!(
        listed.iter().all(|(text, _)| text != BUDGET),
        "r1 was listed once, so not again: {listed:?}"
    );
    let newest = screen.status.errors().next_back().expect("an entry");
    assert_eq!(
        (newest.text.as_str(), newest.at, newest.retry.clone()),
        (RETRO, later, Some(token(2))),
        "r2 failed again after its retry"
    );
    let older: Vec<&str> = listed
        .iter()
        .rev()
        .skip(1)
        .map(|(t, _)| t.as_str())
        .collect();
    let fillers: Vec<String> = (1..MAX_ERRORS)
        .rev()
        .map(|i| format!("filler {i}"))
        .collect();
    assert_eq!(older, fillers, "r2's one new entry pushed out one filler");
}

#[tokio::test]
async fn the_words_escape_titles_label_outside_text_and_end_without_an_error() {
    let (mut screen, fake) = bare();
    let odd = "Budget\u{1b}[31m sync";
    let refused = "Google Calendar refused the request: HTTP 403 \u{7}Forbidden";
    let created = QueuedWrite {
        kind: WriteKind::Create,
        ..write(2, WriteState::Failed, "Lunch", None)
    };
    let deleted = QueuedWrite {
        kind: WriteKind::Delete,
        ..write(
            3,
            WriteState::Failed,
            "  ",
            Some("Microsoft 365 refused it"),
        )
    };
    let answered = write(1, WriteState::Failed, odd, Some(refused));
    fake.set_writes(vec![answered, created, deleted], false);
    daemon(&mut screen, connected_with(3)).await;
    let texts: Vec<String> = entries(&screen).into_iter().map(|(t, _)| t).collect();
    let outside = outside("HTTP 403 \u{7}Forbidden");
    assert_eq!(
        texts,
        [
            format!(
                "Not sent: your answer to \"{}\". Google Calendar refused the request ({outside})",
                escape(odd)
            ),
            "Not sent: the new event \"Lunch\".".to_string(),
            "Not sent: the deletion of (no title). Microsoft 365 refused it".to_string(),
        ]
    );
    assert!(texts[0].contains("from outside Rail"), "{}", texts[0]);
    assert!(!texts[0].contains('\u{1b}'), "{}", texts[0]);
}

#[tokio::test]
async fn a_stored_error_without_rails_words_says_the_change_was_refused() {
    let (mut screen, fake) = bare();
    let bare_detail = write(
        1,
        WriteState::Failed,
        "Budget sync",
        Some(": 403 Forbidden"),
    );
    let empty = write(2, WriteState::Failed, "Lunch", Some(""));
    fake.set_writes(vec![bare_detail, empty], false);
    daemon(&mut screen, connected_with(2)).await;
    let texts: Vec<String> = entries(&screen).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        texts,
        [
            format!(
                "Not sent: your answer to \"Budget sync\". the change was refused ({})",
                outside("403 Forbidden")
            ),
            "Not sent: your answer to \"Lunch\". the change was refused".to_string(),
        ]
    );
}

#[tokio::test]
async fn the_off_question_counts_the_changes_not_sent_yet() {
    let cases = [
        (depth(0, 1, 0), Some("1 change not sent yet is dropped.")),
        (depth(1, 0, 1), Some("2 changes not sent yet are dropped.")),
        (depth(0, 0, 0), None),
    ];
    for (writes, line) in cases {
        let (mut screen, _) = bare();
        let statuses = vec![
            work(writes),
            status("home", "h@example.com", SyncPhase::Idle),
        ];
        daemon(&mut screen, DaemonEvent::Connected(statuses)).await;
        let effects = screen.run_palette(Target::CalendarOff {
            account: "work".into(),
        });
        settle(&mut screen, effects).await;
        let Some(Modal::Confirm(confirm)) = &screen.modal else {
            panic!("the off question");
        };
        let lines = confirm.lines();
        assert_eq!(lines.get(1).map(String::as_str), line, "{writes:?}");
        assert!(lines.len() <= 2, "{lines:?}");
    }
}

#[tokio::test]
async fn turning_off_says_how_many_changes_were_dropped() {
    let (mut screen, fake) = bare();
    daemon(&mut screen, connected_with(0)).await;
    *fake.disable.lock().unwrap() = Some(Ok(CalendarDisableResponse {
        account: "work".into(),
        dropped: 1,
    }));
    let effects = screen.turn_off("work".into());
    settle(&mut screen, effects).await;
    assert_eq!(
        notice(&screen).as_deref(),
        Some("Calendar off for work; 1 change not sent yet was dropped.")
    );
}
