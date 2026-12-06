//! `calendar.invitations` through a real daemon over a store the test seeds before it starts:
//! which invitations the list holds and in what order, what each says of itself and of its
//! answer, and the bounds of one reply. The list is read at a fixed clock, `NOW`, and every
//! arrival and day is worked out from it; refusals go through the daemon.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::calendar_invitations::invitations_in;
use super::calendar_invite_already_tests::to_message;
use super::calendar_invite_tests::{
    CORP, Invited, Mail, WORK_ADDRESS, budget, invited, primary, work,
};
use super::calendar_read_tests::account;
use crate::calendar::ics::MAX_SUMMARY_CHARS;
use crate::calendar::model::{Answer, RemoteEvent, Response};
use crate::daemon::{MAX_FRAME_BYTES, retry_safe};
use crate::ops::op::{CalendarInvitations, CalendarList};
use crate::ops::{
    AnsweredBy, CalendarInvitationsRequest, CalendarInvitationsResponse, CalendarListRequest,
    ErrorCode, InvitationAnswer, InvitationStart, InvitationSummary, InvitationWarning,
    MAX_INVITATIONS, MAX_LINE_CHARS, OpError, RowToken, Untrusted, WriteKind, WriteMark,
    WriteState, names,
};
use crate::provider::mock::calendar::all_day_event;
use crate::store::invitation_read_tests::{END, GRAPH_REQUEST, Invite, REQUEST, START};

/// 2026-12-03T23:59:30Z: half a minute before midnight UTC, so the day is about to change.
const NOW: i64 = 1_796_342_370;
const DAY: i64 = 86_400;
const MINUTE: i64 = 60;
/// How many characters each long field of the crowded list starts with.
const LONG_FIELD_CHARS: usize = 5_000;
/// 1970-01-01T00:16:40Z in Unix milliseconds, and a start 1,000 seconds after it.
const LONG_AGO_MS: i64 = 1_000_000;
const LONG_AGO_START: i64 = 2_000;
/// 2100-01-01T00:00:00Z.
const IN_2100: i64 = 4_102_444_800;

/// The Unix milliseconds `days` days and `minutes` minutes before `NOW`.
fn ago(days: i64, minutes: i64) -> i64 {
    (NOW - days * DAY - minutes * MINUTE) * 1_000
}

/// `REQUEST` for the event with UID `uid`.
fn request_for(uid: &str) -> Invite<'_> {
    Invite {
        uid: Some(uid),
        ..REQUEST
    }
}

fn request(account: Option<&str>, message: Option<i64>) -> CalendarInvitationsRequest {
    CalendarInvitationsRequest {
        account: account.map(Into::into),
        message,
    }
}

/// The list as the daemon reads it at `NOW`.
fn list(
    r: &Invited,
    account: Option<&str>,
    message: Option<i64>,
) -> Result<CalendarInvitationsResponse, OpError> {
    invitations_in(&r.paths, &request(account, message), NOW)
}

/// The messages a reply lists, in order, and whether it left some out.
fn listed(
    reply: Result<CalendarInvitationsResponse, OpError>,
) -> Result<(Vec<i64>, bool), OpError> {
    reply.map(|reply| {
        let messages = reply.invitations.iter().map(|i| i.message).collect();
        (messages, reply.truncated)
    })
}

/// The work account, holding the messages `arrivals`.
fn work_mail(m: &mut Mail, arrivals: &[(&str, i64)]) -> i64 {
    let work = m.account("work", "tg", &[]);
    m.deliver_at(work, "tg", arrivals);
    work
}

