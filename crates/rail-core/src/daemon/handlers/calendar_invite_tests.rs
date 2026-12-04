//! `calendar.respond` to the invitation in a message, through a real daemon over a store the
//! test seeds before the daemon starts: the stored event an answer goes to, the row for an
//! invitation Rail holds no event for, and the snapshot a reply by mail needs. The checks
//! before an answer is queued are in `calendar_invite_check_tests`, and when an invitation
//! already has the answer in `calendar_invite_already_tests`. No account's engine starts, so
//! no sync pass rewrites the seeded mail, no calendar task runs and nothing sends the rows.

use std::sync::Arc;

use jiff::Timestamp;

use super::calendar_read_tests::account;
use super::calendar_respond_tests::respond;
use crate::auth::unix_now;
use crate::calendar::change::{CalendarChange, ChangeScope, InvitationReply};
use crate::calendar::model::{Answer, CalendarWindow, RemoteCalendar, RemoteEvent, Response};
use crate::config::{AccountConfig, Config, load};
use crate::daemon::{Connector, DaemonClient, ServeConfig};
use crate::ops::{CalendarRespondRequest, ErrorCode, OpError, RespondOutcome, RespondTarget};
use crate::paths::Paths;
use crate::provider::mock::calendar::{own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxWrite, NewCalendarWrite,
};
use crate::store::invitation_read_tests::{
    END, GRAPH_REQUEST, Invite, REQUEST, START, deliver, deliver_at, invite, message_id,
};
use crate::sync::ProviderFactory;
use crate::test_support::{daemon_context, start_daemon};

const GENERAL: &str = "[general]\nsecrets = \"file\"\n";
pub(super) const WORK_ADDRESS: &str = "w@example.com";
/// The Microsoft 365 account `corp`, its calendar on.
pub(super) const CORP: &str = "\n[[accounts]]\nname = \"corp\"\nkind = \"m365\"\naddress = \
                               \"me@corp.example\"\nclient_id = \"cid\"\ncalendar = true\n";
/// The UID of the event `REQUEST` invites to.
pub(super) const UID: &str = "budget@example.com";
/// The Microsoft 365 account's primary calendar.
const CORP_CALENDAR: &str = "AAMkCal";
/// The UIDs Microsoft 365 gives the single event and the series occurrence.
const SINGLE_UID: &str = "040000008200E00074C5B7101A82E008-single";
const SERIES_UID: &str = "040000008200E00074C5B7101A82E008-series";
pub(super) const WEEK: i64 = 604_800;
/// How long an answer given with `grace` waits before it may be sent, in seconds.
const GRACE: i64 = 10;
/// Why no account's engine starts in these tests.
const NO_ENGINE: &str = "no provider in this test";

/// The Gmail account `work`, its calendar on.
pub(super) fn work() -> String {
    account("work", WORK_ADDRESS, true)
}

/// A daemon over the store a test seeded, and the paths of its profile.
pub(super) struct Invited {
    _tmp: tempfile::TempDir,
    pub(super) paths: Paths,
    pub(super) client: DaemonClient,
    _daemon: tokio::task::JoinHandle<Result<(), OpError>>,
}

/// Writes accounts, mail, calendars and outbox rows into the store before the daemon starts.
pub(super) struct Mail {
    store: Store,
    config: Config,
}

impl Mail {
    /// The store id of the account `config.toml` names `name`, holding the messages `remotes`
    /// in thread `thread`.
    pub(super) fn account(&mut self, name: &str, thread: &str, remotes: &[&str]) -> i64 {
        let listed = self.config.accounts.iter().find(|a| a.name == name);
        let listed = listed.expect("a configured account").clone();
        self.mail_for(&listed, thread, remotes)
    }

    /// The store id of an account `config.toml` does not list, holding the messages `remotes`.
    pub(super) fn unlisted(&mut self, remotes: &[&str]) -> i64 {
        let gone = AccountConfig {
            name: "gone".into(),
            address: "gone@example.com".into(),
            ..self.config.accounts[0].clone()
        };
        self.mail_for(&gone, "tz", remotes)
    }

    /// Store the messages `(remote, arrival)` of the account in thread `thread`.
    pub(super) fn deliver_at(&mut self, account_id: i64, thread: &str, arrivals: &[(&str, i64)]) {
        deliver_at(&mut self.store, account_id, thread, arrivals);
    }

    fn mail_for(&mut self, account: &AccountConfig, thread: &str, remotes: &[&str]) -> i64 {
        let id = self.store.upsert_account(account).unwrap();
        deliver(&mut self.store, id, thread, remotes);
        id
    }

