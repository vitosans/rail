//! `calendar.invitations`: the meeting invitations in the mail of the accounts the calendar
//! reads cover, newest arrival first, each with what its answer is now and the hints a front
//! end prints before an answer. Every text in a reply came from an email, so each is cut to a
//! line and marked untrusted. Runs on the blocking pool over its own reader connection.

use std::collections::HashMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::calendar_read::{chosen, open};
use super::reply_budget::{REPLY_BUDGET_BYTES, fill_capped};
use crate::auth::unix_now;
use crate::calendar::invitation::{InviteStart, invitation_summary};
use crate::calendar::model::EventTime;
use crate::config::DAY_SECS;
use crate::daemon::registry::Call;
use crate::ops::{
    CalendarInvitationsRequest, CalendarInvitationsResponse, InvitationStart, InvitationSummary,
    MAX_INVITATIONS, OpError, Untrusted, cut_line,
};
use crate::paths::Paths;
use crate::store::Store;
use crate::store::invitation_answer::invitation_hints;
use crate::store::invitations::{InvitationWindow, StoredInvitation};
use crate::sync::calendar::CALENDAR_PAST_DAYS;

const MILLIS_PER_SEC: i64 = 1_000;

pub(super) async fn invitations(
    call: Call,
    request: CalendarInvitationsRequest,
) -> Result<CalendarInvitationsResponse, OpError> {
    // The writer opens (and migrates) the store; the handle is not kept.
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    let now = unix_now();
    call.ctx
        .blocking(move || invitations_in(&paths, &request, now))
        .await
}

/// The list `request` asks for, read with `now` (Unix seconds) as the clock.
pub(super) fn invitations_in(
    paths: &Paths,
    request: &CalendarInvitationsRequest,
    now: i64,
) -> Result<CalendarInvitationsResponse, OpError> {
    let (config, store) = open(paths)?;
    let accounts = chosen(&config, request.account.as_deref())?;
    let calendar_on = !accounts.is_empty();
    let mut names = HashMap::new();
    for account in accounts {
        if let Some(id) = store.account_id(&account.address.to_ascii_lowercase())? {
            names.insert(id, account.name.clone());
        }
    }
    let ids: Vec<i64> = names.keys().copied().collect();
    // A named message is read whatever its age or start, as an answer to it is taken.
    let window = match request.message {
        Some(_) => InvitationWindow {
            received_since_ms: i64::MIN,
            ..window(now)?
        },
        None => window(now)?,
    };
    // One past the cap, so a full list still says it left some out.
    let stored = store.invitations_in(&ids, window, request.message, MAX_INVITATIONS + 1)?;
    let mut summaries = Vec::with_capacity(stored.len());
    for invitation in stored {
        // The store read only these accounts' rows.
        let Some(name) = names.get(&invitation.account_id) else {
            continue;
        };
        summaries.push(summary(&store, invitation, name.clone())?);
    }
    let (invitations, truncated) = fill_capped(summaries, MAX_INVITATIONS, REPLY_BUDGET_BYTES);
    Ok(CalendarInvitationsResponse {
        invitations,
        truncated,
        calendar_on,
    })
}

/// Requests received in the last `CALENDAR_PAST_DAYS` days before `now`, or for an event that
/// starts after it or on its UTC day or later.
fn window(now: i64) -> Result<InvitationWindow, OpError> {
    let at = Timestamp::from_second(now).map_err(|e| OpError::internal(e.to_string()))?;
    let since = now.saturating_sub(CALENDAR_PAST_DAYS.saturating_mul(DAY_SECS));
    Ok(InvitationWindow {
        received_since_ms: since.saturating_mul(MILLIS_PER_SEC),
        now,
        today: at.to_zoned_datetime(TimeZone::UTC).date(),
    })
}

/// What the list says of `invitation` in account `account`: its stored event, if Rail holds
/// one, decides its answer and its hints, and its own summary and time say what an answer
/// goes to.
fn summary(
    store: &Store,
    invitation: StoredInvitation,
    account: String,
) -> Result<InvitationSummary, OpError> {
    let hit = store.invitation_hit(&invitation, &[])?;
    let answer = store.answer_state(&invitation, hit.as_ref())?;
    let hints = invitation_hints(&invitation, hit.as_ref());
    let organizer_unverified = invitation.organizer_unverified();
    let event = hit.map(|hit| hit.event);
    Ok(InvitationSummary {
        message: invitation.message_id,
        account,
        summary: line(invitation.label()),
        organizer: invitation.organizer.map(line),
        starts: invitation.starts.map(start),
        recurring: invitation.recurring,
        outdated: invitation.outdated,
        event: event.as_ref().map(|event| event.id),
        answer,
        email_to: hints.email_to.map(line),
        warning: hints.warning,
        event_starts: event.as_ref().map(|event| stored_start(&event.time)),
        event_summary: event.map(|event| stored_summary(&event.summary)),
        organizer_unverified,
    })
}

fn line(text: String) -> Untrusted<String> {
    Untrusted::new(cut_line(text))
}

/// A stored event's summary kept as an email's is (`invitation_summary`), so a front end
/// compares the two alike; a summary with nothing left reads as empty.
fn stored_summary(summary: &str) -> Untrusted<String> {
    line(invitation_summary(summary).unwrap_or_default())
}

fn start(start: InviteStart) -> InvitationStart {
    match start {
        InviteStart::Instant { start, end } => InvitationStart::Timed {
            starts_at: start.as_second(),
            ends_at: end.as_second(),
        },
        InviteStart::Date { start, end } => InvitationStart::AllDay {
            start_date: start.to_string(),
            end_date: end.to_string(),
        },
        InviteStart::Text { text } => InvitationStart::Text { text: line(text) },
    }
}

/// A stored event's time as an invitation's start is written.
fn stored_start(time: &EventTime) -> InvitationStart {
    match time {
        EventTime::Timed { start, end, .. } => InvitationStart::Timed {
            starts_at: start.as_second(),
            ends_at: end.as_second(),
        },
        EventTime::AllDay { start, end } => InvitationStart::AllDay {
            start_date: start.to_string(),
            end_date: end.to_string(),
        },
    }
}