/// The work account's requests for the window test, newest arrival first: `recent`, a
/// `cancel`, the two a minute either side of 31 days (`edge`, `old`), then, long before, ones
/// that start a day after `NOW` (`coming`), on its UTC date (`today`), a minute before it
/// (`past`), on the day before (`yesterday`) and at `NOW` itself (`now`). Their message ids.
fn window_mail(m: &mut Mail) -> [i64; 9] {
    let arrivals = [
        ("recent", ago(1, 0)),
        ("cancel", ago(1, 1)),
        ("edge", ago(31, -1)),
        ("old", ago(31, 1)),
        ("coming", ago(40, 1)),
        ("today", ago(40, 2)),
        ("past", ago(40, 3)),
        ("yesterday", ago(40, 4)),
        ("now", ago(40, 5)),
    ];
    work_mail(m, &arrivals);
    let ids = arrivals.map(|(remote, _)| {
        let method = if remote == "cancel" {
            "cancel"
        } else {
            "request"
        };
        let row = Invite {
            method,
            ..request_for(remote)
        };
        m.invite(remote, row)
    });
    let today = Timestamp::from_second(NOW).unwrap();
    let today = today.to_zoned_datetime(TimeZone::UTC).date();
    let (tomorrow, yesterday) = (today.tomorrow().unwrap(), today.yesterday().unwrap());
    m.sql(
        &[
            timed(NOW + DAY, ids[4]),
            all_day(today, tomorrow, ids[5]),
            timed(NOW - MINUTE, ids[6]),
            all_day(yesterday, today, ids[7]),
            timed(NOW, ids[8]),
        ]
        .concat(),
    );
    ids
}

/// The SQL that gives message `id`'s invitation a minute that starts at `start`.
fn timed(start: i64, id: i64) -> String {
    let end = start + MINUTE;
    format!("UPDATE invitations SET starts_at = {start}, ends_at = {end} WHERE message_id = {id};")
}

/// The SQL that gives message `id`'s invitation the days from `from` to `to`.
fn all_day(from: Date, to: Date, id: i64) -> String {
    format!(
        "UPDATE invitations SET start_date = '{from}', end_date = '{to}' WHERE message_id = {id};"
    )
}

/// Requests that arrived in the last 31 days, or that start later than now or on today's UTC
/// date, newest arrival first; older ones, earlier starts, one that starts at now and
/// cancellations are left out. The two arrivals a minute either side of 31 days pin the bound.
/// Read again half a minute after midnight UTC, the request for the day before is left out.
/// On a host whose zone is UTC the two reads cannot tell UTC days from the host's own; on any
/// other host one of them can.
#[tokio::test]
async fn the_list_holds_requests_of_the_last_31_days_or_for_events_to_come() {
    let (r, ids) = invited(&[work()], window_mail).await;

    let at_now = listed(list(&r, None, None));
    let after_midnight = listed(invitations_in(&r.paths, &request(None, None), NOW + MINUTE));

    let expected_at_now = vec![ids[0], ids[2], ids[4], ids[5]];
    let expected_after_midnight = vec![ids[0], ids[2], ids[4]];
    assert_eq!(
        (at_now, after_midnight),
        (
            Ok((expected_at_now, false)),
            Ok((expected_after_midnight, false))
        )
    );
}

/// The daemon reads the list at the real clock: a request that arrived and started in 1970 is
/// left out, one for an event in 2100 is listed.
#[tokio::test]
async fn the_daemon_reads_the_list_at_the_real_clock() {
    let (r, expected) = invited(&[work()], |m| {
        work_mail(m, &[("long-ago", LONG_AGO_MS), ("to-come", LONG_AGO_MS)]);
        let long_ago = m.invite("long-ago", request_for("long-ago"));
        let to_come = m.invite("to-come", request_for("to-come"));
        m.sql(&[timed(LONG_AGO_START, long_ago), timed(IN_2100, to_come)].concat());
        to_come
    })
    .await;

    let reply = r
        .client
        .call::<CalendarInvitations>(&request(None, None))
        .await;

    assert_eq!(listed(reply), Ok((vec![expected], false)));
}

