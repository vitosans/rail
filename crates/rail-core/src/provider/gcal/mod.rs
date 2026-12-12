//! Google Calendar through its REST API v3, over a sibling of the account's Gmail `ApiClient`.
//! Every string Google returns is outside text.

mod body;
mod edit;
mod invite;
mod map;
mod wire;
mod write;

#[cfg(test)]
mod body_tests;
#[cfg(test)]
mod edit_tests;
#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod invite_route_tests;
#[cfg(test)]
mod invite_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_body_tests;
#[cfg(test)]
mod update_tests;
#[cfg(test)]
mod write_tests;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::de::DeserializeOwned;

use super::ProviderError;
use super::calendar::{
    CalendarProvider, Created, Dropped, EventTarget, FreshEvent, InvitationOutcome,
    InvitationRequest, KeyLookup, PageGuard,
};
use super::http::ApiClient;
use crate::calendar::event::{EventChanges, EventDraft};
use crate::calendar::model::{Answer, CalendarWindow, RemoteCalendar, RemoteEvent};

/// The API root every request is relative to.
pub const GCAL_API: &str = "https://www.googleapis.com/calendar/v3/";
/// Quota units per request: Google Calendar counts requests.
pub(crate) const COST_REQUEST: u32 = 1;
/// Calendars per page of the calendar list: the most Google sends.
const LIST_PAGE: u32 = 250;
/// Events per page of an events list: the most Google sends.
const EVENTS_PAGE: u32 = 2500;
/// What a calendar id keeps unencoded in its path segment: RFC 3986's unreserved characters.
/// Holiday and contact calendar ids hold `#`, which would otherwise end the path.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// One Google account's calendars.
pub struct GoogleCalendar {
    api: ApiClient,
    mail: Option<Mail>,
}

/// The account's Gmail, for an answer to an invitation its calendar does not hold: a client
/// on Gmail's root and quota, the account's address, and the name it sends under.
struct Mail {
    api: ApiClient,
    address: String,
    from_name: Option<String>,
}

/// Every item of a list, and the calendar zone its first page named.
struct Listing<T> {
    items: Vec<T>,
    time_zone: Option<String>,
}

impl GoogleCalendar {
    #[must_use]
    pub fn new(api: ApiClient) -> Self {
        Self { api, mail: None }
    }

    /// The same, able to answer an invitation by mail from `address` through Gmail's `api`.
    #[must_use]
    pub fn with_mail(self, api: ApiClient, address: &str, from_name: Option<&str>) -> Self {
        let mail = Mail {
            api,
            address: address.to_string(),
            from_name: from_name.map(str::to_string),
        };
        Self {
            mail: Some(mail),
            ..self
        }
    }

    /// Every page of the list at `path` with `query`, in order; one failed page fails all.
    async fn every_page<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Listing<T>, ProviderError> {
        let mut guard = PageGuard::default();
        let mut listing = Listing {
            items: Vec::new(),
            time_zone: None,
        };
        let mut token: Option<String> = None;
        loop {
            let mut paged = query.to_vec();
            paged.extend(token.map(|token| ("pageToken", token)));
            let page: wire::Page<T> = self.api.get_json(path, &paged, COST_REQUEST).await?;
            listing.items.extend(page.items);
            listing.time_zone = listing.time_zone.or(page.time_zone);
            token = guard.follow(page.next_page_token)?;
            if token.is_none() {
                return Ok(listing);
            }
        }
    }
}

#[async_trait::async_trait]
impl CalendarProvider for GoogleCalendar {
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>, ProviderError> {
        let query = [("maxResults", LIST_PAGE.to_string())];
        let listing = self.every_page("users/me/calendarList", &query).await?;
        Ok(listing
            .items
            .into_iter()
            .filter_map(map::calendar)
            .collect())
    }

    async fn events(
        &self,
        calendar_remote: &str,
        window: CalendarWindow,
    ) -> Result<Vec<RemoteEvent>, ProviderError> {
        let path = format!(
            "calendars/{}/events",
            utf8_percent_encode(calendar_remote, SEGMENT)
        );
        let query = [
            ("singleEvents", "true".to_string()),
            ("timeMin", window.from.to_string()),
            ("timeMax", window.to.to_string()),
            ("maxResults", EVENTS_PAGE.to_string()),
        ];
        let listing: Listing<wire::EventWire> = self.every_page(&path, &query).await?;
        let zone = listing.time_zone.as_deref();
        let mut dropped = Dropped::default();
        let mut events = Vec::new();
        for wire in listing.items {
            match map::event(wire, zone) {
                Ok(Some(event)) => events.push(event),
                Ok(None) => {}
                Err(reason) => dropped.count(reason),
            }
        }
        dropped.warn("Google Calendar");
        Ok(events)
    }

    /// `notify` is not used: Rail's write carries no `sendUpdates`, so Google's default
    /// applies. `check_first` is not used either: the read before the write gives the user's
    /// comment too, so the answer and the note are compared every time.
    async fn respond(
        &self,
        target: &EventTarget,
        answer: Answer,
        comment: Option<&str>,
        _notify: bool,
        _check_first: bool,
    ) -> Result<(), ProviderError> {
        self.answer(target, answer, comment).await
    }

    async fn answer_invitation(&self, request: &InvitationRequest<'_>) -> InvitationOutcome {
        self.invitation(request).await
    }

    async fn create(
        &self,
        calendar_remote: &str,
        draft: &EventDraft,
        zone: &str,
        key: &str,
    ) -> Result<Created, ProviderError> {
        self.create_event(calendar_remote, draft, zone, key).await
    }

    async fn created(&self, calendar_remote: &str, key: &str) -> Result<KeyLookup, ProviderError> {
        self.find_key(calendar_remote, key).await
    }

    async fn delete(&self, target: &EventTarget) -> Result<(), ProviderError> {
        self.delete_event(target).await
    }

    async fn event(&self, target: &EventTarget) -> Result<FreshEvent, ProviderError> {
        self.fresh_event(target).await
    }

    async fn update(
        &self,
        target: &EventTarget,
        changes: &EventChanges,
        zone: &str,
        fresh: &FreshEvent,
    ) -> Result<(), ProviderError> {
        self.update_event(target, changes, zone, fresh).await
    }

    /// A description with a tag goes out as HTML, which a later read renders back to text.
    fn read_back(&self, description: &str) -> String {
        map::body(&body::description_value(description))
    }
}
