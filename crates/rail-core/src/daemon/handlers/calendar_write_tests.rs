//! `calendar.writes`, `calendar.undo` and `calendar.retry` through a real daemon, over a store
//! the test seeds before the daemon starts. Most tests use the offline provider, which has no
//! calendar, so no calendar task runs and nothing sends the rows; the tests of the board hold
//! the calendar task in its first pass.

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;

use super::calendar_edit_tests::new_event;
use super::calendar_read_tests::{WORK, account};
use crate::accounts::find_account;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, CalendarWindow, RemoteEvent, Response};
use crate::config::{AccountConfig, Config, load};
use crate::daemon::{Connector, DaemonClient, MAX_FRAME_BYTES, ServeConfig, retry_safe};
use crate::ops::op::{CalendarRespond, CalendarRetry, CalendarUndo, CalendarWrites};
use crate::ops::{
    CalendarQueueDepth, CalendarRespondRequest, CalendarRetryRequest, CalendarRetryResponse,
    CalendarSyncStatus, CalendarUndoRequest, CalendarUndoResponse, CalendarWritesRequest,
    CalendarWritesResponse, ErrorCode, MAX_UNDO_ROWS, OpError, RespondOutcome, RespondTarget,
    RowToken, WriteState, names,
};
use crate::paths::Paths;
use crate::provider::mock::MockProvider;
use crate::provider::mock::calendar::{MockCalendar, own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxWrite, MAX_FAILED_WRITES, NewCalendarWrite,
};
use crate::store::outbox::Failure;
use crate::sync::{ProviderFactory, StatusBoard};
use crate::test_support::{daemon_context, mock_factory, offline_factory, start_daemon};

const GENERAL: &str = "[general]\nsecrets = \"file\"\n";
const HOME: &str = "home@example.com";
const GONE: &str = "gone@example.com";
/// When the seeded rows were queued (Unix seconds).
const NOW: i64 = 1_790_000_000;
/// An hour, in seconds.
const HOUR: i64 = 60 * 60;
/// Seven days, in seconds: how long a queued change may wait.
const WEEK: i64 = 7 * 24 * HOUR;
/// How many accounts the long-queue test fills.
const BUSY_ACCOUNTS: usize = 6;
/// How long the slow calendar takes to answer each call: longer than any test here runs, so
/// the calendar task stays in its first pass and puts no depth of its own on the board.
const SLOW_CALL: Duration = Duration::from_secs(60);
/// How long a test waits for the calendar task to start its first pass.
const START_WAIT: Duration = Duration::from_secs(10);
/// How often a test looks at the board while it waits.
const LOOK_EVERY: Duration = Duration::from_millis(20);

/// A daemon over the store a test seeded.
struct Queue {
    _tmp: tempfile::TempDir,
    client: DaemonClient,
    _daemon: tokio::task::JoinHandle<Result<(), OpError>>,
}

/// Writes accounts and calendar outbox rows into the store before the daemon starts.
struct Seeder {
    store: Store,
    template: AccountConfig,
}

impl Seeder {
    /// The store id of an account named `name` at `address`, listed in `config.toml` or not.
    fn account(&mut self, name: &str, address: &str) -> i64 {
        let account = AccountConfig {
            name: name.into(),
            address: address.into(),
            ..self.template.clone()
        };
        self.store.upsert_account(&account).unwrap()
    }

    fn write(&mut self, write: CalendarOutboxWrite) -> CalendarOutboxOutcome {
        self.write_at(write, NOW)
    }

    /// `write`, at `now` (Unix seconds).
    fn write_at(&mut self, write: CalendarOutboxWrite, now: i64) -> CalendarOutboxOutcome {
        let write = CalendarWrite::Outbox(write);
        let CalendarOutcome::Outbox(outcome) = self.store.calendar_write(&write, now).unwrap()
        else {
            panic!("an outbox write answers its outcome");
        };
        *outcome
    }

