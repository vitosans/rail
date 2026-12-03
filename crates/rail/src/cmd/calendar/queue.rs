//! `rail calendar queue | undo | retry` as daemon clients: the calendar's changes waiting to
//! be sent, each row written `r<id>`; taking changes back; sending a failed one again. `undo`
//! and `retry` read the queue first for the rows' tokens, so a row it does not hold fails
//! before anything is sent. Also the dropped line `rail calendar disable` and the calendar
//! screen share.

use color_eyre::eyre::eyre;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::daemon::DaemonClient;
use rail_core::ops::op::{CalendarRetry, CalendarUndo, CalendarWrites};
use rail_core::ops::{
    CalendarRetryRequest, CalendarRetryResponse, CalendarUndoRequest, CalendarUndoResponse,
    CalendarWritesRequest, CalendarWritesResponse, OutboxId, QueuedWrite, RowToken, WriteKind,
    WriteScope, WriteStart, WriteState,
};
use rail_core::paths::Paths;

use super::read::{CLOCK, HEADING, SUMMARY_CHARS, local_zone, summary_text};
use crate::cmd::account::{escaped, report};
use crate::cmd::pending::client;
use crate::cmd::text::escape_field;

/// What `queue` says on stderr when nothing waits.
const NOTHING_WAITING: &str = "No calendar changes are waiting.";
/// `queue`'s last line when the daemon cut the listing short.
const MORE_WAITING: &str = "More changes are waiting; use --account to see one account's.";
/// Between the columns of a `queue` line.
const GAP: &str = "  ";
/// A failed change's error on its `queue` line.
const ERROR_CHARS: usize = 200;