    /// Store `calendar` as the account's only calendar, holding `events`.
    pub(super) fn calendar(
        &mut self,
        account_id: i64,
        calendar: RemoteCalendar,
        events: Vec<RemoteEvent>,
    ) {
        let list = CalendarWrite::Calendars {
            account_id,
            calendars: vec![calendar],
        };
        let CalendarOutcome::Calendars(ids) = self.store.calendar_write(&list, START).unwrap()
        else {
            panic!("a calendars write answers its ids");
        };
        let at = |second: i64| Timestamp::from_second(second).unwrap();
        let window = CalendarWindow {
            from: at(START - WEEK),
            to: at(START + 4 * WEEK),
        };
        let write = CalendarWrite::Events {
            calendar_id: ids[0],
            window,
            events,
        };
        self.store.calendar_write(&write, START).unwrap();
    }

    /// Store `row` as the invitation message `remote` carries; the message's store id.
    pub(super) fn invite(&self, remote: &str, row: Invite) -> i64 {
        invite(&self.store, remote, row).message_id
    }

    /// Whether the invitation message `message` carries reads as outdated.
    pub(super) fn outdated(&self, message: i64) -> bool {
        let read = self.store.invitation(message).unwrap();
        read.expect("a stored invitation").outdated
    }

    /// The store id of message `remote`.
    pub(super) fn message_id(&self, remote: &str) -> i64 {
        message_id(&self.store, remote)
    }

    pub(super) fn sql(&self, sql: &str) {
        self.store.conn().execute_batch(sql).unwrap();
    }

    /// The store id of the event `remote`.
    pub(super) fn event_id(&self, remote: &str) -> i64 {
        let query = "SELECT id FROM events WHERE remote_id = ?1";
        let id = self.store.conn().query_row(query, [remote], |r| r.get(0));
        id.unwrap()
    }

    /// `write` to the outbox now, and its answer.
    pub(super) fn outbox(&mut self, write: CalendarOutboxWrite) -> CalendarOutboxOutcome {
        let write = CalendarWrite::Outbox(write);
        let CalendarOutcome::Outbox(outcome) =
            self.store.calendar_write(&write, unix_now()).unwrap()
        else {
            panic!("an outbox write answers its outcome");
        };
        *outcome
    }

    /// Queue `new`; its row.
    pub(super) fn enqueue(&mut self, new: NewCalendarWrite) -> i64 {
        match self.outbox(CalendarOutboxWrite::Enqueue(Box::new(new))) {
            CalendarOutboxOutcome::Enqueued { row } => row,
            other => panic!("an enqueue answers its row: {other:?}"),
        }
    }
}

/// A daemon over a config of `accounts` and a store `seed` wrote before it started; the seed's
/// answer.
pub(super) async fn invited<T>(
    accounts: &[String],
    seed: impl FnOnce(&mut Mail) -> T,
) -> (Invited, T) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let config = format!("{GENERAL}{}", accounts.concat());
    std::fs::write(paths.config_file(), config).unwrap();
    let mut mail = Mail {
        store: Store::open(&paths.db_file()).unwrap(),
        config: load(&paths.config_file()).unwrap(),
    };
    let answer = seed(&mut mail);
    drop(mail);
    let (ctx, _urls) = daemon_context(&paths);
    // A sync pass over an empty mailbox would delete the seeded messages.
    let no_engine: ProviderFactory = Arc::new(|_| Err(OpError::invalid_input(NO_ENGINE)));
    let daemon = start_daemon(ctx.with_provider_factory(no_engine), ServeConfig::default()).await;
    let client = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    let invited = Invited {
        _tmp: tmp,
        paths,
        client,
        _daemon: daemon,
    };
    (invited, answer)
}

/// The account's calendar `remote`, as its primary one.
pub(super) fn primary(remote: &str) -> RemoteCalendar {
    RemoteCalendar {
        is_primary: true,
        ..own_calendar(remote)
    }
}

/// An event with `REQUEST`'s UID and organizer, not answered yet.
pub(super) fn budget(remote: &str) -> RemoteEvent {
    RemoteEvent {
        ical_uid: Some(UID.into()),
        organizer_address: REQUEST.organizer.map(Into::into),
        my_response: Response::NeedsAction,
        ..timed_event(remote, START, END)
    }
}

/// An occurrence of the series `weekly` with `REQUEST`'s UID, `weeks` weeks after `START`.
pub(super) fn weekly(remote: &str, weeks: i64) -> RemoteEvent {
    let occurrence = RemoteEvent {
        series_remote: Some("weekly".into()),
        ..budget(remote)
    };
    moved(occurrence, START + weeks * WEEK)
}