    /// The account's acceptance of `event`, queued with `token` and due now; its row.
    fn queue(&mut self, account_id: i64, token: &str, event: &str) -> i64 {
        self.enqueue(acceptance(account_id, token, event), NOW)
    }

    /// `queue`, at the clock's real time and due an hour later, so a running calendar task
    /// sends nothing; its row.
    fn queue_later(&mut self, account_id: i64, token: &str, event: &str) -> i64 {
        let now = crate::auth::unix_now();
        let later = NewCalendarWrite {
            not_before: now + HOUR,
            ..acceptance(account_id, token, event)
        };
        self.enqueue(later, now)
    }

    fn enqueue(&mut self, new: NewCalendarWrite, now: i64) -> i64 {
        match self.write_at(CalendarOutboxWrite::Enqueue(Box::new(new)), now) {
            CalendarOutboxOutcome::Enqueued { row } => row,
            other => panic!("an enqueue answers its row: {other:?}"),
        }
    }

    /// Queue a row and claim it at once: it is inflight.
    fn inflight(&mut self, account_id: i64, token: &str, event: &str) -> i64 {
        let row = self.queue(account_id, token, event);
        let claimed = self.write(CalendarOutboxWrite::Claim { account_id });
        let CalendarOutboxOutcome::Claimed(Some(claimed)) = claimed else {
            panic!("the row just queued is claimed: {claimed:?}");
        };
        assert_eq!(claimed.id, row);
        row
    }

    /// Queue a row, claim it and have the provider refuse it for good: it is failed.
    fn failed(&mut self, account_id: i64, token: &str, event: &str) -> i64 {
        let row = self.inflight(account_id, token, event);
        let failure = Failure::Permanent("refused".into());
        self.write(CalendarOutboxWrite::Fail {
            id: row,
            failure,
            found: None,
            doubt: false,
        });
        row
    }

    /// The account's calendar "primary" holding the invitation "e", not answered; its id.
    fn invitation(&mut self, account_id: i64) -> i64 {
        let calendars = vec![own_calendar("primary")];
        let list = CalendarWrite::Calendars {
            account_id,
            calendars,
        };
        let Ok(CalendarOutcome::Calendars(ids)) = self.store.calendar_write(&list, NOW) else {
            panic!("a calendars write answers its ids");
        };
        let at = |second: i64| Timestamp::from_second(second).unwrap();
        let window = CalendarWindow {
            from: at(NOW - WEEK),
            to: at(NOW + WEEK),
        };
        let invited = RemoteEvent {
            my_response: Response::NeedsAction,
            ..timed_event("e", NOW + HOUR, NOW + 2 * HOUR)
        };
        let (calendar_id, events) = (ids[0], vec![invited]);
        let held = CalendarWrite::Events {
            calendar_id,
            window,
            events,
        };
        self.store.calendar_write(&held, NOW).unwrap();
        let query = "SELECT id FROM events WHERE remote_id = 'e'";
        self.store
            .conn()
            .query_row(query, [], |r| r.get(0))
            .unwrap()
    }

    /// One row of the account in each state, each with its own token and event: pending,
    /// failed, inflight and sent, in that order.
    fn one_of_each(&mut self, account_id: i64) -> [RowToken; 4] {
        let sent = self.inflight(account_id, "t-sent", "e-sent");
        self.write(CalendarOutboxWrite::Sent {
            id: sent,
            found: None,
        });
        let failed = self.failed(account_id, "t-failed", "e-failed");
        let inflight = self.inflight(account_id, "t-inflight", "e-inflight");
        let pending = self.queue(account_id, "t-pending", "e-pending");
        [
            token(pending, "t-pending"),
            token(failed, "t-failed"),
            token(inflight, "t-inflight"),
            token(sent, "t-sent"),
        ]
    }

