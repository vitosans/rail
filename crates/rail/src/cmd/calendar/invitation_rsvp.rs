//! `rail calendar rsvp m<id> <accept|tentative|decline> [--note TEXT]` as a daemon client:
//! answer the invitation in a message, as `rail calendar invitations` names it. Before the
//! answer, the lines say what it goes to when the stored event reads otherwise than the email,
//! and warn of an organizer the receiving server did not verify; after a queued one, where it
//! may go. Every text from the email is escaped.

use color_eyre::eyre::eyre;
use jiff::tz::TimeZone;
use rail_core::calendar::model::Answer;
use rail_core::ops::op::{CalendarInvitations, CalendarRespond};
use rail_core::ops::{
    CalendarInvitationsRequest, CalendarRespondRequest, InvitationSummary, InvitationWarning,
    MAX_LINE_CHARS, OpError, RespondOutcome, RespondTarget, client_token,
};
use rail_core::paths::Paths;

use super::invitations::{differs, differs_note, start_words};
use super::read::{SUMMARY_CHARS, local_zone, summary_text};
use super::rsvp::answered_line;
use crate::cmd::account::report;
use crate::cmd::pending::client;
use crate::cmd::text::escape_field;

/// `rsvp m<id> --series`'s refusal.
const SERIES_REFUSED: &str =
    "--series does not apply to an invitation: Rail answers what the invitation covers.";
/// The line before the answer when the organizer went unverified.
const UNVERIFIED: &str =
    "The organizer's address was not verified by the receiving server; check the meeting.";
/// Leads the address a queued answer is mailed to when the calendar does not have the event.
const EMAILED: &str = "If Google Calendar does not have the event, Rail emails your answer to ";
const NOT_LISTED: &str = "You were invited through a group or another address. Rail can \
    answer only if Google Calendar has this event.";
const NO_EVENT: &str = "Microsoft 365 has not put this invitation on your calendar. Rail may \
    not be able to answer it.";
/// An invitation the read did not return, on the answer line.
const UNNAMED: &str = "the invitation";
/// Leads the sentence that names the stored event an answer goes to.
const STORED: &str = "On your calendar it is ";

/// `rail calendar rsvp m<id>`: read the invitation in message `message`, for what the lines
/// say of it, then queue `answer` with no undo grace. The daemon decides what is answered,
/// so an invitation the read does not return is still sent, and the daemon's refusal printed.
pub async fn rsvp(
    paths: &Paths,
    message: i64,
    answer: Answer,
    series: bool,
    note: Option<String>,
) -> color_eyre::Result<()> {
    check_scope(series)?;
    let (zone, _) = local_zone()?;
    let client = client(paths).await?;
    let read = CalendarInvitationsRequest {
        account: None,
        message: Some(message),
    };
    let reply = (client.call::<CalendarInvitations>(&read).await).map_err(report)?;
    let found = (reply.invitations.into_iter()).find(|invitation| invitation.message == message);
    let request = invitation_request(message, answer, note, client_token());
    let outcome = (client.call::<CalendarRespond>(&request).await)
        .map_err(|error| refused(error, message))?;
    for line in rsvp_lines(found.as_ref(), message, answer, &outcome, &zone) {
        println!("{line}");
    }
    Ok(())
}

/// An invitation sets what it covers, so `--series` is refused before any request.
fn check_scope(series: bool) -> color_eyre::Result<()> {
    if series {
        return Err(eyre!(SERIES_REFUSED));
    }
    Ok(())
}

/// What `rsvp m<id>` asks: `answer` to the invitation in `message`, due at once, with `note`
/// as given (the daemon trims and checks it) under `token`.
fn invitation_request(
    message: i64,
    answer: Answer,
    note: Option<String>,
    token: String,
) -> CalendarRespondRequest {
    let target = RespondTarget::Invitation {
        message,
        series: false,
    };
    CalendarRespondRequest {
        target,
        answer,
        note,
        grace: false,
        client_token: token,
    }
}

/// The daemon's refusal in its words; one without words says the message holds no invitation.
fn refused(error: OpError, message: i64) -> color_eyre::Report {
    if error.message.trim().is_empty() {
        return eyre!("no invitation in message {message}");
    }
    report(error)
}

/// `rsvp m<id>`'s lines: the stored event the answer goes to when it reads otherwise than the
/// email, the unverified organizer's warning, the answer, then where a queued answer may go.
/// An invitation the read did not return is named by its id alone.
fn rsvp_lines(
    found: Option<&InvitationSummary>,
    message: i64,
    answer: Answer,
    outcome: &RespondOutcome,
    zone: &TimeZone,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    lines.extend(found.and_then(|invitation| stored_sentence(invitation, zone)));
    if found.is_some_and(|invitation| invitation.organizer_unverified) {
        lines.push(UNVERIFIED.to_string());
    }
    let what = found.map_or_else(
        || UNNAMED.to_string(),
        |invitation| format!("\"{}\"", summary_text(&invitation.summary, SUMMARY_CHARS)),
    );
    let id = format!("m{message}");
    lines.push(answered_line(&what, &id, answer, false, outcome));
    if matches!(outcome, RespondOutcome::Queued { .. }) {
        lines.extend(found.and_then(where_it_goes));
    }
    lines
}

/// `On your calendar it is "Q3 budget review", Wed 2025-10-08 09:00 (#812).` when the stored
/// event reads otherwise than the email; a recurring one's start is left out.
fn stored_sentence(invitation: &InvitationSummary, zone: &TimeZone) -> Option<String> {
    let stored = (invitation.event_summary.as_ref()).filter(|_| differs(invitation, zone))?;
    let summary = summary_text(stored, SUMMARY_CHARS);
    let note = differs_note(stored, &invitation.summary, SUMMARY_CHARS);
    let start = (!invitation.recurring)
        .then(|| start_words(invitation.event_starts.as_ref(), zone))
        .flatten()
        .map_or_else(String::new, |start| format!(", {start}"));
    let id = (invitation.event).map_or_else(String::new, |id| format!(" (#{id})"));
    Some(format!("{STORED}\"{summary}\"{note}{start}{id}."))
}

/// Where a queued answer may go: by mail to `email_to`, or why it may not reach the organizer.
fn where_it_goes(invitation: &InvitationSummary) -> Option<String> {
    if let Some(address) = &invitation.email_to {
        let address = escape_field(address.get(), MAX_LINE_CHARS);
        return Some(format!("{EMAILED}{address}."));
    }
    invitation.warning.map(|warning| match warning {
        InvitationWarning::NotListed => NOT_LISTED.to_string(),
        InvitationWarning::NoEvent => NO_EVENT.to_string(),
    })
}

#[cfg(test)]
#[path = "invitation_rsvp_tests.rs"]
mod tests;
