//! A thread read with the invitations its messages carry: a request, a cancel, none, one with
//! no summary, each answer state, an outdated one, and what Rail knows before an answer.

use super::Store;
use super::calendar::CalendarWrite;
use super::calendar_outbox::{CalendarOutboxWrite, NewCalendarWrite};
use super::invitation_answer_tests::reply;
use super::invitation_view::InvitationView;
use super::view::MessageView;
use crate::calendar::change::{CalendarChange, ChangeScope, InvitationReply};
use crate::calendar::ics::MAX_SUMMARY_CHARS;
use crate::calendar::invitation::{InvitationFacts, InviteMethod};
use crate::calendar::model::Answer;
use crate::ops::{
    AnsweredBy, InvitationAnswer, InvitationStart, InvitationWarning, Untrusted, WriteKind,
    WriteState,
};
use crate::provider::Body;
use crate::provider::mock::envelope;
use crate::sync::batch::Batch;
use crate::test_support::{MEETING_SECS, invitation_facts, store_with_account};

const NOW: i64 = 1_760_100_000;
const BASE_MS: i64 = 1_760_000_000_000;
const MINUTE_MS: i64 = 60_000;
/// When the invited meeting starts; it lasts `MEETING_SECS`, as `invitation_facts` gives it.
const START: i64 = NOW + 3_600;
/// The stored event's own start, an hour after the email's.
const STORED_START: i64 = START + 3_600;

/// The work account's thread `t1`: `m1` with no body, then `m2`, whose body carries
/// `invitation`. The store and the account's id.
fn thread(invitation: Option<InvitationFacts>) -> (Store, i64) {
    let (mut store, account) = store_with_account();
    deliver(&mut store, account, &[("m2", invitation)]);
    (store, account)
}

/// Messages `m1` and the `bodies`' messages in thread `t1`, arriving a minute apart, each
/// body carrying its invitation.
fn deliver(store: &mut Store, account: i64, bodies: &[(&str, Option<InvitationFacts>)]) {
    let mut upserts = vec![envelope("m1", "t1", BASE_MS)];
    upserts.extend(
        (1..)
            .zip(bodies)
            .map(|(n, (remote, _))| envelope(remote, "t1", BASE_MS + n * MINUTE_MS)),
    );
    let bodies = (bodies.iter())
        .map(|(remote, invitation)| {
            let body = Body {
                text: "Hi all, the agenda is in the doc.".into(),
                invitation: invitation.clone(),
                ..Body::default()
            };
            ((*remote).to_string(), body)
        })
        .collect();
    let batch = Batch {
        upserts,
        bodies,
        ..Batch::new(account)
    };
    store.apply(&batch, NOW).unwrap();
}

fn messages(store: &Store) -> Vec<MessageView> {
    let thread: i64 = store
        .conn()
        .query_row("SELECT id FROM threads WHERE remote_id = 't1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    store.thread_detail(thread).unwrap().unwrap().messages
}

/// The invitation message `remote` carries, as the thread read shows it.
fn view(store: &Store, remote: &str) -> Option<InvitationView> {
    let messages = messages(store);
    let message = messages.into_iter().find(|m| m.remote_id == remote);
    message.expect("the message is in the thread").invitation
}

fn text(words: &str) -> Untrusted<String> {
    Untrusted::new(words.into())
}

fn timed(starts_at: i64) -> InvitationStart {
    InvitationStart::Timed {
        starts_at,
        ends_at: starts_at + MEETING_SECS,
    }
}

/// The work account's primary calendar holds the event of `invitation_facts`' UID and
/// organizer, called `summary`, from `starts_at` for `MEETING_SECS`, its answer `response`;
/// the event's id.
fn stored_event(store: &Store, account: i64, summary: &str, starts_at: i64, response: &str) -> i64 {
    store
        .conn()
        .execute(
            "INSERT INTO calendars (account_id, remote_id, name, is_primary)
             VALUES (?1, 'me@example.com', 'me@example.com', 1)",
            [account],
        )
        .unwrap();
    let calendar = store.conn().last_insert_rowid();
    store
        .conn()
        .execute(
            "INSERT INTO events (calendar_id, remote_id, ical_uid, summary, all_day, starts_at,
               ends_at, status, my_response, organizer_address)
             VALUES (?1, 'e1', 'uid-1@example.com', ?2, 0, ?3, ?5, 'confirmed', ?4,
               'sam@example.com')",
            rusqlite::params![
                calendar,
                summary,
                starts_at,
                response,
                starts_at + MEETING_SECS
            ],
        )
        .unwrap();
    store.conn().last_insert_rowid()
}