/// `event` moved to `start`, as long as before.
fn moved(event: RemoteEvent, start: i64) -> RemoteEvent {
    RemoteEvent {
        time: timed_event("", start, start + END - START).time,
        ..event
    }
}

/// `answer` to the invitation in message `message`, with no note and no grace, under `token`.
pub(super) fn answer(message: i64, answer: Answer, token: &str) -> CalendarRespondRequest {
    CalendarRespondRequest {
        target: RespondTarget::Invitation {
            message,
            series: false,
        },
        answer,
        note: None,
        grace: false,
        client_token: token.into(),
    }
}

/// What a request came back as.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Came {
    /// One row, with its id.
    Queued(i64),
    /// An answer row and an occurrence row.
    QueuedTwo,
    Already,
    Refused(ErrorCode, String),
}

pub(super) async fn came(r: &Invited, request: &CalendarRespondRequest) -> Came {
    match respond(&r.client, request).await {
        Ok(RespondOutcome::Queued {
            row,
            occurrence: None,
        }) => Came::Queued(row.row),
        Ok(RespondOutcome::Queued { .. }) => Came::QueuedTwo,
        Ok(RespondOutcome::Already) => Came::Already,
        Err(error) => Came::Refused(error.code, error.message),
    }
}

/// Every outbox row of the account, by id.
pub(super) fn rows(r: &Invited, account_id: i64) -> Vec<CalendarOutboxRow> {
    let store = Store::open_reader(&r.paths.db_file()).unwrap();
    store.calendar_writes(&[account_id]).unwrap()
}

/// What a row answers: its scope, calendar, event, series, message and UID.
#[derive(Debug, PartialEq, Eq)]
struct Aim {
    scope: ChangeScope,
    calendar: String,
    event: Option<(i64, String)>,
    series: Option<String>,
    message: i64,
    uid: Option<String>,
}

fn aims(r: &Invited, account_id: i64) -> Vec<Aim> {
    let aim = |row: CalendarOutboxRow| Aim {
        scope: row.scope,
        calendar: row.calendar_remote,
        event: row.event_id.zip(row.event_remote),
        series: row.series_remote,
        message: row.message_id.unwrap_or_default(),
        uid: row.ical_uid,
    };
    rows(r, account_id).into_iter().map(aim).collect()
}

/// The snapshot a row's payload carries.
fn snapshot(row: &CalendarOutboxRow) -> Option<InvitationReply> {
    match &row.change {
        Some(CalendarChange::Respond { invitation, .. }) => invitation.clone(),
        None => None,
    }
}

#[tokio::test]
async fn a_google_invitation_for_a_stored_event_answers_that_event() {
    let (r, (work, message, event)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), vec![budget("e1")]);
        (work, m.invite("g1", REQUEST), m.event_id("e1"))
    })
    .await;

    let came = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;

    assert!(matches!(came, Came::Queued(_)), "{came:?}");
    let expected = Aim {
        scope: ChangeScope::One,
        calendar: WORK_ADDRESS.into(),
        event: Some((event, "e1".into())),
        series: None,
        message,
        uid: Some(UID.into()),
    };
    assert_eq!(aims(&r, work), vec![expected]);
}

/// A recurring invitation answers the whole series through its earliest stored occurrence,
/// with one row and no row for the occurrence alone.
#[tokio::test]
async fn a_recurring_google_invitation_answers_the_series_of_its_stored_event() {
    let (r, (work, message, first)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        let occurrences = vec![weekly("w2", 1), weekly("w1", 0)];
        m.calendar(work, primary(WORK_ADDRESS), occurrences);
        let recurring = Invite {
            recurring: true,
            ..REQUEST
        };
        (work, m.invite("g1", recurring), m.event_id("w1"))
    })
    .await;

    let came = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;

    assert!(matches!(came, Came::Queued(_)), "{came:?}");
    let expected = Aim {
        scope: ChangeScope::Series,
        calendar: WORK_ADDRESS.into(),
        event: Some((first, "w1".into())),
        series: Some("weekly".into()),
        message,
        uid: Some(UID.into()),
    };
    assert_eq!(aims(&r, work), vec![expected]);
}

