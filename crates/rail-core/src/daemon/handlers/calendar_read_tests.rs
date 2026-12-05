//! `calendar.list`, `calendar.events` and `calendar.event` through a real daemon, over a store
//! the test seeds before the daemon starts: who can be read, which instants a span of local days
//! covers, and the checks a request meets first. The offline provider has no calendar, so no
//! calendar task runs and the store holds exactly what the test wrote.

use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use serde_json::Value;

use crate::calendar::change::ChangeScope;
use crate::calendar::model::{CalendarWindow, RemoteCalendar, RemoteEvent};
use crate::config::{AccountConfig, load};
use crate::daemon::{Connector, DaemonClient, ServeConfig, retry_safe};
use crate::ops::op::{CalendarEvent, CalendarEvents, CalendarList};
use crate::ops::{
    CalendarEventRequest, CalendarEventsRequest, CalendarEventsResponse, CalendarInfo,
    CalendarListRequest, ErrorCode, EventDetail, OpError, names,
};
use crate::paths::Paths;
use crate::provider::mock::calendar::{all_day_event, own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite};
use crate::test_support::{daemon_context, start_daemon};

pub(super) const LOS_ANGELES: &str = "America/Los_Angeles";
pub(super) const WORK: &str = "me@example.com";
const TEAM: &str = "team@example.com";
const HOME: &str = "home@example.com";
const GONE: &str = "gone@example.com";
const GENERAL: &str = "[general]\nsecrets = \"file\"\n";
/// When the seeded calendars were synced (Unix seconds).
const SYNCED_AT: i64 = 1_790_000_000;
/// The span every seeded calendar's last pass covered, as whole UTC years.
const WINDOW_YEARS: (i16, i16) = (2026, 2028);
/// The day most tests read: a Monday.
const MONDAY: (&str, &str) = ("2026-11-02", "2026-11-03");

/// A Gmail account's `[[accounts]]` block, with its calendar on or off.
pub(super) fn account(name: &str, address: &str, calendar: bool) -> String {
    format!(
        "\n[[accounts]]\nname = \"{name}\"\nkind = \"gmail\"\naddress = \"{address}\"\n\
         client_id = \"cid\"\nclient_secret = \"GOCSPX-test-secret\"\ncalendar = {calendar}\n"
    )
}

/// A daemon reading the store a test seeded.
pub(super) struct Reads {
    _tmp: tempfile::TempDir,
    pub(super) client: DaemonClient,
    _daemon: tokio::task::JoinHandle<Result<(), OpError>>,
}

/// Writes accounts, calendars and events into the store before the daemon starts.
pub(super) struct Seeder {
    store: Store,
    template: AccountConfig,
}

impl Seeder {
    /// The store id of an account named `name` at `address`, listed in `config.toml` or not.
    pub(super) fn account(&mut self, name: &str, address: &str) -> i64 {
        let account = AccountConfig {
            name: name.into(),
            address: address.into(),
            ..self.template.clone()
        };
        self.store.upsert_account(&account).unwrap()
    }

    /// Store `calendars` as the account's calendar list; their ids, in the order given.
    pub(super) fn calendars(
        &mut self,
        account_id: i64,
        calendars: Vec<RemoteCalendar>,
    ) -> Vec<i64> {
        let write = CalendarWrite::Calendars {
            account_id,
            calendars,
        };
        let CalendarOutcome::Calendars(ids) = self.store.calendar_write(&write, SYNCED_AT).unwrap()
        else {
            panic!("a calendars write answers its ids");
        };
        ids
    }

    /// Store `events` as everything the calendar's last pass found.
    pub(super) fn events(&mut self, calendar_id: i64, events: Vec<RemoteEvent>) {
        let write = CalendarWrite::Events {
            calendar_id,
            window: window(),
            events,
        };
        self.store.calendar_write(&write, SYNCED_AT).unwrap();
    }

