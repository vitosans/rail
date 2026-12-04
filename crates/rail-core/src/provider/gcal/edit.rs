//! Making and deleting events in Google Calendar. A new event goes out once, under the id the
//! outbox chose for it, and a taken id is read to learn whether an earlier try made the event.
//! Every write tells the guests.

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::body::create_body;
use super::write::{CANCELLED, event_path, events_path};
use super::{COST_REQUEST, GoogleCalendar};
use crate::calendar::change::{ChangeScope, TAKEN_UNSEEN};
use crate::calendar::event::EventDraft;
use crate::provider::ProviderError;
use crate::provider::calendar::{Created, EventTarget, KeyLookup};

/// Asks Google to tell the guests about a write.
const TELL_GUESTS: &str = "?sendUpdates=all";
/// Asks Google to read a new event's conference request.
const WITH_CONFERENCE: &str = "&conferenceDataVersion=1";
/// The fields of an answer that say nothing about the event itself.
const ENVELOPE: [&str; 3] = ["id", "kind", "etag"];
/// An answer Rail cannot read as an event, in the words the HTTP layer gives for one.
pub(super) const UNREADABLE: &str = "Google Calendar's answer did not have the expected shape";

impl GoogleCalendar {
    /// Post a new event made from `draft` in `calendar_remote`, under the id `key`. The POST is
    /// tried once; the outbox resends it after `find_key`. A 2xx is `Made` under `key`. A taken
    /// id (409) is read as `find_key` reads it: a live event is `Made`, a cancelled one or a bare
    /// id `Gone`, no event `Taken` with `TAKEN_UNSEEN`, and a failed read `Taken` with its error.
    pub(super) async fn create_event(
        &self,
        calendar_remote: &str,
        draft: &EventDraft,
        zone: &str,
        key: &str,
    ) -> Result<Created, ProviderError> {
        let events = events_path(calendar_remote)?;
        let body = create_body(draft, zone, key).map_err(|message| ProviderError::Permanent {
            message,
            detail: None,
        })?;
        let conference = if draft.meeting.is_some() {
            WITH_CONFERENCE
        } else {
            ""
        };
        let path = format!("{events}{TELL_GUESTS}{conference}");
        let api = &self.api;
        match (api.request_bytes(Method::POST, &path, Some(&body), COST_REQUEST, false)).await {
            Ok(_) => Ok(Created::Made(Some(key.to_string()))),
            Err(ProviderError::Conflict) => Ok(match self.find_key(calendar_remote, key).await {
                Ok(KeyLookup::Live(id)) => Created::Made(Some(id)),
                Ok(KeyLookup::Gone) => Created::Gone,
                Ok(KeyLookup::Absent) => Created::Taken(ProviderError::transient(TAKEN_UNSEEN)),
                Err(error) => Created::Taken(error),
            }),
            Err(error) => Err(error),
        }
    }

    /// The event under the id `key` in `calendar_remote`: `Live` when Google shows it, `Gone`
    /// when it is cancelled or the answer names nothing but its id, `Absent` when Google has no
    /// such event (404 or 410); an answer that names no event is an error. A read sends
    /// nothing, so it is retried as reads are.
    pub(super) async fn find_key(
        &self,
        calendar_remote: &str,
        key: &str,
    ) -> Result<KeyLookup, ProviderError> {
        let path = event_path(&EventTarget {
            calendar_remote: calendar_remote.to_string(),
            event_remote: key.to_string(),
            series_remote: None,
            scope: ChangeScope::One,
        })?;
        let read = (self.api)
            .get_json::<Map<String, Value>>(&path, &[], COST_REQUEST)
            .await;
        match read {
            Ok(event) => read_key(&event, key),
            Err(ProviderError::NotFound) => Ok(KeyLookup::Absent),
            Err(error) => Err(error),
        }
    }

    /// Delete the event `target` addresses, telling the guests: a whole series or a lone event
    /// by `DELETE`, and one occurrence of a series by setting its status to cancelled, which is
    /// how Google removes one occurrence. Neither is read first or sent on condition: a delete
    /// has nothing to compare, and a repeat is harmless. HTTP retries are on.
    pub(super) async fn delete_event(&self, target: &EventTarget) -> Result<(), ProviderError> {
        let path = format!("{}{TELL_GUESTS}", event_path(target)?);
        let occurrence = target.scope == ChangeScope::One && target.series_remote.is_some();
        let (method, body) = if occurrence {
            (Method::PATCH, Some(json!({"status": CANCELLED})))
        } else {
            (Method::DELETE, None)
        };
        (self.api)
            .request_bytes(method, &path, body.as_ref(), COST_REQUEST, true)
            .await
            .map(|_| ())
    }
}

/// What a read of the id `key` found: `Gone` for a cancelled event, or for an answer of envelope
/// fields that names an id; `Live` under `key` for any other event.
///
/// # Errors
/// An answer of envelope fields alone without a string id names no event: `UNREADABLE`.
fn read_key(event: &Map<String, Value>, key: &str) -> Result<KeyLookup, ProviderError> {
    if event.get("status").and_then(Value::as_str) == Some(CANCELLED) {
        return Ok(KeyLookup::Gone);
    }
    if !event.keys().all(|field| ENVELOPE.contains(&field.as_str())) {
        return Ok(KeyLookup::Live(key.to_string()));
    }
    match event.get("id").and_then(Value::as_str) {
        Some(_) => Ok(KeyLookup::Gone),
        None => Err(ProviderError::permanent(UNREADABLE)),
    }
}
