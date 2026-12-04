//! Making and deleting events in Microsoft 365 through Graph. A new event goes out once, with
//! its create key as Graph's `transactionId` and as the value of a marker property, by which a
//! later lookup finds it. Every request names a consent refusal as the calendar's reads do.

use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;

use super::calendar::{BAD_CALENDAR, GraphCalendar, on_calendar};
use super::calendar_body::{MARKER_ID, create_body};
use super::calendar_write::BAD_ID;
use super::wire::Page;
use super::{COST_REQUEST, graph_id};
use crate::calendar::event::EventDraft;
use crate::provider::ProviderError;
use crate::provider::calendar::{Created, EventTarget, KeyLookup};

#[cfg(test)]
#[path = "calendar_edit_answer_tests.rs"]
mod answer_tests;

/// Graph's code for a `transactionId` it has taken before.
const DUPLICATE_KEY: &str = "ErrorDuplicateTransactionId";
/// A create key not in the form the outbox draws.
const BAD_KEY: &str = "a create key is not one Rail sends to Microsoft 365";
/// A create key's length; its characters are digits and the letters `a` to `v`, which need no
/// quoting inside a filter.
const KEY_CHARS: usize = 26;
const LAST_KEY_LETTER: u8 = b'v';
/// What the lookup asks for of each event it finds, and how many: two tell whether there are
/// more.
const HIT_FIELDS: &str = "id,seriesMasterId,type";
const HITS: u32 = 2;
/// Every calendar of the mailbox, where the lookup looks when the event's own calendar has no
/// match, for an event the user moved.
const EVERY_CALENDAR: &str = "me/events";

/// One event the lookup found.
#[derive(Deserialize)]
struct Hit {
    id: Option<String>,
}

impl GraphCalendar {
    /// Post a new event made from `draft` in `calendar_remote`, under the create key `key`.
    /// `microsoft_zone_refusal` runs first, so a refusal sends nothing. The POST is tried once;
    /// the outbox resends it after `find_key`. A 2xx is `Made`, with the answer's id when it
    /// names one Rail can use. Graph's refusal of a `transactionId` it has taken before is
    /// `Taken`: an earlier try may have made the event.
    pub(super) async fn create_event(
        &self,
        calendar_remote: &str,
        draft: &EventDraft,
        zone: &str,
        key: &str,
    ) -> Result<Created, ProviderError> {
        let body = create_body(draft, zone, key).map_err(|message| ProviderError::Permanent {
            message,
            detail: None,
        })?;
        let path = format!("{}/events", calendar_path(calendar_remote)?);
        let posted = (self.api)
            .request_bytes(Method::POST, &path, Some(&body), COST_REQUEST, false)
            .await
            .map_err(on_calendar);
        match posted {
            Ok(answer) => Ok(Created::Made(made_id(answer.as_deref()))),
            Err(error) if is_duplicate_key(&error) => Ok(Created::Taken(error)),
            Err(error) => Err(error),
        }
    }

    /// The event the create key `key` made, found by its marker property: first among the
    /// events of `calendar_remote`, then among every calendar's. The first match is `Live`
    /// (for a series, its master); no match is `Absent`, which may only mean Graph does not
    /// show the event yet. It sends nothing, so it is safe to repeat.
    pub(super) async fn find_key(
        &self,
        calendar_remote: &str,
        key: &str,
    ) -> Result<KeyLookup, ProviderError> {
        let calendar = calendar_path(calendar_remote)?;
        if !is_create_key(key) {
            return Err(ProviderError::permanent(BAD_KEY));
        }
        let query = [
            ("$filter", marker_filter(key)),
            ("$select", HIT_FIELDS.to_string()),
            ("$top", HITS.to_string()),
        ];
        for path in [format!("{calendar}/events"), EVERY_CALENDAR.to_string()] {
            let page: Page<Hit> = self.get(&path, &query, &[]).await?;
            if let Some(hit) = page.value.into_iter().next() {
                return match hit.id.filter(|id| graph_id(id)) {
                    Some(id) => Ok(KeyLookup::Live(id)),
                    None => Err(ProviderError::permanent(BAD_ID)),
                };
            }
        }
        Ok(KeyLookup::Absent)
    }

    /// Delete the event `target` addresses: the occurrence or lone event, or the series master.
    /// Graph tells the guests itself. A repeat is harmless, so HTTP retries are on.
    pub(super) async fn delete_event(&self, target: &EventTarget) -> Result<(), ProviderError> {
        let id = target.addressed()?;
        if !graph_id(id) {
            return Err(ProviderError::permanent(BAD_ID));
        }
        let path = format!("me/events/{id}");
        (self.api)
            .request_bytes(Method::DELETE, &path, None, COST_REQUEST, true)
            .await
            .map(|_| ())
            .map_err(on_calendar)
    }
}

/// The path of the calendar `calendar_remote`, refused unless its id is one Graph gave.
fn calendar_path(calendar_remote: &str) -> Result<String, ProviderError> {
    if graph_id(calendar_remote) {
        Ok(format!("me/calendars/{calendar_remote}"))
    } else {
        Err(ProviderError::permanent(BAD_CALENDAR))
    }
}

/// The id a create's answer names, when it is one Graph would take back in a path.
fn made_id(answer: Option<&[u8]>) -> Option<String> {
    let value: Value = serde_json::from_slice(answer?).ok()?;
    let id = value.get("id")?.as_str()?;
    graph_id(id).then(|| id.to_string())
}

/// Whether `error` is Graph refusing a `transactionId` it has taken before: its code leads the
/// refusal's detail.
fn is_duplicate_key(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Permanent { detail: Some(detail), .. }
        if detail.split(':').next().is_some_and(|code| code.eq_ignore_ascii_case(DUPLICATE_KEY)))
}

/// Whether `key` is in the form the outbox draws create keys in.
fn is_create_key(key: &str) -> bool {
    key.len() == KEY_CHARS
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=LAST_KEY_LETTER).contains(&b))
}

/// Graph's filter for the events whose marker property holds `key`.
fn marker_filter(key: &str) -> String {
    format!("singleValueExtendedProperties/Any(ep: ep/id eq '{MARKER_ID}' and ep/value eq '{key}')")
}
