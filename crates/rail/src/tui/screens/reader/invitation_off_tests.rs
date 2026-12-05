//! An invitation in a thread of an account whose calendar is off: the rows hold nothing the
//! calendar stored (no stored event, no warning, no queued answer), and an answer recorded on
//! the invitation itself stays.

use rail_core::calendar::model::Answer;
use rail_core::ops::{
    AnsweredBy, InvitationAnswer, InvitationStart, InvitationWarning, RowToken, WriteKind,
    WriteMark, WriteState,
};
use rail_core::store::invitation_view::InvitationView;

use super::super::AnswerHint;
use super::tests::{MEETING_SECS, STARTS, WIDE, hinted_rows, request, text};

const OFF_ANSWER: &str = "Your answer: none in Rail yet (calendar off for work)";

/// The hint for work with its calendar off.
fn off() -> AnswerHint {
    AnswerHint::CalendarOff("work".into())
}

/// The rows every view below shows with work's calendar off, `answer` as their answer row.
fn plain_rows(answer: &str) -> [String; 5] {
    [
        "Invitation: Budget sync",
        "When: Fri 10 Oct 2025, 13:40 to 14:10",
        "Organizer: sam@example.com",
        answer,
        "",
    ]
    .map(String::from)
}

/// `answer` queued from the message, its row in `state`.
fn outbox(answer: Answer, state: WriteState) -> InvitationAnswer {
    let write = WriteMark {
        row: RowToken {
            row: 9,
            client_token: "t9".into(),
        },
        kind: WriteKind::Respond,
        state,
    };
    InvitationAnswer::Outbox { answer, write }
}

#[test]
fn a_stored_event_that_reads_otherwise_and_a_queued_answer_are_left_out() {
    let view = InvitationView {
        answer: outbox(Answer::Declined, WriteState::Queued),
        event: Some(5),
        event_summary: Some(text("Q3 budget review")),
        event_starts: Some(InvitationStart::Timed {
            starts_at: STARTS + 3_600,
            ends_at: STARTS + 3_600 + MEETING_SECS,
        }),
        ..request()
    };
    assert_eq!(hinted_rows(view, Some(off()), WIDE), plain_rows(OFF_ANSWER));
}

#[test]
fn the_warning_is_left_out() {
    for warning in [InvitationWarning::NotListed, InvitationWarning::NoEvent] {
        let view = InvitationView {
            answer: InvitationAnswer::NeedsReply,
            warning: Some(warning),
            ..request()
        };
        assert_eq!(hinted_rows(view, Some(off()), WIDE), plain_rows(OFF_ANSWER));
    }
}

#[test]
fn only_an_answer_recorded_on_the_invitation_or_by_the_calendar_stays() {
    use Answer::{Accepted, Declined};
    use WriteState::{Failed, Queued, Sending, Sent};
    let answered = |answer, by| InvitationAnswer::Answered { answer, by };
    let none = "none in Rail yet (calendar off for work)";
    let answers = [
        (InvitationAnswer::NotRecorded, none),
        (InvitationAnswer::NeedsReply, none),
        (outbox(Accepted, Queued), none),
        (outbox(Accepted, Sending), none),
        (outbox(Declined, Failed), none),
        (outbox(Accepted, Sent), none),
        (answered(Accepted, AnsweredBy::Mail), "accepted (emailed)"),
        (answered(Declined, AnsweredBy::Calendar), "declined"),
    ];
    for (answer, words) in answers {
        let view = InvitationView {
            answer,
            ..request()
        };
        let expected = plain_rows(&format!("Your answer: {words}"));
        assert_eq!(hinted_rows(view, Some(off()), WIDE), expected);
    }
}
