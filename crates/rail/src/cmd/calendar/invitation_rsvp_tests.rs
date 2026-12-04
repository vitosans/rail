//! What `rail calendar rsvp m<id>` asks, refuses and prints, from the invitations
//! `rail calendar invitations`' tests build, in `America/Los_Angeles`.

use rail_core::calendar::model::Answer;
use rail_core::ops::{
    CalendarRespondRequest, InvitationSummary, InvitationWarning, OpError, RespondOutcome,
    RespondTarget, RowToken,
};

use super::*;
use crate::cmd::calendar::invitations::tests::{
    budget_sync, docs_page, los_angeles, stored, text, timed,
};

/// `r14`, under a token no line prints.
fn queued() -> RespondOutcome {
    RespondOutcome::Queued {
        row: RowToken {
            row: 14,
            client_token: "tok-secret".into(),
        },
        occurrence: None,
    }
}

fn rsvp_printed(found: Option<&InvitationSummary>, outcome: &RespondOutcome) -> Vec<String> {
    rsvp_lines(found, 4812, Answer::Accepted, outcome, &los_angeles())
}

const ACCEPTED: &str = "Accepted \"Budget sync\" (m4812). Queued as r14: rail calendar queue \
                        shows it, rail calendar undo r14 takes it back while it waits.";

/// A queued answer names its rows, then where it may go: by mail to the organizer, or the
/// warning of an invitation Rail may not be able to answer. `Already` sends nothing, so it
/// says neither.
#[test]
fn a_queued_answer_says_where_it_may_go_and_already_says_only_that() {
    let emailed = "If Google Calendar does not have the event, Rail emails your answer to \
                   sam@example.com.";
    let listed = "You were invited through a group or another address. Rail can answer only \
                  if Google Calendar has this event.";
    let graph = "Microsoft 365 has not put this invitation on your calendar. Rail may not be \
                 able to answer it.";
    let warned = |warning| InvitationSummary {
        email_to: None,
        warning: Some(warning),
        ..budget_sync()
    };
    let cases = [
        (budget_sync(), emailed),
        (warned(InvitationWarning::NotListed), listed),
        (warned(InvitationWarning::NoEvent), graph),
    ];

    for (invitation, after) in cases {
        let already = rsvp_printed(Some(&invitation), &RespondOutcome::Already);
        assert_eq!(
            rsvp_printed(Some(&invitation), &queued()),
            [ACCEPTED, after]
        );
        assert_eq!(already, ["You already accepted \"Budget sync\" (m4812)."]);
    }
}

/// Before the answer: the stored event it goes to, when that reads otherwise than the email
/// (a recurring one without its start), then the unverified organizer's warning.
#[test]
fn the_stored_event_and_an_unverified_organizer_are_said_before_the_answer() {
    let review = stored("Q3 budget review", timed("2025-10-08", 9, 0));
    let unverified = InvitationSummary {
        organizer_unverified: true,
        recurring: true,
        ..review.clone()
    };
    let warning = "The organizer's address was not verified by the receiving server; check the \
                   meeting.";

    let differs = rsvp_printed(Some(&review), &queued());
    let both = rsvp_printed(Some(&unverified), &queued());
    let same = rsvp_printed(
        Some(&stored("Budget sync", timed("2025-10-08", 8, 30))),
        &queued(),
    );

    let at_nine = "On your calendar it is \"Q3 budget review\", Wed 2025-10-08 09:00 (#812).";
    let repeats = "On your calendar it is \"Q3 budget review\" (#812).";
    assert_eq!(differs, [at_nine, ACCEPTED]);
    assert_eq!(both, [repeats, warning, ACCEPTED]);
    assert_eq!(same, [ACCEPTED]);
}

/// An invitation the read did not return (one stored after the read, for instance) is still
/// answered by the daemon; the line names it by its id alone.
#[test]
fn an_invitation_the_read_did_not_return_is_named_by_its_id() {
    let printed = rsvp_printed(None, &queued());

    assert_eq!(
        printed,
        [
            "Accepted the invitation (m4812). Queued as r14: rail calendar queue shows it, rail \
          calendar undo r14 takes it back while it waits."
        ]
    );
}

/// An unverified organizer is warned of without a stored event, before the answer and the
/// address it may be emailed to.
#[test]
fn an_unverified_organizer_is_warned_of_without_a_stored_event() {
    let unverified = InvitationSummary {
        organizer_unverified: true,
        ..budget_sync()
    };

    let printed = rsvp_printed(Some(&unverified), &queued());

    let warning = "The organizer's address was not verified by the receiving server; check the \
                   meeting.";
    let emailed = "If Google Calendar does not have the event, Rail emails your answer to \
                   sam@example.com.";
    assert_eq!(printed, [warning, ACCEPTED, emailed]);
}