/// Only accounts `config.toml` lists with the calendar on: an account with it off, or one no
/// longer listed, is left out, and naming either is refused in the calendar reads' words.
#[tokio::test]
async fn the_list_leaves_out_accounts_with_the_calendar_off_or_no_longer_listed() {
    let accounts = [work(), account("home", "h@example.com", false)];
    let (r, expected) = invited(&accounts, |m| {
        work_mail(m, &[("w1", ago(1, 0))]);
        let home = m.account("home", "th", &[]);
        m.deliver_at(home, "th", &[("h1", ago(1, 1))]);
        let gone = m.unlisted(&[]);
        m.deliver_at(gone, "tz", &[("z1", ago(1, 2))]);
        let expected = m.invite("w1", request_for("w1"));
        m.invite("h1", request_for("h1"));
        m.invite("z1", request_for("z1"));
        expected
    })
    .await;

    let everyone = listed(list(&r, None, None));
    let mut refusals = Vec::new();
    for name in ["home", "gone"] {
        let asked = request(Some(name), None);
        let listed = r.client.call::<CalendarInvitations>(&asked).await.err();
        let read = CalendarListRequest {
            account: Some(name.into()),
        };
        let words = r.client.call::<CalendarList>(&read).await.err();
        refusals.push((listed.as_ref().map(|e| e.code), listed == words));
    }

    assert_eq!(everyone, Ok((vec![expected], false)));
    let refused = (Some(ErrorCode::NotFound), true);
    assert_eq!(refusals, vec![refused, refused]);
}

/// `message` narrows the list to that message's invitation, and to nothing for a message with
/// none or no message at all.
#[tokio::test]
async fn a_message_narrows_the_list_to_its_invitation_or_to_nothing() {
    let (r, (invited_id, plain)) = invited(&[work()], |m| {
        work_mail(
            m,
            &[("g1", ago(1, 0)), ("g2", ago(1, 1)), ("g3", ago(1, 2))],
        );
        let invited_id = m.invite("g2", request_for("g2"));
        m.invite("g3", request_for("g3"));
        (invited_id, m.message_id("g1"))
    })
    .await;

    let mut narrowed = Vec::new();
    for message in [invited_id, plain, 999_999] {
        narrowed.push(listed(list(&r, None, Some(message))));
    }

    let expected = vec![
        Ok((vec![invited_id], false)),
        Ok((vec![], false)),
        Ok((vec![], false)),
    ];
    assert_eq!(narrowed, expected);
}

/// A named message is read whatever its age or start, as an answer to it is taken: requests
/// that arrived 40 days ago, for a meeting that has started or at a time Rail cannot place,
/// come back alone though the list leaves them out; a cancellation still reads as nothing.
#[tokio::test]
async fn a_named_request_is_read_whatever_its_age_but_a_cancellation_is_not() {
    let (r, ids) = invited(&[work()], |m| {
        let ids = window_mail(m);
        m.sql(&format!(
            "UPDATE invitations SET starts_at = NULL, ends_at = NULL,
               start_text = '2025-10-08 08:30 Pacific Standard Time' WHERE message_id = {};",
            ids[8]
        ));
        ids
    })
    .await;
    let (started, unplaced, cancel) = (ids[6], ids[8], ids[1]);

    let everyone = listed(list(&r, None, None));
    let named: Vec<_> = [started, unplaced, cancel]
        .map(|message| listed(list(&r, None, Some(message))))
        .into();

    let left_out = |(messages, _): &(Vec<i64>, bool)| {
        !messages.contains(&started) && !messages.contains(&unplaced)
    };
    assert!(everyone.as_ref().is_ok_and(left_out), "{everyone:?}");
    let expected = vec![
        Ok((vec![started], false)),
        Ok((vec![unplaced], false)),
        Ok((vec![], false)),
    ];
    assert_eq!(named, expected);
}

/// What one invitation's answer and hints say, from the list.
type Said = (
    i64,
    InvitationAnswer,
    Option<i64>,
    Option<String>,
    Option<InvitationWarning>,
);

fn said(invitation: &InvitationSummary) -> Said {
    let email_to = invitation.email_to.as_ref().map(|to| to.get().clone());
    let warning = invitation.warning;
    let answer = invitation.answer.clone();
    let (message, event) = (invitation.message, invitation.event);
    (message, answer, event, email_to, warning)
}

/// The store ids the answers test seeds: one invitation message in each answer state, the
/// outbox row that answers `queued`, and the stored events `e1` and `e5`.
struct Answering {
    needs: i64,
    mailed: i64,
    not_listed: i64,
    queued: i64,
    on_calendar: i64,
    graph: i64,
    row: i64,
    e1: i64,
    e5: i64,
}

