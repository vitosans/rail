//! The checks `calendar.respond` makes of an invitation in mail before it queues an answer,
//! through a real daemon: what is "not found", and the refusals in their order.

use super::calendar_invite_tests::{
    CORP, Came, WORK_ADDRESS, answer, budget, came, invited, primary, rows, weekly, work,
};
use super::calendar_read_tests::account;
use crate::calendar::model::{Answer, EventStatus, RemoteEvent, Response};
use crate::ops::{CalendarRespondRequest, ErrorCode, RespondTarget};
use crate::provider::mock::calendar::own_calendar;
use crate::store::invitation_read_tests::{GRAPH_REQUEST, Invite, REQUEST};

const SERIES_REFUSED: &str = "An invitation sets its own scope; answer it without --series.";
const CANCELLED: &str = "This event was cancelled.";
const OUTDATED: &str = "A newer invitation for this event has arrived; answer that one.";
const ORGANIZER: &str = "You organize this event, so there is nothing to answer.";
/// The UID of a series every stored occurrence of which was cancelled.
const GONE: &str = "gone@example.com";

/// `event`, cancelled.
fn cancelled(event: RemoteEvent) -> RemoteEvent {
    RemoteEvent {
        status: EventStatus::Cancelled,
        ..event
    }
}

/// A stored event that was cancelled refuses its invitation, as it refuses an answer from the
/// calendar.
#[tokio::test]
async fn an_invitation_to_a_cancelled_stored_event_is_refused() {
    let (r, (work, message)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), vec![cancelled(budget("e1"))]);
        (work, m.invite("g1", REQUEST))
    })
    .await;

    let came = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;

    let refused = Came::Refused(ErrorCode::InvalidInput, CANCELLED.into());
    assert_eq!((came, rows(&r, work).len()), (refused, 0));
}

/// A series is refused as cancelled only when every stored occurrence is; otherwise its answer
/// goes through an occurrence that still takes place, though a cancelled one starts first.
#[tokio::test]
async fn a_series_is_refused_as_cancelled_only_when_every_occurrence_is() {
    let (r, (work, messages)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1", "g2"]);
        let of_gone = |remote: &str, weeks| RemoteEvent {
            ical_uid: Some(GONE.into()),
            series_remote: Some("gone".into()),
            ..weekly(remote, weeks)
        };
        let occurrences = vec![
            cancelled(weekly("w1", 0)),
            weekly("w2", 1),
            cancelled(of_gone("x1", 0)),
            cancelled(of_gone("x2", 1)),
        ];
        m.calendar(work, primary(WORK_ADDRESS), occurrences);
        let standing = Invite {
            recurring: true,
            ..REQUEST
        };
        let gone = Invite {
            uid: Some(GONE),
            ..standing
        };
        (work, [m.invite("g1", standing), m.invite("g2", gone)])
    })
    .await;

    let mut outcomes = Vec::new();
    for (n, message) in (1..).zip(messages) {
        let request = answer(message, Answer::Accepted, &format!("tok-{n}"));
        outcomes.push(came(&r, &request).await);
    }

    let answered: Vec<_> = (rows(&r, work).into_iter())
        .map(|row| row.event_remote)
        .collect();
    let queued = matches!(outcomes[0], Came::Queued(_));
    let refused = Came::Refused(ErrorCode::InvalidInput, CANCELLED.into());
    assert_eq!(
        (queued, &outcomes[1], answered),
        (true, &refused, vec![Some("w2".to_string())]),
        "{outcomes:?}"
    );
}

#[tokio::test]
async fn an_answer_to_an_invitation_is_refused_for_a_whole_series() {
    let (r, (work, message)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), vec![weekly("w1", 0)]);
        let recurring = Invite {
            recurring: true,
            ..REQUEST
        };
        (work, m.invite("g1", recurring))
    })
    .await;
    let request = CalendarRespondRequest {
        target: RespondTarget::Invitation {
            message,
            series: true,
        },
        ..answer(message, Answer::Accepted, "tok-1")
    };

    let came = came(&r, &request).await;

    let refused = Came::Refused(ErrorCode::InvalidInput, SERIES_REFUSED.into());
    assert_eq!(came, refused);
    assert_eq!(rows(&r, work).len(), 0);
}

