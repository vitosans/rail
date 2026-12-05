//! `calendar.create` through a real daemon, over a store the test seeds before the daemon
//! starts: the row it queues, the key a new event gets, the grace and a repeated token. The
//! rig here serves the other event-write tests: deletions, saving again, the board and
//! `calendar.change` in the child modules, the refusals in `calendar_edit_refusal_tests`, and
//! changes in `calendar_edit_update_tests`. The offline provider has no calendar, so no calendar
//! task runs and nothing sends the rows.

mod board_tests;
mod change_tests;
mod delete_tests;
mod replace_tests;
mod size_tests;

use std::sync::Arc;

use jiff::Timestamp;

use super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::calendar_respond_tests::{DAY, HALF_HOUR, nine};
use crate::accounts::find_account;
use crate::auth::unix_now;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{CalendarWindow, RemoteCalendar, RemoteEvent, Response, Role};
use crate::config::{Config, load};
use crate::daemon::{Connector, DaemonClient, ServeConfig};
use crate::ops::op::{CalendarCreate, CalendarDelete};
use crate::ops::{
    CalendarCreateRequest, CalendarDeleteRequest, CalendarWriteResponse, EventDraft, EventTimes,
    Guest, OpError, RowToken, WriteScope,
};
use crate::paths::Paths;
use crate::provider::mock::calendar::{own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{
    CalendarOutboxKind, CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxWrite,
    NewCalendarWrite,
};
use crate::store::outbox::Failure;
use crate::sync::{ProviderFactory, StatusBoard};
use crate::test_support::{daemon_context, offline_factory, start_daemon};

/// A Microsoft 365 account with its calendar on.
pub(super) const CORP_ACCOUNT: &str = "\n[[accounts]]\nname = \"corp\"\nkind = \"m365\"\n\
    address = \"corp@example.com\"\nclient_id = \"cid\"\ncalendar = true\n";
const GENERAL: &str = "[general]\nsecrets = \"file\"\n";
/// When the seed writes the store (Unix seconds).
pub(super) const NOW: i64 = 1_790_000_000;
pub(super) const TITLE: &str = "Budget sync";
pub(super) const TEXT: &str = "Title: Budget sync\nWhere: Room 4\n\nAgenda in the doc.\n";
/// The characters a create key is drawn from.
const KEY_ALPHABET: &str = "abcdefghijklmnopqrstuv0123456789";
/// How long a change queued with `grace` waits, in seconds.
const GRACE: i64 = 10;

/// A daemon over a store the test seeded, and the paths of its profile.
pub(super) struct Edits {
    _tmp: tempfile::TempDir,
    pub(super) paths: Paths,
    pub(super) client: DaemonClient,
    _daemon: tokio::task::JoinHandle<Result<(), OpError>>,
}

/// Writes accounts, calendars, events and outbox rows into the store before the daemon starts.
pub(super) struct Seed {
    store: Store,
    config: Config,
}

impl Seed {
    /// The store id of the configured account `name`.
    pub(super) fn account(&mut self, name: &str) -> i64 {
        let account = find_account(&self.config, name).unwrap();
        self.store.upsert_account(account).unwrap()
    }

    /// Store `calendars` as the account's whole calendar list; their ids, in order.
    pub(super) fn calendars(
        &mut self,
        account_id: i64,
        calendars: Vec<RemoteCalendar>,
    ) -> Vec<i64> {
        let write = CalendarWrite::Calendars {
            account_id,
            calendars,
        };
        match self.store.calendar_write(&write, NOW).unwrap() {
            CalendarOutcome::Calendars(ids) => ids,
            other => panic!("a calendars write answers its ids, not {other:?}"),
        }
    }

    /// Store `events` as everything the calendar's last pass found; their ids, in order.
    pub(super) fn events(&mut self, calendar_id: i64, events: Vec<RemoteEvent>) -> Vec<i64> {
        let remotes: Vec<String> = events.iter().map(|e| e.remote_id.clone()).collect();
        let at = |second: i64| Timestamp::from_second(second).unwrap();
        let window = CalendarWindow {
            from: at(nine() - 30 * DAY),
            to: at(nine() + 30 * DAY),
        };
        let write = CalendarWrite::Events {
            calendar_id,
            window,
            events,
        };
        self.store.calendar_write(&write, NOW).unwrap();
        (remotes.iter())
            .map(|remote| self.event_id(calendar_id, remote))
            .collect()
    }

    fn event_id(&self, calendar_id: i64, remote: &str) -> i64 {
        let query = "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2";
        (self.store.conn())
            .query_row(query, rusqlite::params![calendar_id, remote], |r| r.get(0))
            .unwrap()
    }

    /// `write` to the outbox at `NOW`, and its answer.
    pub(super) fn write(&mut self, write: CalendarOutboxWrite) -> CalendarOutboxOutcome {
        match self
            .store
            .calendar_write(&CalendarWrite::Outbox(write), NOW)
            .unwrap()
        {
            CalendarOutcome::Outbox(outcome) => *outcome,
            other => panic!("an outbox write answers its outcome, not {other:?}"),
        }
    }

    /// Queue `new` at `NOW`; its row.
    pub(super) fn queue(&mut self, new: NewCalendarWrite) -> i64 {
        match self.write(CalendarOutboxWrite::Enqueue(Box::new(new))) {
            CalendarOutboxOutcome::Enqueued { row } => row,
            other => panic!("an enqueue answers its row, not {other:?}"),
        }
    }

    /// Claim the account's next row at `NOW`, as the sender does before it sends.
    pub(super) fn claim(&mut self, account_id: i64) -> Option<i64> {
        match self.write(CalendarOutboxWrite::Claim { account_id }) {
            CalendarOutboxOutcome::Claimed(row) => row.map(|row| row.id),
            other => panic!("a claim answers what it took, not {other:?}"),
        }
    }

    /// Settle claimed row `id` with `failure`, in doubt or not.
    pub(super) fn fail(&mut self, id: i64, failure: Failure, doubt: bool) {
        let found = None;
        self.write(CalendarOutboxWrite::Fail {
            id,
            failure,
            found,
            doubt,
        });
    }
}

/// A daemon over a config of `accounts` and a store `seed` wrote before it started; the seed's
/// answer.
pub(super) async fn edits<T>(accounts: &[String], seed: impl FnOnce(&mut Seed) -> T) -> (Edits, T) {
    let (running, _, answer) = edits_with(accounts, offline_factory(), seed).await;
    (running, answer)
}

/// `edits`, whose accounts get their provider from `factory`; also the daemon's status board.
pub(super) async fn edits_with<T>(
    accounts: &[String],
    factory: ProviderFactory,
    seed: impl FnOnce(&mut Seed) -> T,
) -> (Edits, StatusBoard, T) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let config = format!("{GENERAL}{}", accounts.concat());
    std::fs::write(paths.config_file(), config).unwrap();
    let mut seeder = Seed {
        store: Store::open(&paths.db_file()).unwrap(),
        config: load(&paths.config_file()).unwrap(),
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
    let running = Edits {
        _tmp: tmp,
        paths,
        client,
        _daemon: daemon,
    };
    (running, board, answer)
}

/// What the rig seeded: the account's id, its calendar's, and each held event's, in order.
pub(super) struct Held {
    pub(super) account: i64,
    pub(super) calendar: i64,
    pub(super) events: Vec<i64>,
}

/// The account `name` of `accounts` with one calendar, `primary`, holding `held`.
pub(super) async fn one_calendar(
    accounts: &[String],
    name: &str,
    held: Vec<RemoteEvent>,
) -> (Edits, Held) {
    edits(accounts, |s| {
        let account = s.account(name);
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let events = s.events(calendar, held);
        Held {
            account,
            calendar,
            events,
        }
    })
    .await
}

/// The Google account "work" with one calendar, `primary`, holding `held`.
pub(super) async fn work_with(held: Vec<RemoteEvent>) -> (Edits, Held) {
    one_calendar(&[account("work", WORK, true)], "work", held).await
}

/// An event on the Monday at nine that the account organizes.
pub(super) fn organized(remote: &str) -> RemoteEvent {
    RemoteEvent {
        my_response: Response::Organizer,
        ..timed_event(remote, nine(), nine() + HALF_HOUR)
    }
}

/// An occurrence of the series "weekly", `days` after the Monday, that the account organizes.
pub(super) fn weekly(remote: &str, days: i64) -> RemoteEvent {
    let start = nine() + days * DAY;
    RemoteEvent {
        series_remote: Some("weekly".into()),
        my_response: Response::Organizer,
        ical_uid: Some(format!("uid-{remote}")),
        ..timed_event(remote, start, start + HALF_HOUR)
    }
}

/// A new event on the Monday at nine with one guest.
pub(super) fn draft() -> EventDraft {
    EventDraft {
        title: TITLE.into(),
        place: "Room 4".into(),
        times: EventTimes::Timed {
            starts_at: nine(),
            ends_at: nine() + HALF_HOUR,
        },
        description: "Agenda in the doc.".into(),
        guests: vec![Guest {
            address: "dana@example.com".into(),
            name: Some("Dana Reyes".into()),
            role: Role::Required,
        }],
        meeting: None,
        repeat: None,
    }
}

/// `draft` for calendar `calendar`, read in Los Angeles, with no grace, under `token`.
pub(super) fn create_request(calendar: i64, token: &str) -> CalendarCreateRequest {
    CalendarCreateRequest {
        calendar,
        draft: draft(),
        zone: LOS_ANGELES.into(),
        text: TEXT.into(),
        replaces: None,
        grace: false,
        client_token: token.into(),
    }
}

pub(super) fn delete_request(event: i64, scope: WriteScope, token: &str) -> CalendarDeleteRequest {
    CalendarDeleteRequest {
        event,
        scope,
        grace: false,
        client_token: token.into(),
    }
}

pub(super) async fn create(
    client: &DaemonClient,
    request: &CalendarCreateRequest,
) -> Result<CalendarWriteResponse, OpError> {
    client.call::<CalendarCreate>(request).await
}

pub(super) async fn delete(
    client: &DaemonClient,
    request: &CalendarDeleteRequest,
) -> Result<CalendarWriteResponse, OpError> {
    client.call::<CalendarDelete>(request).await
}

/// Every outbox row of the account, by id.
pub(super) fn rows(d: &Edits, account_id: i64) -> Vec<CalendarOutboxRow> {
    let store = Store::open_reader(&d.paths.db_file()).unwrap();
    store.calendar_writes(&[account_id]).unwrap()
}

/// The answer naming row `row` queued with `client_token`.
pub(super) fn written(row: i64, client_token: &str) -> CalendarWriteResponse {
    CalendarWriteResponse {
        row: token(row, client_token),
    }
}

pub(super) fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

/// Account `account_id`'s new event in its calendar `calendar_remote`, queued with `token` and
/// the create key `key`, which is also its chosen id.
pub(super) fn new_event(
    account_id: i64,
    calendar_remote: &str,
    token: &str,
    key: &str,
) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id,
        change: CalendarChange::Create {
            draft: draft(),
            zone: LOS_ANGELES.into(),
            text: TEXT.into(),
        },
        scope: ChangeScope::One,
        calendar_remote: calendar_remote.into(),
        event_id: None,
        event_remote: Some(key.into()),
        series_remote: None,
        label: TITLE.into(),
        starts_at: Some(nine()),
        start_date: None,
        not_before: NOW,
        client_token: token.into(),
        message_id: None,
        ical_uid: None,
        create_key: Some(key.into()),
    }
}

