//! Making, changing and deleting events in Microsoft 365 through Graph. A new event goes out
//! once, with its create key as Graph's `transactionId` and as the value of a marker property, by
//! which a later lookup finds it. A change is checked before any request, then goes as one or two
//! `PATCH`es on condition of the etag a fresh read gave. Every request names a consent refusal as
//! the calendar's reads do.

use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;

use super::calendar::{
    BAD_CALENDAR, EVENT_FIELDS, GraphCalendar, TEXT_BODY, UTC_TIMES, on_calendar,
};
use super::calendar_body::{MARKER_ID, create_body, meeting_body, update_body};
use super::calendar_wire::EventWire;
use super::calendar_write::BAD_ID;
use super::wire::Page;
use super::{COST_REQUEST, graph_id};
use crate::calendar::event::{EventChanges, EventDraft, EventTimes};
use crate::calendar::provider_rules::{
    TEAMS_DESCRIPTION, change_with_join_text, microsoft_zone_refusal,
};
use crate::provider::ProviderError;
use crate::provider::calendar::{Created, EventTarget, FreshEvent, KeyLookup};

#[cfg(test)]
#[path = "calendar_edit_answer_tests.rs"]
mod answer_tests;
#[cfg(test)]
#[path = "calendar_update_tests.rs"]
mod update_tests;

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
/// Whether an event has a Teams meeting, beside a view's fields in a fresh read.
const ONLINE: &str = "isOnlineMeeting";
/// Where Graph names an event's version in an answer.
const ETAG: &str = "@odata.etag";
/// A fresh read of an event Rail cannot read, or of one with no etag to write on condition of.
const UNREADABLE_EVENT: &str = "Microsoft 365 sent this event in a form Rail cannot read";
const UNVERSIONED: &str =
    "Microsoft 365 sent the event without its version tag, so Rail cannot change it";
/// A first `PATCH` whose answer named no version for the second.
const UNSAVED_VERSION: &str = "Microsoft 365 did not say which version it saved; Rail tries again";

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

    /// The event `target` addresses (a series master for a whole series), read afresh with a
    /// view's fields and whether it has a meeting, its times in UTC and its body as text, and
    /// mapped as a view's event is, an all-day event moved by UTC read again in its own zone. A
    /// cancelled event is `NotFound`; one Rail cannot read, or one with no etag or an empty one,
    /// is refused.
    pub(super) async fn fresh_event(
        &self,
        target: &EventTarget,
    ) -> Result<FreshEvent, ProviderError> {
        let path = event_path(target)?;
        let query = [("$select", format!("{EVENT_FIELDS},{ONLINE}"))];
        let raw: Value = self.get(&path, &query, &[UTC_TIMES, TEXT_BODY]).await?;
        let unreadable = || ProviderError::permanent(UNREADABLE_EVENT);
        let wire: EventWire = serde_json::from_value(raw.clone()).map_err(|_| unreadable())?;
        if wire.is_cancelled {
            return Err(ProviderError::NotFound);
        }
        let event = self.event(wire).await?.map_err(|_| unreadable())?;
        let etag = (event.etag.clone()).filter(|etag| !etag.is_empty());
        let etag = etag.ok_or_else(|| ProviderError::permanent(UNVERSIONED))?;
        let has_meeting = raw[ONLINE].as_bool() == Some(true);
        Ok(FreshEvent {
            event,
            etag,
            raw,
            has_meeting,
        })
    }

    /// Send what `sendable` leaves of `changes` to the event `target` addresses, each `PATCH`
    /// tried once on condition of an etag: Graph tells the guests of every write, so a blind
    /// repeat would tell them twice. A description and a meeting go as two `PATCH`es, the
    /// meeting second, on the etag the first answer names, so that Graph puts its join text
    /// after the new description.
    pub(super) async fn update_event(
        &self,
        target: &EventTarget,
        changes: &EventChanges,
        zone: &str,
        fresh: &FreshEvent,
    ) -> Result<(), ProviderError> {
        let path = event_path(target)?;
        let Some(changes) = sendable(changes, zone, fresh)? else {
            return Ok(());
        };
        let two = changes.description.is_some() && changes.meeting.is_some();
        let first = EventChanges {
            meeting: changes.meeting.filter(|_| !two),
            ..changes
        };
        let body = update_body(&first, zone, &fresh.raw).map_err(refused)?;
        let answer = self.patch(&path, &body, &fresh.etag).await?;
        if !two {
            return Ok(());
        }
        let etag = saved_version(answer.as_deref())?;
        self.patch(&path, &meeting_body(), &etag).await.map(|_| ())
    }

    /// One `PATCH` of `body` to `path` on condition of `etag`, tried once.
    async fn patch(
        &self,
        path: &str,
        body: &Value,
        etag: &str,
    ) -> Result<Option<Vec<u8>>, ProviderError> {
        (self.api)
            .request_if_match(Method::PATCH, path, Some(body), etag, COST_REQUEST, false)
            .await
            .map_err(on_calendar)
    }

    /// Delete the event `target` addresses: the occurrence or lone event, or the series master.
    /// Graph tells the guests itself. A repeat is harmless, so HTTP retries are on.
    pub(super) async fn delete_event(&self, target: &EventTarget) -> Result<(), ProviderError> {
        let path = event_path(target)?;
        (self.api)
            .request_bytes(Method::DELETE, &path, None, COST_REQUEST, true)
            .await
            .map(|_| ())
            .map_err(on_calendar)
    }
}