#[test]
fn a_request_is_read_with_the_thread_and_a_message_without_one_has_none() {
    let (store, _) = thread(Some(invitation_facts("Budget sync", START)));

    let expected = InvitationView {
        method: InviteMethod::Request,
        summary: text("Budget sync"),
        when: Some(timed(START)),
        recurring: false,
        organizer: Some(text("sam@example.com")),
        organizer_unverified: true,
        outdated: false,
        answer: InvitationAnswer::NotRecorded,
        event: None,
        event_summary: None,
        event_starts: None,
        email_to: Some(text("sam@example.com")),
        warning: None,
    };
    assert_eq!(view(&store, "m2"), Some(expected));
    assert_eq!(view(&store, "m1"), None);
}

#[test]
fn a_cancel_is_read_as_one() {
    let cancel = InvitationFacts {
        method: InviteMethod::Cancel,
        ..invitation_facts("Budget sync", START)
    };
    let (store, _) = thread(Some(cancel));
    let read = view(&store, "m2").expect("the cancel is read");
    assert_eq!(read.method, InviteMethod::Cancel);
    assert_eq!(read.summary, text("Budget sync"));
}

#[test]
fn a_body_without_an_invitation_reads_none() {
    let (store, _) = thread(None);
    assert_eq!(view(&store, "m2"), None);
}

#[test]
fn an_invitation_without_a_summary_is_called_by_its_subject() {
    let untitled = InvitationFacts {
        summary: None,
        ..invitation_facts("Budget sync", START)
    };
    let (store, _) = thread(Some(untitled));
    let read = view(&store, "m2").expect("the invitation is read");
    assert_eq!(read.summary, text("subject m2"));
}

#[test]
fn an_organizer_the_receiving_server_vouched_for_is_not_marked() {
    let (mut store, account) = store_with_account();
    let batch = Batch {
        upserts: vec![envelope("m2", "t1", BASE_MS)],
        bodies: vec![(
            "m2".into(),
            Body {
                vouched_domains: vec!["example.com".into()],
                invitation: Some(invitation_facts("Budget sync", START)),
                ..Body::default()
            },
        )],
        ..Batch::new(account)
    };
    store.apply(&batch, NOW).unwrap();
    let read = view(&store, "m2").expect("the invitation is read");
    assert!(!read.organizer_unverified);
}

#[test]
fn an_invitation_that_does_not_list_the_account_warns_of_it() {
    let elsewhere = InvitationFacts {
        attendees: vec!["team@example.com".into()],
        ..invitation_facts("Budget sync", START)
    };
    let (store, _) = thread(Some(elsewhere));
    let read = view(&store, "m2").expect("the invitation is read");
    assert_eq!(read.warning, Some(InvitationWarning::NotListed));
    assert_eq!(read.email_to, None);
}

/// A stored event whose summary and time differ from the email's is what an answer goes to:
/// the view carries its id, summary and time, and no hint for an answer by mail.
#[test]
fn a_stored_event_brings_its_own_summary_and_time_and_its_answer() {
    let (store, account) = thread(Some(invitation_facts("Budget sync", START)));
    let event = stored_event(
        &store,
        account,
        "Q3 budget review",
        STORED_START,
        "needs_action",
    );

    let read = view(&store, "m2").expect("the invitation is read");

    assert_eq!(read.event, Some(event));
    assert_eq!(read.event_summary, Some(text("Q3 budget review")));
    assert_eq!(read.event_starts, Some(timed(STORED_START)));
    assert_eq!(read.answer, InvitationAnswer::NeedsReply);
    assert_eq!((read.email_to, read.warning), (None, None));
    assert_eq!(read.summary, text("Budget sync"), "the email's own summary");
    assert_eq!(read.when, Some(timed(START)), "the email's own time");
}

#[test]
fn a_stored_events_answer_was_given_through_the_calendar() {
    let (store, account) = thread(Some(invitation_facts("Budget sync", START)));
    stored_event(&store, account, "Budget sync", START, "accepted");
    let read = view(&store, "m2").expect("the invitation is read");
    let expected = InvitationAnswer::Answered {
        answer: Answer::Accepted,
        by: AnsweredBy::Calendar,
    };
    assert_eq!(read.answer, expected);
}