fn answering_mail(m: &mut Mail) -> Answering {
    let arrivals: Vec<(&str, i64)> = (0..)
        .zip(["g1", "g2", "g3", "g4", "g5"])
        .map(|(n, remote)| (remote, ago(1, n)))
        .collect();
    let work = work_mail(m, &arrivals);
    let held = RemoteEvent {
        ical_uid: Some("held@example.com".into()),
        my_response: Response::Accepted,
        ..budget("e5")
    };
    m.calendar(work, primary(WORK_ADDRESS), vec![budget("e1"), held]);
    let corp = m.account("corp", "tc", &[]);
    m.deliver_at(corp, "tc", &[("c1", ago(1, 10))]);
    let needs = m.invite("g1", REQUEST);
    let mailed = m.invite("g2", request_for("mailed@example.com"));
    m.sql(&format!(
        "UPDATE invitations SET answer = 'accepted', answered_by = 'mail', answered_at = 1
           WHERE message_id = {mailed}"
    ));
    let unlisted = Invite {
        attendee: None,
        ..request_for("unlisted@example.com")
    };
    let not_listed = m.invite("g3", unlisted);
    let queued = m.invite("g4", request_for("queued@example.com"));
    Answering {
        needs,
        mailed,
        not_listed,
        queued,
        row: m.enqueue(to_message(work, queued, "g4", Answer::Tentative)),
        on_calendar: m.invite("g5", request_for("held@example.com")),
        graph: m.invite("c1", GRAPH_REQUEST),
        e1: m.event_id("e1"),
        e5: m.event_id("e5"),
    }
}

/// What the list says of each invitation `answering_mail` seeds, newest arrival first.
fn answering_said(ids: &Answering) -> Vec<Said> {
    let sam = Some("sam@example.com".to_string());
    let write = WriteMark {
        row: RowToken {
            row: ids.row,
            client_token: "mail-g4-Tentative".into(),
        },
        kind: WriteKind::Respond,
        state: WriteState::Queued,
    };
    let by = |by| InvitationAnswer::Answered {
        answer: Answer::Accepted,
        by,
    };
    let outbox = InvitationAnswer::Outbox {
        answer: Answer::Tentative,
        write,
    };
    let unknown = InvitationAnswer::NotRecorded;
    let not_listed = Some(InvitationWarning::NotListed);
    let no_event = Some(InvitationWarning::NoEvent);
    vec![
        (
            ids.needs,
            InvitationAnswer::NeedsReply,
            Some(ids.e1),
            None,
            None,
        ),
        (ids.mailed, by(AnsweredBy::Mail), None, sam.clone(), None),
        (ids.not_listed, unknown.clone(), None, None, not_listed),
        (ids.queued, outbox, None, sam, None),
        (
            ids.on_calendar,
            by(AnsweredBy::Calendar),
            Some(ids.e5),
            None,
            None,
        ),
        (ids.graph, unknown, None, None, no_event),
    ]
}

/// Each answer state, the stored event when Rail holds one, and the hints for each provider.
#[tokio::test]
async fn each_invitation_says_its_answer_its_event_and_its_hints() {
    let accounts = [work(), CORP.to_string()];
    let (r, ids) = invited(&accounts, answering_mail).await;

    let reply = list(&r, None, None);

    let seen = reply.map(|reply| reply.invitations.iter().map(said).collect::<Vec<_>>());
    assert_eq!(seen, Ok(answering_said(&ids)));
}

/// What an invitation says of its event, from the list.
type Described = (
    i64,
    String,
    Option<String>,
    Option<InvitationStart>,
    bool,
    bool,
);

fn described(invitation: &InvitationSummary) -> Described {
    (
        invitation.message,
        invitation.summary.get().clone(),
        invitation.organizer.as_ref().map(|o| o.get().clone()),
        invitation.starts.clone(),
        invitation.recurring,
        invitation.outdated,
    )
}