    /// Queue account `who`'s `change` (its payload) in its calendar `primary` with `token`,
    /// about the stored event `about` (none for a new event, which gets a create key); its row.
    pub(super) fn queue(
        &mut self,
        who: i64,
        token: &str,
        change: Value,
        about: Option<(i64, &str)>,
    ) -> i64 {
        let new = NewCalendarWrite {
            account_id: who,
            change: serde_json::from_value(change).unwrap(),
            scope: ChangeScope::One,
            calendar_remote: "primary".into(),
            event_id: about.map(|(id, _)| id),
            event_remote: about.map(|(_, remote)| remote.into()),
            series_remote: None,
            label: String::new(),
            starts_at: None,
            start_date: None,
            not_before: 0,
            client_token: token.into(),
            message_id: None,
            ical_uid: None,
            create_key: about.is_none().then(|| "k".repeat(26)),
        };
        let write = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(new)));
        let outcome = self.store.calendar_write(&write, SYNCED_AT).unwrap();
        let CalendarOutcome::Outbox(outbox) = outcome else {
            panic!("an outbox write answers its outcome");
        };
        let CalendarOutboxOutcome::Enqueued { row } = *outbox else {
            panic!("an enqueue answers its row");
        };
        row
    }

    /// The store id of the calendar's event `remote`.
    pub(super) fn event_id(&self, calendar_id: i64, remote: &str) -> i64 {
        self.store
            .conn()
            .query_row(
                "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2",
                rusqlite::params![calendar_id, remote],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// One calendar, `remote`, for the account `name` at `address`, holding `events`; the
    /// calendar's id.
    pub(super) fn calendar_of(
        &mut self,
        (name, address): (&str, &str),
        remote: &str,
        events: Vec<RemoteEvent>,
    ) -> i64 {
        let account_id = self.account(name, address);
        let id = self.calendars(account_id, vec![own_calendar(remote)])[0];
        self.events(id, events);
        id
    }
}

fn window() -> CalendarWindow {
    let start = |year: i16| {
        date(year, 1, 1)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
    };
    CalendarWindow {
        from: start(WINDOW_YEARS.0),
        to: start(WINDOW_YEARS.1),
    }
}

/// A daemon over a config of `accounts` (the first is the template every seeded account copies)
/// and a store `seed` wrote before it started; the seed's answer.
pub(super) async fn reads<T>(
    accounts: &[String],
    seed: impl FnOnce(&mut Seeder) -> T,
) -> (Reads, T) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.config_file(),
        format!("{GENERAL}{}", accounts.concat()),
    )
    .unwrap();
    let template = load(&paths.config_file()).unwrap().accounts[0].clone();
    let mut seeder = Seeder {
        store: Store::open(&paths.db_file()).unwrap(),
        template,
    };
    let answer = seed(&mut seeder);
    drop(seeder);
    let (ctx, _urls) = daemon_context(&paths);
    let daemon = start_daemon(ctx, ServeConfig::default()).await;
    let client = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    let reads = Reads {
        _tmp: tmp,
        client,
        _daemon: daemon,
    };
    (reads, answer)
}

/// The instant, in Unix seconds, of `hour`:`minute` on `day` in Los Angeles.
pub(super) fn local(day: Date, hour: i8, minute: i8) -> i64 {
    let zone = TimeZone::get(LOS_ANGELES).unwrap();
    day.at(hour, minute, 0, 0)
        .to_zoned_datetime(zone)
        .unwrap()
        .timestamp()
        .as_second()
}

/// The days from `from` up to `to` (exclusive), read in Los Angeles from every calendar.
pub(super) fn span(from: &str, to: &str) -> CalendarEventsRequest {
    CalendarEventsRequest {
        from: from.into(),
        to: to.into(),
        time_zone: LOS_ANGELES.into(),
        account: None,
        calendars: None,
    }
}

pub(super) async fn events(
    client: &DaemonClient,
    request: &CalendarEventsRequest,
) -> Result<CalendarEventsResponse, OpError> {
    client.call::<CalendarEvents>(request).await
}

pub(super) async fn event(client: &DaemonClient, id: i64) -> Result<EventDetail, OpError> {
    client
        .call::<CalendarEvent>(&CalendarEventRequest { id })
        .await
}

async fn list(client: &DaemonClient, account: Option<&str>) -> Result<Vec<CalendarInfo>, OpError> {
    let request = CalendarListRequest {
        account: account.map(str::to_string),
    };
    Ok(client.call::<CalendarList>(&request).await?.calendars)
}

/// The remote id of each event in a reply, read back from the mock's `Event <remote>` summary.
pub(super) fn remotes(reply: &CalendarEventsResponse) -> Vec<String> {
    reply
        .events
        .iter()
        .map(|e| e.summary.get().trim_start_matches("Event ").to_string())
        .collect()
}