    /// `count` failed rows of the account, each with `error`, written in one transaction;
    /// their ids.
    fn failed_rows(&mut self, account_id: i64, count: usize, error: &str) -> Vec<i64> {
        let payload = serde_json::to_string(&CalendarChange::Respond {
            answer: Answer::Declined,
            comment: None,
            notify: true,
            invitation: None,
        })
        .unwrap();
        let tx = self.store.conn().unchecked_transaction().unwrap();
        let mut ids = Vec::with_capacity(count);
        for n in 0..count {
            tx.execute(
                "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, event_id,
                   event_remote, label, payload, state, not_before, expires_at, attempts,
                   inflight_at, last_error, client_token, created_at)
                 VALUES (?1, 'respond', 'primary', 1, ?2, 'Lunch', ?3, 'failed', ?4, ?5, 1,
                   ?4, ?6, ?7, ?4)",
                rusqlite::params![
                    account_id,
                    format!("e{n}"),
                    payload,
                    NOW,
                    NOW + WEEK,
                    error,
                    format!("t{account_id}-{n}"),
                ],
            )
            .unwrap();
            ids.push(tx.last_insert_rowid());
        }
        tx.commit().unwrap();
        ids
    }
}

fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

/// The account's acceptance of `event`, with `token`, due at `NOW`.
fn acceptance(account_id: i64, token: &str, event: &str) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id,
        change: CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: Some("see you there".into()),
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: "primary".into(),
        event_id: Some(1),
        event_remote: Some(event.into()),
        series_remote: None,
        label: format!("Event {event}"),
        starts_at: Some(NOW + HOUR),
        start_date: None,
        not_before: NOW,
        client_token: token.into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

/// A daemon over a config of `accounts` (the first is the template every seeded account copies)
/// and a store `seed` wrote before it started; the seed's answer.
async fn daemon<T>(accounts: &[String], seed: impl FnOnce(&mut Seeder) -> T) -> (Queue, T) {
    let (queue, _, answer) = daemon_with(accounts, offline_factory(), seed).await;
    (queue, answer)
}

/// `daemon`, whose accounts get their provider from `factory`; also its status board.
async fn daemon_with<T>(
    accounts: &[String],
    factory: ProviderFactory,
    seed: impl FnOnce(&mut Seeder) -> T,
) -> (Queue, StatusBoard, T) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let config = format!("{GENERAL}{}", accounts.concat());
    std::fs::write(paths.config_file(), config).unwrap();
    let template = load(&paths.config_file()).unwrap().accounts[0].clone();
    let mut seeder = Seeder {
        store: Store::open(&paths.db_file()).unwrap(),
        template,
    };
    let answer = seed(&mut seeder);
    drop(seeder);
    let (ctx, _urls) = daemon_context(&paths);
    let ctx = ctx.with_provider_factory(factory);
    let board = ctx.sync.board().clone();
    let daemon = start_daemon(ctx, ServeConfig::default()).await;
    let client = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    let queue = Queue {
        _tmp: tmp,
        client,
        _daemon: daemon,
    };
    (queue, board, answer)
}

/// A daemon whose account "work" has its calendar on and a calendar that answers each call
/// only after `SLOW_CALL`, over the rows `seed` wrote for it, returned once the calendar task
/// is in its first pass; the daemon's status board and the seed's answer.
async fn held_in_a_pass<T>(seed: impl FnOnce(&mut Seeder, i64) -> T) -> (Queue, StatusBoard, T) {
    let calendar = MockCalendar::new();
    calendar.seed_calendar(own_calendar("primary"));
    calendar.with(|book| book.delay = SLOW_CALL);
    let factory = mock_factory(&MockProvider::new().with_calendar(calendar));
    let accounts = [account("work", WORK, true)];
    let (queue, board, answer) = daemon_with(&accounts, factory, |s| {
        let work = s.account("work", WORK);
        seed(s, work)
    })
    .await;
    let started = || shown(&board).is_some_and(|c| c.pass_running);
    tokio::time::timeout(START_WAIT, async {
        while !started() {
            tokio::time::sleep(LOOK_EVERY).await;
        }
    })
    .await
    .expect("the calendar task started its first pass");
    (queue, board, answer)
}

