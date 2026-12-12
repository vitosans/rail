//! The calendar task's sends of answers to invitations in mail: a row that names no event goes
//! to the provider's answer for an invitation, which finds the event or mails the answer, and
//! the row is settled with what the provider found.

use super::calendar_send_tests::{
    HOUR, PRIMARY, Rig, STANDUP, Watch, reads_from, reply, responded, yielding,
};
use super::calendar_tests::{NOW, recorded};
use super::manager::retry_delay;
use crate::calendar::change::CalendarChange;
use crate::calendar::model::Answer;
use crate::provider::ProviderError;
use crate::provider::calendar::{InvitationOutcome, InvitationSent};
use crate::provider::gcal::fixtures::invitation;
use crate::provider::mock::calendar::{CalendarCall, InvitationCall, MockCalendar};
use crate::store::calendar_outbox::{CalendarOutboxState, NewCalendarWrite};

/// The message the invitation came in; the harness's store holds no message, so no answer is
/// recorded on one.
const INVITATION_MESSAGE: i64 = 1;
/// Why the provider refused an answer, in its words.
const REFUSED: &str =
    "This invitation names no organizer, so Rail cannot answer it by email; answer it in Gmail.";

/// An acceptance, with a note, of the invitation in message `m1`, which names no event, due
/// `not_before`.
fn invited(not_before: i64) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: Some("see you".into()),
            notify: true,
            invitation: Some(invitation()),
        },
        event_id: None,
        event_remote: None,
        message_id: Some(INVITATION_MESSAGE),
        label: "Planning".into(),
        client_token: format!("invited-{not_before}"),
        ..reply(STANDUP, not_before)
    }
}

/// Until the mock has received `count` answers to invitations in mail.
async fn asked(mock: &MockCalendar, count: usize) {
    yielding("the invitation's answer", || {
        mock.invitations().len() >= count
    })
    .await;
}

/// The reads the mock served after its first answer to an invitation in mail.
fn reads_after_the_answer(mock: &MockCalendar) -> Vec<CalendarCall> {
    reads_from(mock, mock.invitation_marks()[0])
}

fn events(remote: &str) -> CalendarCall {
    CalendarCall::Events(remote.into())
}

