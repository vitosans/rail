//! The calendar's operations: `calendar.enable.begin` and `calendar.disable` turn an account's
//! calendar on and off; `calendar.list`, `calendar.events` and `calendar.event` read what sync
//! stored, for the accounts configured with their calendar on.
//!
//! Provider text in a reply is `Untrusted` and cut to a bound (`MAX_LINE_CHARS` for a one-line
//! field, `BODY_REPLY_BYTES` for a body), so no item outgrows a reply. A type that carries it
//! derives no `Debug`; its own prints ids and lengths.

use std::fmt;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{OpError, Untrusted, WriteMark, yes};
use crate::calendar::model::{Attendee, EventStatus, EventTime, Response, Role};
use crate::store::calendar::{CalendarRow, EventRow};

/// The longest span of days one `calendar.events` reads: more than sync's 215-day window.
pub const MAX_EVENT_DAYS: i32 = 400;
/// The most events one `calendar.events` reply holds.
pub const MAX_EVENTS: usize = 10_000;
/// The most characters a one-line provider field keeps in a reply; a cut one ends with `…`.
pub const MAX_LINE_CHARS: usize = 1_024;
/// The most bytes an event's body takes, encoded, in a `calendar.event` reply.
pub const BODY_REPLY_BYTES: usize = 256 * 1024;
/// The most bytes an event's attendees take, encoded, in a `calendar.event` reply.
pub const ATTENDEE_REPLY_BYTES: usize = 256 * 1024;

/// A date as the requests write it: `YYYY-MM-DD`.
const DATE_CHARS: usize = 10;
/// An empty body as the reply encodes it; a body's characters go between the quotes.
const EMPTY_BODY: &str = r#"{"untrusted":""}"#;
/// The refusal of a zone jiff does not know.
pub(crate) const UNKNOWN_ZONE: &str =
    "the time zone is not an IANA name Rail knows, such as America/Los_Angeles";

/// `calendar.enable.begin`: sign the account in again with the calendar permissions added,
/// then turn its calendar on. Answers a `BeginResponse`; the outcome is a `LoggedIn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarEnableRequest {
    /// The account's name or address, matched without regard to case.
    pub account: String,
    /// Try to open the sign-in page in the browser. The URL is returned either way.
    #[serde(default = "yes")]
    pub open_browser: bool,
}

/// `calendar.disable`: turn an account's calendar off and remove its stored calendars and
/// events. The tokens and the provider's grant stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarDisableRequest {
    /// The account's name or address, matched without regard to case.
    pub account: String,
}

/// The account whose calendar is now off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarDisableResponse {
    /// The account's name, as `config.toml` has it.
    pub account: String,
    /// How many of the account's calendar changes were dropped before they were known to be
    /// sent: queued, sending or failed.
    #[serde(default)]
    pub dropped: usize,
}

/// `calendar.list`: the stored calendars of the accounts with their calendar on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarListRequest {
    /// One account's calendars (its name or address, matched without regard to case); every
    /// such account's when absent.
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarListResponse {
    /// By account in `config.toml`'s order, then in the order the store first saw them.
    pub calendars: Vec<CalendarInfo>,
}

/// One stored calendar.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarInfo {
    pub id: i64,
    /// The account's name, as `config.toml` has it.
    pub account: String,
    /// The account's address, as `config.toml` has it.
    pub address: String,
    pub name: Untrusted<String>,
    /// `#rrggbb`, when the provider gives one.
    pub color: Option<String>,
    pub is_primary: bool,
    pub can_write: bool,
    /// Whether the calendar can make a meeting link; `None` until a sync after the upgrade has
    /// read it.
    pub can_meet: Option<bool>,
    /// Shown in the provider's own interface.
    pub selected: bool,
    /// The window of the last good pass, Unix seconds; `None` before the first.
    pub window_start: Option<i64>,
    pub window_end: Option<i64>,
    /// When the last good pass stored the calendar's events, Unix seconds.
    pub synced_at: Option<i64>,
}