/// Whether `key` is a create key: 26 characters of `KEY_ALPHABET`.
fn is_key(key: &str) -> bool {
    key.chars().count() == 26 && key.chars().all(|c| KEY_ALPHABET.contains(c))
}

/// A new event's row as the tests compare it: the kind, scope and calendar; the event, series,
/// UID and message it names; the label and start; the change.
type CreateFields = (
    (CalendarOutboxKind, ChangeScope, String),
    (Option<i64>, Option<String>, Option<String>, Option<i64>),
    (String, Option<i64>, Option<String>),
    Option<CalendarChange>,
);

/// The fields of a new event's row that do not depend on the key or the time.
fn create_fields(row: &CalendarOutboxRow) -> CreateFields {
    (
        (row.kind, row.scope, row.calendar_remote.clone()),
        (
            row.event_id,
            row.series_remote.clone(),
            row.ical_uid.clone(),
            row.message_id,
        ),
        (row.label.clone(), row.starts_at, row.start_date.clone()),
        row.change.clone(),
    )
}

fn create_expected(draft: EventDraft, starts: (Option<i64>, Option<&str>)) -> CreateFields {
    (
        (
            CalendarOutboxKind::Create,
            ChangeScope::One,
            "primary".to_string(),
        ),
        (None::<i64>, None::<String>, None::<String>, None::<i64>),
        (TITLE.to_string(), starts.0, starts.1.map(str::to_string)),
        Some(CalendarChange::Create {
            draft,
            zone: LOS_ANGELES.into(),
            text: TEXT.into(),
        }),
    )
}