/// The describing test's invitation messages: `[timed, all_day, text, update]`, the oldest
/// arrival first; the update outdates the timed one.
fn describing_mail(m: &mut Mail) -> [i64; 4] {
    let arrivals = [
        ("g1", ago(1, 4)),
        ("g2", ago(1, 3)),
        ("g3", ago(1, 2)),
        ("g4", ago(1, 1)),
    ];
    work_mail(m, &arrivals);
    let timed = m.invite("g1", REQUEST);
    let anonymous = Invite {
        organizer: None,
        ..request_for("day@example.com")
    };
    let all_day = m.invite("g2", anonymous);
    let weekly = Invite {
        recurring: true,
        ..request_for("weekly@example.com")
    };
    let text = m.invite("g3", weekly);
    let newer = Invite {
        sequence: 1,
        ..REQUEST
    };
    let update = m.invite("g4", newer);
    m.sql(&format!(
        "UPDATE invitations SET summary = 'Budget sync', starts_at = 100, ends_at = 200
           WHERE message_id = {timed};
         UPDATE invitations SET start_date = '2026-12-24', end_date = '2026-12-25'
           WHERE message_id = {all_day};
         UPDATE invitations SET start_text = '09:00 Pacific Standard Time'
           WHERE message_id = {text};"
    ));
    [timed, all_day, text, update]
}

/// What the list says of each invitation `describing_mail` seeds, newest arrival first.
fn describing_said([timed, all_day, text, update]: [i64; 4]) -> Vec<Described> {
    let sam = Some("sam@example.com".to_string());
    let timed_start = InvitationStart::Timed {
        starts_at: 100,
        ends_at: 200,
    };
    let day = InvitationStart::AllDay {
        start_date: "2026-12-24".into(),
        end_date: "2026-12-25".into(),
    };
    let wall = InvitationStart::Text {
        text: Untrusted::new("09:00 Pacific Standard Time".into()),
    };
    let subject = |remote: &str| format!("subject {remote}");
    let summary = "Budget sync".to_string();
    vec![
        (update, subject("g4"), sam.clone(), None, false, false),
        (text, subject("g3"), sam.clone(), Some(wall), true, false),
        (all_day, subject("g2"), None, Some(day), false, false),
        (timed, summary, sam, Some(timed_start), false, true),
    ]
}

/// The summary, else the subject; the organizer; each form of start; whether it repeats; and
/// whether a newer request for the same event makes it outdated.
#[tokio::test]
async fn each_invitation_says_its_summary_organizer_start_and_whether_it_is_outdated() {
    let (r, ids) = invited(&[work()], describing_mail).await;

    let reply = list(&r, None, None);

    let seen = reply.map(|reply| reply.invitations.iter().map(described).collect::<Vec<_>>());
    assert_eq!(seen, Ok(describing_said(ids)));
}

/// Store `count` requests in the work account, each for its own event, arriving a minute
/// apart; their message ids, newest arrival first.
fn many(m: &mut Mail, count: i64) -> Vec<i64> {
    let remotes: Vec<String> = (0..count).map(|n| format!("m{n}")).collect();
    let arrivals: Vec<(&str, i64)> = (0..count)
        .zip(&remotes)
        .map(|(n, remote)| (remote.as_str(), ago(1, n)))
        .collect();
    work_mail(m, &arrivals);
    (remotes.iter())
        .map(|remote| m.invite(remote, request_for(remote)))
        .collect()
}

#[tokio::test]
async fn a_reply_holds_at_most_a_hundred_invitations_and_says_it_left_some_out() {
    let (r, mut expected) = invited(&[work()], |m| many(m, 101)).await;
    expected.truncate(MAX_INVITATIONS);

    let reply = listed(list(&r, None, None));

    assert_eq!(reply, Ok((expected, true)));
}

/// A hundred invitations whose summary, organizer and written start are 5,000 control
/// characters each: every one kept comes back with them, and the address to answer by mail,
/// cut to a line; the reply keeps what fits in a frame, and says so.
#[tokio::test]
async fn long_summaries_and_organizers_come_back_cut_in_a_reply_that_fits_a_frame() {
    let (r, ()) = invited(&[work()], |m| {
        many(m, 100);
        m.sql(&format!(
            "UPDATE invitations SET summary = replace(hex(zeroblob({LONG_FIELD_CHARS})), '00',
               char(1)), organizer = replace(hex(zeroblob({LONG_FIELD_CHARS})), '00', char(2)),
               start_text = replace(hex(zeroblob({LONG_FIELD_CHARS})), '00', char(3))"
        ));
    })
    .await;

    let reply = list(&r, None, None);

    let cut = |text: &str| text.chars().count() == MAX_LINE_CHARS && text.ends_with('…');
    let shape = reply.as_ref().map(|reply| {
        let all_cut = reply.invitations.iter().all(|i| {
            let organizer = i.organizer.as_ref().map(|o| o.get().as_str());
            let email_to = i.email_to.as_ref().map(|to| to.get().as_str());
            let start_cut =
                matches!(&i.starts, Some(InvitationStart::Text { text }) if cut(text.get()));
            cut(i.summary.get())
                && organizer.is_some_and(cut)
                && email_to.is_some_and(cut)
                && start_cut
        });
        let encoded = serde_json::to_vec(reply).map(|bytes| bytes.len());
        let kept = reply.invitations.len();
        (
            all_cut,
            encoded.is_ok_and(|len| len < MAX_FRAME_BYTES),
            kept > 0 && kept < 100,
            reply.truncated,
        )
    });
    assert_eq!(shape, Ok((true, true, true, true)));
}