/// The Microsoft 365 account with a single event and a series occurrence, each with a UID of
/// its own, and two requests that carry none: one to the event, one to the series. The
/// account's id, the two messages and the two events.
fn graph_mail(m: &mut Mail) -> (i64, [i64; 2], [i64; 2]) {
    let corp = m.account("corp", "tc", &["c1", "c2"]);
    let single = RemoteEvent {
        ical_uid: Some(SINGLE_UID.into()),
        ..budget("AAMk-1")
    };
    let occurrence = RemoteEvent {
        remote_id: "AAMk-S-1".into(),
        series_remote: Some("AAMk-S".into()),
        ical_uid: Some(SERIES_UID.into()),
        ..single.clone()
    };
    let occurrence = moved(occurrence, START + WEEK);
    m.calendar(corp, primary(CORP_CALENDAR), vec![single, occurrence]);
    let to_series = Invite {
        event_remote: Some("AAMk-S"),
        ..GRAPH_REQUEST
    };
    let messages = [m.invite("c1", GRAPH_REQUEST), m.invite("c2", to_series)];
    let events = [m.event_id("AAMk-1"), m.event_id("AAMk-S-1")];
    (corp, messages, events)
}

/// The rows `graph_mail`'s two requests queue: the event's, then the series'.
fn graph_aims(messages: [i64; 2], events: [i64; 2]) -> Vec<Aim> {
    let aim = |scope, event: (i64, &str), series: Option<&str>, (message, uid): (i64, &str)| Aim {
        scope,
        calendar: CORP_CALENDAR.into(),
        event: Some((event.0, event.1.into())),
        series: series.map(Into::into),
        message,
        uid: Some(uid.into()),
    };
    vec![
        aim(
            ChangeScope::One,
            (events[0], "AAMk-1"),
            None,
            (messages[0], SINGLE_UID),
        ),
        aim(
            ChangeScope::Series,
            (events[1], "AAMk-S-1"),
            Some("AAMk-S"),
            (messages[1], SERIES_UID),
        ),
    ]
}

/// Microsoft 365 points to the event itself, or to the series an occurrence belongs to. The
/// request carries no UID, so each row takes its event's.
#[tokio::test]
async fn a_graph_invitation_answers_the_event_it_points_to_or_its_series() {
    let (r, (corp, messages, events)) = invited(&[CORP.to_string()], graph_mail).await;

    for (n, message) in (1..).zip(messages) {
        let came = came(&r, &answer(message, Answer::Accepted, &format!("tok-{n}"))).await;
        assert!(matches!(came, Came::Queued(_)), "{came:?}");
    }

    assert_eq!(aims(&r, corp), graph_aims(messages, events));
    let pointed: Vec<_> = (rows(&r, corp).iter().filter_map(snapshot))
        .map(|reply| (reply.thread_remote, reply.event_remote))
        .collect();
    let to = |remote: &str| (None, Some(remote.to_string()));
    assert_eq!(pointed, vec![to("AAMk-1"), to("AAMk-S")]);
}

/// With no stored event, the row names the primary calendar and no event, and takes its label
/// and start from the invitation; `grace` holds it back as for an event.
#[tokio::test]
async fn an_invitation_with_no_stored_event_queues_a_row_on_the_primary_calendar() {
    let (r, (work, message)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), Vec::new());
        let message = m.invite("g1", REQUEST);
        m.sql(&format!(
            "UPDATE invitations SET summary = 'Budget sync', starts_at = {START},
               ends_at = {END} WHERE message_id = {message}"
        ));
        (work, message)
    })
    .await;
    let request = CalendarRespondRequest {
        grace: true,
        ..answer(message, Answer::Tentative, "tok-1")
    };

    let before = unix_now();
    let came = came(&r, &request).await;
    let after = unix_now();

    assert!(matches!(came, Came::Queued(_)), "{came:?}");
    let expected = Aim {
        scope: ChangeScope::One,
        calendar: WORK_ADDRESS.into(),
        event: None,
        series: None,
        message,
        uid: Some(UID.into()),
    };
    assert_eq!(aims(&r, work), vec![expected]);
    let rows = rows(&r, work);
    let shown: Vec<_> = (rows.iter())
        .map(|row| (row.label.as_str(), row.starts_at, row.start_date.as_deref()))
        .collect();
    assert_eq!(shown, vec![("Budget sync", Some(START), None)]);
    let held = |row: &CalendarOutboxRow| (before + GRACE..=after + GRACE).contains(&row.not_before);
    assert!(
        rows.iter().all(held),
        "not before {:?}",
        rows.iter().map(|row| row.not_before)
    );
}