#[tokio::test]
async fn a_new_google_event_queues_a_row_with_its_key_as_its_chosen_id() {
    let (d, held) = work_with(Vec::new()).await;
    let before = unix_now();

    let answer = create(&d.client, &create_request(held.calendar, "tok-1")).await;

    let after = unix_now();
    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{answer:?}");
    let row = &queued[0];
    assert_eq!(answer, Ok(written(row.id, "tok-1")));
    assert_eq!(
        create_fields(row),
        create_expected(draft(), (Some(nine()), None))
    );
    let key = row.create_key.clone().unwrap_or_default();
    assert!(is_key(&key), "{key}");
    assert_eq!(row.event_remote.as_deref(), Some(key.as_str()));
    assert!((before..=after).contains(&row.not_before), "no grace");
}

#[tokio::test]
async fn a_new_microsoft_365_event_has_a_key_and_names_no_event() {
    let (d, held) = one_calendar(&[CORP_ACCOUNT.to_string()], "corp", Vec::new()).await;

    let answer = create(&d.client, &create_request(held.calendar, "tok-1")).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{answer:?}");
    let row = &queued[0];
    assert!(
        is_key(row.create_key.as_deref().unwrap_or_default()),
        "{row:?}"
    );
    assert_eq!(row.event_remote, None);
    assert_eq!(
        create_fields(row),
        create_expected(draft(), (Some(nine()), None))
    );
}

