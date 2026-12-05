//! `calendar.list`, `calendar.events` and `calendar.event`: front-end reads of what calendar sync
//! stored. No MCP tool reaches them. Only the accounts `config.toml` lists with their calendar
//! on are read, so the rows of a removed account, or rows a disable has not deleted yet, are
//! never returned, and an event among them is "not found" in the same words as one that never
//! existed. Each read runs on the blocking pool over its own reader connection.

use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::reply_budget::{REPLY_BUDGET_BYTES, fill_capped, fill_to_budget};
use crate::accounts::find_account;
use crate::calendar::model::{Attendee, EventTime};
use crate::config::{self, AccountConfig, Config};
use crate::daemon::registry::Call;
use crate::ops::{
    ATTENDEE_REPLY_BYTES, AttendeeInfo, CalendarEventRequest, CalendarEventsRequest,
    CalendarEventsResponse, CalendarInfo, CalendarListRequest, CalendarListResponse, EventDetail,
    EventSpan, EventSummary, MAX_EVENTS, MAX_LINE_CHARS, OpError, Untrusted, cut_body,
};
use crate::paths::Paths;
use crate::store::Store;
use crate::store::calendar::{EventDetailRow, EventRow};
use crate::store::calendar_overlay::{ShownDetail, ShownEvent};

pub(super) async fn list(
    call: Call,
    request: CalendarListRequest,
) -> Result<CalendarListResponse, OpError> {
    // The writer opens (and migrates) the store; the handle is not kept.
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || {
            let (config, store) = open(&paths)?;
            let calendars = readable(&config, &store, request.account.as_deref())?;
            Ok(CalendarListResponse { calendars })
        })
        .await
}

pub(super) async fn events(
    call: Call,
    request: CalendarEventsRequest,
) -> Result<CalendarEventsResponse, OpError> {
    let span = request.checked()?;
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || events_in(&paths, &request, &span))
        .await
}

pub(super) async fn event(
    call: Call,
    request: CalendarEventRequest,
) -> Result<EventDetail, OpError> {
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || event_in(&paths, request.id))
        .await
}

/// The config, loaded as `accounts.list` loads it, and a reader on the store.
pub(super) fn open(paths: &Paths) -> Result<(Config, Store), OpError> {
    let config = config::load(&paths.config_file())?;
    let store = Store::open_reader(&paths.db_file())?;
    Ok((config, store))
}

/// The accounts a read covers: every one with its calendar on, or the one `account` names,
/// which is refused when its calendar is off.
pub(super) fn chosen<'a>(
    config: &'a Config,
    account: Option<&str>,
) -> Result<Vec<&'a AccountConfig>, OpError> {
    let Some(who) = account else {
        return Ok(config.accounts.iter().filter(|a| a.calendar).collect());
    };
    let found = find_account(config, who)?;
    if !found.calendar {
        return Err(calendar_off(&found.name));
    }
    Ok(vec![found])
}

pub(super) fn calendar_off(name: &str) -> OpError {
    OpError::not_found(format!("the calendar of {name:?} is off"))
        .with_hint(format!("run `rail calendar enable {name}`"))
}

/// The stored calendars of the accounts a read covers, account by account in config order,
/// each account's in the order the store first saw them. Every calendar is read, shown in the
/// provider's own list or not.
pub(super) fn readable(
    config: &Config,
    store: &Store,
    account: Option<&str>,
) -> Result<Vec<CalendarInfo>, OpError> {
    let mut calendars = Vec::new();
    for account in chosen(config, account)? {
        let Some(id) = store.account_id(&account.address.to_ascii_lowercase())? else {
            continue;
        };
        let rows = store.calendars(id)?.into_iter();
        calendars
            .extend(rows.map(|row| CalendarInfo::from_row(row, &account.name, &account.address)));
    }
    Ok(calendars)
}

/// The ids of the readable calendars the request asks for: all of them unless it names some,
/// and of those it names only the readable ones.
fn wanted(calendars: &[CalendarInfo], asked: Option<&[i64]>) -> Vec<i64> {
    calendars
        .iter()
        .map(|c| c.id)
        .filter(|id| asked.is_none_or(|asked| asked.contains(id)))
        .collect()
}

