//! What `rail calendar invitations` prints, from replies built here, in
//! `America/Los_Angeles`; its invitations are also the ones `rsvp m<id>`'s tests answer.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rail_core::calendar::model::Answer;
use rail_core::ops::{
    AnsweredBy, CalendarInvitationsResponse, InvitationAnswer, InvitationStart, InvitationSummary,
    RowToken, Untrusted, WriteKind, WriteMark, WriteState,
};

use super::*;

/// The organizer and the address an answer by mail goes to.
const SAM: &str = "sam@example.com";
/// Half an hour.
const MEETING_SECS: i64 = 1_800;

pub(crate) fn los_angeles() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

/// `hour:minute` on `day` in Los Angeles.
fn local(day: &str, hour: i8, minute: i8) -> Timestamp {
    let date: jiff::civil::Date = day.parse().unwrap();
    date.at(hour, minute, 0, 0)
        .to_zoned_datetime(los_angeles())
        .unwrap()
        .timestamp()
}

/// Half an hour from `hour:minute` on `day` in Los Angeles.
pub(crate) fn timed(day: &str, hour: i8, minute: i8) -> InvitationStart {
    let starts_at = local(day, hour, minute).as_second();
    InvitationStart::Timed {
        starts_at,
        ends_at: starts_at + MEETING_SECS,
    }
}

pub(crate) fn text(words: &str) -> Untrusted<String> {
    Untrusted::new(words.to_string())
}

/// Sam's invitation to "Budget sync" at 08:30 on Wednesday 8 October 2025, in message 4812,
/// with no stored event and no answer in Rail.
pub(crate) fn budget_sync() -> InvitationSummary {
    InvitationSummary {
        message: 4812,
        account: "work".into(),
        summary: text("Budget sync"),
        organizer: Some(text(SAM)),
        starts: Some(timed("2025-10-08", 8, 30)),
        recurring: false,
        outdated: false,
        event: None,
        answer: InvitationAnswer::NotRecorded,
        email_to: Some(text(SAM)),
        warning: None,
        event_summary: None,
        event_starts: None,
        organizer_unverified: false,
    }
}

/// `budget_sync()` whose event Rail holds as `#812`, named `summary` and starting `start`.
pub(crate) fn stored(summary: &str, start: InvitationStart) -> InvitationSummary {
    InvitationSummary {
        event: Some(812),
        email_to: None,
        event_summary: Some(text(summary)),
        event_starts: Some(start),
        ..budget_sync()
    }
}

fn reply(invitations: Vec<InvitationSummary>, truncated: bool) -> CalendarInvitationsResponse {
    CalendarInvitationsResponse {
        invitations,
        truncated,
        calendar_on: true,
    }
}

fn line(invitation: &InvitationSummary) -> String {
    invitation_line(invitation, &los_angeles())
}

#[test]
fn a_timed_invitation_says_its_local_start_summary_organizer_answer_and_id() {
    let printed = line(&budget_sync());

    assert_eq!(
        printed,
        "Wed 2025-10-08 08:30  Budget sync  from sam@example.com  no answer in Rail  m4812"
    );
}

#[test]
fn an_all_day_invitation_says_all_day() {
    let offsite = InvitationSummary {
        summary: text("Offsite"),
        starts: Some(InvitationStart::AllDay {
            start_date: "2025-10-08".into(),
            end_date: "2025-10-09".into(),
        }),
        ..budget_sync()
    };

    let printed = line(&offsite);

    assert_eq!(
        printed,
        "Wed 2025-10-08 all day  Offsite  from sam@example.com  no answer in Rail  m4812"
    );
}

/// A wall clock in a zone Rail cannot place is printed as the invitation wrote it, escaped.
#[test]
fn a_start_rail_cannot_place_is_printed_as_written() {
    let pacific = InvitationSummary {
        starts: Some(InvitationStart::Text {
            text: text("2025-10-08 08:30 Pacific\u{1b}[2J Standard Time"),
        }),
        ..budget_sync()
    };

    let printed = line(&pacific);

    assert_eq!(
        printed,
        "2025-10-08 08:30 Pacific\\u{1b}[2J Standard Time  Budget sync  from sam@example.com  \
         no answer in Rail  m4812"
    );
}

#[test]
fn an_invitation_without_a_start_or_an_organizer_leaves_those_columns_out() {
    let bare = InvitationSummary {
        starts: None,
        organizer: None,
        summary: text(""),
        ..budget_sync()
    };

    assert_eq!(line(&bare), "(no title)  no answer in Rail  m4812");
}

