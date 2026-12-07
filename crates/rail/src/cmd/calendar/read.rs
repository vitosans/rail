//! `rail calendar list | agenda | show`: what calendar sync stored, read from the daemon and
//! printed as text. Times are local: the system's zone, which `agenda` sends to the daemon by
//! its IANA name, so a zone without one (a POSIX rule in `TZ`) is refused with advice. Every
//! provider string is escaped, and a one-line field is cut to its column.

use color_eyre::eyre::eyre;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rail_core::calendar::model::{EventStatus, Response};
use rail_core::daemon::DaemonClient;
use rail_core::ops::op::{CalendarEvent, CalendarEvents, CalendarList};
use rail_core::ops::{
    AttendeeInfo, BODY_REPLY_BYTES, CalendarEventRequest, CalendarEventsRequest,
    CalendarEventsResponse, CalendarInfo, CalendarListRequest, EventDetail, EventSummary,
    EventWhen, MAX_LINE_CHARS, Organizer, Untrusted, WriteKind, WriteMark, WriteState, day_synced,
    no_event,
};
use rail_core::paths::Paths;

use super::notes_list::{AgendaNotes, agenda_notes, event_note, with_note};
use crate::cmd::account::{escape_chars, escaped, report};
use crate::cmd::pending::client;
use crate::cmd::text::{escape_field, hides_or_breaks};

/// What `list` and `agenda` print on stderr when no calendar can be read.
const NO_CALENDARS: &str = "No calendars to show. Turn an account's calendar on with rail \
    calendar enable <account>; one just turned on shows after its first sync.";
/// The advice of every zone error.
const TZ_ADVICE: &str = "set TZ to one, such as TZ=America/Los_Angeles";
pub(super) const OUT_OF_RANGE: &str = "the days run past the dates Rail handles";
pub(super) const UNREADABLE_TIME: &str = "the daemon sent an event time Rail cannot read";
/// A calendar's name in `list`.
const CALENDAR_CHARS: usize = 60;
/// An event's summary on an agenda line.
pub(super) const SUMMARY_CHARS: usize = 120;
/// A person's name in `show`.
const NAME_CHARS: usize = 80;
/// The width of an agenda line's time, `09:00-09:30`.
pub(super) const TIME_COLUMN: usize = 11;
pub(super) const HEADING: &str = "%a %Y-%m-%d";
pub(super) const CLOCK: &str = "%H:%M";
pub(super) const OTHER_DAY_CLOCK: &str = "%a %H:%M";
pub(super) const NO_TITLE: &str = "(no title)";
const SECS_PER_MINUTE: i64 = 60;
const SECS_PER_HOUR: i64 = 3_600;
const SECS_PER_DAY: i64 = 86_400;
const BYTES_PER_KIB: usize = 1_024;

/// `rail calendar list [--account A]`: one line per calendar.
pub async fn list(paths: &Paths, account: Option<String>) -> color_eyre::Result<()> {
    let calendars = calendars(&client(paths).await?, account).await?;
    if calendars.is_empty() {
        eprintln!("{NO_CALENDARS}");
        return Ok(());
    }
    for line in list_lines(&calendars, Timestamp::now().as_second()) {
        println!("{line}");
    }
    Ok(())
}

/// `rail calendar agenda [--from DATE] [--days N] [--account A]`: each day's heading, then its
/// events, from `from` (today when absent).
pub async fn agenda(
    paths: &Paths,
    from: Option<Date>,
    days: u8,
    account: Option<String>,
) -> color_eyre::Result<()> {
    let (zone, zone_name) = local_zone()?;
    let client = client(paths).await?;
    let calendars = calendars(&client, account.clone()).await?;
    if calendars.is_empty() {
        eprintln!("{NO_CALENDARS}");
        return Ok(());
    }
    let from = from.unwrap_or_else(|| Timestamp::now().to_zoned_datetime(zone.clone()).date());
    let to = from
        .checked_add(i64::from(days).days())
        .map_err(|_| eyre!(OUT_OF_RANGE))?;
    let request = CalendarEventsRequest {
        from: from.to_string(),
        to: to.to_string(),
        time_zone: zone_name,
        account,
        calendars: None,
    };
    let reply = client
        .call::<CalendarEvents>(&request)
        .await
        .map_err(report)?;
    let days = local_days(&zone, from, to)?;
    let notes = agenda_notes(&client, &request).await?;
    for line in agenda_lines(&calendars, &reply, &notes, &days, &zone)? {
        println!("{line}");
    }
    Ok(())
}

