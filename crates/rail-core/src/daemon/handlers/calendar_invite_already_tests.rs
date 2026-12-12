//! When `calendar.respond` finds that an invitation in mail already has the answer, through a
//! real daemon: a live row for its message or its stored event first, then the answer recorded
//! on it, then the stored event's own response; and what a second try of a request answers.

use super::calendar_invite_tests::{
    Came, Invited, Mail, UID, WORK_ADDRESS, answer, budget, came, invited, primary, rows, weekly,
    work,
};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, RemoteEvent, Response};
use crate::ops::CalendarRespondRequest;
use crate::store::Store;
use crate::store::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite};
use crate::store::invitation_answer_tests::reply;
use crate::store::invitation_read_tests::{Invite, REQUEST};
use crate::store::outbox::Failure;

/// `answer` to message `message` with no stored event, its snapshot naming message `remote`.
pub(super) fn to_message(
    account_id: i64,
    message: i64,
    remote: &str,
    answer: Answer,
) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Respond {
            answer,
            comment: None,
            notify: true,
            invitation: Some(reply(remote)),
        },
        event_id: None,
        event_remote: None,
        series_remote: None,
        message_id: Some(message),
        client_token: format!("mail-{remote}-{answer:?}"),
        ..to_event(account_id, (0, "", None), ChangeScope::One, answer)
    }
}

/// `answer` from the calendar to the stored event `(id, remote, series)`, for `scope`.
fn to_event(
    account_id: i64,
    (id, remote, series): (i64, &str, Option<&str>),
    scope: ChangeScope,
    answer: Answer,
) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id,
        change: CalendarChange::Respond {
            answer,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope,
        calendar_remote: WORK_ADDRESS.into(),
        event_id: Some(id),
        event_remote: Some(remote.into()),
        series_remote: series.map(Into::into),
        label: "Budget sync".into(),
        starts_at: None,
        start_date: None,
        not_before: 0,
        client_token: format!("event-{remote}-{}-{answer:?}", scope.as_str()),
        message_id: None,
        ical_uid: Some(UID.into()),
        create_key: None,
    }
}

/// Claim the account's row `row`, and fail it.
fn fail(m: &mut Mail, account_id: i64, row: i64) {
    let claimed = m.outbox(CalendarOutboxWrite::Claim { account_id });
    let claimed_id = match claimed {
        CalendarOutboxOutcome::Claimed(claimed) => claimed.map(|claimed| claimed.id),
        other => panic!("a claim answers what it took: {other:?}"),
    };
    assert_eq!(claimed_id, Some(row));
    m.outbox(CalendarOutboxWrite::Fail {
        id: row,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    });
}

/// The account `work`, its message `g1` inviting to the event `e1` on its primary calendar,
/// held as `event`; then `seed`. The account's id and the message's.
fn invited_to(
    event: RemoteEvent,
    seed: impl FnOnce(&mut Mail, i64, i64),
) -> impl FnOnce(&mut Mail) -> (i64, i64) {
    move |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), vec![event]);
        let message = m.invite("g1", REQUEST);
        seed(m, work, message);
        (work, message)
    }
}

/// Record `answer` on the invitation in message `message`, as given by mail.
fn recorded(m: &Mail, message: i64, answer: &str) {
    m.sql(&format!(
        "UPDATE invitations SET answer = '{answer}', answered_by = 'mail', answered_at = 1
           WHERE message_id = {message}"
    ));
}

/// What `answers`, given in turn, come back as.
async fn given(r: &Invited, message: i64, answers: &[Answer]) -> Vec<Came> {
    let mut came_back = Vec::new();
    for (n, given) in (1..).zip(answers) {
        let request = answer(message, *given, &format!("tok-{n}"));
        came_back.push(came(r, &request).await);
    }
    came_back
}

fn queued(came: &Came) -> bool {
    matches!(came, Came::Queued(_))
}

#[tokio::test]
async fn a_live_row_for_the_message_answers_before_the_answer_recorded_on_it() {
    let seed = invited_to(budget("e1"), |m, work, message| {
        recorded(m, message, "declined");
        m.enqueue(to_message(work, message, "g1", Answer::Accepted));
    });
    let (r, (_, message)) = invited(&[work()], seed).await;

    let came = given(&r, message, &[Answer::Accepted, Answer::Declined]).await;

    assert_eq!(came[0], Came::Already);
    assert!(queued(&came[1]), "{came:?}");
}

/// A row the calendar queued for the stored event answers for the invitation too.
#[tokio::test]
async fn a_live_row_for_the_stored_event_answers_before_the_answer_recorded_on_it() {
    let seed = invited_to(budget("e1"), |m, work, message| {
        recorded(m, message, "accepted");
        let event = (m.event_id("e1"), "e1", None);
        m.enqueue(to_event(work, event, ChangeScope::One, Answer::Declined));
    });
    let (r, (_, message)) = invited(&[work()], seed).await;

    let came = given(&r, message, &[Answer::Declined, Answer::Accepted]).await;

    assert_eq!(came[0], Came::Already);
    assert!(queued(&came[1]), "{came:?}");
}

