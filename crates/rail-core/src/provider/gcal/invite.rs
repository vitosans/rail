//! Answering an invitation in mail that names no stored event: find its event in Google Calendar
//! by iCalendar UID and answer it there, or, when the calendar holds none, mail the answer to the
//! organizer through the account's Gmail.

use jiff::Timestamp;
use percent_encoding::utf8_percent_encode;
use reqwest::StatusCode;

use super::wire::{EventDateTime, InvitedEvent};
use super::write::{BAD_ID, event_path};
use super::{GoogleCalendar, Listing, Mail, SEGMENT};
use crate::calendar::change::ChangeScope;
use crate::calendar::ics::occurrence_start;
use crate::calendar::imip::{self, NO_ATTENDEE, NO_ORGANIZER, ReplyInput};
use crate::provider::ProviderError;
use crate::provider::calendar::{
    EventTarget, InvitationOutcome, InvitationRequest, InvitationSent,
};
use crate::provider::gmail::send::{find_by_header_id, send_raw};
use crate::provider::google_errors::refused;
use crate::provider::http::Dialect;

/// The status of an event that was cancelled or deleted.
const CANCELLED: &str = "cancelled";
/// The invitation is for one occurrence, and Rail could not tell which event that is.
const NO_OCCURRENCE: &str =
    "Rail could not find this occurrence in Google Calendar; answer it from the calendar.";
/// The account has no Gmail client to mail the answer through.
const NO_MAIL: &str = "Rail cannot send mail for this account right now.";

impl GoogleCalendar {
    /// Answer `request`'s invitation. A send that may be a repeat first asks Gmail for a reply
    /// already mailed with the request's Message-ID, and stops there when one is found. Then the
    /// event Google Calendar holds for the invitation's UID is answered as `respond` answers;
    /// with none, the answer is mailed to the organizer.
    pub(super) async fn invitation(&self, request: &InvitationRequest<'_>) -> InvitationOutcome {
        let lost = |error| InvitationOutcome {
            found: None,
            result: Err(error),
        };
        if let Some(mail) = self.mail.as_ref().filter(|_| request.check_first) {
            match find_by_header_id(&mail.api, &request.reply.reply_id).await {
                Ok(Some(_)) => return emailed(Ok(())),
                Ok(None) => {}
                Err(error) => return lost(error),
            }
        }
        let target = match self.invited(request).await {
            Ok(Some(target)) => target,
            Ok(None) => return emailed(self.mail_answer(request).await),
            Err(error) => return lost(error),
        };
        let event_remote = target.event_remote.clone();
        let answered = self.answer(&target, request.answer, request.comment).await;
        InvitationOutcome {
            found: Some(event_remote.clone()),
            result: answered.map(|()| InvitationSent::Calendar { event_remote }),
        }
    }

    /// The event the invitation is for, as a write's target: the series' own event, or the
    /// first other one that is not cancelled, read from every page of a lookup by UID and kept
    /// only when the invitation's organizer organizes it (see [`organized_by`]). A series
    /// invitation answers the whole series. An occurrence's invitation answers the series'
    /// instance at that start; with no series event, the event that started there in its
    /// series. `None` when Google Calendar holds none of these.
    async fn invited(
        &self,
        request: &InvitationRequest<'_>,
    ) -> Result<Option<EventTarget>, ProviderError> {
        let calendar = request.calendar_remote;
        let Some(uid) = request.reply.uid.as_deref() else {
            return Ok(None);
        };
        let path = format!("{}/events", calendar_path(calendar)?);
        let query = [("iCalUID", uid.to_string())];
        let listing: Listing<InvitedEvent> = self.every_page(&path, &query).await?;
        let organizer = request.reply.organizer.as_deref();
        let live: Vec<(String, InvitedEvent)> = listing
            .items
            .into_iter()
            .filter_map(live)
            .filter(|(_, event)| organized_by(event, organizer))
            .collect();
        let occurrence = request.reply.recurrence_id.as_deref();
        let series = live
            .iter()
            .find(|(_, event)| event.recurring_event_id.is_none());
        match (series, occurrence) {
            (Some((id, _)), Some(written)) => self.instance(calendar, id, written).await.map(Some),
            (Some((id, event)), None) if !event.recurrence.is_empty() => Ok(Some(EventTarget {
                series_remote: Some(id.clone()),
                scope: ChangeScope::Series,
                ..one(calendar, id)
            })),
            (Some((id, _)), None) => Ok(Some(one(calendar, id))),
            (None, Some(written)) => {
                Ok(without_series(&live, written)?.map(|id| one(calendar, id)))
            }
            (None, None) => Ok(None),
        }
    }

    /// The instance of the series `series` that started at the occurrence `written` names: the
    /// first listed that is not cancelled and whose start in the series is that instant.
    /// `Permanent` when `written` names no instant (a date, or a zone Rail does not know), or
    /// Google Calendar lists no such instance.
    async fn instance(
        &self,
        calendar: &str,
        series: &str,
        written: &str,
    ) -> Result<EventTarget, ProviderError> {
        let start =
            occurrence_start(written).ok_or_else(|| ProviderError::permanent(NO_OCCURRENCE))?;
        let path = format!("{}/instances", event_path(&one(calendar, series))?);
        let query = [("originalStart", start.to_string())];
        let listing: Listing<InvitedEvent> = self.every_page(&path, &query).await?;
        let mut found = listing.items.into_iter().filter_map(live);
        found
            .find(|(_, event)| started(event, start))
            .map(|(id, _)| one(calendar, &id))
            .ok_or_else(|| ProviderError::permanent(NO_OCCURRENCE))
    }