/// A half-hour event `remote` at 09:00 on `day` in Los Angeles.
fn at_nine(remote: &str, day: Date) -> RemoteEvent {
    let start = local(day, 9, 0);
    timed_event(remote, start, start + 1800)
}

fn monday() -> Date {
    date(2026, 11, 2)
}

#[tokio::test]
async fn a_bad_span_or_zone_is_invalid_input_before_anything_is_read() {
    let (h, ()) = reads(&[account("work", WORK, true)], |_| ()).await;
    let bad = [
        span("2026-11-31", "2026-12-01"),
        span("2026-12-01", "2026-12-01"),
        span("2026-12-02", "2026-12-01"),
        span("2026-01-01", "2027-02-06"),
        CalendarEventsRequest {
            time_zone: "Mars/Olympus_Mons".into(),
            ..span(MONDAY.0, MONDAY.1)
        },
    ];
    for request in &bad {
        let error = events(&h.client, request).await.unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "{request:?}: {error:?}"
        );
    }
    let longest = span("2026-01-01", "2027-02-05");
    let reply = events(&h.client, &longest).await.unwrap();
    assert!(
        reply.events.is_empty() && !reply.truncated,
        "400 days are allowed"
    );
}

#[tokio::test]
async fn only_accounts_listed_with_their_calendar_on_are_listed_or_read() {
    let config = [account("work", WORK, true), account("home", HOME, false)];
    let (h, ids) = reads(&config, |seed| {
        [
            seed.calendar_of(("work", WORK), "primary", vec![at_nine("w", monday())]),
            // Its calendar is off, but its rows are still stored, as a disable leaves them
            // until its delete runs.
            seed.calendar_of(("home", HOME), "primary", vec![at_nine("h", monday())]),
            // An account no longer in config.toml.
            seed.calendar_of(("gone", GONE), "primary", vec![at_nine("g", monday())]),
        ]
    })
    .await;

    let listed = list(&h.client, None).await.unwrap();
    let seen: Vec<_> = listed
        .iter()
        .map(|c| (c.id, c.account.as_str(), c.address.as_str()))
        .collect();
    assert_eq!(seen, [(ids[0], "work", WORK)]);
    assert_eq!(listed[0].name.get(), "Calendar primary");
    assert_eq!(listed[0].synced_at, Some(SYNCED_AT));

    let every = CalendarEventsRequest {
        calendars: Some(ids.to_vec()),
        ..span(MONDAY.0, MONDAY.1)
    };
    let reply = events(&h.client, &every).await.unwrap();
    assert_eq!(
        remotes(&reply),
        ["w"],
        "a hidden calendar asked for is ignored"
    );
    let reply = events(&h.client, &span(MONDAY.0, MONDAY.1)).await.unwrap();
    assert_eq!(remotes(&reply), ["w"]);
}

#[tokio::test]
async fn a_hidden_event_is_not_found_with_the_same_words_as_one_that_never_was() {
    let config = [account("work", WORK, true), account("home", HOME, false)];
    let (h, ids) = reads(&config, |seed| {
        [("work", WORK), ("home", HOME), ("gone", GONE)].map(|who| {
            let calendar = seed.calendar_of(who, "primary", vec![at_nine("e", monday())]);
            seed.event_id(calendar, "e")
        })
    })
    .await;

    let shown = event(&h.client, ids[0]).await.unwrap();
    assert_eq!(shown.event.id, ids[0]);
    let never = ids.iter().max().unwrap() + 1;
    for id in [ids[1], ids[2], never] {
        let error = event(&h.client, id).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "#{id}: {error:?}");
        assert_eq!(error.message, format!("no calendar event #{id}"));
    }
}