/// Titles that differ only past the sentence's 120 characters print alike, so the stored one
/// says it differs further on.
#[test]
fn a_stored_title_that_differs_past_the_sentences_cut_says_so() {
    let common = "q".repeat(130);
    let invitation = InvitationSummary {
        summary: text(&format!("{common} team")),
        ..stored(&format!("{common} group"), timed("2025-10-08", 8, 30))
    };

    let printed = rsvp_printed(Some(&invitation), &queued());

    let cut = format!("{}…", "q".repeat(119));
    let said = format!(
        "On your calendar it is \"{cut}\" (the title differs after 120 characters), Wed \
         2025-10-08 08:30 (#812)."
    );
    assert_eq!(printed[0], said, "{printed:#?}");
}

/// The stored event's title and the email's are escaped in what `rsvp` says.
#[test]
fn the_stored_title_and_the_emails_title_are_escaped() {
    let hostile = stored(
        "Q3\u{1b}]52;c;ZXZpbA==\u{7} review\u{202e}",
        timed("2025-10-08", 9, 0),
    );
    let reversed = InvitationSummary {
        summary: text("Budget\u{202e}cnys"),
        ..budget_sync()
    };

    let sentence = rsvp_printed(Some(&hostile), &queued());
    let answered = rsvp_printed(Some(&reversed), &queued());

    let escaped = r#"On your calendar it is "Q3\u{1b}]52;c;ZXZpbA==\u{7} review\u{202e}", Wed 2025-10-08 09:00 (#812)."#;
    assert_eq!(sentence[0], escaped);
    let accepted = r#"Accepted "Budget\u{202e}cnys" (m4812). Queued as r14:"#;
    assert!(answered[0].starts_with(accepted), "{answered:#?}");
}

/// The address an answer by mail goes to came from an email: it is escaped.
#[test]
fn the_address_an_answer_is_emailed_to_is_escaped_and_no_line_holds_a_token() {
    let hostile = InvitationSummary {
        email_to: Some(text("sam@example.com\u{1b}[2J\u{202e}")),
        ..budget_sync()
    };

    let printed = rsvp_printed(Some(&hostile), &queued());

    assert!(
        printed[1].ends_with("sam@example.com\\u{1b}[2J\\u{202e}."),
        "{printed:#?}"
    );
    assert!(printed.iter().all(|line| !line.contains("tok-secret")));
}

#[test]
fn the_request_answers_the_invitation_at_once_with_the_note_and_token_given() {
    let note = Some(" running late ".to_string());

    let request = invitation_request(4812, Answer::Tentative, note.clone(), "tok-7".into());

    let expected = CalendarRespondRequest {
        target: RespondTarget::Invitation {
            message: 4812,
            series: false,
        },
        answer: Answer::Tentative,
        note,
        grace: false,
        client_token: "tok-7".into(),
    };
    assert!(request == expected, "{request:?}");
}

#[test]
fn series_is_refused_for_an_invitation_with_its_words() {
    let refused = check_scope(true).unwrap_err().to_string();

    assert_eq!(
        refused,
        "--series does not apply to an invitation: Rail answers what the invitation covers."
    );
    assert!(check_scope(false).is_ok());
}

/// The daemon's refusal is printed in its words; one without words says the message holds
/// no invitation.
#[test]
fn a_refusal_says_the_daemons_words_or_that_the_message_holds_no_invitation() {
    let cancelled = refused(OpError::invalid_input("This event was cancelled."), 4812);
    let wordless = refused(OpError::not_found(""), 4812);

    assert_eq!(cancelled.to_string(), "This event was cancelled.");
    assert_eq!(wordless.to_string(), "no invitation in message 4812");
}

/// The calendar page carries what `rsvp m<id>` says around an answer; the commands page names
/// the `m` id and the exit code of an id in neither form.
#[test]
fn the_docs_carry_what_rsvp_says_of_an_invitation() {
    let calendar = docs_page("calendar.md");
    let commands = docs_page("commands.md");

    let repeating = "On your calendar it is \"Q3 budget review\" (#812).";
    let words = [
        SERIES_REFUSED,
        UNVERIFIED,
        EMAILED,
        NOT_LISTED,
        NO_EVENT,
        STORED,
        repeating,
    ];
    for words in words {
        assert!(
            calendar.contains(words.trim()),
            "docs/calendar.md lacks `{words}`"
        );
    }
    for words in ["rsvp m<id>", "exits 2", "such as m4812."] {
        assert!(commands.contains(words), "docs/commands.md lacks `{words}`");
    }
}