/// The path of the event `target` addresses, refused unless its id is one Graph gave.
fn event_path(target: &EventTarget) -> Result<String, ProviderError> {
    let id = target.addressed()?;
    if graph_id(id) {
        Ok(format!("me/events/{id}"))
    } else {
        Err(ProviderError::permanent(BAD_ID))
    }
}

/// What of `changes` is sent, after the checks made before any request, in this order:
/// - a description beside a meeting `fresh` has is refused with `TEAMS_DESCRIPTION`, unless the
///   change also adds a meeting and `change_with_join_text` finds the change landed, with Graph's
///   join text after the new description (a resend after the second `PATCH` landed): then it is
///   dropped;
/// - all-day times need `zone`'s Windows name (`microsoft_zone_refusal`);
/// - a meeting `fresh` has is not asked for again.
///
/// `None` when nothing is left.
fn sendable(
    changes: &EventChanges,
    zone: &str,
    fresh: &FreshEvent,
) -> Result<Option<EventChanges>, ProviderError> {
    let description = match (&changes.description, fresh.has_meeting) {
        (Some(text), true) => {
            let body = fresh.event.body.as_deref().unwrap_or_default();
            let join = fresh.event.join_url.as_deref();
            let landed = change_with_join_text(body, text.before.get(), &text.after, join);
            if !(changes.meeting.is_some() && landed) {
                return Err(refused(TEAMS_DESCRIPTION.to_string()));
            }
            None
        }
        (description, _) => description.clone(),
    };
    if let Some(times) = &changes.times
        && matches!(times.after, EventTimes::AllDay { .. })
        && let Some(words) = microsoft_zone_refusal(&times.after, false, zone)
    {
        return Err(refused(words));
    }
    let left = EventChanges {
        description,
        meeting: changes.meeting.filter(|_| !fresh.has_meeting),
        ..changes.clone()
    };
    Ok((!left.is_empty()).then_some(left))
}

/// Rail's refusal in `words`.
fn refused(words: String) -> ProviderError {
    ProviderError::Permanent {
        message: words,
        detail: None,
    }
}

/// The etag a `PATCH`'s answer names; a missing, empty or unreadable one is Transient, so the
/// change is sent again after a fresh read.
fn saved_version(answer: Option<&[u8]>) -> Result<String, ProviderError> {
    let value: Option<Value> = answer.and_then(|bytes| serde_json::from_slice(bytes).ok());
    let etag = value.as_ref().and_then(|value| value[ETAG].as_str());
    etag.filter(|etag| !etag.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ProviderError::transient(UNSAVED_VERSION))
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
