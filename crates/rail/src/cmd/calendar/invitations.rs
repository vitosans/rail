//! `rail calendar invitations [--account A]` as a daemon client: the meeting invitations in
//! the mail Rail holds, one line each, named `m<id>` for `rail calendar rsvp`. Every text on a
//! line came from an email, so each is escaped and cut to its column.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::calendar::model::Answer;
use rail_core::ops::op::CalendarInvitations;
use rail_core::ops::{
    AnsweredBy, CalendarInvitationsRequest, CalendarInvitationsResponse, InvitationAnswer,
    InvitationStart, InvitationSummary, Untrusted, WriteState,
};
use rail_core::paths::Paths;

use super::read::{CLOCK, HEADING, local_zone, summary_text};
use crate::cmd::account::report;
use crate::cmd::pending::client;
use crate::cmd::text::escape_field;

/// What `invitations` says on standard error when there are none.
const NO_INVITATIONS: &str = "No invitations in the last 31 days.";
/// What `invitations` says on standard error when no account it covers has the calendar on.
const NO_CALENDAR: &str =
    "No account has the calendar on; rail calendar enable <account> turns it on.";
/// `invitations`' last line when the daemon cut the list short.
const MORE_INVITATIONS: &str = "More invitations exist; use --account to see one account's.";
/// The column after the organizer of an invitation whose organizer went unverified.
const UNVERIFIED: &str = "the organizer's address was not verified by the receiving server; \
    check the meeting before answering";
/// Leads the column that names the stored event an answer goes to.
const ON_CALENDAR: &str = "on your calendar: ";
/// Leads the note after a stored summary that differs from the email's only past its cut.
const DIFFERS_AFTER: &str = " (the title differs after ";
/// Ends that note, after the cut's length.
const DIFFERS_UNIT: &str = " characters)";
/// Between the columns of a line.
const GAP: &str = "  ";
/// A summary on a line.
const LINE_SUMMARY_CHARS: usize = 40;
/// An organizer on a line.
const ORGANIZER_CHARS: usize = 40;
/// A start Rail cannot place in time, as the invitation wrote it.
const START_TEXT_CHARS: usize = 60;

