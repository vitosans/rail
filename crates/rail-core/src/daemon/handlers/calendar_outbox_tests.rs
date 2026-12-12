//! Queued calendar changes through a real daemon: `calendar.events` and `calendar.event` show
//! a queued answer and mark its event. The store is seeded before the daemon starts, and
//! nothing sends the rows; the disable tests seed the same way.

use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::date;

use super::calendar_read_tests::{WORK, account, event, events, local, span};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, Attendee, CalendarWindow, RemoteEvent, Response, Role};
use crate::config::load;
use crate::daemon::{Connector, DaemonClient, ServeConfig};
use crate::ops::{OpError, RowToken, WriteKind, WriteMark, WriteState};
use crate::paths::Paths;
use crate::provider::mock::calendar::{own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite};
use crate::test_support::{daemon_context, start_daemon};

const GENERAL: &str = "[general]\nsecrets = \"file\"\n";
const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;
const HALF_HOUR: i64 = 1_800;
/// The day every test reads, a Monday, in Los Angeles.
const MONDAY: (&str, &str) = ("2026-11-02", "2026-11-03");

/// A daemon over the account "work", its calendar on, and the paths of its profile.
pub(super) struct Running {
    _tmp: tempfile::TempDir,
    pub(super) paths: Paths,
    pub(super) client: DaemonClient,
    _daemon: tokio::task::JoinHandle<Result<(), OpError>>,
}

/// What the store holds before a test queues: the account, and the stand-up's store id.
pub(super) struct Seeded {
    pub(super) account_id: i64,
    pub(super) standup: i64,
}

/// 09:00 on the Monday, in Los Angeles.
fn nine() -> i64 {
    local(date(2026, 11, 2), 9, 0)
}

/// The Monday's stand-up at nine, not answered yet, with `attendees`.
pub(super) fn standup(attendees: Vec<Attendee>) -> RemoteEvent {
    RemoteEvent {
        my_response: Response::NeedsAction,
        attendees,
        ..timed_event("standup", nine(), nine() + HALF_HOUR)
    }
}

/// A daemon whose calendar "primary" holds `held`, the stand-up first; `queue` wrote to the
/// store before the daemon started. The daemon, and what `queue` answered.
pub(super) async fn daemon<T>(
    held: Vec<RemoteEvent>,
    queue: impl FnOnce(&mut Store, &Seeded) -> T,
) -> (Running, T) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let config = format!("{GENERAL}{}", account("work", WORK, true));
    std::fs::write(paths.config_file(), config).unwrap();
    let answer = {
        let mut store = Store::open(&paths.db_file()).unwrap();
        let seeded = seed(&mut store, &paths, held);
        queue(&mut store, &seeded)
    };
    let (ctx, _urls) = daemon_context(&paths);
    let daemon = start_daemon(ctx, ServeConfig::default()).await;
    let client = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    let running = Running {
        _tmp: tmp,
        paths,
        client,
        _daemon: daemon,
    };
    (running, answer)
}

/// Store "work" with one calendar holding `held`, read over the week around the Monday.
fn seed(store: &mut Store, paths: &Paths, held: Vec<RemoteEvent>) -> Seeded {
    let work = load(&paths.config_file()).unwrap().accounts[0].clone();
    let account_id = store.upsert_account(&work).unwrap();
    let list = CalendarWrite::Calendars {
        account_id,
        calendars: vec![own_calendar("primary")],
    };
    let CalendarOutcome::Calendars(ids) = store.calendar_write(&list, nine()).unwrap() else {
        panic!("a calendars write answers its ids");
    };
    let at = |second: i64| Timestamp::from_second(second).unwrap();
    let window = CalendarWindow {
        from: at(nine() - 7 * DAY),
        to: at(nine() + 7 * DAY),
    };
    let events = CalendarWrite::Events {
        calendar_id: ids[0],
        window,
        events: held,
    };
    store.calendar_write(&events, nine()).unwrap();
    let standup = store
        .conn()
        .query_row(
            "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = 'standup'",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    Seeded {
        account_id,
        standup,
    }
}

/// The account's `answer` to the stand-up, queued with `token`; its row.
pub(super) fn queue_answer(store: &mut Store, seeded: &Seeded, token: &str, answer: Answer) -> i64 {
    let new = NewCalendarWrite {
        account_id: seeded.account_id,
        change: CalendarChange::Respond {
            answer,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: "primary".into(),
        event_id: Some(seeded.standup),
        event_remote: Some("standup".into()),
        series_remote: None,
        label: "Event standup".into(),
        starts_at: Some(nine()),
        start_date: None,
        not_before: nine(),
        client_token: token.into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    };
    let write = CalendarWrite::Outbox(CalendarOutboxWrite::Enqueue(Box::new(new)));
    let outcome = store.calendar_write(&write, nine()).unwrap();
    let CalendarOutcome::Outbox(outbox) = &outcome else {
        panic!("an outbox write answers its outcome: {outcome:?}");
    };
    let CalendarOutboxOutcome::Enqueued { row } = **outbox else {
        panic!("an enqueue answers its row: {outbox:?}");
    };
    row
}

fn guest(address: &str, response: Response) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role: Role::Required,
        response,
    }
}

/// The attendee at the account's address shows the answer too, matched without regard to case.
#[tokio::test]
async fn a_queued_answer_shows_on_its_event_with_the_rows_mark() {
    let invited = standup(vec![
        guest("dana@example.com", Response::Organizer),
        guest("Me@Example.com", Response::NeedsAction),
    ]);
    let lunch = timed_event("lunch", nine() + 3 * HOUR, nine() + 4 * HOUR);
    let (d, (row, standup)) = daemon(vec![invited, lunch], |store, seeded| {
        let row = queue_answer(store, seeded, "t1", Answer::Declined);
        (row, seeded.standup)
    })
    .await;
    let mark = Some(WriteMark {
        row: RowToken {
            row,
            client_token: "t1".into(),
        },
        kind: WriteKind::Respond,
        state: WriteState::Queued,
    });

    let listed = events(&d.client, &span(MONDAY.0, MONDAY.1)).await.unwrap();
    let shown: Vec<_> = listed
        .events
        .iter()
        .map(|e| (e.id, e.my_response, e.write.clone()))
        .collect();
    let lunch_row = (listed.events[1].id, Response::Accepted, None);
    assert_eq!(
        shown,
        vec![(standup, Response::Declined, mark.clone()), lunch_row]
    );

    let detail = event(&d.client, standup).await.unwrap();
    assert_eq!(detail.event.my_response, Response::Declined);
    assert_eq!(detail.event.write, mark);
    let answers: Vec<_> = detail
        .attendees
        .iter()
        .map(|a| (a.address.get().clone(), a.response))
        .collect();
    assert_eq!(
        answers,
        vec![
            ("dana@example.com".to_string(), Response::Organizer),
            ("Me@Example.com".to_string(), Response::Declined),
        ]
    );
}