/// A cancellation and an outdated invitation (by a newer request, or as Microsoft 365 marks
/// it) are refused before anything else is looked at: these accounts have no calendars. A
/// cancellation a newer request outdates is refused as cancelled.
#[tokio::test]
async fn cancelled_and_outdated_invitations_are_refused() {
    let accounts = [work(), CORP.to_string()];
    let (r, messages) = invited(&accounts, |m| {
        m.account("work", "tg", &["g1", "g2", "g3", "g4"]);
        m.account("corp", "tc", &["c1"]);
        let cancel = Invite {
            method: "cancel",
            ..REQUEST
        };
        let retro = Invite {
            uid: Some("retro@example.com"),
            ..REQUEST
        };
        let newer = Invite {
            sequence: 1,
            ..retro
        };
        let marked = Invite {
            outdated: true,
            ..GRAPH_REQUEST
        };
        m.invite("g3", newer);
        let newer_than_the_cancel = Invite {
            sequence: 1,
            ..REQUEST
        };
        m.invite("g4", newer_than_the_cancel);
        let messages = [
            m.invite("g1", cancel),
            m.invite("g2", retro),
            m.invite("c1", marked),
        ];
        assert!(m.outdated(messages[0]), "the cancel is outdated too");
        messages
    })
    .await;

    let mut refusals = Vec::new();
    for message in messages {
        refusals.push(came(&r, &answer(message, Answer::Accepted, "tok-1")).await);
    }

    let refused = |words: &str| Came::Refused(ErrorCode::InvalidInput, words.into());
    assert_eq!(
        refusals,
        vec![refused(CANCELLED), refused(OUTDATED), refused(OUTDATED)]
    );
}

/// An email can copy a meeting's UID and organizer and claim a higher sequence: a newer
/// request whose organizer the receiving server did not vouch for leaves the invitation it
/// vouched for answerable.
#[tokio::test]
async fn a_newer_unverified_request_leaves_a_verified_invitation_answerable() {
    let (r, (work, message)) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1", "g2"]);
        m.calendar(work, primary(WORK_ADDRESS), Vec::new());
        let message = m.invite("g1", REQUEST);
        m.sql(&format!(
            "UPDATE messages SET vouched_domains = '[\"example.com\"]' WHERE id = {message};"
        ));
        let forged = Invite {
            sequence: 1,
            ..REQUEST
        };
        m.invite("g2", forged);
        (work, message)
    })
    .await;

    let came = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;

    let queued: Vec<_> = rows(&r, work).iter().map(|row| row.message_id).collect();
    assert!(matches!(came, Came::Queued(_)), "{came:?}");
    assert_eq!(queued, vec![Some(message)]);
}

#[tokio::test]
async fn an_invitation_to_an_account_with_no_primary_calendar_stored_is_refused() {
    let (r, message) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        let team = own_calendar("team@group.calendar.google.com");
        m.calendar(work, team, vec![budget("e1")]);
        m.invite("g1", REQUEST)
    })
    .await;

    let came = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;

    let words = "Rail has not read work's calendars yet; try again after the next sync.";
    assert_eq!(came, Came::Refused(ErrorCode::InvalidInput, words.into()));
}

/// No message, a message with no invitation, an account with its calendar off and one
/// `config.toml` does not list are all the same "not found".
#[tokio::test]
async fn an_invitation_rail_cannot_show_is_not_found() {
    let accounts = [work(), account("home", "h@example.com", false)];
    let (r, messages) = invited(&accounts, |m| {
        let work = m.account("work", "tg", &["g1"]);
        m.calendar(work, primary(WORK_ADDRESS), Vec::new());
        let home = m.account("home", "th", &["h1"]);
        m.calendar(home, primary("h@example.com"), Vec::new());
        m.unlisted(&["z1"]);
        let plain = m.message_id("g1");
        let retro = |uid| Invite {
            uid: Some(uid),
            ..REQUEST
        };
        let off = m.invite("h1", retro("home@example.com"));
        let gone = m.invite("z1", retro("gone@example.com"));
        [999_999, plain, off, gone]
    })
    .await;

    let mut refusals = Vec::new();
    for message in messages {
        refusals.push(came(&r, &answer(message, Answer::Accepted, "tok-1")).await);
    }

    let missing = |message: i64| {
        Came::Refused(
            ErrorCode::NotFound,
            format!("no invitation in message {message}"),
        )
    };
    assert_eq!(refusals, Vec::from(messages.map(missing)));
}

/// A stored event is refused as an answer to it from the calendar is.
#[tokio::test]
async fn an_invitation_to_a_stored_event_the_account_organizes_is_refused() {
    let (r, message) = invited(&[work()], |m| {
        let work = m.account("work", "tg", &["g1"]);
        let organized = RemoteEvent {
            my_response: Response::Organizer,
            ..budget("e1")
        };
        m.calendar(work, primary(WORK_ADDRESS), vec![organized]);
        m.invite("g1", REQUEST)
    })
    .await;

    let came = came(&r, &answer(message, Answer::Accepted, "tok-1")).await;

    assert_eq!(
        came,
        Came::Refused(ErrorCode::InvalidInput, ORGANIZER.into())
    );
}