#[test]
fn an_answer_recorded_on_the_invitation_was_given_by_mail() {
    let (store, _) = thread(Some(invitation_facts("Budget sync", START)));
    store
        .conn()
        .execute(
            "UPDATE invitations SET answer = 'tentative', answered_at = 5, answered_by = 'mail'",
            [],
        )
        .unwrap();
    let read = view(&store, "m2").expect("the invitation is read");
    let expected = InvitationAnswer::Answered {
        answer: Answer::Tentative,
        by: AnsweredBy::Mail,
    };
    assert_eq!(read.answer, expected);
}

#[test]
fn an_answer_queued_from_the_message_shows_with_its_row() {
    let (mut store, account) = thread(Some(invitation_facts("Budget sync", START)));
    let message = messages(&store)[1].id;
    let snapshot = InvitationReply {
        uid: Some("uid-1@example.com".into()),
        attendee: Some("me@example.com".into()),
        ..reply("m2")
    };
    let new = NewCalendarWrite {
        account_id: account,
        change: CalendarChange::Respond {
            answer: Answer::Declined,
            comment: None,
            notify: true,
            invitation: Some(snapshot),
        },
        scope: ChangeScope::One,
        calendar_remote: "me@example.com".into(),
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
    let enqueue = CalendarOutboxWrite::Enqueue(Box::new(new));
    store
        .calendar_write(&CalendarWrite::Outbox(enqueue), NOW)
        .unwrap();

    let read = view(&store, "m2").expect("the invitation is read");

    let InvitationAnswer::Outbox { answer, write } = read.answer else {
        panic!("a queued answer, not {:?}", read.answer);
    };
    assert_eq!(answer, Answer::Declined);
    assert_eq!(
        (write.kind, write.state),
        (WriteKind::Respond, WriteState::Queued)
    );
}

#[test]
fn a_request_a_newer_one_replaced_is_outdated() {
    let (mut store, account) = store_with_account();
    let newer = InvitationFacts {
        sequence: 1,
        ..invitation_facts("Budget sync", START)
    };
    let older = invitation_facts("Budget sync", START);
    deliver(
        &mut store,
        account,
        &[("m2", Some(older)), ("m3", Some(newer))],
    );
    let outdated = |remote| view(&store, remote).map(|read| read.outdated);
    assert_eq!(outdated("m2"), Some(true));
    assert_eq!(outdated("m3"), Some(false));
}

/// A stored event's summary is kept as an email's is, control characters dropped and cut to
/// the same length, so one stored with a tab or past the cut reads as the email's.
#[test]
fn a_stored_summary_with_a_tab_or_past_the_cut_is_kept_as_an_emails_is() {
    let long = "Budget sync ".repeat(50);
    let cut: String = long.chars().take(MAX_SUMMARY_CHARS).collect();
    assert_eq!(cut.chars().count(), MAX_SUMMARY_CHARS);
    for (stored, kept) in [
        ("Budget\tsync", "Budgetsync"),
        (long.as_str(), cut.as_str()),
    ] {
        let (store, account) = thread(Some(invitation_facts(kept, START)));
        stored_event(&store, account, stored, START, "needs_action");

        let read = view(&store, "m2").expect("the invitation is read");

        assert_eq!(read.event_summary, Some(text(kept)), "{stored:?}");
        assert_eq!(
            read.event_summary,
            Some(read.summary),
            "read as the email's"
        );
    }
}

#[test]
fn an_invitation_views_debug_holds_no_text_or_address_from_the_email_or_the_calendar() {
    let view = InvitationView {
        method: InviteMethod::Request,
        summary: text("Merger talks"),
        when: Some(InvitationStart::Text {
            text: text("2025-10-08 08:30 Harbour Zone"),
        }),
        recurring: false,
        organizer: Some(text("ceo@acquirer.example")),
        organizer_unverified: true,
        outdated: false,
        answer: InvitationAnswer::NotRecorded,
        event: Some(5),
        event_summary: Some(text("Codename review")),
        event_starts: None,
        email_to: Some(text("reply@acquirer.example")),
        warning: None,
    };
    let debug = format!("{view:?}");
    for words in [
        "Merger", "Harbour", "ceo@", "Codename", "reply@", "acquirer",
    ] {
        assert!(!debug.contains(words), "{words}: {debug}");
    }
}