#[tokio::test]
async fn the_account_and_calendar_filters_narrow_what_is_read() {
    let config = [account("work", WORK, true), account("team", TEAM, true)];
    let (h, [primary, side, team]) = reads(&config, |seed| {
        let work = seed.account("work", WORK);
        let ids = seed.calendars(work, vec![own_calendar("primary"), own_calendar("side")]);
        seed.events(ids[0], vec![at_nine("w1", monday())]);
        let later = local(monday(), 10, 0);
        seed.events(ids[1], vec![timed_event("w2", later, later + 1800)]);
        let team = seed.calendar_of(("team", TEAM), "primary", vec![at_nine("t", monday())]);
        [ids[0], ids[1], team]
    })
    .await;

    let teams: Vec<i64> = list(&h.client, Some("team"))
        .await
        .unwrap()
        .iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(teams, [team]);
    let works: Vec<i64> = list(&h.client, Some(WORK))
        .await
        .unwrap()
        .iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(works, [primary, side], "an address names its account too");

    let read = |account: Option<&str>, calendars: Option<Vec<i64>>| CalendarEventsRequest {
        account: account.map(str::to_string),
        calendars,
        ..span(MONDAY.0, MONDAY.1)
    };
    let cases = [
        (read(None, None), vec!["w1", "t", "w2"]),
        (read(Some("work"), None), vec!["w1", "w2"]),
        (read(None, Some(vec![side])), vec!["w2"]),
        (read(Some("team"), Some(vec![side])), vec![]),
    ];
    for (request, expected) in cases {
        let reply = events(&h.client, &request).await.unwrap();
        assert_eq!(remotes(&reply), expected, "{request:?}");
    }
}

#[tokio::test]
async fn naming_an_account_whose_calendar_is_off_or_no_account_is_not_found() {
    let config = [account("work", WORK, true), account("home", HOME, false)];
    let (h, ()) = reads(&config, |seed| {
        seed.calendar_of(("home", HOME), "primary", vec![at_nine("h", monday())]);
    })
    .await;

    let off = CalendarEventsRequest {
        account: Some("home".into()),
        ..span(MONDAY.0, MONDAY.1)
    };
    let errors = [
        list(&h.client, Some("home")).await.unwrap_err(),
        events(&h.client, &off).await.unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.code, ErrorCode::NotFound, "{error:?}");
        assert_eq!(error.message, "the calendar of \"home\" is off");
        assert_eq!(
            error.hint.as_deref(),
            Some("run `rail calendar enable home`")
        );
    }
    let error = list(&h.client, Some("nobody")).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound, "{error:?}");
}

#[tokio::test]
async fn a_los_angeles_day_runs_from_its_midnight_to_the_next_with_25_or_23_hours() {
    let (nov1, nov2, nov3) = (date(2026, 11, 1), date(2026, 11, 2), date(2026, 11, 3));
    let (mar8, mar9) = (date(2026, 3, 8), date(2026, 3, 9));
    assert_eq!(local(nov2, 0, 0) - local(nov1, 0, 0), 25 * 3600);
    assert_eq!(local(mar9, 0, 0) - local(mar8, 0, 0), 23 * 3600);
    let half_hour = |remote: &str, start: i64| timed_event(remote, start, start + 1800);
    let seeded = vec![
        timed_event(
            "ends-at-midnight",
            local(nov1, 0, 0) - 3600,
            local(nov1, 0, 0),
        ),
        half_hour("fall-first", local(nov1, 0, 0)),
        half_hour("fall-last", local(nov1, 23, 30)),
        half_hour("fall-after", local(nov2, 0, 0)),
        all_day_event("fall-all-day", nov1, nov2),
        all_day_event("next-day", nov2, nov3),
        half_hour("spring-first", local(mar8, 0, 0)),
        half_hour("spring-last", local(mar8, 23, 30)),
        half_hour("spring-after", local(mar9, 0, 0)),
    ];
    let (h, ()) = reads(&[account("work", WORK, true)], |seed| {
        seed.calendar_of(("work", WORK), "primary", seeded);
    })
    .await;

    let fall = events(&h.client, &span("2026-11-01", "2026-11-02"))
        .await
        .unwrap();
    assert_eq!(remotes(&fall), ["fall-all-day", "fall-first", "fall-last"]);
    let spring = events(&h.client, &span("2026-03-08", "2026-03-09"))
        .await
        .unwrap();
    assert_eq!(remotes(&spring), ["spring-first", "spring-last"]);
    let start = Timestamp::from_second(local(nov1, 23, 30)).unwrap();
    assert_eq!(
        start.to_zoned_datetime(TimeZone::UTC).date(),
        nov2,
        "past UTC midnight"
    );
}

#[test]
fn the_three_reads_come_before_image_remote_and_are_retry_safe() {
    assert_eq!(names::ALL.len(), 42);
    assert_eq!(names::ALL.last(), Some(&names::IMAGE_REMOTE));
    for name in [
        names::CALENDAR_LIST,
        names::CALENDAR_EVENTS,
        names::CALENDAR_EVENT,
    ] {
        assert!(names::ALL.contains(&name), "{name}");
        assert!(retry_safe(name), "{name}");
    }
}