#[tokio::test(start_paused = true)]
async fn an_answer_to_an_invitation_that_names_no_event_goes_to_the_providers_answer_for_one() {
    let rig = Rig::new();
    rig.seed(invited(rig.now()));
    let running = rig.spawn();

    asked(&rig.h.mock, 1).await;

    let call = InvitationCall {
        calendar_remote: PRIMARY.into(),
        message_remote: "m1".into(),
        label: "Planning".into(),
        starts_at: Some(NOW + HOUR),
        start_date: None,
        answer: Answer::Accepted,
        comment: Some("see you".into()),
        notify: true,
        check_first: false,
    };
    assert_eq!(rig.h.mock.invitations(), [call]);
    assert!(rig.h.mock.responds().is_empty(), "nothing else is sent");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_from_an_invitation_that_names_an_event_goes_to_that_event() {
    let rig = Rig::new();
    let named = NewCalendarWrite {
        event_id: Some(1),
        event_remote: Some(STANDUP.into()),
        ..invited(rig.now())
    };
    rig.seed(named);
    let running = rig.spawn();

    responded(&rig.h.mock, 1).await;

    assert_eq!(rig.h.mock.responds()[0].target.event_remote, STANDUP);
    let asked = rig.h.mock.invitations();
    assert!(asked.is_empty(), "not the invitation's answer: {asked:?}");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_through_an_event_found_keeps_the_event_and_reads_its_calendar_again() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    rig.h.mock.answer_invitations_with(InvitationOutcome {
        found: Some(STANDUP.into()),
        result: Ok(InvitationSent::Calendar {
            event_remote: STANDUP.into(),
        }),
    });
    let row = rig.seed(invited(rig.now()));

    rig.h.queue.notify_one();
    yielding("the row sent through the event found", || {
        rig.row(row).is_some_and(|r| {
            r.state == CalendarOutboxState::Sent && r.event_remote.as_deref() == Some(STANDUP)
        })
    })
    .await;
    passes.recv().await.unwrap();

    assert_eq!(
        reads_after_the_answer(&rig.h.mock)[..2],
        [events(PRIMARY), CalendarCall::Calendars],
        "read again at once, then the next pass"
    );
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_by_mail_reads_no_calendar_again_and_its_row_goes() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    let row = rig.seed(invited(rig.now()));

    rig.h.queue.notify_one();
    asked(&rig.h.mock, 1).await;
    yielding("the row gone", || rig.row(row).is_none()).await;
    passes.recv().await.unwrap();

    assert_eq!(
        reads_after_the_answer(&rig.h.mock),
        [CalendarCall::Calendars, events(PRIMARY)],
        "only the next pass reads"
    );
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_answer_to_an_invitation_fails_its_row_with_the_providers_words() {
    let rig = Rig::new();
    rig.h.mock.answer_invitations_with(InvitationOutcome {
        found: None,
        result: Err(ProviderError::permanent(REFUSED)),
    });
    let row = rig.seed(invited(rig.now()));
    let running = rig.spawn();

    asked(&rig.h.mock, 1).await;
    yielding("the row failed", || {
        rig.row(row)
            .is_some_and(|r| r.state == CalendarOutboxState::Failed)
    })
    .await;

    let failed = rig.row(row).unwrap();
    assert_eq!(failed.last_error.as_deref(), Some(REFUSED));
    assert_eq!(failed.event_remote, None);
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_event_found_before_a_failure_is_the_rows_and_its_later_answer_waits_behind_it() {
    let rig = Rig::new();
    rig.h.mock.answer_invitations_with(InvitationOutcome {
        found: Some(STANDUP.into()),
        result: Err(ProviderError::transient("Google Calendar is busy")),
    });
    let row = rig.seed(invited(rig.now()));
    rig.seed(reply(STANDUP, rig.now()));
    let running = rig.spawn();

    yielding("the row naming the event found", || {
        rig.row(row).is_some_and(|r| {
            r.state == CalendarOutboxState::Pending && r.event_remote.as_deref() == Some(STANDUP)
        })
    })
    .await;
    assert!(rig.h.mock.responds().is_empty(), "the later answer waits");
    tokio::time::sleep(retry_delay(1)).await;
    responded(&rig.h.mock, 2).await;

    let answers: Vec<Answer> = rig.h.mock.responds().iter().map(|r| r.answer).collect();
    assert_eq!(
        answers,
        [Answer::Accepted, Answer::Declined],
        "the invitation's answer is tried again first, through its event"
    );
    assert!(rig.h.mock.responds()[0].check_first, "it was tried before");
    assert_eq!(rig.h.mock.invitations().len(), 1);
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_tentative_answer_to_an_all_day_invitation_goes_as_queued() {
    let rig = Rig::new();
    let tentative = NewCalendarWrite {
        change: CalendarChange::Respond {
            answer: Answer::Tentative,
            comment: None,
            notify: false,
            invitation: Some(invitation()),
        },
        starts_at: None,
        start_date: Some("2026-12-10".into()),
        ..invited(rig.now())
    };
    rig.seed(tentative);
    let running = rig.spawn();

    asked(&rig.h.mock, 1).await;

    let call = &rig.h.mock.invitations()[0];
    assert_eq!(call.answer, Answer::Tentative);
    assert_eq!(
        (call.starts_at, call.start_date.as_deref()),
        (None, Some("2026-12-10"))
    );
    assert_eq!((call.comment.as_deref(), call.notify), (None, false));
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_failed_for_now_finding_nothing_is_tried_again_as_a_possible_repeat() {
    let rig = Rig::new();
    rig.h.mock.answer_invitations_with(InvitationOutcome {
        found: None,
        result: Err(ProviderError::transient("Gmail is busy")),
    });
    let row = rig.seed(invited(rig.now()));
    let running = rig.spawn();

    asked(&rig.h.mock, 1).await;
    yielding("the row waiting to be tried again", || {
        rig.row(row).is_some_and(|r| {
            r.state == CalendarOutboxState::Pending && r.attempts == 1 && r.event_remote.is_none()
        })
    })
    .await;
    tokio::time::sleep(retry_delay(1)).await;
    asked(&rig.h.mock, 2).await;
    yielding("the mailed row gone", || rig.row(row).is_none()).await;

    let checked: Vec<bool> = rig
        .h
        .mock
        .invitations()
        .iter()
        .map(|c| c.check_first)
        .collect();
    assert_eq!(checked, [false, true], "the second may be a repeat");
    assert!(rig.h.mock.responds().is_empty(), "nothing else is sent");
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_left_sending_before_a_restart_is_tried_again_as_a_possible_repeat() {
    let rig = Rig::new();
    rig.seed(invited(rig.now()));
    rig.claim();
    let running = rig.spawn();

    asked(&rig.h.mock, 1).await;

    assert!(
        rig.h.mock.invitations()[0].check_first,
        "it may have been mailed"
    );
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_event_found_before_a_login_is_needed_is_the_rows_while_it_waits() {
    let rig = Rig::new();
    rig.h.mock.answer_invitations_with(InvitationOutcome {
        found: Some(STANDUP.into()),
        result: Err(ProviderError::NeedsAuth { detail: None }),
    });
    let row = rig.seed(invited(rig.now()));
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn();

    board.until(0, |c| c.needs_auth).await;

    let released = rig.row(row).unwrap();
    assert_eq!(
        (
            released.state,
            released.attempts,
            released.event_remote.as_deref()
        ),
        (CalendarOutboxState::Pending, 0, Some(STANDUP))
    );
    running.stop().await;
}