#[tokio::test]
async fn an_all_day_new_event_starts_on_its_date_and_two_events_draw_two_keys() {
    let (d, held) = work_with(Vec::new()).await;
    let all_day = EventDraft {
        times: EventTimes::AllDay {
            start_date: "2026-11-02".into(),
            end_date: "2026-11-03".into(),
        },
        ..draft()
    };
    let request = CalendarCreateRequest {
        draft: all_day.clone(),
        ..create_request(held.calendar, "tok-1")
    };

    let first = create(&d.client, &request).await;
    let second = create(&d.client, &create_request(held.calendar, "tok-2")).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 2, "{first:?} {second:?}");
    assert_eq!(
        create_fields(&queued[0]),
        create_expected(all_day, (None, Some("2026-11-02")))
    );
    assert_ne!(queued[0].create_key, queued[1].create_key);
}

/// The draft is queued as the rules read it: a guest's name trimmed, and the account's own
/// address left out.
#[tokio::test]
async fn the_draft_is_queued_as_the_rules_read_it() {
    let (d, held) = work_with(Vec::new()).await;
    let mut guests = draft().guests;
    guests[0].name = Some("  Dana Reyes ".into());
    guests.push(Guest {
        address: "Me@Example.com".into(),
        name: None,
        role: Role::Optional,
    });
    let request = CalendarCreateRequest {
        draft: EventDraft { guests, ..draft() },
        ..create_request(held.calendar, "tok-1")
    };

    let answer = create(&d.client, &request).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{answer:?}");
    assert_eq!(
        create_fields(&queued[0]),
        create_expected(draft(), (Some(nine()), None))
    );
}

#[tokio::test]
async fn the_zone_is_queued_in_its_database_spelling() {
    let (d, held) = work_with(Vec::new()).await;
    let request = CalendarCreateRequest {
        zone: "america/los_angeles".into(),
        ..create_request(held.calendar, "tok-1")
    };

    let answer = create(&d.client, &request).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{answer:?}");
    let zone = match &queued[0].change {
        Some(CalendarChange::Create { zone, .. }) => zone.clone(),
        other => format!("{other:?}"),
    };
    assert_eq!(zone, LOS_ANGELES);
}

#[tokio::test]
async fn grace_holds_a_new_event_back_and_no_grace_does_not() {
    let (d, held) = work_with(Vec::new()).await;
    let held_back = CalendarCreateRequest {
        grace: true,
        ..create_request(held.calendar, "tok-1")
    };
    let before = unix_now();

    let first = create(&d.client, &held_back).await;
    let second = create(&d.client, &create_request(held.calendar, "tok-2")).await;

    let after = unix_now();
    let not_before: Vec<i64> = rows(&d, held.account)
        .iter()
        .map(|r| r.not_before)
        .collect();
    assert_eq!(not_before.len(), 2, "{first:?} {second:?}");
    assert!(
        (before + GRACE..=after + GRACE).contains(&not_before[0]),
        "{not_before:?}"
    );
    assert!((before..=after).contains(&not_before[1]), "{not_before:?}");
}

#[tokio::test]
async fn a_repeated_token_answers_the_same_row_and_queues_no_second() {
    let (d, held) = work_with(Vec::new()).await;
    let request = create_request(held.calendar, "tok-1");

    let first = create(&d.client, &request).await;
    let again = create(&d.client, &request).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{first:?}");
    assert_eq!(first, Ok(written(queued[0].id, "tok-1")));
    assert_eq!(again, first);
}