/// The organizer `budget` events have, the one `REQUEST` names.
const SAM: &str = "sam@example.com";

/// The work account's primary calendar holds `budget("e1")`, which `REQUEST` names, and the
/// all-day `e2` for `day@example.com`. `g1` is the request for `e1`, written with another
/// summary and time than the event's; `g2` the request for `e2`; `g3` a request for an event
/// Rail does not hold. Their message ids.
fn stored_event_mail(m: &mut Mail) -> [i64; 3] {
    let arrivals = [("g1", ago(1, 0)), ("g2", ago(1, 1)), ("g3", ago(1, 2))];
    let work = work_mail(m, &arrivals);
    let day = Date::constant(2026, 12, 24);
    let offsite = RemoteEvent {
        ical_uid: Some("day@example.com".into()),
        organizer_address: Some(SAM.into()),
        summary: "Offsite".into(),
        ..all_day_event("e2", day, day.tomorrow().unwrap())
    };
    m.calendar(work, primary(WORK_ADDRESS), vec![budget("e1"), offsite]);
    let held = m.invite("g1", REQUEST);
    let all_day = m.invite("g2", request_for("day@example.com"));
    let missing = m.invite("g3", request_for("elsewhere@example.com"));
    m.sql(&format!(
        "UPDATE invitations SET summary = 'Budget sync', starts_at = 100, ends_at = 200
           WHERE message_id = {held};"
    ));
    [held, all_day, missing]
}

/// The email's summary and start, then the stored event's, from the list.
type Told = (
    String,
    Option<InvitationStart>,
    Option<String>,
    Option<InvitationStart>,
);

fn told(invitation: &InvitationSummary) -> Told {
    (
        invitation.summary.get().clone(),
        invitation.starts.clone(),
        invitation.event_summary.as_ref().map(|s| s.get().clone()),
        invitation.event_starts.clone(),
    )
}

/// An invitation whose event Rail holds says what an answer goes to, the stored event's own
/// summary and time, beside what the email says, timed or all day; one whose event Rail does
/// not hold says neither.
#[tokio::test]
async fn an_invitation_with_a_stored_event_carries_the_events_own_summary_and_time() {
    let (r, ids) = invited(&[work()], stored_event_mail).await;

    let reply = list(&r, None, None);

    let email = InvitationStart::Timed {
        starts_at: 100,
        ends_at: 200,
    };
    let stored = InvitationStart::Timed {
        starts_at: START,
        ends_at: END,
    };
    let day = InvitationStart::AllDay {
        start_date: "2026-12-24".into(),
        end_date: "2026-12-25".into(),
    };
    let expected = vec![
        (
            "Budget sync".to_string(),
            Some(email),
            Some("Event e1".to_string()),
            Some(stored),
        ),
        (
            "subject g2".to_string(),
            None,
            Some("Offsite".into()),
            Some(day),
        ),
        ("subject g3".to_string(), None, None, None),
    ];
    let seen = reply.map(|reply| reply.invitations.iter().map(told).collect::<Vec<_>>());
    assert_eq!(seen, Ok(expected), "{ids:?}");
}