/// An ESC in the summary is escaped, and a 70-character organizer is cut to 40 characters.
#[test]
fn outside_text_is_escaped_and_cut_to_its_column() {
    let organizer = format!("{}@example.com", "s".repeat(58));
    let long = InvitationSummary {
        summary: text("Budget\u{1b}[31m sync"),
        organizer: Some(text(&organizer)),
        ..budget_sync()
    };

    let printed = line(&long);

    let cut = format!("{}…", "s".repeat(39));
    assert_eq!(
        printed,
        format!(
            "Wed 2025-10-08 08:30  Budget\\u{{1b}}[31m sync  from {cut}  no answer in Rail  m4812"
        )
    );
}

fn outbox(answer: Answer, state: WriteState) -> InvitationAnswer {
    InvitationAnswer::Outbox {
        answer,
        write: WriteMark {
            row: RowToken {
                row: 14,
                client_token: "t14".into(),
            },
            kind: WriteKind::Respond,
            state,
        },
    }
}

/// Each answer, whether its invitation is outdated, and the words it takes.
fn answer_cases() -> [(InvitationAnswer, bool, &'static str); 10] {
    let answered = |answer, by| InvitationAnswer::Answered { answer, by };
    [
        (InvitationAnswer::NotRecorded, false, "no answer in Rail"),
        (InvitationAnswer::NeedsReply, false, "needs reply"),
        (
            outbox(Answer::Accepted, WriteState::Queued),
            false,
            "accepted (queued)",
        ),
        (
            outbox(Answer::Tentative, WriteState::Sending),
            false,
            "answered tentative (sending)",
        ),
        (
            outbox(Answer::Declined, WriteState::Failed),
            false,
            "declined (not sent)",
        ),
        (
            outbox(Answer::Accepted, WriteState::Sent),
            false,
            "accepted",
        ),
        (
            answered(Answer::Declined, AnsweredBy::Calendar),
            false,
            "declined",
        ),
        (
            answered(Answer::Tentative, AnsweredBy::Mail),
            false,
            "answered tentative (emailed)",
        ),
        (InvitationAnswer::NeedsReply, true, "replaced"),
        (
            answered(Answer::Accepted, AnsweredBy::Mail),
            true,
            "replaced",
        ),
    ]
}

/// Each answer's words, with the queue's marks; an outdated invitation says only `replaced`.
#[test]
fn each_answer_takes_its_words() {
    let cases = answer_cases();

    let seen: Vec<_> = (cases.iter())
        .map(|(answer, outdated, _)| answer_words(answer, *outdated))
        .collect();

    let expected: Vec<_> = cases
        .iter()
        .map(|(_, _, words)| words.to_string())
        .collect();
    assert_eq!(seen, expected);
}

#[test]
fn a_line_ends_with_its_answer_words_and_its_id() {
    let replaced = InvitationSummary {
        outdated: true,
        ..budget_sync()
    };

    let printed = line(&replaced);

    assert!(printed.ends_with("  replaced  m4812"), "{printed}");
}

#[test]
fn no_invitations_is_said_on_standard_error() {
    let output = invitations_output(&reply(Vec::new(), false), &los_angeles());

    assert_eq!(
        output,
        (Vec::new(), Some("No invitations in the last 31 days."))
    );
}

#[test]
fn no_account_with_the_calendar_on_says_how_to_turn_it_on() {
    let off = CalendarInvitationsResponse {
        calendar_on: false,
        ..reply(Vec::new(), false)
    };

    let output = invitations_output(&off, &los_angeles());

    let words = "No account has the calendar on; rail calendar enable <account> turns it on.";
    assert_eq!(output, (Vec::new(), Some(words)));
}

#[test]
fn a_list_the_daemon_cut_short_ends_with_the_more_line() {
    let older = InvitationSummary {
        message: 4700,
        ..budget_sync()
    };

    let (lines, note) =
        invitations_output(&reply(vec![budget_sync(), older], true), &los_angeles());

    let more = "More invitations exist; use --account to see one account's.";
    assert_eq!(note, None);
    assert_eq!(lines.len(), 3, "{lines:#?}");
    assert!(lines[1].ends_with("m4700"), "{lines:#?}");
    assert_eq!(lines[2], more);
}

/// The warning stands after the organizer, and only on an invitation marked unverified.
#[test]
fn an_unverified_organizer_is_warned_of_only_when_marked() {
    let unverified = InvitationSummary {
        organizer_unverified: true,
        ..budget_sync()
    };

    let marked = line(&unverified);
    let plain = line(&budget_sync());

    let warning = "the organizer's address was not verified by the receiving server; check the \
                   meeting before answering";
    assert_eq!(
        marked,
        format!(
            "Wed 2025-10-08 08:30  Budget sync  from sam@example.com  {warning}  no answer in \
             Rail  m4812"
        )
    );
    assert!(!plain.contains("not verified"), "{plain}");
}

/// The stored event an answer goes to is printed when its summary or its printed start differs
/// from the email's; a start Rail cannot place never matches one; a recurring invitation
/// compares summaries only, and shows no start.
#[test]
fn a_stored_event_that_reads_otherwise_than_the_email_is_printed_before_the_answer() {
    let at_nine = timed("2025-10-08", 9, 0);
    let pacific = InvitationSummary {
        starts: Some(InvitationStart::Text {
            text: text("2025-10-08 08:30 Pacific Standard Time"),
        }),
        ..stored("Budget sync", timed("2025-10-08", 8, 30))
    };
    let recurring = |summary: &str| InvitationSummary {
        recurring: true,
        ..stored(summary, at_nine.clone())
    };
    let cases = [
        (
            stored("Q3 budget review", timed("2025-10-08", 8, 30)),
            "on your calendar: Wed 2025-10-08 08:30  Q3 budget review  ",
        ),
        (
            stored("Budget sync", at_nine.clone()),
            "on your calendar: Wed 2025-10-08 09:00  Budget sync  ",
        ),
        (stored("Budget sync", timed("2025-10-08", 8, 30)), ""),
        (
            pacific,
            "on your calendar: Wed 2025-10-08 08:30  Budget sync  ",
        ),
        (
            recurring("Q3 budget review"),
            "on your calendar: Q3 budget review (repeats)  ",
        ),
        (recurring("Budget sync"), ""),
    ];

    for (invitation, calendar) in cases {
        let printed = line(&invitation);
        let expected = format!("from sam@example.com  {calendar}no answer in Rail  m4812");
        assert!(printed.ends_with(&expected), "{printed}\n{expected}");
    }
}

/// A start Rail cannot place never matches the stored event's, even when its words read as the
/// stored start prints, so the stored event is still shown.
#[test]
fn a_start_written_as_the_stored_start_prints_still_shows_the_stored_event() {
    let lookalike = InvitationSummary {
        starts: Some(InvitationStart::Text {
            text: text("Wed 2025-10-08 08:30"),
        }),
        ..stored("Budget sync", timed("2025-10-08", 8, 30))
    };

    let printed = line(&lookalike);

    let expected = "from sam@example.com  on your calendar: Wed 2025-10-08 08:30  Budget sync  \
        no answer in Rail  m4812";
    assert!(printed.ends_with(expected), "{printed}\n{expected}");
}

/// Two titles that differ only past the line's 40 characters print alike, so the stored one
/// says it differs further on.
#[test]
fn a_stored_title_that_differs_past_the_column_says_so() {
    let common = "Quarterly budget review for the platform";
    let invitation = InvitationSummary {
        summary: text(&format!("{common} team")),
        ..stored(&format!("{common} group"), timed("2025-10-08", 8, 30))
    };

    let printed = line(&invitation);

    let cut = format!("{}…", &common[..39]);
    let expected = format!(
        "{cut}  from sam@example.com  on your calendar: Wed 2025-10-08 08:30  {cut} (the title \
         differs after 40 characters)  no answer in Rail  m4812"
    );
    assert!(printed.ends_with(&expected), "{printed}\n{expected}");
}

/// A stored title is escaped on the line: an OSC 52 sequence, its BEL and a right-to-left
/// override never reach the terminal as themselves.
#[test]
fn a_stored_title_is_escaped_on_the_line() {
    let hostile = stored(
        "Q3\u{1b}]52;c;ZXZpbA==\u{7} review\u{202e}",
        timed("2025-10-08", 9, 0),
    );

    let printed = line(&hostile);

    let escaped = r"on your calendar: Wed 2025-10-08 09:00  Q3\u{1b}]52;c;ZXZpbA==\u{7} review";
    assert!(printed.contains(escaped), "{printed}");
    assert!(
        !printed.contains(['\u{1b}', '\u{7}', '\u{202e}']),
        "{printed:?}"
    );
}

/// `docs/<page>` with its lines joined, so a sentence the page wraps is found whole.
pub(crate) fn docs_page(page: &str) -> String {
    let path = format!("{}/../../docs/{page}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The calendar page says what to check before answering, and carries the command's words;
/// the commands page names it.
#[test]
fn the_docs_say_what_to_check_before_answering_and_carry_the_commands_words() {
    let check = "An email can name any meeting's UID and organizer. Before answering, check the \
                 meeting Rail shows. Rail marks an invitation whose organizer's address the \
                 receiving server did not verify.";
    let calendar = docs_page("calendar.md");
    let commands = docs_page("commands.md");

    let words = [
        check,
        UNVERIFIED,
        ON_CALENDAR,
        NO_INVITATIONS,
        NO_CALENDAR,
        MORE_INVITATIONS,
    ];
    for words in words.into_iter().chain(["rail calendar invitations"]) {
        assert!(calendar.contains(words), "docs/calendar.md lacks `{words}`");
    }
    assert!(
        commands.contains("`rail calendar invitations"),
        "docs/commands.md"
    );
}