#[tokio::test]
async fn with_no_live_row_the_answer_recorded_answers_before_the_stored_event() {
    let accepted = RemoteEvent {
        my_response: Response::Accepted,
        ..budget("e1")
    };
    let seed = invited_to(accepted, |m, _, message| recorded(m, message, "tentative"));
    let (r, (_, message)) = invited(&[work()], seed).await;

    let came = given(&r, message, &[Answer::Tentative, Answer::Accepted]).await;

    assert_eq!(came[0], Came::Already);
    assert!(queued(&came[1]), "{came:?}");
}

#[tokio::test]
async fn with_no_row_and_no_answer_recorded_the_stored_events_response_answers() {
    let accepted = RemoteEvent {
        my_response: Response::Accepted,
        ..budget("e1")
    };
    let (r, (_, message)) = invited(&[work()], invited_to(accepted, |_, _, _| {})).await;

    let came = given(&r, message, &[Answer::Accepted, Answer::Declined]).await;

    assert_eq!(came[0], Came::Already);
    assert!(queued(&came[1]), "{came:?}");
}

/// A failed row answers nothing, and an answer with a note is always sent.
#[tokio::test]
async fn a_failed_row_or_a_note_never_makes_an_answer_already_given() {
    let (r, (message, other)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1", "g2"]);
        m.calendar(work, primary(WORK_ADDRESS), vec![budget("e1")]);
        let message = m.invite("g1", REQUEST);
        let row = m.enqueue(to_message(work, message, "g1", Answer::Accepted));
        fail(m, work, row);
        let retro = Invite {
            uid: Some("retro@example.com"),
            ..REQUEST
        };
        let other = m.invite("g2", retro);
        recorded(m, other, "accepted");
        (message, other)
    })
    .await;
    let with_note = CalendarRespondRequest {
        note: Some("Running late".into()),
        ..answer(other, Answer::Accepted, "tok-2")
    };

    let failed_over = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;
    let noted = came(&r, &with_note).await;

    assert!(queued(&failed_over), "{failed_over:?}");
    assert!(queued(&noted), "{noted:?}");
}

/// A recurring invitation answers the whole series, so the response of the occurrence its
/// row names does not answer for it.
#[tokio::test]
async fn a_recurring_invitation_is_not_answered_by_one_occurrence() {
    let (r, message) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        let first = RemoteEvent {
            my_response: Response::Accepted,
            ..weekly("w1", 0)
        };
        m.calendar(work, primary(WORK_ADDRESS), vec![first, weekly("w2", 1)]);
        let recurring = Invite {
            recurring: true,
            ..REQUEST
        };
        m.invite("g1", recurring)
    })
    .await;

    let came = given(&r, message, &[Answer::Accepted]).await;

    assert!(queued(&came[0]), "{came:?}");
}

/// For a recurring invitation, a live row for the whole series answers, and a newer one for
/// an occurrence alone does not.
#[tokio::test]
async fn a_live_row_for_the_whole_series_answers_a_recurring_invitation() {
    let (r, message) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(
            work,
            primary(WORK_ADDRESS),
            vec![weekly("w1", 0), weekly("w2", 1)],
        );
        let first = (m.event_id("w1"), "w1", Some("weekly"));
        m.enqueue(to_event(work, first, ChangeScope::Series, Answer::Accepted));
        m.enqueue(to_event(work, first, ChangeScope::One, Answer::Declined));
        let recurring = Invite {
            recurring: true,
            ..REQUEST
        };
        m.invite("g1", recurring)
    })
    .await;

    let came = given(&r, message, &[Answer::Accepted, Answer::Declined]).await;

    assert_eq!(came[0], Came::Already);
    assert!(queued(&came[1]), "{came:?}");
}

/// A second try is judged without the row the first queued, and answers with that row.
#[tokio::test]
async fn a_second_try_answers_with_the_row_its_first_try_queued() {
    let (r, (work, message)) = invited(&[work()], invited_to(budget("e1"), |_, _, _| {})).await;
    let request = answer(message, Answer::Accepted, "tok-1");

    let first = came(&r, &request).await;
    let second = came(&r, &request).await;

    assert!(queued(&first), "{first:?}");
    assert_eq!(second, first);
    assert_eq!(rows(&r, work).len(), 1);
}

/// A re-read may show the answer on the stored event before the second try: that try still
/// answers with the row its first try queued, and queues nothing.
#[tokio::test]
async fn a_second_try_after_the_event_shows_the_answer_answers_with_the_same_row() {
    let (r, (work, message)) = invited(&[work()], invited_to(budget("e1"), |_, _, _| {})).await;
    let request = answer(message, Answer::Accepted, "tok-1");
    let first = came(&r, &request).await;
    let store = Store::open(&r.paths.db_file()).unwrap();
    let reread = "UPDATE events SET my_response = 'accepted' WHERE remote_id = 'e1'";
    store.conn().execute(reread, []).unwrap();

    let second = came(&r, &request).await;

    assert!(queued(&first), "{first:?}");
    assert_eq!(second, first);
    assert_eq!(rows(&r, work).len(), 1);
}

/// A message id the store gave again names a row that answered the message deleted before;
/// that row says nothing of this invitation.
#[tokio::test]
async fn a_row_for_a_deleted_message_with_the_same_id_does_not_answer_the_invitation() {
    let (r, message) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), Vec::new());
        let message = m.invite("g1", REQUEST);
        m.enqueue(to_message(work, message, "gone", Answer::Accepted));
        message
    })
    .await;

    let came = given(&r, message, &[Answer::Accepted]).await;

    assert!(queued(&came[0]), "{came:?}");
}