/// `rail calendar invitations [--account A]`: one line per invitation, newest first.
pub async fn invitations(paths: &Paths, account: Option<String>) -> color_eyre::Result<()> {
    let (zone, _) = local_zone()?;
    let request = CalendarInvitationsRequest {
        account,
        message: None,
    };
    let client = client(paths).await?;
    let reply = (client.call::<CalendarInvitations>(&request).await).map_err(report)?;
    let (lines, note) = invitations_output(&reply, &zone);
    if let Some(note) = note {
        eprintln!("{note}");
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// `invitations`' lines for standard output, or, when there are none, its note for standard
/// error: no calendar on, or no invitations.
fn invitations_output(
    reply: &CalendarInvitationsResponse,
    zone: &TimeZone,
) -> (Vec<String>, Option<&'static str>) {
    if reply.invitations.is_empty() {
        let note = if reply.calendar_on {
            NO_INVITATIONS
        } else {
            NO_CALENDAR
        };
        return (Vec::new(), Some(note));
    }
    let mut lines: Vec<String> = (reply.invitations.iter())
        .map(|invitation| invitation_line(invitation, zone))
        .collect();
    if reply.truncated {
        lines.push(MORE_INVITATIONS.to_string());
    }
    (lines, None)
}

/// `Wed 2025-10-08 08:30  Budget sync  from sam@example.com  no answer in Rail  m4812`, with
/// the unverified warning after the organizer and the stored event before the answer when
/// they apply. A missing start or organizer leaves its column out.
fn invitation_line(invitation: &InvitationSummary, zone: &TimeZone) -> String {
    let mut columns: Vec<String> = Vec::new();
    columns.extend(start_words(invitation.starts.as_ref(), zone));
    columns.push(summary_text(&invitation.summary, LINE_SUMMARY_CHARS));
    if let Some(organizer) = &invitation.organizer {
        columns.push(format!(
            "from {}",
            escape_field(organizer.get(), ORGANIZER_CHARS)
        ));
    }
    if invitation.organizer_unverified {
        columns.push(UNVERIFIED.to_string());
    }
    columns.extend(calendar_words(invitation, zone));
    columns.push(answer_words(&invitation.answer, invitation.outdated));
    columns.push(format!("m{}", invitation.message));
    columns.join(GAP)
}

/// A timed start's local day and time, an all-day one's day and `all day`, and a start Rail
/// cannot place as the invitation wrote it.
pub(super) fn start_words(start: Option<&InvitationStart>, zone: &TimeZone) -> Option<String> {
    match start? {
        InvitationStart::Timed { starts_at, .. } => {
            let local = Timestamp::from_second(*starts_at)
                .ok()?
                .to_zoned_datetime(zone.clone());
            Some(format!(
                "{} {}",
                local.strftime(HEADING),
                local.strftime(CLOCK)
            ))
        }
        InvitationStart::AllDay { start_date, .. } => {
            let day: Date = start_date.parse().ok()?;
            Some(format!("{} all day", day.strftime(HEADING)))
        }
        InvitationStart::Text { text } => Some(escape_field(text.get(), START_TEXT_CHARS)),
    }
}

/// The stored event an answer goes to reads otherwise than the email: another summary, or,
/// for an invitation that does not repeat, another start as printed. A start Rail cannot
/// place never matches the stored event's.
pub(super) fn differs(invitation: &InvitationSummary, zone: &TimeZone) -> bool {
    let Some(stored) = &invitation.event_summary else {
        return false;
    };
    if stored.get() != invitation.summary.get() {
        return true;
    }
    if invitation.recurring {
        return false;
    }
    let unplaced = matches!(invitation.starts, Some(InvitationStart::Text { .. }));
    let email = start_words(invitation.starts.as_ref(), zone);
    unplaced || email != start_words(invitation.event_starts.as_ref(), zone)
}

/// `on your calendar: Wed 2025-10-08 09:00  Q3 budget review` when the stored event reads
/// otherwise than the email; `on your calendar: Q3 budget review (repeats)` for a recurring
/// one, whose start is left out.
fn calendar_words(invitation: &InvitationSummary, zone: &TimeZone) -> Option<String> {
    let stored = invitation.event_summary.as_ref()?;
    if !differs(invitation, zone) {
        return None;
    }
    let note = differs_note(stored, &invitation.summary, LINE_SUMMARY_CHARS);
    let summary = format!("{}{note}", summary_text(stored, LINE_SUMMARY_CHARS));
    if invitation.recurring {
        return Some(format!("{ON_CALENDAR}{summary} (repeats)"));
    }
    match start_words(invitation.event_starts.as_ref(), zone) {
        Some(start) => Some(format!("{ON_CALENDAR}{start}{GAP}{summary}")),
        None => Some(format!("{ON_CALENDAR}{summary}")),
    }
}

/// ` (the title differs after 40 characters)` when `stored` and `email` differ but print alike
/// cut to `max` characters, so the stored summary says it differs further on; else nothing.
pub(super) fn differs_note(
    stored: &Untrusted<String>,
    email: &Untrusted<String>,
    max: usize,
) -> String {
    let alike = summary_text(stored, max) == summary_text(email, max);
    if stored.get() == email.get() || !alike {
        return String::new();
    }
    format!("{DIFFERS_AFTER}{max}{DIFFERS_UNIT}")
}

/// What an invitation's answer is: `no answer in Rail`, `needs reply`, or the answer with the
/// queue's mark (` (queued)`, ` (sending)`, ` (not sent)`) or ` (emailed)` for one given by
/// mail; an outdated invitation is only `replaced`.
pub(crate) fn answer_words(answer: &InvitationAnswer, outdated: bool) -> String {
    if outdated {
        return "replaced".to_string();
    }
    match answer {
        InvitationAnswer::NotRecorded => "no answer in Rail".to_string(),
        InvitationAnswer::NeedsReply => "needs reply".to_string(),
        InvitationAnswer::Outbox { answer, write } => {
            let mark = match write.state {
                WriteState::Queued => " (queued)",
                WriteState::Sending => " (sending)",
                WriteState::Failed => " (not sent)",
                WriteState::Sent => "",
            };
            format!("{}{mark}", answered(*answer))
        }
        InvitationAnswer::Answered { answer, by } => match by {
            AnsweredBy::Mail => format!("{} (emailed)", answered(*answer)),
            AnsweredBy::Calendar => answered(*answer).to_string(),
        },
    }
}

/// `accepted`, `answered tentative` or `declined`.
fn answered(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "accepted",
        Answer::Tentative => "answered tentative",
        Answer::Declined => "declined",
    }
}

#[cfg(test)]
#[path = "invitations_tests.rs"]
pub(crate) mod tests;
