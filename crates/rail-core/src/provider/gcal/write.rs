//! Answering an invitation in Google Calendar: read the event, change the user's own guest entry,
//! and write the guest list back on condition that the event has not changed since the read.

use percent_encoding::utf8_percent_encode;
use serde_json::{Map, Value, json};

use super::{COST_REQUEST, GoogleCalendar, SEGMENT};
use crate::calendar::model::Answer;
use crate::provider::ProviderError;
use crate::provider::calendar::EventTarget;

/// Reads and writes in all when Google answers that the event changed between the two.
const CONFLICT_TRIES: u32 = 3;
/// The status of an event that was cancelled or deleted.
pub(super) const CANCELLED: &str = "cancelled";
/// The event lists no guest entry marked as the user's own.
const NOT_A_GUEST: &str = "Google Calendar does not list you as a guest of this event, so Rail cannot answer it. You may have been invited through a group or another address.";
/// Every write met an event changed since its read.
const KEPT_CHANGING: &str = "Google Calendar kept changing the event; Rail tries again later";
/// An id that would not stay one path segment.
pub(super) const BAD_ID: &str = "a calendar or event id is not one Rail sends to Google Calendar";
/// An event with no etag cannot be written on condition of one.
const NO_ETAG: &str =
    "Google Calendar sent the event without its version tag, so Rail cannot answer it";

impl GoogleCalendar {
    /// Answer the invitation `target` addresses with `answer` and, when given, `comment`. The
    /// guest list goes back with only the user's own entry changed, on condition that the event
    /// still has the etag it was read with; a write refused because the event changed starts
    /// again from the read, `CONFLICT_TRIES` times in all. `Ok` too when Google already had the
    /// answer and the note; `NotFound`, with nothing written, when the read finds the event
    /// cancelled or deleted.
    pub(super) async fn answer(
        &self,
        target: &EventTarget,
        answer: Answer,
        comment: Option<&str>,
    ) -> Result<(), ProviderError> {
        let path = event_path(target)?;
        for _ in 0..CONFLICT_TRIES {
            match self.read_and_write(&path, answer, comment).await {
                Err(ProviderError::Conflict) => {}
                done => return done,
            }
        }
        Err(ProviderError::transient(KEPT_CHANGING))
    }

    /// One read of the event at `path` and, unless it already says so, one conditional write.
    /// Google answers the read of a cancelled or deleted event with HTTP 200 and the status
    /// `cancelled`, its other fields not guaranteed: that is `NotFound`, checked before the guest
    /// list or the etag is looked at.
    async fn read_and_write(
        &self,
        path: &str,
        answer: Answer,
        comment: Option<&str>,
    ) -> Result<(), ProviderError> {
        let event: Value = self.api.get_json(path, &[], COST_REQUEST).await?;
        if event.get("status").and_then(Value::as_str) == Some(CANCELLED) {
            return Err(ProviderError::NotFound);
        }
        let Some(guests) = answered_guests(&event, answer, comment)? else {
            return Ok(());
        };
        let etag = event
            .get("etag")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::permanent(NO_ETAG))?;
        let body = json!({ "attendees": guests });
        let method = reqwest::Method::PATCH;
        self.api
            .request_if_match(method, path, Some(&body), etag, COST_REQUEST, true)
            .await
            .map(|_| ())
    }
}

/// `event`'s guest list with the user's own entry answering `answer`, its comment set to
/// `comment` when one is given and kept otherwise; every other field as received. `None` when
/// the entry already has that answer and (when given) that comment.
fn answered_guests(
    event: &Value,
    answer: Answer,
    comment: Option<&str>,
) -> Result<Option<Vec<Value>>, ProviderError> {
    let mut guests = event
        .get("attendees")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let own = guests
        .iter_mut()
        .filter_map(Value::as_object_mut)
        .find(|guest| guest.get("self").and_then(Value::as_bool) == Some(true))
        .ok_or_else(|| ProviderError::permanent(NOT_A_GUEST))?;
    let status = status_word(answer);
    let same_answer = text(own, "responseStatus") == Some(status);
    let same_note = comment.is_none_or(|note| text(own, "comment") == Some(note));
    if same_answer && same_note {
        return Ok(None);
    }
    own.insert("responseStatus".into(), Value::from(status));
    if let Some(note) = comment {
        own.insert("comment".into(), Value::from(note));
    }
    Ok(Some(guests))
}

/// The text `guest` holds under `key`, if any.
fn text<'a>(guest: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    guest.get(key).and_then(Value::as_str)
}

/// Google's word for `answer` in a guest's `responseStatus`.
fn status_word(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "accepted",
        Answer::Tentative => "tentative",
        Answer::Declined => "declined",
    }
}

/// The path of the event `target` addresses, each id encoded into its own segment.
pub(super) fn event_path(target: &EventTarget) -> Result<String, ProviderError> {
    let event = target.addressed()?;
    let events = events_path(&target.calendar_remote)?;
    Ok(format!("{events}/{}", segment(event)?))
}

/// The path of the events of the calendar `calendar`, its id encoded into one segment.
pub(super) fn events_path(calendar: &str) -> Result<String, ProviderError> {
    Ok(format!("calendars/{}/events", segment(calendar)?))
}

/// `id` encoded into one path segment. An id `SEGMENT` would leave as something other than one
/// segment (empty, `.`, `..`) is refused.
fn segment(id: &str) -> Result<String, ProviderError> {
    if matches!(id, "" | "." | "..") {
        return Err(ProviderError::permanent(BAD_ID));
    }
    Ok(utf8_percent_encode(id, SEGMENT).to_string())
}