/// `rail calendar queue [--account A]`: one line per change, oldest first.
pub async fn queue(paths: &Paths, account: Option<String>) -> color_eyre::Result<()> {
    let (zone, _) = local_zone()?;
    let reply = writes(&client(paths).await?, account).await?;
    let (lines, note) = queue_output(&reply, &zone, Timestamp::now());
    if let Some(note) = note {
        eprintln!("{note}");
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// `rail calendar undo <row>...`: take the changes back; each row says whether it was in time.
pub async fn undo(paths: &Paths, rows: &[String]) -> color_eyre::Result<()> {
    let ids = (rows.iter())
        .map(|row| parse_row(row))
        .collect::<color_eyre::Result<Vec<_>>>()?;
    let client = client(paths).await?;
    let listing = writes(&client, None).await?;
    let request = CalendarUndoRequest {
        rows: tokens(&listing.writes, &ids)?,
    };
    let answer = (client.call::<CalendarUndo>(&request).await).map_err(report)?;
    for line in undo_lines(&ids, &answer) {
        println!("{line}");
    }
    Ok(())
}

/// `rail calendar retry <row>`: send a failed change again, due now.
pub async fn retry(paths: &Paths, row: &str) -> color_eyre::Result<()> {
    let id = parse_row(row)?;
    let client = client(paths).await?;
    let listing = writes(&client, None).await?;
    let request = CalendarRetryRequest {
        row: token_of(&listing.writes, id)?,
    };
    let answer = (client.call::<CalendarRetry>(&request).await).map_err(report)?;
    println!("{}", retry_line(id, &answer));
    Ok(())
}

async fn writes(
    client: &DaemonClient,
    account: Option<String>,
) -> color_eyre::Result<CalendarWritesResponse> {
    let request = CalendarWritesRequest { account };
    (client.call::<CalendarWrites>(&request).await).map_err(report)
}

/// How many changes not sent yet turning a calendar off dropped; `dropped` is above zero.
pub(crate) fn dropped_line(dropped: usize) -> String {
    if dropped == 1 {
        "1 change not sent yet was dropped.".to_string()
    } else {
        format!("{dropped} changes not sent yet were dropped.")
    }
}

/// `queue`'s lines for stdout, or, when nothing waits, its note for stderr.
fn queue_output(
    reply: &CalendarWritesResponse,
    zone: &TimeZone,
    now: Timestamp,
) -> (Vec<String>, Option<&'static str>) {
    if reply.writes.is_empty() {
        return (Vec::new(), Some(NOTHING_WAITING));
    }
    let mut lines: Vec<String> = (reply.writes.iter())
        .map(|write| queue_line(write, zone, now))
        .collect();
    if reply.truncated {
        lines.push(MORE_WAITING.to_string());
    }
    (lines, None)
}

/// `r12  work  answer: accepted  Budget sync  Wed 2025-10-08 08:30  queued, sends 09:41`; a
/// change with no start (or one Rail cannot read) has no start column.
fn queue_line(write: &QueuedWrite, zone: &TimeZone, now: Timestamp) -> String {
    let mut columns = vec![
        format!("r{}", write.row.row),
        escaped(&write.account),
        kind_words(write),
        summary_text(&write.label, SUMMARY_CHARS),
    ];
    columns.extend(start_words(write.starts.as_ref(), zone));
    columns.push(state_words(write, zone, now));
    columns.join(GAP)
}

/// `answer: accepted` (`answer` without one), `new event`, `changes` or `deletion`, with
/// ` (series)` for a change to every occurrence.
fn kind_words(write: &QueuedWrite) -> String {
    let words = match (write.kind, write.answer) {
        (WriteKind::Respond, Some(answer)) => format!("answer: {}", answer.as_str()),
        (WriteKind::Respond, None) => "answer".to_string(),
        (WriteKind::Create, _) => "new event".to_string(),
        (WriteKind::Update, _) => "changes".to_string(),
        (WriteKind::Delete, _) => "deletion".to_string(),
    };
    match write.scope {
        WriteScope::Series => format!("{words} (series)"),
        WriteScope::One => words,
    }
}

/// A timed start's local day and time, an all-day one's day.
fn start_words(start: Option<&WriteStart>, zone: &TimeZone) -> Option<String> {
    match start? {
        WriteStart::Timed { starts_at } => {
            let local = Timestamp::from_second(*starts_at)
                .ok()?
                .to_zoned_datetime(zone.clone());
            Some(format!(
                "{} {}",
                local.strftime(HEADING),
                local.strftime(CLOCK)
            ))
        }
        WriteStart::AllDay { start_date } => {
            let day: Date = start_date.parse().ok()?;
            Some(day.strftime(HEADING).to_string())
        }
    }
}

/// `queued, sends <when>` before its time, `queued, waiting since <when>` from it on;
/// `sending`, `sent`, and `failed: <error>`.
fn state_words(write: &QueuedWrite, zone: &TimeZone, now: Timestamp) -> String {
    match write.state {
        WriteState::Queued => {
            let Ok(due) = Timestamp::from_second(write.not_before) else {
                return "queued".to_string();
            };
            let when = when_words(due, zone, now);
            if write.not_before > now.as_second() {
                format!("queued, sends {when}")
            } else {
                format!("queued, waiting since {when}")
            }
        }
        WriteState::Sending => "sending".to_string(),
        WriteState::Sent => "sent".to_string(),
        WriteState::Failed => match &write.last_error {
            Some(error) => format!("failed: {}", escape_field(error.get(), ERROR_CHARS)),
            None => "failed".to_string(),
        },
    }
}

/// The local time of `at` on today's date, else its day and time.
fn when_words(at: Timestamp, zone: &TimeZone, now: Timestamp) -> String {
    let local = at.to_zoned_datetime(zone.clone());
    if local.date() == now.to_zoned_datetime(zone.clone()).date() {
        local.strftime(CLOCK).to_string()
    } else {
        format!("{} {}", local.strftime(HEADING), local.strftime(CLOCK))
    }
}

/// `12` or `r12` as a row; anything else is not one.
fn parse_row(arg: &str) -> color_eyre::Result<OutboxId> {
    let digits = arg.strip_prefix('r').unwrap_or(arg);
    let all_digits = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let id = all_digits
        .then(|| digits.parse::<OutboxId>().ok())
        .flatten();
    id.ok_or_else(|| eyre!("not a queued change: {}", escaped(arg)))
}

/// The token of each row, in order, from the queue as read; a row it does not hold fails all.
fn tokens(listing: &[QueuedWrite], rows: &[OutboxId]) -> color_eyre::Result<Vec<RowToken>> {
    rows.iter().map(|row| token_of(listing, *row)).collect()
}

fn token_of(listing: &[QueuedWrite], row: OutboxId) -> color_eyre::Result<RowToken> {
    let found = listing.iter().find(|write| write.row.row == row);
    found
        .map(|write| write.row.clone())
        .ok_or_else(|| eyre!("no queued change r{row}"))
}

/// One line per row, in the order given: taken back, or too late. A row the daemon names in
/// neither list counts as too late.
fn undo_lines(rows: &[OutboxId], answer: &CalendarUndoResponse) -> Vec<String> {
    let line = |row: &OutboxId| {
        if answer.undone.contains(row) {
            format!("Took back r{row}.")
        } else {
            format!("Too late to take back r{row}; it is being sent or was sent.")
        }
    };
    rows.iter().map(line).collect()
}

fn retry_line(row: OutboxId, answer: &CalendarRetryResponse) -> String {
    if answer.retried {
        format!("Sending r{row} again.")
    } else {
        format!("r{row} is not waiting for a retry.")
    }
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
