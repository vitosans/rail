//! What `rail calendar rsvp` prints, from outcomes built here.

use rail_core::calendar::model::{Answer, EventStatus, Response};
use rail_core::ops::{EventSummary, EventWhen, RespondOutcome, RowToken, Untrusted};

use super::*;
use crate::cli::RsvpArg;

/// The invitation the lines speak of, `#812`.
fn budget_sync(summary: &str) -> EventSummary {
    EventSummary {
        id: 812,
        calendar_id: 1,
        summary: Untrusted::new(summary.to_string()),
        location: None,
        when: EventWhen::Timed {
            starts_at: 1_790_000_000,
            ends_at: 1_790_001_800,
            time_zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::NeedsAction,
        organizer: None,
        join_url: None,
        recurring: true,
        write: None,
    }
}

fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

/// One queued row, `r14`.
fn one_row() -> RespondOutcome {
    RespondOutcome::Queued {
        row: token(14, "tok-secret"),
        occurrence: None,
    }
}

/// The series row `r14` and the occurrence's own row `r15`.
fn two_rows() -> RespondOutcome {
    RespondOutcome::Queued {
        row: token(14, "tok-secret"),
        occurrence: Some(token(15, "tok-secret-one")),
    }
}

#[test]
fn one_queued_row_is_named_for_the_queue_and_for_undo() {
    let line = rsvp_line(
        &budget_sync("Budget sync"),
        Answer::Accepted,
        false,
        &one_row(),
    );

    assert_eq!(
        line,
        "Accepted \"Budget sync\" (#812). Queued as r14: rail calendar queue shows it, rail \
         calendar undo r14 takes it back while it waits."
    );
}

#[test]
fn two_queued_rows_are_named_together_for_the_series() {
    let line = rsvp_line(
        &budget_sync("Budget sync"),
        Answer::Accepted,
        true,
        &two_rows(),
    );

    assert_eq!(
        line,
        "Accepted \"Budget sync\" for the series (#812). Queued as r14 and r15: rail calendar \
         queue shows them, rail calendar undo r14 r15 takes them back while they wait."
    );
}

#[test]
fn a_series_answer_that_queued_one_row_says_the_series_and_names_one_row() {
    let line = rsvp_line(
        &budget_sync("Budget sync"),
        Answer::Declined,
        true,
        &one_row(),
    );

    assert_eq!(
        line,
        "Declined \"Budget sync\" for the series (#812). Queued as r14: rail calendar queue \
         shows it, rail calendar undo r14 takes it back while it waits."
    );
}

#[test]
fn each_answer_has_its_verb_and_already_says_it_in_lower_case() {
    let event = budget_sync("Budget sync");
    let cases = [
        (Answer::Accepted, "Accepted", "accepted"),
        (
            Answer::Tentative,
            "Answered tentative",
            "answered tentative",
        ),
        (Answer::Declined, "Declined", "declined"),
    ];
    for (answer, verb, already) in cases {
        let queued = rsvp_line(&event, answer, false, &one_row());
        assert!(
            queued.starts_with(&format!("{verb} \"Budget sync\" (#812). Queued as r14:")),
            "{queued}"
        );
        assert_eq!(
            rsvp_line(&event, answer, false, &RespondOutcome::Already),
            format!("You already {already} \"Budget sync\" (#812).")
        );
    }
}

#[test]
fn the_summary_is_escaped_and_cut_and_an_empty_one_reads_as_no_title() {
    let hostile = rsvp_line(
        &budget_sync("Budget\u{1b}[2J sync\u{202e}"),
        Answer::Accepted,
        false,
        &RespondOutcome::Already,
    );
    assert_eq!(
        hostile,
        "You already accepted \"Budget\\u{1b}[2J sync\\u{202e}\" (#812)."
    );

    let long = "x".repeat(SUMMARY_CHARS + 5);
    let cut = rsvp_line(
        &budget_sync(&long),
        Answer::Accepted,
        false,
        &RespondOutcome::Already,
    );
    let kept = format!("{}…", "x".repeat(SUMMARY_CHARS - 1));
    assert_eq!(cut, format!("You already accepted \"{kept}\" (#812)."));

    let untitled = rsvp_line(&budget_sync(""), Answer::Accepted, false, &one_row());
    assert!(
        untitled.starts_with("Accepted \"(no title)\" (#812)."),
        "{untitled}"
    );
}

#[test]
fn no_line_prints_a_client_token() {
    let event = budget_sync("Budget sync");
    for outcome in [one_row(), two_rows(), RespondOutcome::Already] {
        let line = rsvp_line(&event, Answer::Accepted, true, &outcome);
        assert!(!line.contains("tok-secret"), "{line}");
    }
}

/// The daemon trims and checks the note; the command sends it as given, due at once.
#[test]
fn the_request_answers_the_event_or_its_series_at_once_with_the_note_and_token_given() {
    for series in [false, true] {
        let note = Some(" running late ".to_string());

        let request = respond_request(812, Answer::Tentative, series, note, "tok-7".into());

        assert_eq!(request.target, RespondTarget::Event { id: 812, series });
        assert_eq!(request.answer, Answer::Tentative);
        assert_eq!(request.note.as_deref(), Some(" running late "));
        assert!(!request.grace, "due at once");
        assert_eq!(request.client_token, "tok-7");
    }
    let plain = respond_request(812, Answer::Declined, false, None, "tok-8".into());
    assert_eq!((plain.answer, plain.note), (Answer::Declined, None));
}

#[test]
fn an_id_is_an_event_number_with_or_without_its_hash_or_m_and_a_message() {
    let parsed = ["812", "#812", "m4812"].map(parse_id);

    assert_eq!(
        parsed,
        [
            Ok(RsvpId::Event(812)),
            Ok(RsvpId::Event(812)),
            Ok(RsvpId::Invitation(4812)),
        ]
    );
}

#[test]
fn anything_else_is_refused_with_both_forms_of_an_id() {
    let refusal = "An id is an event number such as 812 or an invitation such as m4812.";
    let malformed = [
        "", "x", "m", "#", "#m4812", "m#4812", "4812m", "M4812", "m-4812",
    ];
    let spaced_signed_or_too_big = ["-812", "8 12", "m 4812", "99999999999999999999"];

    for arg in malformed.into_iter().chain(spaced_signed_or_too_big) {
        assert_eq!(parse_id(arg), Err(refusal.to_string()), "{arg:?}");
    }
}

#[test]
fn the_three_verbs_are_the_daemons_three_answers() {
    let answers = [RsvpArg::Accept, RsvpArg::Tentative, RsvpArg::Decline].map(Answer::from);

    assert_eq!(
        answers,
        [Answer::Accepted, Answer::Tentative, Answer::Declined]
    );
}
