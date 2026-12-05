//! The account's own calendars and their events through Graph v1.0, over a sibling of the
//! mail `ApiClient`. Answers to invitations are sent by `calendar_write`.

use serde::de::DeserializeOwned;

use super::calendar_map::{self as map, Times};
use super::calendar_wire::{CalendarWire, EventEnds, EventWire};
use super::errors::CONSENT_MESSAGE;
use super::wire::Page;
use super::{COST_REQUEST, graph_id};
use crate::calendar::event::{EventChanges, EventDraft};
use crate::calendar::model::{Answer, CalendarWindow, EventTime, RemoteCalendar, RemoteEvent};
use crate::provider::ProviderError;
use crate::provider::calendar::{
    CalendarProvider, Created, DropReason, Dropped, EventTarget, FreshEvent, InvitationOutcome,
    InvitationRequest, KeyLookup, PageGuard,
};
use crate::provider::http::ApiClient;

/// The calendar fields Rail reads.
const CALENDAR_FIELDS: &str =
    "id,name,hexColor,isDefaultCalendar,canEdit,canShare,allowedOnlineMeetingProviders";
/// The event fields Rail reads from a view. Graph sends `@odata.etag` beside them.
pub(super) const EVENT_FIELDS: &str = "id,seriesMasterId,iCalUId,subject,location,body,isAllDay,start,end,originalStartTimeZone,isCancelled,isOrganizer,responseStatus,organizer,attendees,onlineMeeting";
/// The fields of an all-day event's re-read.
const ENDS_FIELDS: &str = "start,end";
/// Events per page of a view.
const VIEW_PAGE: u32 = 1000;
/// A view's times in UTC, so that a timed event's ends are instants.
pub(super) const UTC_TIMES: &str = "outlook.timezone=\"UTC\"";
/// A view's bodies as plain text.
pub(super) const TEXT_BODY: &str = "outlook.body-content-type=\"text\"";

/// A calendar id that is not one Graph gave in its own form.
pub(super) const BAD_CALENDAR: &str = "a calendar id is not one Rail sends to Microsoft 365";

/// A 403 on a calendar read or answer that names access or consent.
pub const GRAPH_CALENDAR_CONSENT: &str = "Microsoft 365 refused calendar access: an administrator may need to add Calendars.ReadWrite and consent again (see docs/calendar.md)";

/// One Microsoft 365 account's calendars.
pub struct GraphCalendar {
    pub(super) api: ApiClient,
}

impl GraphCalendar {
    #[must_use]
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    /// GET `path` with `query` and `prefer`, a calendar refusal named as one.
    pub(super) async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        prefer: &[&str],
    ) -> Result<T, ProviderError> {
        self.api
            .get_json_with(path, query, COST_REQUEST, prefer)
            .await
            .map_err(on_calendar)
    }

    /// Every page from `path` on, through `@odata.nextLink`, with the same `prefer`; one
    /// failed page fails all.
    async fn every_page<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        prefer: &[&str],
    ) -> Result<Vec<T>, ProviderError> {
        let mut guard = PageGuard::default();
        let mut page: Page<T> = self.get(path, query, prefer).await?;
        let mut all = std::mem::take(&mut page.value);
        while let Some(next) = guard.follow(page.next_link.take())? {
            page = self.get(&next, &[], prefer).await?;
            all.append(&mut page.value);
        }
        Ok(all)
    }

    /// One event of a view as Rail keeps it, or why it is left out. Only a re-read that may
    /// pass later, or that names consent, fails the whole read.
    pub(super) async fn event(
        &self,
        wire: EventWire,
    ) -> Result<Result<RemoteEvent, DropReason>, ProviderError> {
        let Some(id) = wire.id.clone().filter(|id| !id.is_empty()) else {
            return Ok(Err(DropReason::NoId));
        };
        let time = match map::times(&wire) {
            Ok(Times::Ready(time)) => time,
            Ok(Times::Moved { zone }) => match self.reread(&id, &zone).await? {
                Ok(time) => time,
                Err(reason) => return Ok(Err(reason)),
            },
            Err(reason) => return Ok(Err(reason)),
        };
        Ok(Ok(map::event(id, time, wire)))
    }

    /// An all-day event's dates, read again with its times in `zone`, its own, because the
    /// view's UTC moved its midnights. `outlook.timezone` takes Windows names as well as IANA
    /// ones. A refusal, or an event gone since the view, leaves the event out.
    async fn reread(
        &self,
        id: &str,
        zone: &str,
    ) -> Result<Result<EventTime, DropReason>, ProviderError> {
        if !graph_id(id) {
            return Ok(Err(DropReason::NoId));
        }
        let own_zone = format!("outlook.timezone=\"{zone}\"");
        let query = [("$select", ENDS_FIELDS.to_string())];
        let path = format!("me/events/{id}");
        match self.get::<EventEnds>(&path, &query, &[&own_zone]).await {
            Ok(ends) => Ok(map::reread_dates(&ends)),
            Err(ProviderError::NotFound | ProviderError::Conflict) => {
                Ok(Err(DropReason::RereadFailed))
            }
            Err(ProviderError::Permanent { message, .. }) if message != GRAPH_CALENDAR_CONSENT => {
                Ok(Err(DropReason::RereadFailed))
            }
            Err(error) => Err(error),
        }
    }
}

/// `error` with the calendar's consent wording where Graph's refusal named access or consent;
/// Graph's own code and message stay as the detail.
pub(super) fn on_calendar(error: ProviderError) -> ProviderError {
    match error {
        ProviderError::Permanent { message, detail } if message == CONSENT_MESSAGE => {
            ProviderError::Permanent {
                message: GRAPH_CALENDAR_CONSENT.to_string(),
                detail,
            }
        }
        other => other,
    }
}

#[async_trait::async_trait]
impl CalendarProvider for GraphCalendar {
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>, ProviderError> {
        let query = [("$select", CALENDAR_FIELDS.to_string())];
        let calendars: Vec<CalendarWire> = self.every_page("me/calendars", &query, &[]).await?;
        Ok(calendars.into_iter().filter_map(map::calendar).collect())
    }

    async fn events(
        &self,
        calendar_remote: &str,
        window: CalendarWindow,
    ) -> Result<Vec<RemoteEvent>, ProviderError> {
        if !graph_id(calendar_remote) {
            return Err(ProviderError::permanent(BAD_CALENDAR));
        }
        let path = format!("me/calendars/{calendar_remote}/calendarView");
        let query = [
            ("startDateTime", window.from.to_string()),
            ("endDateTime", window.to.to_string()),
            ("$top", VIEW_PAGE.to_string()),
            ("$select", EVENT_FIELDS.to_string()),
        ];
        let prefer = [UTC_TIMES, TEXT_BODY];
        let wires: Vec<EventWire> = self.every_page(&path, &query, &prefer).await?;
        let mut dropped = Dropped::default();
        let mut events = Vec::new();
        for wire in wires {
            match self.event(wire).await? {
                Ok(event) => events.push(event),
                Err(reason) => dropped.count(reason),
            }
        }
        dropped.warn("Microsoft 365");
        Ok(events)
    }

    async fn respond(
        &self,
        target: &EventTarget,
        answer: Answer,
        comment: Option<&str>,
        notify: bool,
        check_first: bool,
    ) -> Result<(), ProviderError> {
        self.answer(target, answer, comment, notify, check_first)
            .await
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
}