/// `calendar.events`: the stored events that overlap a span of local days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarEventsRequest {
    /// The first day, `YYYY-MM-DD`, in `time_zone`.
    pub from: String,
    /// The day after the last, `YYYY-MM-DD`: it is not read. At most `MAX_EVENT_DAYS` after
    /// `from`.
    pub to: String,
    /// The IANA name of the zone the days are in, such as `America/Los_Angeles`.
    pub time_zone: String,
    /// One account's events (its name or address); every account with its calendar on when
    /// absent.
    #[serde(default)]
    pub account: Option<String>,
    /// Only these calendars (`CalendarInfo::id`); an id that cannot be read is ignored. Every
    /// calendar when absent.
    #[serde(default)]
    pub calendars: Option<Vec<i64>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarEventsResponse {
    /// By start day; on a day, all-day events first, then timed ones by start, then by id.
    pub events: Vec<EventSummary>,
    /// More events overlap the span than the reply holds (`MAX_EVENTS`, or the reply's byte
    /// budget); it holds the earliest.
    pub truncated: bool,
}

/// One stored event, without its body and attendees.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventSummary {
    pub id: i64,
    pub calendar_id: i64,
    pub summary: Untrusted<String>,
    pub location: Option<Untrusted<String>>,
    pub when: EventWhen,
    pub status: EventStatus,
    /// The account's own answer.
    pub my_response: Response,
    pub organizer: Option<Organizer>,
    /// The Meet or Teams link; left out when longer than `MAX_LINE_CHARS`.
    pub join_url: Option<Untrusted<String>>,
    /// One occurrence of a recurring event.
    pub recurring: bool,
    /// The newest change queued for the event, when it has one. A queued or sent answer is
    /// already drawn in `my_response`; a failed one only marks the event.
    #[serde(default)]
    pub write: Option<WriteMark>,
}

/// When an event happens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventWhen {
    /// From `starts_at` to `ends_at`, Unix seconds. `time_zone` is the event's own IANA zone,
    /// when the provider gave one Rail knows.
    Timed {
        starts_at: i64,
        ends_at: i64,
        time_zone: Option<String>,
    },
    /// The days from `start_date` up to `end_date` (`YYYY-MM-DD`), which is not one of them.
    AllDay {
        start_date: String,
        end_date: String,
    },
}

/// Who organizes an event.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Organizer {
    pub address: Untrusted<String>,
    pub name: Option<Untrusted<String>>,
}

/// `calendar.event`: one stored event with its body and attendees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarEventRequest {
    /// `EventSummary::id`.
    pub id: i64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventDetail {
    pub event: EventSummary,
    /// The description, plain text.
    pub body: Option<Untrusted<String>>,
    /// `body` is the start of a description too long for the reply (`BODY_REPLY_BYTES`).
    pub body_cut: bool,
    /// In the provider's order, as many as the reply's attendee budget holds.
    pub attendees: Vec<AttendeeInfo>,
    /// How many attendees the reply leaves out.
    pub attendees_left_out: u32,
    /// The provider's etag for the event as stored, which a change made from this reply checks;
    /// left out while a queued change is drawn over the event, so the next change is checked
    /// field by field, and left out, never cut, when longer than `MAX_LINE_CHARS`.
    pub etag: Option<String>,
}

/// One guest of an event.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttendeeInfo {
    pub address: Untrusted<String>,
    pub name: Option<Untrusted<String>>,
    pub role: Role,
    pub response: Response,
}

/// The byte length of a field, for `Debug`: never its text.
fn length(text: Option<&Untrusted<String>>) -> Option<usize> {
    text.map(|text| text.get().len())
}

impl fmt::Debug for CalendarListResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarListResponse")
            .field("calendars", &self.calendars)
            .finish()
    }
}

impl fmt::Debug for CalendarInfo {
    /// Ids, the account and lengths only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarInfo")
            .field("id", &self.id)
            .field("account", &self.account)
            .field("name_len", &self.name.get().len())
            .field("window_start", &self.window_start)
            .field("window_end", &self.window_end)
            .field("synced_at", &self.synced_at)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarEventsResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarEventsResponse")
            .field("events", &self.events)
            .field("truncated", &self.truncated)
            .finish()
    }
}

