//! `rail calendar rsvp <id> <accept|tentative|decline> [--series] [--note TEXT]` as a daemon
//! client: answer an invitation, an event by its number or the invitation in a message
//! (`m4812`). The daemon queues the answer, due at once, and the line names the queued rows,
//! which `rail calendar undo` takes back until they are sent.

use rail_core::calendar::model::Answer;
use rail_core::ops::op::{CalendarEvent, CalendarRespond};
use rail_core::ops::{
    CalendarEventRequest, CalendarRespondRequest, EventSummary, OutboxId, RespondOutcome,
    RespondTarget, client_token,
};
use rail_core::paths::Paths;

use super::invitation_rsvp;
use super::read::{SUMMARY_CHARS, summary_text};
use crate::cli::RsvpArg;
use crate::cmd::account::report;
use crate::cmd::pending::client;

/// The refusal of an id in neither form.
const NOT_AN_ID: &str = "An id is an event number such as 812 or an invitation such as m4812.";

/// What `rail calendar rsvp` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RsvpId {
    /// `812` or `#812`: the event `rail calendar agenda` numbers.
    Event(i64),
    /// `m4812`: the invitation in message 4812, as `rail calendar invitations` names it.
    Invitation(i64),
}

/// `812` or `#812` as an event, `m4812` as an invitation; anything else is refused.
pub fn parse_id(arg: &str) -> Result<RsvpId, String> {
    let (id, digits): (fn(i64) -> RsvpId, &str) = match arg.strip_prefix('m') {
        Some(digits) => (RsvpId::Invitation, digits),
        None => (RsvpId::Event, arg.strip_prefix('#').unwrap_or(arg)),
    };
    let all_digits = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let number = all_digits.then(|| digits.parse().ok()).flatten();
    number.map(id).ok_or_else(|| NOT_AN_ID.to_string())
}

impl From<RsvpArg> for Answer {
    fn from(answer: RsvpArg) -> Self {
        match answer {
            RsvpArg::Accept => Self::Accepted,
            RsvpArg::Tentative => Self::Tentative,
            RsvpArg::Decline => Self::Declined,
        }
    }
}

/// `rail calendar rsvp`: answer the event, or the invitation in a message.
pub async fn rsvp(
    paths: &Paths,
    id: RsvpId,
    answer: Answer,
    series: bool,
    note: Option<String>,
) -> color_eyre::Result<()> {
    match id {
        RsvpId::Event(id) => rsvp_event(paths, id, answer, series, note).await,
        RsvpId::Invitation(message) => {
            invitation_rsvp::rsvp(paths, message, answer, series, note).await
        }
    }
}

/// Read the event, for its summary and the daemon's words when it cannot be read, then queue
/// the answer with no undo grace.
async fn rsvp_event(
    paths: &Paths,
    id: i64,
    answer: Answer,
    series: bool,
    note: Option<String>,
) -> color_eyre::Result<()> {
    let client = client(paths).await?;
    let detail = (client
        .call::<CalendarEvent>(&CalendarEventRequest { id })
        .await)
        .map_err(report)?;
    let request = respond_request(id, answer, series, note, client_token());
    let outcome = (client.call::<CalendarRespond>(&request).await).map_err(report)?;
    println!("{}", rsvp_line(&detail.event, answer, series, &outcome));
    Ok(())
}

/// What `rsvp` asks the daemon: `answer` to event `id`, or with `series` to its whole series,
/// due at once, with `note` as given (the daemon trims and checks it) under `token`.
fn respond_request(
    id: i64,
    answer: Answer,
    series: bool,
    note: Option<String>,
    token: String,
) -> CalendarRespondRequest {
    CalendarRespondRequest {
        target: RespondTarget::Event { id, series },
        answer,
        note,
        grace: false,
        client_token: token,
    }
}

/// What `rsvp` prints for `outcome` on an event, its summary escaped.
fn rsvp_line(
    event: &EventSummary,
    answer: Answer,
    series: bool,
    outcome: &RespondOutcome,
) -> String {
    let what = format!("\"{}\"", summary_text(&event.summary, SUMMARY_CHARS));
    answered_line(&what, &format!("#{}", event.id), answer, series, outcome)
}

/// What `rsvp` prints for `outcome` on `what` (a quoted summary, or words), named `id`: the
/// answer and the rows it queued with the commands that show them and take them back. Tokens
/// are never shown.
pub(super) fn answered_line(
    what: &str,
    id: &str,
    answer: Answer,
    series: bool,
    outcome: &RespondOutcome,
) -> String {
    let RespondOutcome::Queued { row, occurrence } = outcome else {
        let verb = verb(answer).to_lowercase();
        return format!("You already {verb} {what} ({id}).");
    };
    let whole = if series { " for the series" } else { "" };
    let said = format!("{} {what}{whole} ({id}).", verb(answer));
    let Some(second) = occurrence else {
        return format!("{said} {}", queued_sentence(row.row));
    };
    let (first, second) = (row.row, second.row);
    format!(
        "{said} Queued as r{first} and r{second}: rail calendar queue shows them, rail calendar \
         undo r{first} r{second} takes them back while they wait."
    )
}

/// What follows a change queued as `row`: the commands that show it and take it back.
pub(super) fn queued_sentence(row: OutboxId) -> String {
    format!(
        "Queued as r{row}: rail calendar queue shows it, rail calendar undo r{row} takes it back \
         while it waits."
    )
}

/// How a line says the answer was given.
fn verb(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "Accepted",
        Answer::Tentative => "Answered tentative",
        Answer::Declined => "Declined",
    }
}

#[cfg(test)]
#[path = "rsvp_tests.rs"]
mod tests;