/// `rail calendar show <id>`: one event, its attendees and its description, your note on it
/// when it has one, then its id.
pub async fn show(paths: &Paths, id: i64) -> color_eyre::Result<()> {
    stored_id(id)?;
    let (zone, _) = local_zone()?;
    let client = client(paths).await?;
    let detail = client
        .call::<CalendarEvent>(&CalendarEventRequest { id })
        .await
        .map_err(report)?;
    let note = event_note(&client, id).await?;
    for line in with_note(detail_lines(&detail, &zone)?, note.as_ref()) {
        println!("{line}");
    }
    Ok(())
}

/// An id below 1 names no stored event (a new event Rail is still adding has a negative one):
/// refused before any request, in the daemon's words.
pub(super) fn stored_id(id: i64) -> color_eyre::Result<()> {
    if id < 1 {
        return Err(report(no_event(id)));
    }
    Ok(())
}

async fn calendars(
    client: &DaemonClient,
    account: Option<String>,
) -> color_eyre::Result<Vec<CalendarInfo>> {
    let request = CalendarListRequest { account };
    let reply = client
        .call::<CalendarList>(&request)
        .await
        .map_err(report)?;
    Ok(reply.calendars)
}

/// The system's zone and its IANA name, or an error that says to set `TZ`.
pub(super) fn local_zone() -> color_eyre::Result<(TimeZone, String)> {
    let zone = TimeZone::try_system().map_err(|error| {
        eyre!("Rail could not read the system time zone ({error}); {TZ_ADVICE}")
    })?;
    let name = zone
        .iana_name()
        .map(str::to_string)
        .ok_or_else(|| eyre!("the system time zone has no IANA name; {TZ_ADVICE}"))?;
    Ok((zone, name))
}

/// Each calendar: the account and the name, each padded to its column, `primary` and
/// `read-only` when they apply, then when it last synced.
fn list_lines(calendars: &[CalendarInfo], now: i64) -> Vec<String> {
    let rows: Vec<(String, String, String)> = calendars
        .iter()
        .map(|calendar| {
            (
                escaped(&calendar.account),
                escape_field(calendar.name.get(), CALENDAR_CHARS),
                list_tail(calendar, now),
            )
        })
        .collect();
    let account_width = rows.iter().map(|row| row.0.chars().count()).max();
    let name_width = rows.iter().map(|row| row.1.chars().count()).max();
    let (account_width, name_width) = (account_width.unwrap_or(0), name_width.unwrap_or(0));
    rows.into_iter()
        .map(|(account, name, tail)| {
            format!("{account:<account_width$}  {name:<name_width$}  {tail}")
        })
        .collect()
}

fn list_tail(calendar: &CalendarInfo, now: i64) -> String {
    let markers = [
        calendar.is_primary.then_some("primary"),
        (!calendar.can_write).then_some("read-only"),
    ];
    let mut parts: Vec<String> = markers.into_iter().flatten().map(String::from).collect();
    parts.extend([
        sync_age(calendar.synced_at, now),
        format!("#{}", calendar.id),
    ]);
    parts.join("  ")
}

/// `synced just now`, `synced 3 min ago`, `synced 2 h ago`, `synced 4 days ago`, or `not synced
/// yet`. A time after `now` (another clock) is `just now`.
fn sync_age(synced_at: Option<i64>, now: i64) -> String {
    let Some(at) = synced_at else {
        return "not synced yet".to_string();
    };
    let age = now.saturating_sub(at);
    if age < SECS_PER_MINUTE {
        return "synced just now".to_string();
    }
    if age < SECS_PER_HOUR {
        return format!("synced {} min ago", age / SECS_PER_MINUTE);
    }
    if age < SECS_PER_DAY {
        return format!("synced {} h ago", age / SECS_PER_HOUR);
    }
    match age / SECS_PER_DAY {
        1 => "synced 1 day ago".to_string(),
        days => format!("synced {days} days ago"),
    }
}

/// One local day of an agenda: its date and the instants it starts and ends at (local
/// midnight, or the day's first instant when it has none).
#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalDay {
    date: Date,
    start: Timestamp,
    end: Timestamp,
}