/// The calendar status of "work" on the board.
fn shown(board: &StatusBoard) -> Option<CalendarSyncStatus> {
    board.get(WORK).and_then(|status| status.calendar)
}

/// The outbox depth the board shows for "work".
fn shown_depth(board: &StatusBoard) -> CalendarQueueDepth {
    shown(board).expect("the calendar is on").writes
}

fn depth(queued: u64, sending: u64, failed: u64) -> CalendarQueueDepth {
    CalendarQueueDepth {
        queued,
        sending,
        failed,
    }
}

async fn writes(
    client: &DaemonClient,
    account: Option<&str>,
) -> Result<CalendarWritesResponse, OpError> {
    let request = CalendarWritesRequest {
        account: account.map(str::to_string),
    };
    client.call::<CalendarWrites>(&request).await
}

async fn undo(client: &DaemonClient, rows: Vec<RowToken>) -> Result<CalendarUndoResponse, OpError> {
    client
        .call::<CalendarUndo>(&CalendarUndoRequest { rows })
        .await
}

async fn retry(client: &DaemonClient, row: RowToken) -> Result<CalendarRetryResponse, OpError> {
    client
        .call::<CalendarRetry>(&CalendarRetryRequest { row })
        .await
}

/// Each listed row as (id, account, state).
async fn listed(client: &DaemonClient) -> Vec<(i64, String, WriteState)> {
    let reply = writes(client, None).await.unwrap();
    assert!(!reply.truncated);
    reply
        .writes
        .into_iter()
        .map(|w| (w.row.row, w.account, w.state))
        .collect()
}

#[tokio::test]
async fn the_queue_lists_the_accounts_with_their_calendar_on_by_row_id() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (q, rows) = daemon(&accounts, |s| {
        let (work, home, gone) = (
            s.account("work", WORK),
            s.account("home", HOME),
            s.account("gone", GONE),
        );
        let first = s.inflight(work, "w1", "e1");
        s.queue(home, "h1", "e1");
        s.queue(gone, "g1", "e1");
        let second = s.queue(work, "w2", "e2");
        [first, second]
    })
    .await;

    let expected = vec![
        (rows[0], "work".to_string(), WriteState::Sending),
        (rows[1], "work".to_string(), WriteState::Queued),
    ];
    assert_eq!(listed(&q.client).await, expected);
    for who in ["work", WORK] {
        let named = writes(&q.client, Some(who)).await.unwrap();
        let ids: Vec<i64> = named.writes.iter().map(|w| w.row.row).collect();
        assert_eq!(ids, rows, "{who}");
    }
}

#[tokio::test]
async fn a_named_account_with_its_calendar_off_is_not_found() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (q, ()) = daemon(&accounts, |s| {
        let home = s.account("home", HOME);
        s.queue(home, "h1", "e1");
    })
    .await;

    let refused = writes(&q.client, Some("home")).await.unwrap_err();

    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
}

#[tokio::test]
async fn a_named_account_the_config_does_not_have_gets_the_lookups_error() {
    let (q, ()) = daemon(&[account("work", WORK, true)], |_| ()).await;
    let unknown = "nobody";

    let refused = writes(&q.client, Some(unknown)).await.unwrap_err();

    let looked_up = find_account(&Config::default(), unknown).unwrap_err();
    assert_eq!(refused, looked_up);
}

#[tokio::test]
async fn undo_and_retry_refuse_bad_rows_and_tokens_and_never_quote_a_token() {
    let (q, rows) = daemon(&[account("work", WORK, true)], |s| {
        let work = s.account("work", WORK);
        s.one_of_each(work)
    })
    .await;
    let before = listed(&q.client).await;
    let bad_token = "not a token!";
    let too_many = vec![rows[0].clone(); MAX_UNDO_ROWS + 1];
    let refused_undos = [
        Vec::new(),
        too_many,
        vec![token(0, "t-pending")],
        vec![token(-3, "t-pending")],
        vec![rows[1].clone(), token(rows[0].row, bad_token)],
    ];

    for rows in refused_undos {
        let refused = undo(&q.client, rows).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
        assert!(!refused.message.contains(bad_token), "{refused:?}");
    }
    for row in [token(0, "t-failed"), token(rows[1].row, bad_token)] {
        let refused = retry(&q.client, row).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
        assert!(!refused.message.contains(bad_token), "{refused:?}");
    }
    assert_eq!(listed(&q.client).await, before, "nothing was written");
}

