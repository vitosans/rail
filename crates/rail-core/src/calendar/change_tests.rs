//! What an answer's payload stores, and what `Debug` shows of the invitation it replies to.

use super::change::{CalendarChange, InvitationReply};
use crate::calendar::model::Answer;
use crate::store::invitation_answer_tests::reply;

/// The payload an answer row stores when it does not come from mail, as rows hold it today.
const STORED: &str = r#"{"kind":"respond","answer":"accepted","comment":null,"notify":true}"#;

/// Every value an invitation in mail gave, besides provider ids.
const FROM_THE_EMAIL: [&str; 6] = [
    "Budget sync",
    "sam@example.com",
    "w@example.com",
    "budget@example.com",
    "<inv@example.com>",
    "20251008",
];

fn full_reply() -> InvitationReply {
    InvitationReply {
        invitation_id: Some("<inv@example.com>".into()),
        recurrence_id: Some(";VALUE=DATE:20251008".into()),
        ..reply("g1")
    }
}

#[test]
fn a_stored_answer_with_no_invitation_still_reads() {
    let read = serde_json::from_str::<CalendarChange>(STORED).ok();

    let expected = CalendarChange::Respond {
        answer: Answer::Accepted,
        comment: None,
        notify: true,
        invitation: None,
    };
    assert_eq!(read, Some(expected));
}

#[test]
fn an_answer_from_mail_keeps_its_invitation_through_the_payload() {
    let change = CalendarChange::Respond {
        answer: Answer::Declined,
        comment: Some("Away that week".into()),
        notify: true,
        invitation: Some(full_reply()),
    };

    let stored = serde_json::to_string(&change).unwrap();

    assert_eq!(
        serde_json::from_str::<CalendarChange>(&stored).ok(),
        Some(change)
    );
}

#[test]
fn debug_shows_no_address_uid_message_id_occurrence_or_summary_from_the_email() {
    let change = CalendarChange::Respond {
        answer: Answer::Accepted,
        comment: None,
        notify: true,
        invitation: Some(full_reply()),
    };

    let shown = format!("{change:?}");

    let leaked: Vec<&str> = (FROM_THE_EMAIL.into_iter())
        .filter(|value| shown.contains(value))
        .collect();
    assert_eq!(leaked, Vec::<&str>::new(), "{shown}");
    assert!(shown.contains("summary_len: Some(11)"), "{shown}");
}

/// The user's note shows only as there being one.
#[test]
fn debug_shows_whether_an_answer_has_a_note_but_not_the_note() {
    let change = CalendarChange::Respond {
        answer: Answer::Declined,
        comment: Some("Away that week".into()),
        notify: true,
        invitation: None,
    };

    let shown = format!("{change:?}");

    let said = (
        shown.contains("Away that week"),
        shown.contains("has_comment: true"),
    );
    assert_eq!(said, (false, true), "{shown}");
}
