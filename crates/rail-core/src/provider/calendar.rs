//! Calendar reads and answers to invitations: an account's own calendars, the events of a time
//! window, and the user's answer to one event, over the same token source and HTTP layer as its
//! mail. A read collects every page before it returns, and one failed page fails the whole read:
//! the store deletes what a read does not return, so a partial read would delete events that
//! still exist.

use std::collections::HashSet;
use std::fmt;

use url::Url;

use super::ProviderError;
use crate::calendar::change::{ChangeScope, InvitationReply};
use crate::calendar::event::{EventChanges, EventDraft};
use crate::calendar::model::{
    Answer, Attendee, CalendarWindow, RemoteCalendar, RemoteEvent, Response,
};

/// The most pages one read follows. A read with more fails rather than return part of itself.
pub const MAX_CALENDAR_PAGES: usize = 100;
/// The name of a calendar the provider gave none.
pub const NO_NAME: &str = "(no name)";
/// HTTP 409 Conflict.
const CONFLICT: u16 = 409;
/// HTTP 410 Gone.
const GONE: u16 = 410;
/// HTTP 412 Precondition Failed: an `If-Match` that no longer matches.
const PRECONDITION_FAILED: u16 = 412;

/// The event a write is for: the occurrence the user acted on, its calendar, and its series
/// when it has one. `scope` says whether the write covers the occurrence or the whole series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTarget {
    pub calendar_remote: String,
    pub event_remote: String,
    pub series_remote: Option<String>,
    pub scope: ChangeScope,
}

impl EventTarget {
    /// The id the provider call addresses: the occurrence's for `One`, the series' for
    /// `Series`.
    ///
    /// # Errors
    ///
    /// `Permanent` for a `Series` target that names no series.
    pub fn addressed(&self) -> Result<&str, ProviderError> {
        match self.scope {
            ChangeScope::One => Ok(&self.event_remote),
            ChangeScope::Series => self.series_remote.as_deref().ok_or_else(|| {
                ProviderError::permanent("a change to the whole series names no series")
            }),
        }
    }
}

/// An answer to an invitation in mail that names no stored event: the row's calendar (the
/// account's primary one), the invitation as queued, what the row calls it and when, and the
/// answer as `respond` takes it.
pub struct InvitationRequest<'a> {
    pub calendar_remote: &'a str,
    pub reply: &'a InvitationReply,
    pub label: &'a str,
    pub starts_at: Option<i64>,
    pub start_date: Option<&'a str>,
    pub answer: Answer,
    pub comment: Option<&'a str>,
    pub notify: bool,
    pub check_first: bool,
}

/// How an answer to an invitation in mail went out: through the event the provider found on
/// the calendar, or by mail to the organizer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvitationSent {
    Calendar { event_remote: String },
    Emailed,
}

/// What `answer_invitation` did: the event the provider found, even when the answer to it then
/// failed, and how the answer went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationOutcome {
    pub found: Option<String>,
    pub result: Result<InvitationSent, ProviderError>,
}

/// What a create did. It carries no event text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Created {
    /// The provider made the event: its id, or `None` when a 2xx answer named no usable id
    /// (Microsoft 365 only). A 2xx is a create, whatever its body.
    Made(Option<String>),
    /// The key is held by an event deleted or moved since (Google only).
    Gone,
    /// An earlier try may hold the key, and Rail does not know more: Google's read of a taken
    /// id found no event or failed, or Microsoft 365 refused the key as already used. The error
    /// says how.
    Taken(ProviderError),
}

/// An event read afresh before a change is sent: what the change is checked against, and the
/// version it is sent on condition of.
#[derive(Clone, PartialEq, Eq)]
pub struct FreshEvent {
    /// The event, mapped exactly as a listed one is.
    pub event: RemoteEvent,
    /// The provider's version tag of the event.
    pub etag: String,
    /// The provider's JSON as received, from which the guest list goes back entry by entry.
    pub raw: serde_json::Value,
    /// Whether the event has a meeting link already, or one on its way.
    pub has_meeting: bool,
}

impl fmt::Debug for FreshEvent {
    /// The event's id, the etag and `has_meeting` only: no title, body or address.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FreshEvent")
            .field("remote_id", &self.event.remote_id)
            .field("etag", &self.etag)
            .field("has_meeting", &self.has_meeting)
            .finish_non_exhaustive()
    }
}

/// What a lookup of a new event by its create key found. It carries no event text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLookup {
    /// The event the key made, by its id.
    Live(String),
    /// The key's event was deleted or moved since (Google only).
    Gone,
    /// No event holds the key. Microsoft 365's search may not show a new event yet, so there
    /// this is no proof.
    Absent,
}