impl fmt::Debug for EventSummary {
    /// Ids, times, states and lengths only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventSummary")
            .field("id", &self.id)
            .field("calendar_id", &self.calendar_id)
            .field("summary_len", &self.summary.get().len())
            .field("when", &self.when)
            .field("status", &self.status)
            .field("my_response", &self.my_response)
            .field("organizer", &self.organizer)
            .field("join_url_len", &length(self.join_url.as_ref()))
            .field("recurring", &self.recurring)
            .field("write", &self.write)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Organizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Organizer")
            .field("address_len", &self.address.get().len())
            .field("name_len", &length(self.name.as_ref()))
            .finish()
    }
}

impl fmt::Debug for EventDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventDetail")
            .field("event", &self.event)
            .field("body_len", &length(self.body.as_ref()))
            .field("body_cut", &self.body_cut)
            .field("attendees", &self.attendees)
            .field("attendees_left_out", &self.attendees_left_out)
            .field("etag", &self.etag)
            .finish()
    }
}

impl fmt::Debug for AttendeeInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttendeeInfo")
            .field("address_len", &self.address.get().len())
            .field("name_len", &length(self.name.as_ref()))
            .field("role", &self.role)
            .field("response", &self.response)
            .finish()
    }
}

/// `text` whole when it has at most `MAX_LINE_CHARS` characters, else its first
/// `MAX_LINE_CHARS - 1` and `…`.
#[must_use]
pub fn cut_line(text: String) -> String {
    if text.chars().nth(MAX_LINE_CHARS).is_none() {
        return text;
    }
    let mut cut: String = text.chars().take(MAX_LINE_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn line(text: String) -> Untrusted<String> {
    Untrusted::new(cut_line(text))
}

/// The refusal of an event no read may see; a front end refuses an id that names no stored
/// event in the same words.
#[must_use]
pub fn no_event(id: i64) -> OpError {
    OpError::not_found(format!("no calendar event #{id}"))
}

/// The bytes `c` takes inside a JSON string as `serde_json` writes it: `"`, `\` and the
/// controls `\b \t \n \f \r` two, any other control six (`\u00XX`), the rest their UTF-8.
fn json_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
        '\0'..='\u{1f}' => 6,
        _ => c.len_utf8(),
    }
}

/// `body` cut at a character boundary so that, as the reply's `{"untrusted": …}` field, it
/// encodes to at most `BODY_REPLY_BYTES`; and whether it was cut.
#[must_use]
pub fn cut_body(mut body: String) -> (String, bool) {
    let mut used = EMPTY_BODY.len();
    let over = body.char_indices().find_map(|(at, c)| {
        used += json_len(c);
        (used > BODY_REPLY_BYTES).then_some(at)
    });
    match over {
        Some(at) => {
            body.truncate(at);
            (body, true)
        }
        None => (body, false),
    }
}

impl CalendarInfo {
    /// A stored calendar of the account `account` (its name) at `address`, its name and colour
    /// cut to `MAX_LINE_CHARS`.
    #[must_use]
    pub fn from_row(row: CalendarRow, account: &str, address: &str) -> Self {
        Self {
            id: row.id,
            account: account.to_string(),
            address: address.to_string(),
            name: line(row.name),
            color: row.color.map(cut_line),
            is_primary: row.is_primary,
            can_write: row.can_write,
            can_meet: row.can_meet,
            selected: row.selected,
            window_start: row.window_start,
            window_end: row.window_end,
            synced_at: row.synced_at,
        }
    }
}

impl From<EventRow> for EventSummary {
    /// Every one-line field cut to `MAX_LINE_CHARS`; a longer join link left out, since a cut
    /// one opens the wrong page; an organizer only with an address.
    fn from(row: EventRow) -> Self {
        Self {
            id: row.id,
            calendar_id: row.calendar_id,
            summary: line(row.summary),
            location: row.location.map(line),
            when: EventWhen::from(row.time),
            status: row.status,
            my_response: row.my_response,
            organizer: row.organizer_address.map(|address| Organizer {
                address: line(address),
                name: row.organizer_name.map(line),
            }),
            join_url: row
                .join_url
                .filter(|url| url.chars().nth(MAX_LINE_CHARS).is_none())
                .map(Untrusted::new),
            recurring: row.series_remote.is_some(),
            write: None,
        }
    }
}

