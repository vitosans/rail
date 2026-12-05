//! Google Calendar's entries as Rail's calendar types.

use jiff::Timestamp;
use jiff::civil::Date;

use super::body::MEET;
use super::wire::{CalendarEntry, EventDateTime, EventWire, Guest, Person};
use crate::calendar::model::{
    Attendee, EventStatus, EventTime, RemoteCalendar, RemoteEvent, Response, Role,
};
use crate::provider::calendar::{
    DropReason, NO_NAME, address_key, fold_attendees, hex_color, https_link, known_zone,
    response_named,
};
use crate::provider::html::html_render;

/// The `eventType` of a working-location entry ("Home", "Office"), which Rail leaves out.
const WORKING_LOCATION: &str = "workingLocation";

/// A calendar the user owns; holiday, subscribed and other people's calendars are `None`.
/// Rail writes only to owned calendars, so every one kept is writable.
pub(super) fn calendar(entry: CalendarEntry) -> Option<RemoteCalendar> {
    let remote_id = entry.id.filter(|id| !id.is_empty())?;
    if entry.access_role.as_deref() != Some("owner") {
        return None;
    }
    let name = [entry.summary_override, entry.summary]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty());
    Some(RemoteCalendar {
        remote_id,
        name: name.unwrap_or_else(|| NO_NAME.to_string()),
        color: entry.background_color.as_deref().and_then(hex_color),
        is_primary: entry.primary,
        can_write: true,
        can_meet: (entry.conference_properties.allowed_types.iter()).any(|kind| kind == MEET),
        selected: entry.selected,
        time_zone: entry.time_zone.as_deref().and_then(known_zone),
    })
}

/// An event as Rail keeps it: `Ok(None)` for a working-location entry, which is no event of
/// the user's day, and `Err` with the reason for one that cannot be read.
pub(super) fn event(
    wire: EventWire,
    calendar_zone: Option<&str>,
) -> Result<Option<RemoteEvent>, DropReason> {
    if wire.event_type.as_deref() == Some(WORKING_LOCATION) {
        return Ok(None);
    }
    let remote_id = wire
        .id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or(DropReason::NoId)?;
    let time = time(wire.start.as_ref(), wire.end.as_ref(), calendar_zone)?;
    let (organizer_name, organizer_address) = organizer(wire.organizer.as_ref());
    Ok(Some(RemoteEvent {
        remote_id,
        my_response: my_response(&wire),
        join_url: join_url(&wire),
        series_remote: wire.recurring_event_id,
        ical_uid: wire.ical_uid,
        etag: wire.etag,
        summary: wire.summary.unwrap_or_default(),
        location: wire.location,
        body: wire.description.as_deref().map(body),
        time,
        status: wire
            .status
            .as_deref()
            .and_then(EventStatus::parse)
            .unwrap_or(EventStatus::Confirmed),
        organizer_name,
        organizer_address,
        attendees: attendees(wire.attendees),
    }))
}

/// A timed event's instants and zone (its own, else its calendar's, when jiff knows it), or
/// an all-day event's dates.
fn time(
    start: Option<&EventDateTime>,
    end: Option<&EventDateTime>,
    calendar_zone: Option<&str>,
) -> Result<EventTime, DropReason> {
    let (Some(start), Some(end)) = (start, end) else {
        return Err(DropReason::BadTime);
    };
    if let (Some(from), Some(to)) = (&start.date_time, &end.date_time) {
        let from: Timestamp = from.parse().map_err(|_| DropReason::BadTime)?;
        let to: Timestamp = to.parse().map_err(|_| DropReason::BadTime)?;
        if to < from {
            return Err(DropReason::EndBeforeStart);
        }
        let zone = [start.time_zone.as_deref(), calendar_zone]
            .into_iter()
            .flatten()
            .find_map(known_zone);
        return Ok(EventTime::Timed {
            start: from,
            end: to,
            zone,
        });
    }
    let (Some(from), Some(to)) = (&start.date, &end.date) else {
        return Err(DropReason::BadTime);
    };
    let from: Date = from.parse().map_err(|_| DropReason::BadTime)?;
    let to: Date = to.parse().map_err(|_| DropReason::BadTime)?;
    if to <= from {
        return Err(DropReason::EmptyAllDay);
    }
    Ok(EventTime::AllDay {
        start: from,
        end: to,
    })
}

/// The organizer's name and address; both `None` without an address.
fn organizer(person: Option<&Person>) -> (Option<String>, Option<String>) {
    let Some(person) = person else {
        return (None, None);
    };
    match person.email.as_deref().and_then(address_key) {
        Some(address) => (person.display_name.clone(), Some(address)),
        None => (None, None),
    }
}

/// The organizer's own event is `Organizer`; otherwise the account's own attendee entry.
fn my_response(wire: &EventWire) -> Response {
    if wire.organizer.as_ref().is_some_and(|o| o.is_self) {
        return Response::Organizer;
    }
    wire.attendees
        .iter()
        .find(|guest| guest.is_self)
        .and_then(|guest| guest.response_status.as_deref())
        .map_or(Response::None, response_named)
}

fn attendees(guests: Vec<Guest>) -> Vec<Attendee> {
    fold_attendees(guests.into_iter().map(|guest| {
        Attendee {
            address: guest.email.unwrap_or_default(),
            name: guest.display_name.filter(|name| !name.is_empty()),
            role: if guest.resource {
                Role::Resource
            } else if guest.optional {
                Role::Optional
            } else {
                Role::Required
            },
            response: guest
                .response_status
                .as_deref()
                .map_or(Response::None, response_named),
        }
    }))
}

/// Meet's link, else the conference's first video entry point, when it is `https://`.
fn join_url(wire: &EventWire) -> Option<String> {
    let video = || {
        wire.conference
            .as_ref()?
            .entry_points
            .iter()
            .find(|point| point.kind.as_deref() == Some("video"))?
            .uri
            .clone()
    };
    https_link(&wire.hangout_link.clone().or_else(video)?)
}

/// An event's description as plain text: as it is when it has no HTML tag, else rendered.
/// Google keeps whatever the event's author wrote, plain text or HTML.
pub(super) fn body(description: &str) -> String {
    if has_tag(description) {
        html_render(description).text
    } else {
        description.to_string()
    }
}

/// Whether `text` holds an HTML tag: a `<` followed by a letter, `/` or `!`.
pub(super) fn has_tag(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'<' && (pair[1].is_ascii_alphabetic() || b"/!".contains(&pair[1])))
}