/// One account's calendars, read, answered and written through its provider's API.
/// Object-safe, like `Provider`. A provider never checks whether a new event's meeting kind
/// suits the account: the operation lets only the account's own kind through, so Google always
/// makes Meet and Microsoft 365 always makes Teams.
#[async_trait::async_trait]
pub trait CalendarProvider: Send + Sync {
    /// The account's own calendars: not colleagues', shared mailboxes' or groups'.
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>, ProviderError>;
    /// The occurrences in `calendar_remote` that overlap `window`, recurring series expanded by
    /// the provider.
    async fn events(
        &self,
        calendar_remote: &str,
        window: CalendarWindow,
    ) -> Result<Vec<RemoteEvent>, ProviderError>;
    /// Answer the invitation `target` addresses with `answer` and, when given, the user's
    /// `comment`. `notify` asks the provider to tell the organizer, where the provider lets Rail
    /// choose. `check_first` says this answer may already have reached the provider (a send
    /// tried before, or one cut short): a provider that cannot compare the note then takes the
    /// answer it already holds as this one. `Ok` both when the answer was sent and when the
    /// provider already had it.
    async fn respond(
        &self,
        target: &EventTarget,
        answer: Answer,
        comment: Option<&str>,
        notify: bool,
        check_first: bool,
    ) -> Result<(), ProviderError>;
    /// Answer `request`'s invitation through the event the provider finds for it now, as
    /// `respond` answers, or by mail where the provider has that route.
    async fn answer_invitation(&self, request: &InvitationRequest<'_>) -> InvitationOutcome;
    /// Make `draft` in `calendar_remote`, its times read in `zone` (an IANA name the daemon
    /// checked when it queued the change), under the create key `key`: Google's event id, and
    /// Microsoft 365's `transactionId` and marker. Every try of one change sends the same key,
    /// so a resend makes no second event. The request is tried once; the outbox resends it,
    /// after a lookup by `created`. A 2xx is always `Made`: an answer Rail cannot read must not
    /// read as a failure, or the resend it invites makes the event twice.
    async fn create(
        &self,
        calendar_remote: &str,
        draft: &EventDraft,
        zone: &str,
        key: &str,
    ) -> Result<Created, ProviderError>;
    /// Look for the event a create under `key` made in `calendar_remote`. It sends nothing, so
    /// it is safe to repeat.
    async fn created(&self, calendar_remote: &str, key: &str) -> Result<KeyLookup, ProviderError>;
    /// Delete the event `target` addresses: one occurrence, a lone event, or a whole series.
    /// Guests are told. An event already gone is `NotFound`, so a resend is safe.
    async fn delete(&self, target: &EventTarget) -> Result<(), ProviderError>;
    /// The event `target` addresses (an occurrence, or a series' own event), read afresh and
    /// mapped as a listed event is. `NotFound` when it is cancelled or gone. It sends nothing.
    async fn event(&self, target: &EventTarget) -> Result<FreshEvent, ProviderError>;
    /// Send `changes`, entered in the IANA zone `zone`, to the event `target` addresses, on
    /// condition that it still has `fresh`'s etag (`Conflict` when not). A meeting `fresh`
    /// already has is not asked for again, and nothing is sent when nothing is left. Guests are
    /// told.
    async fn update(
        &self,
        target: &EventTarget,
        changes: &EventChanges,
        zone: &str,
        fresh: &FreshEvent,
    ) -> Result<(), ProviderError>;
    /// The text a later read stores for `description` as this provider is sent it. A provider
    /// that sends a description as Rail wrote it keeps this default.
    fn read_back(&self, description: &str) -> String {
        description.to_string()
    }
}

/// How the calendar's dialects read two answers that mail's dialects leave as plain refusals: a
/// write refused because the provider's copy changed after Rail read it (HTTP 409, 412) is a
/// conflict, and an event gone for good (410) is not found. `None` for any other status.
pub(crate) fn changed_or_gone(status: u16) -> Option<ProviderError> {
    match status {
        CONFLICT | PRECONDITION_FAILED => Some(ProviderError::Conflict),
        GONE => Some(ProviderError::NotFound),
        _ => None,
    }
}

/// The next-page tokens (or links) of one read, so that a token sent twice, or a read of more
/// than `MAX_CALENDAR_PAGES` pages, fails instead of looping or stopping short.
#[derive(Default)]
pub(crate) struct PageGuard {
    seen: HashSet<String>,
}

impl PageGuard {
    /// After a page is read: `None` at the end, else the next token to follow.
    pub(crate) fn follow(&mut self, next: Option<String>) -> Result<Option<String>, ProviderError> {
        let Some(next) = next else {
            return Ok(None);
        };
        if self.seen.len() + 1 >= MAX_CALENDAR_PAGES {
            return Err(ProviderError::permanent(&format!(
                "the calendar read has more than {MAX_CALENDAR_PAGES} pages"
            )));
        }
        if !self.seen.insert(next.clone()) {
            return Err(ProviderError::permanent(
                "the calendar server sent the same next page twice",
            ));
        }
        Ok(Some(next))
    }
}

/// `text` when it is a colour of the form `#rrggbb`.
pub(crate) fn hex_color(text: &str) -> Option<String> {
    let digits = text.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then(|| text.to_string())
}

/// `name` when it names a time zone jiff knows (an IANA name; Windows names are not).
pub(crate) fn known_zone(name: &str) -> Option<String> {
    jiff::tz::TimeZone::get(name).ok().map(|_| name.to_string())
}

/// `text` as a link the user may open: `https://` with a host and no user name or password,
/// else `None`. A user name before the host is how a link reads as one site and opens another
/// (`https://meet.google.com@evil.example/` opens `evil.example`).
pub(crate) fn https_link(text: &str) -> Option<String> {
    let url = Url::parse(text).ok()?;
    let has_host = url.host_str().is_some_and(|host| !host.is_empty());
    let has_credentials = !url.username().is_empty() || url.password().is_some();
    (url.scheme() == "https" && has_host && !has_credentials).then(|| url.to_string())
}

/// An address as Rail keys it: lower-cased in ASCII; `None` when empty.
pub(crate) fn address_key(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_ascii_lowercase())
}