/// The email's summary of `g1` and its stored event's, from the list, once `stored_event_mail`
/// has given them `written` and `stored` (SQL expressions).
async fn held_summaries(written: &str, stored: &str) -> Option<(String, Option<String>)> {
    let (r, held) = invited(&[work()], |m| {
        let [held, _, _] = stored_event_mail(m);
        m.sql(&format!(
            "UPDATE invitations SET summary = {written} WHERE message_id = {held};
             UPDATE events SET summary = {stored} WHERE remote_id = 'e1';"
        ));
        held
    })
    .await;
    let reply = list(&r, None, None).ok()?;
    let found = reply.invitations.into_iter().find(|i| i.message == held)?;
    Some((
        found.summary.into_inner(),
        found.event_summary.map(Untrusted::into_inner),
    ))
}

/// The stored event's summary is kept as an email's is, so the two compare alike: a tab is
/// dropped, and a 600-character title is cut where the email's 500-character one was.
#[tokio::test]
async fn a_stored_events_summary_is_kept_as_an_emails_summary_is() {
    let long = "replace(hex(zeroblob(600)), '00', 'b')";
    let cut = "replace(hex(zeroblob(500)), '00', 'b')";

    let tab = held_summaries("'Budgetsync'", "'Budget' || char(9) || 'sync'").await;
    let longer = held_summaries(cut, long).await;

    let five_hundred = "b".repeat(MAX_SUMMARY_CHARS);
    assert_eq!(tab, Some(("Budgetsync".into(), Some("Budgetsync".into()))));
    assert_eq!(longer, Some((five_hundred.clone(), Some(five_hundred))));
}

/// A stored summary of 5,000 characters, half of them control characters, comes back without
/// them, cut to the email's limit.
#[tokio::test]
async fn a_long_stored_summary_comes_back_cut_without_control_characters() {
    let crowded = "replace(hex(zeroblob(2500)), '00', 'a' || char(4))";

    let summaries = held_summaries("'Budget sync'", crowded).await;

    let stored = summaries.and_then(|(_, stored)| stored);
    assert_eq!(stored, Some("a".repeat(MAX_SUMMARY_CHARS)));
}

/// Whether the receiving server vouched for the organizer is said with a stored event or
/// without one, for Gmail; never for Microsoft 365.
#[tokio::test]
async fn an_unverified_organizer_is_marked_with_or_without_a_stored_event() {
    let accounts = [work(), CORP.to_string()];
    let (r, ids) = invited(&accounts, |m| {
        let [held, all_day, missing] = stored_event_mail(m);
        m.sql(&format!(
            "UPDATE messages SET vouched_domains = '[\"example.com\"]' WHERE id = {all_day};"
        ));
        let corp = m.account("corp", "tc", &[]);
        m.deliver_at(corp, "tc", &[("c1", ago(1, 10))]);
        [held, all_day, missing, m.invite("c1", GRAPH_REQUEST)]
    })
    .await;

    let reply = list(&r, None, None);

    let [held, all_day, missing, graph] = ids;
    let expected = vec![
        (held, true, true),
        (all_day, true, false),
        (missing, false, true),
        (graph, false, false),
    ];
    let marks = reply.map(|reply| {
        let marks = reply.invitations.iter();
        let marks = marks.map(|i| (i.message, i.event.is_some(), i.organizer_unverified));
        marks.collect::<Vec<_>>()
    });
    assert_eq!(marks, Ok(expected));
}

/// The reply says whether any account it covers has the calendar on, by `config.toml`, so an
/// empty list tells no invitations from no calendar, even before the store knows the account.
#[tokio::test]
async fn the_reply_says_whether_any_account_it_covers_has_the_calendar_on() {
    let (on, ()) = invited(&[work()], |_| {}).await;
    let (off, ()) = invited(&[account("home", "h@example.com", false)], |_| {}).await;

    let said = |r: &Invited| {
        let reply = list(r, None, None);
        reply.map(|reply| (reply.invitations.len(), reply.calendar_on))
    };

    assert_eq!((said(&on), said(&off)), (Ok((0, true)), Ok((0, false))));
}

#[test]
fn the_list_comes_before_image_remote_and_is_retry_safe() {
    assert_eq!(names::ALL.len(), 49);
    assert_eq!(names::ALL.last(), Some(&names::IMAGE_REMOTE));
    assert!(names::ALL.contains(&names::CALENDAR_INVITATIONS));
    assert!(retry_safe(names::CALENDAR_INVITATIONS));
}