/// The local days from `from` up to `to`, which is not one of them.
fn local_days(zone: &TimeZone, from: Date, to: Date) -> color_eyre::Result<Vec<LocalDay>> {
    let mut days = Vec::new();
    let (mut date, mut start) = (from, day_start(zone, from)?);
    while date < to {
        let next = date.tomorrow().map_err(|_| eyre!(OUT_OF_RANGE))?;
        let end = day_start(zone, next)?;
        days.push(LocalDay { date, start, end });
        (date, start) = (next, end);
    }
    Ok(days)
}

fn day_start(zone: &TimeZone, date: Date) -> color_eyre::Result<Timestamp> {
    let start = date
        .to_zoned_datetime(zone.clone())
        .map_err(|_| eyre!(OUT_OF_RANGE))?;
    Ok(start.timestamp())
}

/// When an event happens, read once from what the daemon sent.
#[derive(Debug, Clone, Copy)]
pub(super) enum Occurs {
    Timed {
        start: Timestamp,
        end: Timestamp,
    },
    /// The days from `start` up to `end`, which is not one of them.
    AllDay {
        start: Date,
        end: Date,
    },
}

impl Occurs {
    pub(super) fn of(when: &EventWhen) -> color_eyre::Result<Self> {
        let unreadable = || eyre!(UNREADABLE_TIME);
        let instant = |secs: i64| Timestamp::from_second(secs).map_err(|_| unreadable());
        let date = |text: &str| text.parse::<Date>().map_err(|_| unreadable());
        Ok(match when {
            EventWhen::Timed {
                starts_at, ends_at, ..
            } => Self::Timed {
                start: instant(*starts_at)?,
                end: instant(*ends_at)?,
            },
            EventWhen::AllDay {
                start_date,
                end_date,
            } => Self::AllDay {
                start: date(start_date)?,
                end: date(end_date)?,
            },
        })
    }

    /// Whether the event is on `day`, by the daemon's rule: a timed event that meets the day,
    /// or that takes no time and lies in it; an all-day event that covers it.
    fn on(self, day: &LocalDay) -> bool {
        match self {
            Self::Timed { start, end } => {
                start < day.end && (end > day.start || (end == start && start >= day.start))
            }
            Self::AllDay { start, end } => start <= day.date && day.date < end,
        }
    }

    /// The local day the event begins on.
    fn first_day(self, zone: &TimeZone) -> Date {
        match self {
            Self::Timed { start, .. } => start.to_zoned_datetime(zone.clone()).date(),
            Self::AllDay { start, .. } => start,
        }
    }
}

/// The agenda: each day's heading, the day's note, `(not synced)` under a day no calendar's
/// window holds, then the day's events in the reply's order. A truncated reply ends at its last
/// event's first day and a line that says how many events it shows; truncated notes add a line.
fn agenda_lines(
    calendars: &[CalendarInfo],
    reply: &CalendarEventsResponse,
    notes: &AgendaNotes,
    days: &[LocalDay],
    zone: &TimeZone,
) -> color_eyre::Result<Vec<String>> {
    let events = reply
        .events
        .iter()
        .map(|event| Ok((event, Occurs::of(&event.when)?)))
        .collect::<color_eyre::Result<Vec<_>>>()?;
    let shown = if reply.truncated {
        let last = events.last().map(|(_, occurs)| occurs.first_day(zone));
        days.iter()
            .take_while(|day| last.is_some_and(|last| day.date <= last))
            .count()
            .max(usize::from(last.is_some()))
    } else {
        days.len()
    };
    let mut lines = Vec::new();
    for day in &days[..shown.min(days.len())] {
        lines.push(day.date.strftime(HEADING).to_string());
        lines.extend(notes.day_line(day.date));
        let (start, end) = (day.start.as_second(), day.end.as_second());
        if !day_synced(calendars, start, end) {
            lines.push("  (not synced)".to_string());
        }
        let on_day = events.iter().filter(|(_, occurs)| occurs.on(day));
        lines.extend(on_day.map(|(event, occurs)| agenda_line(event, *occurs, day, zone, notes)));
    }
    if reply.truncated {
        lines.push(format!(
            "Showing the first {} events; use --days or --account to see the rest.",
            reply.events.len()
        ));
    }
    lines.extend(notes.truncated_line());
    Ok(lines)
}