fn events_in(
    paths: &Paths,
    request: &CalendarEventsRequest,
    span: &EventSpan,
) -> Result<CalendarEventsResponse, OpError> {
    let (config, store) = open(paths)?;
    let calendars = readable(&config, &store, request.account.as_deref())?;
    let ids = wanted(&calendars, request.calendars.as_deref());
    let (from, to) = span.instants();
    let mut rows = store.events_shown(from, to, span.from, span.to, &ids)?;
    // The store orders across the whole span; a reply orders day by day in the caller's zone.
    rows.sort_by_cached_key(|row| order_key(&row.event, &span.zone));
    let summaries = rows.into_iter().map(summary).collect();
    let (events, truncated) = fill_capped(summaries, MAX_EVENTS, REPLY_BUDGET_BYTES);
    Ok(CalendarEventsResponse { events, truncated })
}

/// An event's place in a reply: its first local day in `zone`, all-day events before timed
/// ones, then the start, then the id, so two reads list the same events the same way.
fn order_key(row: &EventRow, zone: &TimeZone) -> (Date, bool, i64, i64) {
    match &row.time {
        EventTime::AllDay { start, .. } => (*start, false, 0, row.id),
        EventTime::Timed { start, .. } => {
            let day = start.to_zoned_datetime(zone.clone()).date();
            (day, true, start.as_second(), row.id)
        }
    }
}

/// An event of a list reply, with its outbox mark.
fn summary(shown: ShownEvent) -> EventSummary {
    EventSummary {
        write: shown.write,
        ..EventSummary::from(shown.event)
    }
}

fn event_in(paths: &Paths, id: i64) -> Result<EventDetail, OpError> {
    let (config, store) = open(paths)?;
    let (shown, _) = shown_event(&config, &store, id)?.ok_or_else(|| no_event(id))?;
    let reply = detail_reply(shown.detail, shown.attendees);
    Ok(EventDetail {
        event: EventSummary {
            write: shown.write,
            ..reply.event
        },
        ..reply
    })
}

/// Event `id` as a read shows it, whole, with the readable calendar that holds it; `None` when
/// no readable calendar holds such an event.
pub(super) fn shown_event(
    config: &Config,
    store: &Store,
    id: i64,
) -> Result<Option<(ShownDetail, CalendarInfo)>, OpError> {
    let calendars = readable(config, store, None)?;
    let Some(shown) = store.event_shown(id)? else {
        return Ok(None);
    };
    let calendar_id = shown.detail.event.calendar_id;
    let calendar = calendars.into_iter().find(|c| c.id == calendar_id);
    Ok(calendar.map(|calendar| (shown, calendar)))
}

/// The refusal of an event no read may see.
pub(super) fn no_event(id: i64) -> OpError {
    OpError::not_found(format!("no calendar event #{id}"))
}

/// The reply for one event: its body cut to `BODY_REPLY_BYTES`, its attendees in the store's
/// order up to `ATTENDEE_REPLY_BYTES`, and how many of them were not sent.
fn detail_reply(detail: EventDetailRow, attendees: Vec<Attendee>) -> EventDetail {
    let (body, body_cut) = match detail.body {
        Some(text) => {
            let (text, cut) = cut_body(text);
            (Some(Untrusted::new(text)), cut)
        }
        None => (None, false),
    };
    let total = attendees.len();
    let infos = attendees.into_iter().map(AttendeeInfo::from).collect();
    let (attendees, _) = fill_to_budget(infos, ATTENDEE_REPLY_BYTES);
    let attendees_left_out = u32::try_from(total - attendees.len()).unwrap_or(u32::MAX);
    EventDetail {
        event: EventSummary::from(detail.event),
        body,
        body_cut,
        attendees,
        attendees_left_out,
        etag: (detail.etag).filter(|tag| tag.chars().nth(MAX_LINE_CHARS).is_none()),
    }
}
