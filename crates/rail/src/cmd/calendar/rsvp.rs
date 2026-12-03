//! `rail calendar rsvp <id> <accept|tentative|decline> [--series] [--note TEXT]` as a daemon
//! client: answer an invitation. The daemon queues the answer, due at once, and the line names
//! the queued rows, which `rail calendar undo` takes back until they are sent.

use rail_core::calendar::model::Answer;
use rail_core::ops::op::{CalendarEvent, CalendarRespond};
use rail_core::ops::{
    CalendarEventRequest, CalendarRespondRequest, EventSummary, RespondOutcome, RespondTarget,
    client_token,
};
use rail_core::paths::Paths;

use super::read::{SUMMARY_CHARS, summary_text};
use crate::cli::RsvpArg;
use crate::cmd::account::report;
use crate::cmd::pending::client;

impl From<RsvpArg> for Answer {
    fn from(answer: RsvpArg) -> Self {
        match answer {
            RsvpArg::Accept => Self::Accepted,
            RsvpArg::Tentative => Self::Tentative,
            RsvpArg::Decline => Self::Declined,
        }
    }
}

/// `rail calendar rsvp`: read the event, for its summary and the daemon's words when it cannot
/// be read, then queue the answer with no undo grace.
pub async fn rsvp(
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

/// What `rsvp` prints for `outcome`: the answer, the event, and the rows it queued with the
/// commands that show them and take them back. The summary is escaped; tokens are never shown.
fn rsvp_line(
    event: &EventSummary,
    answer: Answer,
    series: bool,
    outcome: &RespondOutcome,
) -> String {
    let summary = summary_text(&event.summary, SUMMARY_CHARS);
    let RespondOutcome::Queued { row, occurrence } = outcome else {
        let verb = verb(answer).to_lowercase();
        return format!("You already {verb} \"{summary}\" (#{}).", event.id);
    };
    let whole = if series { " for the series" } else { "" };
    let said = format!("{} \"{summary}\"{whole} (#{}).", verb(answer), event.id);
    let Some(second) = occurrence else {
        let row = row.row;
        return format!(
            "{said} Queued as r{row}: rail calendar queue shows it, rail calendar undo r{row} \
             takes it back while it waits."
        );
    };
    let (first, second) = (row.row, second.row);
    format!(
        "{said} Queued as r{first} and r{second}: rail calendar queue shows them, rail calendar \
         undo r{first} r{second} takes them back while they wait."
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