/// `  09:00-09:30  <summary>  <response>  note  #<id>`, `note` when the event has one; an
/// all-day event shows `all day`, and a time on another day than `day` carries that day's weekday.
fn agenda_line(
    event: &EventSummary,
    occurs: Occurs,
    day: &LocalDay,
    zone: &TimeZone,
    notes: &AgendaNotes,
) -> String {
    let time = match occurs {
        Occurs::AllDay { .. } => "all day".to_string(),
        Occurs::Timed { start, end } => {
            let clock = |at: Timestamp, on: Date| {
                let local = at.to_zoned_datetime(zone.clone());
                let format = if on == day.date {
                    CLOCK
                } else {
                    OTHER_DAY_CLOCK
                };
                local.strftime(format).to_string()
            };
            let start_day = start.to_zoned_datetime(zone.clone()).date();
            format!(
                "{}-{}",
                clock(start, start_day),
                clock(end, last_day(start, end, zone))
            )
        }
    };
    let mut parts = vec![
        format!("{time:<TIME_COLUMN$}"),
        summary_text(&event.summary, SUMMARY_CHARS),
    ];
    parts.extend(response_word(event));
    parts.extend(notes.has_note(event.id).then(|| "note".to_string()));
    // A new event Rail is still adding has no stored id yet; the daemon gives it a negative one.
    let id = (event.id > 0).then(|| format!("#{}", event.id));
    parts.push(id.unwrap_or_else(|| "queued".to_string()));
    format!("  {}", parts.join("  "))
}

/// The local day of a timed event's last moment: an end at midnight closes the day before.
fn last_day(start: Timestamp, end: Timestamp, zone: &TimeZone) -> Date {
    let last = if end > start {
        end.checked_sub(1.second()).unwrap_or(end)
    } else {
        end
    };
    last.to_zoned_datetime(zone.clone()).date()
}

pub(super) fn summary_text(summary: &Untrusted<String>, max_chars: usize) -> String {
    if summary.get().is_empty() {
        return NO_TITLE.to_string();
    }
    escape_field(summary.get(), max_chars)
}

/// What an agenda line says of the account's answer: `cancelled` for a cancelled event, else
/// its own answer with its mark (`marked_answer`), or nothing when there is none.
fn response_word(event: &EventSummary) -> Option<String> {
    if event.status == EventStatus::Cancelled {
        return Some("cancelled".to_string());
    }
    marked_answer(event, false)
}

/// The account's answer, then the mark of its queued change not sent yet: `accepted (queued)`;
/// `show` also marks a waiting deletion (`write_mark`).
fn marked_answer(event: &EventSummary, show: bool) -> Option<String> {
    answer(event.my_response).map(|word| format!("{word}{}", write_mark(event, show)))
}

/// Where a queued change to the event is, while it is not sent: an answer's ` (queued)`,
/// ` (sending)` or ` (not sent)`; on the organizer's word a change's ` (changes queued)` and so
/// on, and a failed deletion's ` (deletion not sent)`, which `show` gives a waiting one too.
fn write_mark(event: &EventSummary, show: bool) -> String {
    let Some(WriteMark { kind, state, .. }) = &event.write else {
        return String::new();
    };
    let organizer = event.my_response == Response::Organizer;
    let what = match kind {
        WriteKind::Respond => "",
        WriteKind::Update if organizer => "changes ",
        WriteKind::Delete if organizer && (show || *state == WriteState::Failed) => "deletion ",
        WriteKind::Update | WriteKind::Delete | WriteKind::Create => return String::new(),
    };
    let state = match state {
        WriteState::Queued => "queued",
        WriteState::Sending => "sending",
        WriteState::Failed => "not sent",
        WriteState::Sent => return String::new(),
    };
    format!(" ({what}{state})")
}

fn answer(response: Response) -> Option<&'static str> {
    match response {
        Response::None => None,
        Response::Organizer => Some("organizer"),
        Response::NeedsAction => Some("needs reply"),
        Response::Accepted => Some("accepted"),
        Response::Tentative => Some("tentative"),
        Response::Declined => Some("declined"),
    }
}

