//! Graph's calendars and events as Rail's calendar types. Every string Graph returns is outside
//! text.

use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;

use super::calendar_body::TEAMS;
use super::calendar_wire::{AttendeeWire, CalendarWire, DateTimeZone, EventEnds, EventWire};
use super::graph_id;
use super::wire::Recipient;
use crate::calendar::model::{
    Attendee, EventStatus, EventTime, RemoteCalendar, RemoteEvent, Response, Role,
};
use crate::provider::calendar::{
    DropReason, NO_NAME, address_key, fold_attendees, hex_color, https_link, known_zone,
    response_named,
};

/// The zone a view states its times in, under `outlook.timezone="UTC"`.
const UTC: &str = "UTC";
/// The longest zone name Rail sends in a `Prefer` header; Windows and IANA names are shorter.
const MAX_ZONE_BYTES: usize = 64;

/// What a view's start and end say of an event's time.
pub(super) enum Times {
    /// The event's time as the view gave it.
    Ready(EventTime),
    /// An all-day event whose ends the UTC header moved off midnight, to read again in `zone`,
    /// its own.
    Moved { zone: String },
}

/// The user's own calendar: the default one, or one they may share. A calendar shared with
/// them (others', a group's) is `None`, as is one whose id Rail would not put in a path.
pub(super) fn calendar(wire: CalendarWire) -> Option<RemoteCalendar> {
    let remote_id = wire.id.filter(|id| graph_id(id))?;
    if !(wire.can_share || wire.is_default) {
        return None;
    }
    Some(RemoteCalendar {
        remote_id,
        name: wire
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| NO_NAME.to_string()),
        color: wire.hex_color.as_deref().and_then(hex_color),
        is_primary: wire.is_default,
        can_write: wire.can_edit,
        can_meet: wire.meeting_providers.iter().any(|kind| kind == TEAMS),
        selected: true,
        time_zone: None,
    })
}

/// A timed event's instants, which the view states in UTC, and its zone when jiff knows it; or
/// an all-day event's dates, or the zone to read them again in.
pub(super) fn times(wire: &EventWire) -> Result<Times, DropReason> {
    let (start, end) = (wire.start.as_ref(), wire.end.as_ref());
    let (from, to) = civil_ends(start, end)?;
    if wire.is_all_day {
        return match all_day(from, to)? {
            Some(time) => Ok(Times::Ready(time)),
            None => sendable_zone(wire.original_start_time_zone.as_deref())
                .map(|zone| Times::Moved {
                    zone: zone.to_string(),
                })
                .ok_or(DropReason::BadZone),
        };
    }
    if !(in_utc(start) && in_utc(end)) {
        return Err(DropReason::BadTime);
    }
    let start = TimeZone::UTC
        .to_timestamp(from)
        .map_err(|_| DropReason::BadTime)?;
    let end = TimeZone::UTC
        .to_timestamp(to)
        .map_err(|_| DropReason::BadTime)?;
    if end < start {
        return Err(DropReason::EndBeforeStart);
    }
    let zone = wire
        .original_start_time_zone
        .as_deref()
        .and_then(known_zone);
    Ok(Times::Ready(EventTime::Timed { start, end, zone }))
}

/// An all-day event's dates from its re-read in its own zone, where both ends must be midnight.
pub(super) fn reread_dates(ends: &EventEnds) -> Result<EventTime, DropReason> {
    let (from, to) = civil_ends(ends.start.as_ref(), ends.end.as_ref())?;
    all_day(from, to)?.ok_or(DropReason::BadTime)
}

/// The event as Rail keeps it, its time read from the view or from a re-read.
pub(super) fn event(remote_id: String, time: EventTime, wire: EventWire) -> RemoteEvent {
    let my_response = my_response(&wire);
    let (organizer_name, organizer_address) = organizer(wire.organizer.as_ref());
    let join_url = wire
        .online_meeting
        .and_then(|meeting| meeting.join_url)
        .and_then(|url| https_link(&url));
    RemoteEvent {
        remote_id,
        series_remote: wire.series_master_id,
        ical_uid: wire.ical_uid,
        etag: wire.etag,
        summary: wire.subject.unwrap_or_default(),
        location: wire
            .location
            .and_then(|location| location.display_name)
            .filter(|text| !text.is_empty()),
        body: wire
            .body
            .and_then(|body| body.content)
            .filter(|text| !text.is_empty()),
        time,
        status: if wire.is_cancelled {
            EventStatus::Cancelled
        } else {
            EventStatus::Confirmed
        },
        my_response,
        organizer_name,
        organizer_address,
        join_url,
        attendees: attendees(wire.attendees.unwrap_or_default()),
    }
}

/// Both ends as civil date-times; `BadTime` when either is missing or does not parse.
fn civil_ends(
    start: Option<&DateTimeZone>,
    end: Option<&DateTimeZone>,
) -> Result<(DateTime, DateTime), DropReason> {
    let civil =
        |at: Option<&DateTimeZone>| -> Option<DateTime> { at?.date_time.as_deref()?.parse().ok() };
    civil(start).zip(civil(end)).ok_or(DropReason::BadTime)
}

fn in_utc(at: Option<&DateTimeZone>) -> bool {
    at.and_then(|at| at.time_zone.as_deref()) == Some(UTC)
}

/// An all-day event's dates when both ends are at midnight; `None` when either is not.
fn all_day(from: DateTime, to: DateTime) -> Result<Option<EventTime>, DropReason> {
    if from.time() != Time::midnight() || to.time() != Time::midnight() {
        return Ok(None);
    }
    if to.date() <= from.date() {
        return Err(DropReason::EmptyAllDay);
    }
    Ok(Some(EventTime::AllDay {
        start: from.date(),
        end: to.date(),
    }))
}

/// `zone` when Rail may send it in `outlook.timezone="…"`: 1 to `MAX_ZONE_BYTES` bytes of ASCII
/// letters, digits, spaces and `/ _ - + . ( )`, which Windows and IANA names keep to.
fn sendable_zone(zone: Option<&str>) -> Option<&str> {
    zone.filter(|zone| {
        !zone.is_empty()
            && zone.len() <= MAX_ZONE_BYTES
            && zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" /_-+.()".contains(&b))
    })
}

/// The account's own meeting is `Organizer`; otherwise the account's answer.
fn my_response(wire: &EventWire) -> Response {
    if wire.is_organizer {
        return Response::Organizer;
    }
    wire.response_status
        .as_ref()
        .and_then(|status| status.response.as_deref())
        .map_or(Response::None, response_named)
}

/// The organizer's name and address; both `None` without an address.
fn organizer(recipient: Option<&Recipient>) -> (Option<String>, Option<String>) {
    let Some(email) = recipient.and_then(|r| r.email_address.as_ref()) else {
        return (None, None);
    };
    match email.address.as_deref().and_then(address_key) {
        Some(address) => (email.name.clone(), Some(address)),
        None => (None, None),
    }
}

fn attendees(guests: Vec<AttendeeWire>) -> Vec<Attendee> {
    fold_attendees(guests.into_iter().map(|guest| {
        let (address, name) = guest
            .email_address
            .map(|email| (email.address, email.name))
            .unwrap_or_default();
        Attendee {
            address: address.unwrap_or_default(),
            name: name.filter(|name| !name.is_empty()),
            role: guest
                .kind
                .as_deref()
                .and_then(Role::parse)
                .unwrap_or(Role::Required),
            response: guest
                .status
                .and_then(|status| status.response)
                .as_deref()
                .map_or(Response::None, response_named),
        }
    }))
}