#[tokio::test]
async fn undo_takes_back_pending_and_failed_rows_and_answers_the_rest_too_late() {
    let (q, ([pending, failed, inflight, sent], other)) =
        daemon(&[account("work", WORK, true)], |s| {
            let work = s.account("work", WORK);
            let rows = s.one_of_each(work);
            (rows, s.queue(work, "t-other", "e-other"))
        })
        .await;
    let wrong_token = token(other, "t-pending");
    let unknown = token(other + 100, "t-unknown");
    let named = vec![
        inflight.clone(),
        wrong_token,
        pending.clone(),
        sent.clone(),
        failed.clone(),
        unknown.clone(),
    ];

    let answer = undo(&q.client, named).await.unwrap();

    assert_eq!(answer.undone, [pending.row, failed.row]);
    assert_eq!(
        answer.too_late,
        [inflight.row, other, sent.row, unknown.row]
    );
    let left: Vec<i64> = listed(&q.client).await.iter().map(|r| r.0).collect();
    assert_eq!(left, [sent.row, inflight.row, other]);
}

#[tokio::test]
async fn an_undo_naming_exactly_the_most_rows_is_taken() {
    let (q, [pending, ..]) = daemon(&[account("work", WORK, true)], |s| {
        let work = s.account("work", WORK);
        s.one_of_each(work)
    })
    .await;

    let answer = undo(&q.client, vec![pending.clone(); MAX_UNDO_ROWS]).await;

    let taken = CalendarUndoResponse {
        undone: vec![pending.row],
        too_late: Vec::new(),
        in_doubt: Vec::new(),
    };
    assert_eq!(answer, Ok(taken), "the most rows an undo may name");
}

#[tokio::test]
async fn an_undo_names_the_new_events_it_took_back_that_a_try_may_have_added() {
    let (q, (doubt, plain)) = daemon(&[account("work", WORK, true)], |s| {
        let work = s.account("work", WORK);
        let doubt = s.enqueue(new_event(work, "primary", "t-doubt", &"d".repeat(26)), NOW);
        s.write(CalendarOutboxWrite::Claim { account_id: work });
        let failure = Failure::Transient {
            error: "busy".into(),
            retry_at: NOW + HOUR,
        };
        let (id, found) = (doubt, None);
        s.write(CalendarOutboxWrite::Fail {
            id,
            failure,
            found,
            doubt: true,
        });
        let plain = new_event(work, "primary", "t-plain", &"p".repeat(26));
        (doubt, s.enqueue(plain, NOW))
    })
    .await;
    let named = vec![token(doubt, "t-doubt"), token(plain, "t-plain")];

    let answer = undo(&q.client, named).await.unwrap();

    let in_doubt = (answer.undone, answer.in_doubt);
    assert_eq!(in_doubt, (vec![doubt, plain], vec![doubt]));
}

#[tokio::test]
async fn retry_queues_a_failed_row_again_and_no_other() {
    let (q, [pending, failed, inflight, sent]) = daemon(&[account("work", WORK, true)], |s| {
        let work = s.account("work", WORK);
        s.one_of_each(work)
    })
    .await;

    for row in [pending, inflight, sent, token(failed.row, "t-pending")] {
        let answer = retry(&q.client, row.clone()).await.unwrap();
        assert!(!answer.retried, "{}", row.row);
    }
    let answer = retry(&q.client, failed.clone()).await.unwrap();

    assert!(answer.retried);
    let shown = listed(&q.client).await;
    let again = shown.iter().find(|r| r.0 == failed.row).unwrap();
    assert_eq!(again.2, WriteState::Queued);
}