/// `show`: the summary, then the labelled lines the event has, its attendees, a blank line and
/// its description, then its id.
fn detail_lines(detail: &EventDetail, zone: &TimeZone) -> color_eyre::Result<Vec<String>> {
    let event = &detail.event;
    let mut title = summary_text(&event.summary, MAX_LINE_CHARS);
    if event.status == EventStatus::Cancelled {
        title.push_str(" (cancelled)");
    }
    let labelled = [
        Some(format!(
            "When: {}",
            when_text(Occurs::of(&event.when)?, zone)
        )),
        (event.location.as_ref()).map(|at| format!("Where: {}", line_text(at))),
        (event.organizer.as_ref()).map(|who| format!("Organizer: {}", organizer_text(who))),
        marked_answer(event, true).map(|word| format!("Your response: {word}")),
        (event.join_url.as_ref()).map(|url| format!("Join: {}", line_text(url))),
    ];
    let mut lines = vec![title];
    lines.extend(labelled.into_iter().flatten());
    lines.extend(attendee_lines(detail));
    lines.extend(body_lines(detail));
    lines.push(String::new());
    lines.push(format!("#{}", event.id));
    Ok(lines)
}

/// `Mon 2026-11-30 09:00-09:30`, `Mon 2026-11-30 23:00 - Tue 2026-12-01 01:00`, `Mon
/// 2026-11-30, all day` or `Mon 2026-11-30 - Tue 2026-12-01, all day`.
pub(super) fn when_text(occurs: Occurs, zone: &TimeZone) -> String {
    match occurs {
        Occurs::Timed { start, end } => {
            let (from, to) = (
                start.to_zoned_datetime(zone.clone()),
                end.to_zoned_datetime(zone.clone()),
            );
            if from.date() == last_day(start, end, zone) {
                format!(
                    "{} {}-{}",
                    from.strftime(HEADING),
                    from.strftime(CLOCK),
                    to.strftime(CLOCK)
                )
            } else {
                let full = |at: &jiff::ZonedDateTime| {
                    format!("{} {}", at.strftime(HEADING), at.strftime(CLOCK))
                };
                format!("{} - {}", full(&from), full(&to))
            }
        }
        Occurs::AllDay { start, end } => match end.yesterday().ok().filter(|last| *last > start) {
            Some(last) => format!(
                "{} - {}, all day",
                start.strftime(HEADING),
                last.strftime(HEADING)
            ),
            None => format!("{}, all day", start.strftime(HEADING)),
        },
    }
}

/// A one-line field of `show`, escaped, at most as long as the daemon sends one.
fn line_text(text: &Untrusted<String>) -> String {
    escape_field(text.get(), MAX_LINE_CHARS)
}

fn organizer_text(organizer: &Organizer) -> String {
    person(organizer.name.as_ref(), &organizer.address)
}

/// `Name <address>`, or the address alone.
fn person(name: Option<&Untrusted<String>>, address: &Untrusted<String>) -> String {
    match name {
        Some(name) => format!(
            "{} <{}>",
            escape_field(name.get(), NAME_CHARS),
            line_text(address)
        ),
        None => line_text(address),
    }
}

/// `Attendees:`, one line each with the answer, then how many the reply left out.
fn attendee_lines(detail: &EventDetail) -> Vec<String> {
    let left_out = detail.attendees_left_out;
    if detail.attendees.is_empty() && left_out == 0 {
        return Vec::new();
    }
    let mut lines = vec!["Attendees:".to_string()];
    lines.extend(detail.attendees.iter().map(attendee_line));
    if left_out > 0 {
        let noun = if left_out == 1 {
            "attendee"
        } else {
            "attendees"
        };
        lines.push(format!("  and {left_out} more {noun} Rail does not show"));
    }
    lines
}

fn attendee_line(attendee: &AttendeeInfo) -> String {
    let who = person(attendee.name.as_ref(), &attendee.address);
    match answer(attendee.response) {
        Some(word) => format!("  {who}  {word}"),
        None => format!("  {who}"),
    }
}

/// A blank line, then the description line by line, escaped and never cut (the daemon bounds
/// it), one trailing `\r` dropped from each line; then, when the reply cut it, a line saying so.
fn body_lines(detail: &EventDetail) -> Vec<String> {
    let body = detail.body.as_ref().map_or("", |body| body.get().as_str());
    if body.is_empty() && !detail.body_cut {
        return Vec::new();
    }
    let text = body.strip_suffix('\n').unwrap_or(body);
    let mut lines = vec![String::new()];
    lines.extend(
        text.split('\n')
            .map(|line| escape_chars(line.strip_suffix('\r').unwrap_or(line), hides_or_breaks)),
    );
    if detail.body_cut {
        lines.push(format!(
            "(the description goes on; Rail shows the first {} KiB)",
            BODY_REPLY_BYTES / BYTES_PER_KIB
        ));
    }
    lines
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "read_notes_tests.rs"]
mod notes_tests;