/// The guests with an address, lower-cased, each address once (its first entry).
pub(crate) fn fold_attendees(guests: impl IntoIterator<Item = Attendee>) -> Vec<Attendee> {
    let mut seen = HashSet::new();
    guests
        .into_iter()
        .filter_map(|guest| {
            let address = address_key(&guest.address)?;
            seen.insert(address.clone())
                .then_some(Attendee { address, ..guest })
        })
        .collect()
}

/// A provider's word for an answer (Google's or Graph's); anything else is `None`.
pub(crate) fn response_named(text: &str) -> Response {
    match text {
        "organizer" => Response::Organizer,
        "needsAction" | "notResponded" => Response::NeedsAction,
        "accepted" => Response::Accepted,
        "tentative" | "tentativelyAccepted" => Response::Tentative,
        "declined" => Response::Declined,
        _ => Response::None,
    }
}

/// Why an event the provider sent is left out of a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropReason {
    NoId,
    /// A start or end that is missing or does not parse.
    BadTime,
    EndBeforeStart,
    /// An all-day event whose end is not after its start.
    EmptyAllDay,
    /// An all-day event to read again in its own zone (Graph), whose zone is missing or is not
    /// one Rail sends in a header.
    BadZone,
    /// An all-day event whose second read was refused or found nothing (Graph).
    RereadFailed,
}

/// The events one read left out, by reason: logged once, as counts, never their text.
#[derive(Debug, Default)]
pub(crate) struct Dropped {
    no_id: u32,
    bad_time: u32,
    end_before_start: u32,
    empty_all_day: u32,
    bad_zone: u32,
    reread_failed: u32,
}

impl Dropped {
    pub(crate) fn count(&mut self, reason: DropReason) {
        let counter = match reason {
            DropReason::NoId => &mut self.no_id,
            DropReason::BadTime => &mut self.bad_time,
            DropReason::EndBeforeStart => &mut self.end_before_start,
            DropReason::EmptyAllDay => &mut self.empty_all_day,
            DropReason::BadZone => &mut self.bad_zone,
            DropReason::RereadFailed => &mut self.reread_failed,
        };
        *counter += 1;
    }

    fn total(&self) -> u32 {
        self.no_id
            + self.bad_time
            + self.end_before_start
            + self.empty_all_day
            + self.bad_zone
            + self.reread_failed
    }

    /// One warning for the read when it left any event out.
    pub(crate) fn warn(&self, provider: &str) {
        if self.total() == 0 {
            return;
        }
        tracing::warn!(
            provider,
            no_id = self.no_id,
            bad_time = self.bad_time,
            end_before_start = self.end_before_start,
            empty_all_day = self.empty_all_day,
            bad_zone = self.bad_zone,
            reread_failed = self.reread_failed,
            "calendar events Rail could not read were left out"
        );
    }
}