/// An invitation with no summary takes the message's subject; an all-day start is its date,
/// and a start Rail cannot place in time is none.
#[tokio::test]
async fn a_row_with_no_stored_event_takes_the_subject_and_a_date_or_no_start() {
    let (r, (work, messages)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1", "g2"]);
        m.calendar(work, primary(WORK_ADDRESS), Vec::new());
        let retro = Invite {
            uid: Some("retro@example.com"),
            ..REQUEST
        };
        let messages = [m.invite("g1", REQUEST), m.invite("g2", retro)];
        m.sql(&format!(
            "UPDATE invitations SET start_date = '2025-10-08', end_date = '2025-10-09'
               WHERE message_id = {};
             UPDATE invitations SET start_text = '2025-10-08 09:00 Pacific Standard Time'
               WHERE message_id = {};",
            messages[0], messages[1]
        ));
        (work, messages)
    })
    .await;

    for (n, message) in (1..).zip(messages) {
        let came = came(&r, &answer(message, Answer::Declined, &format!("tok-{n}"))).await;
        assert!(matches!(came, Came::Queued(_)), "{came:?}");
    }

    let rows = rows(&r, work);
    let shown: Vec<_> = (rows.iter())
        .map(|row| (row.label.as_str(), row.starts_at, row.start_date.as_deref()))
        .collect();
    let expected = vec![
        ("subject g1", None, Some("2025-10-08")),
        ("subject g2", None, None),
    ];
    assert_eq!(shown, expected);
}

/// An organizer at a domain other than the account's.
const OTHER_ORGANIZER: &str = "sam@other.example";

/// The work account with an invitation to one occurrence from an organizer at another domain,
/// with a Message-ID and a summary; the account's id and the message's.
fn payload_mail(m: &mut Mail) -> (i64, i64) {
    let work = m.account("work", "tg", &["g1"]);
    m.calendar(work, primary(WORK_ADDRESS), Vec::new());
    let occurrence = Invite {
        sequence: 2,
        recurrence_id: Some(";VALUE=DATE:20251008"),
        recurring: true,
        organizer: Some(OTHER_ORGANIZER),
        ..REQUEST
    };
    let message = m.invite("g1", occurrence);
    m.sql(&format!(
        "UPDATE messages SET message_id = '<inv@example.com>' WHERE id = {message};
         UPDATE invitations SET summary = 'Budget sync' WHERE message_id = {message};"
    ));
    (work, message)
}

/// An answer row's payload: the answer, the note, whether the organizer is told, whether the
/// reply's Message-ID was minted at the account's domain, and the snapshot without it.
type Payload = (Answer, Option<String>, bool, bool, InvitationReply);

/// The payload of every answer row of the account that carries a snapshot.
fn payloads(r: &Invited, account_id: i64) -> Vec<Payload> {
    (rows(r, account_id).into_iter())
        .filter_map(|row| match row.change {
            Some(CalendarChange::Respond {
                answer,
                comment,
                notify,
                invitation: Some(reply),
            }) => Some((answer, comment, notify, reply)),
            _ => None,
        })
        .map(|(answer, comment, notify, reply)| {
            let minted =
                reply.reply_id.starts_with('<') && reply.reply_id.ends_with("@example.com>");
            let reply = InvitationReply {
                reply_id: String::new(),
                ..reply
            };
            (answer, comment, notify, minted, reply)
        })
        .collect()
}

/// The payload holds the answer, the note and everything a reply by mail needs, with a
/// Message-ID minted for the reply at the account's domain, not the organizer's.
#[tokio::test]
async fn an_answers_payload_holds_the_invitation_a_reply_by_mail_needs() {
    let (r, (work, message)) = invited(&[work()], payload_mail).await;
    let request = CalendarRespondRequest {
        note: Some("Running late".into()),
        ..answer(message, Answer::Accepted, "tok-1")
    };

    let came = came(&r, &request).await;

    assert!(matches!(came, Came::Queued(_)), "{came:?}");
    let answers = payloads(&r, work);
    let expected = InvitationReply {
        message_remote: "g1".into(),
        thread_remote: Some("tg".into()),
        invitation_id: Some("<inv@example.com>".into()),
        uid: Some(UID.into()),
        sequence: 2,
        recurrence_id: Some(";VALUE=DATE:20251008".into()),
        organizer: Some(OTHER_ORGANIZER.into()),
        attendee: Some(WORK_ADDRESS.into()),
        summary: Some("Budget sync".into()),
        event_remote: None,
        reply_id: String::new(),
    };
    let note = Some("Running late".to_string());
    assert_eq!(
        answers,
        vec![(Answer::Accepted, note, true, true, expected)]
    );
}