impl From<EventTime> for EventWhen {
    /// A zone jiff does not know is left out.
    fn from(time: EventTime) -> Self {
        match time {
            EventTime::Timed { start, end, zone } => Self::Timed {
                starts_at: start.as_second(),
                ends_at: end.as_second(),
                time_zone: zone.filter(|name| TimeZone::get(name).is_ok()),
            },
            EventTime::AllDay { start, end } => Self::AllDay {
                start_date: start.to_string(),
                end_date: end.to_string(),
            },
        }
    }
}

impl From<Attendee> for AttendeeInfo {
    /// The address and name cut to `MAX_LINE_CHARS`.
    fn from(guest: Attendee) -> Self {
        Self {
            address: line(guest.address),
            name: guest.name.map(line),
            role: guest.role,
            response: guest.response,
        }
    }
}

/// A checked `calendar.events` span: its days, its zone, and the instants its days start at.
#[derive(Debug, Clone)]
pub struct EventSpan {
    pub from: Date,
    pub to: Date,
    pub zone: TimeZone,
    starts: (Timestamp, Timestamp),
}

impl EventSpan {
    /// Where `from` and `to` start in the zone: local midnight, or a day's first instant when
    /// it has no midnight.
    #[must_use]
    pub fn instants(&self) -> (Timestamp, Timestamp) {
        self.starts
    }
}

impl CalendarEventsRequest {
    /// The span, checked: both dates `YYYY-MM-DD`, `to` after `from` and at most
    /// `MAX_EVENT_DAYS` days later, and a zone jiff knows. The errors never quote the request.
    ///
    /// # Errors
    /// `InvalidInput`, saying which check failed.
    pub fn checked(&self) -> Result<EventSpan, OpError> {
        checked_span(&self.from, &self.to, &self.time_zone)
    }
}

/// The span `from` to `to` in `time_zone`, checked as `CalendarEventsRequest::checked` says;
/// `calendar.notes` checks its span here too, so both refuse in the same words.
pub(crate) fn checked_span(from: &str, to: &str, time_zone: &str) -> Result<EventSpan, OpError> {
    let from = parse_date(from, "the first day")?;
    let to = parse_date(to, "the end day")?;
    if to <= from {
        return Err(OpError::invalid_input(
            "the end day must come after the first day",
        ));
    }
    let days = from.until(to).map_err(|_| out_of_range())?.get_days();
    if days > MAX_EVENT_DAYS {
        return Err(OpError::invalid_input(format!(
            "a span of days may be at most {MAX_EVENT_DAYS} days long"
        )));
    }
    let zone = TimeZone::get(time_zone).map_err(|_| OpError::invalid_input(UNKNOWN_ZONE))?;
    let start = |day: Date| {
        day.to_zoned_datetime(zone.clone())
            .map(|at| at.timestamp())
            .map_err(|_| out_of_range())
    };
    let starts = (start(from)?, start(to)?);
    Ok(EventSpan {
        from,
        to,
        zone,
        starts,
    })
}

/// `text` as a date, when it is one written `YYYY-MM-DD`.
pub(crate) fn parse_date(text: &str, which: &str) -> Result<Date, OpError> {
    text.parse::<Date>()
        .ok()
        .filter(|date| text.len() == DATE_CHARS && date.to_string() == text)
        .ok_or_else(|| OpError::invalid_input(format!("{which} is not a date written YYYY-MM-DD")))
}

pub(crate) fn out_of_range() -> OpError {
    OpError::invalid_input("the days are outside the range of dates Rail handles")
}

/// Whether a local day, `[day_start, day_end)` in Unix seconds, is synced: the window of one
/// of `calendars` holds all of it. A calendar with no window yet counts for nothing.
#[must_use]
pub fn day_synced(calendars: &[CalendarInfo], day_start: i64, day_end: i64) -> bool {
    calendars.iter().any(
        |calendar| match (calendar.window_start, calendar.window_end) {
            (Some(start), Some(end)) => start <= day_start && day_end <= end,
            _ => false,
        },
    )
}