    /// Mail the answer to the invitation's organizer through the account's Gmail, into the
    /// invitation's thread; a thread Gmail no longer has is left out and the send made once
    /// more, as a reply is.
    async fn mail_answer(&self, request: &InvitationRequest<'_>) -> Result<(), ProviderError> {
        let reply = request.reply;
        if reply.attendee.is_none() {
            return Err(ProviderError::permanent(NO_ATTENDEE));
        }
        if reply.organizer.is_none() {
            return Err(ProviderError::permanent(NO_ORGANIZER));
        }
        let Mail {
            api,
            address,
            from_name,
        } = self
            .mail
            .as_ref()
            .ok_or_else(|| ProviderError::permanent(NO_MAIL))?;
        let input = ReplyInput {
            from: address,
            from_name: from_name.as_deref(),
            reply,
            answer: request.answer,
            label: request.label,
            starts_at: request.starts_at,
            start_date: request.start_date,
            note: request.comment,
        };
        let raw = imip::reply(&input, Timestamp::now()).map_err(ProviderError::permanent)?;
        let thread = reply.thread_remote.as_deref();
        let sent = match send_raw(api, &raw, thread).await {
            // A thread deleted at Gmail is refused with 404 before anything is accepted.
            Err(ProviderError::NotFound) if thread.is_some() => {
                tracing::info!(
                    "the invitation's thread is gone at Gmail; sending the answer on its own"
                );
                send_raw(api, &raw, None).await
            }
            other => other,
        };
        sent.map(|_| ()).map_err(mail_refused)
    }
}

/// A send with no thread that Gmail answers with 404 is Gmail refusing the mail itself: no
/// event was named, so it is not an event gone.
fn mail_refused(error: ProviderError) -> ProviderError {
    match error {
        ProviderError::NotFound => refused(Dialect::Google, StatusCode::NOT_FOUND.as_u16(), None),
        other => other,
    }
}

/// The outcome of an answer that went, or would have gone, by mail: nothing found on the
/// calendar.
fn emailed(sent: Result<(), ProviderError>) -> InvitationOutcome {
    InvitationOutcome {
        found: None,
        result: sent.map(|()| InvitationSent::Emailed),
    }
}

/// `event` with its id, unless it is cancelled or has none.
fn live(event: InvitedEvent) -> Option<(String, InvitedEvent)> {
    if event.status.as_deref() == Some(CANCELLED) {
        return None;
    }
    Some((event.id.clone()?, event))
}

/// Whether `organizer`, the invitation's organizer, organizes `event`: the two addresses equal
/// once ASCII-lowercased, and neither missing. A UID in mail is text any sender can write, so an
/// event another organizer holds under it is not the invitation's: answering it would let a
/// forged invitation answer someone else's meeting. Such an event counts as not found, and the
/// answer goes by mail to the organizer the invitation names.
fn organized_by(event: &InvitedEvent, organizer: Option<&str>) -> bool {
    let holder = event
        .organizer
        .as_ref()
        .and_then(|person| person.email.as_deref());
    match (holder, organizer) {
        (Some(holder), Some(named)) => holder.eq_ignore_ascii_case(named),
        _ => false,
    }
}

/// With no series event listed, the id of the first of `live` that started at the occurrence
/// `written` names; `None` when none did. When `written` names no instant (a date, or a zone
/// Rail does not know), the meeting the calendar lists cannot be told apart: `Permanent`, and
/// `None` only when the calendar lists nothing, so the answer is mailed with the occurrence
/// named as written.
fn without_series<'a>(
    live: &'a [(String, InvitedEvent)],
    written: &str,
) -> Result<Option<&'a str>, ProviderError> {
    let Some(start) = occurrence_start(written) else {
        if live.is_empty() {
            return Ok(None);
        }
        return Err(ProviderError::permanent(NO_OCCURRENCE));
    };
    let found = live.iter().find(|(_, event)| started(event, start));
    Ok(found.map(|(id, _)| id.as_str()))
}

/// Whether `event` started in its series at `start`, the two compared as instants.
fn started(event: &InvitedEvent, start: Timestamp) -> bool {
    event.original_start.as_ref().and_then(instant) == Some(start)
}

/// The instant a timed start names; `None` for a date.
fn instant(time: &EventDateTime) -> Option<Timestamp> {
    time.date_time.as_deref()?.parse().ok()
}

/// The event `event` of the calendar `calendar`, answered on its own.
fn one(calendar: &str, event: &str) -> EventTarget {
    EventTarget {
        calendar_remote: calendar.to_string(),
        event_remote: event.to_string(),
        series_remote: None,
        scope: ChangeScope::One,
    }
}

/// The path of the calendar `calendar`, encoded into its own segment; an id that would not stay
/// one segment is refused.
fn calendar_path(calendar: &str) -> Result<String, ProviderError> {
    if matches!(calendar, "" | "." | "..") {
        return Err(ProviderError::permanent(BAD_ID));
    }
    Ok(format!(
        "calendars/{}",
        utf8_percent_encode(calendar, SEGMENT)
    ))
}