#[tokio::test]
async fn an_undo_puts_the_new_depth_on_the_board_before_it_answers() {
    let (q, board, later) = held_in_a_pass(|s, work| s.queue_later(work, "t-later", "e")).await;
    assert_eq!(shown_depth(&board), depth(1, 0, 0), "the task's own depth");

    let answer = undo(&q.client, vec![token(later, "t-later")])
        .await
        .unwrap();

    assert_eq!(answer.undone, [later]);
    assert_eq!(shown_depth(&board), depth(0, 0, 0), "taken back");
}

#[tokio::test]
async fn a_retry_puts_the_new_depth_on_the_board_before_it_answers() {
    let (q, board, failed) = held_in_a_pass(|s, work| s.failed(work, "t-failed", "e")).await;
    assert_eq!(shown_depth(&board), depth(0, 0, 1), "the task's own depth");

    let answer = retry(&q.client, token(failed, "t-failed")).await.unwrap();

    assert!(answer.retried);
    assert_eq!(shown_depth(&board), depth(1, 0, 0), "queued again");
}

#[tokio::test]
async fn an_answer_puts_the_new_depth_on_the_board_before_it_answers() {
    let (q, board, event) = held_in_a_pass(Seeder::invitation).await;
    assert_eq!(shown_depth(&board), depth(0, 0, 0), "the task's own depth");
    let request = CalendarRespondRequest {
        target: RespondTarget::Event {
            id: event,
            series: false,
        },
        answer: Answer::Accepted,
        note: None,
        grace: true,
        client_token: "t-answer".into(),
    };

    let outcome = q.client.call::<CalendarRespond>(&request).await.unwrap();

    assert!(
        matches!(outcome, RespondOutcome::Queued { .. }),
        "{outcome:?}"
    );
    assert_eq!(shown_depth(&board), depth(1, 0, 0), "queued");
}

#[tokio::test]
async fn a_long_queue_keeps_its_oldest_rows_within_the_reply_budget() {
    let addresses: Vec<String> = (0..BUSY_ACCOUNTS)
        .map(|n| format!("a{n}@example.com"))
        .collect();
    let accounts: Vec<String> = addresses
        .iter()
        .enumerate()
        .map(|(n, address)| account(&format!("a{n}"), address, true))
        .collect();
    let error = "\u{1}".repeat(1_024);
    let (q, seeded) = daemon(&accounts, |s| {
        let account_ids: Vec<i64> = addresses
            .iter()
            .enumerate()
            .map(|(n, address)| s.account(&format!("a{n}"), address))
            .collect();
        // The last account's rows first, so id order is not account order.
        let mut rows = Vec::new();
        for id in account_ids.into_iter().rev() {
            rows.extend(s.failed_rows(id, MAX_FAILED_WRITES, &error));
        }
        rows
    })
    .await;

    let reply = writes(&q.client, None).await.unwrap();

    assert!(reply.truncated);
    let kept: Vec<i64> = reply.writes.iter().map(|w| w.row.row).collect();
    assert_ne!(kept, Vec::<i64>::new());
    assert_eq!(kept, seeded[..kept.len()], "the lowest ids, in order");
    let encoded = serde_json::to_vec(&reply).unwrap();
    assert!(encoded.len() < MAX_FRAME_BYTES, "{}", encoded.len());
    let shown_error = reply.writes[0].last_error.as_ref().unwrap();
    assert_eq!(shown_error.get(), &error);
}

#[test]
fn the_three_writes_come_before_image_remote_and_are_retry_safe() {
    let three = [
        names::CALENDAR_WRITES,
        names::CALENDAR_UNDO,
        names::CALENDAR_RETRY,
    ];
    assert_eq!(names::ALL.len(), 46);
    assert_eq!(names::ALL.last(), Some(&names::IMAGE_REMOTE));
    assert_eq!(names::ALL[36..39], three);
    for name in three {
        assert!(retry_safe(name), "{name}");
    }
}
