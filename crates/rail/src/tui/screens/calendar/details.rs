//! The inspector's details of the chosen event, as lines before wrapping. The summary lines
//! come from the `EventSummary` in hand until `calendar.event` answers; its answer replaces
//! them and adds the attendees and the description. A line whose value is absent is left out.
//! Every provider string is escaped, the description split into lines first because `escape`
//! also escapes line breaks. The words are `rail calendar show`'s.

use rail_core::calendar::model::{EventStatus, Response, Role};
use rail_core::ops::{
    AttendeeInfo, BODY_REPLY_BYTES, CalendarInfo, EventDetail, EventSummary, EventWhen, Untrusted,
    WriteKind, WriteMark, WriteState, respond_refusal,
};

use super::place::days_of;
use crate::tui::clock::Clock;
use crate::tui::text::{escape, expand_tabs, fit};

/// A date in the when line: `Wed 8 Oct 2025`.
pub(in crate::tui::screens) const DATE: &str = "%a %-d %b %Y";
/// What an empty summary reads, as in `rail calendar show` (mail's drafts write `(no subject)`).
pub(in crate::tui::screens) const NO_TITLE: &str = "(no title)";
/// An attendee line's answer column: `needs reply`, the longest word.
const WORD_COLS: usize = 11;
/// The attendee counts' order.
const COUNT_ORDER: [Response; 6] = [
    Response::Organizer,
    Response::Accepted,
    Response::Tentative,
    Response::Declined,
    Response::NeedsAction,
    Response::None,
];
const BYTES_PER_KIB: usize = 1_024;
const READING: &str = "Reading the attendees and description…";
const NOT_READ: &str = "Could not read the attendees and description.";

/// One line of the details, escaped, and whether it is drawn `muted`.
pub(super) struct DetailLine {
    pub(super) text: String,
    pub(super) muted: bool,
}

impl DetailLine {
    fn plain(text: String) -> Self {
        Self { text, muted: false }
    }

    pub(super) fn muted(text: &str) -> Self {
        Self {
            text: text.to_string(),
            muted: true,
        }
    }
}

/// Where the chosen event's `calendar.event` read stands.
#[derive(Clone, Copy)]
pub(super) enum Read<'a> {
    /// Not asked for: no read goes out while the daemon is away, and nothing says one is out.
    NotAsked,
    /// Asked for, not answered yet.
    Pending,
    /// The last read failed, and none answered before it.
    Failed,
    Held(&'a EventDetail),
}

/// What the details are made from.
pub(super) struct Source<'a> {
    /// The chosen event as the range read gave it.
    pub(super) event: &'a EventSummary,
    pub(super) read: Read<'a>,
    /// The event's calendar, when `calendar.list` gave it.
    pub(super) calendar: Option<&'a CalendarInfo>,
    pub(super) clock: &'a Clock,
    /// The columns a line is drawn in: the join link is cut to them.
    pub(super) cols: usize,
    /// The key that answers an invitation, as the keys in force name it: `needs reply` says it.
    pub(super) answer_key: String,
}

/// The details' lines: the summary lines, then a note while the read is out or after it
/// failed, or the attendees and the description once it answered.
pub(super) fn detail_lines(source: &Source<'_>) -> Vec<DetailLine> {
    let event = match source.read {
        Read::Held(detail) => &detail.event,
        Read::NotAsked | Read::Pending | Read::Failed => source.event,
    };
    let mut lines = summary_lines(event, source);
    match source.read {
        Read::NotAsked => {}
        Read::Pending => lines.push(DetailLine::muted(READING)),
        Read::Failed => lines.push(DetailLine::muted(NOT_READ)),
        Read::Held(detail) => {
            lines.extend(attendee_lines(detail));
            lines.extend(body_lines(detail));
        }
    }
    lines
}

/// An event's summary, escaped; `(no title)` when it is empty.
pub(super) fn title(summary: &Untrusted<String>) -> String {
    present(Some(summary)).map_or_else(|| NO_TITLE.to_string(), escape)
}

/// The lines an `EventSummary` gives, in the order the details show them: a new event's muted
/// mark follows the answer line's place.
fn summary_lines(event: &EventSummary, source: &Source<'_>) -> Vec<DetailLine> {
    let cancelled = event.status == EventStatus::Cancelled;
    let calendar = source.calendar.map(calendar_line);
    let join =
        (event.join_url.as_ref()).map(|url| fit(&format!("Join: {}", url.get()), source.cols));
    let plain = [
        Some(title(&event.summary)),
        cancelled.then(|| "Cancelled.".to_string()),
        when_line(event, source.clock),
        calendar,
        present(event.location.as_ref()).map(|at| format!("Where: {}", escape(at))),
        organizer_line(event),
        answer_line(event, &source.answer_key),
    ];
    let lines = plain.into_iter().flatten().map(DetailLine::plain);
    let mark = create_mark(event).map(DetailLine::muted);
    lines
        .chain(mark)
        .chain(join.map(DetailLine::plain))
        .collect()
}

/// `New event: queued` or `sending` while the event is a new one on its way; nothing once
/// sent. A failed new event is not drawn at all.
fn create_mark(event: &EventSummary) -> Option<&'static str> {
    let write = (event.write.as_ref()).filter(|write| write.kind == WriteKind::Create)?;
    match write.state {
        WriteState::Queued => Some("New event: queued"),
        WriteState::Sending => Some("New event: sending"),
        WriteState::Sent | WriteState::Failed => None,
    }
}

/// `Calendar: name (account)`, both escaped.
pub(super) fn calendar_line(calendar: &CalendarInfo) -> String {
    let (name, account) = (escape(calendar.name.get()), escape(&calendar.account));
    format!("Calendar: {name} ({account})")
}

/// When `event` takes place, as `when_words` writes it.
pub(super) fn when_line(event: &EventSummary, clock: &Clock) -> Option<String> {
    when_words(&event.when, event.recurring, clock)
}

/// When, in the clock's zone: dates `%a %-d %b %Y` and times `hhmm`, joined by ` to `. A timed
/// event on one local day (an end at midnight closes the day before, as on the grid) shows its
/// date once; an all-day event's end date is shown inclusive. `, repeats` follows for an
/// occurrence of a recurring event. `None` for dates or times jiff cannot read.
pub(in crate::tui::screens) fn when_words(
    when: &EventWhen,
    recurring: bool,
    clock: &Clock,
) -> Option<String> {
    let (first, last) = days_of(when, clock.zone())?;
    let line = match when {
        EventWhen::Timed {
            starts_at, ends_at, ..
        } => {
            let (start, end) = (clock.zoned(*starts_at)?, clock.zoned(*ends_at)?);
            let (from, to) = (clock.hhmm(&start), clock.hhmm(&end));
            if first == last {
                format!("{}, {from} to {to}", first.strftime(DATE))
            } else {
                let (on, until) = (start.strftime(DATE), end.strftime(DATE));
                format!("{on}, {from} to {until}, {to}")
            }
        }
        EventWhen::AllDay { .. } if first == last => format!("{}, all day", first.strftime(DATE)),
        EventWhen::AllDay { .. } => {
            let (on, until) = (first.strftime(DATE), last.strftime(DATE));
            format!("{on} to {until}, all day")
        }
    };
    let repeats = if recurring { ", repeats" } else { "" };
    Some(format!("{line}{repeats}"))
}

/// `Organizer: you` when the account organizes it, else the organizer's name and address.
fn organizer_line(event: &EventSummary) -> Option<String> {
    if event.my_response == Response::Organizer {
        return Some("Organizer: you".to_string());
    }
    let organizer = event.organizer.as_ref()?;
    let address = escape(organizer.address.get());
    Some(match present(organizer.name.as_ref()) {
        Some(name) => format!("Organizer: {} <{address}>", escape(name)),
        None => format!("Organizer: {address}"),
    })
}

/// `Your answer: accepted`, followed by the mark of an answer not sent yet, or, for `needs
/// reply` with no mark on an event `y` can answer, by the key that answers. Left out for the
/// organizer's own event and when there is nothing to answer.
fn answer_line(event: &EventSummary, key: &str) -> Option<String> {
    let response = event.my_response;
    if matches!(response, Response::None | Response::Organizer) {
        return None;
    }
    let word = word(response);
    let answerable = respond_refusal(event, false).is_none();
    let line = match (event.write.as_ref().and_then(respond_mark), response) {
        (Some(mark), _) => format!("Your answer: {word} ({mark})"),
        (None, Response::NeedsAction) if answerable => {
            format!("Your answer: {word} ({key} answers)")
        }
        (None, _) => format!("Your answer: {word}"),
    };
    Some(line)
}

/// The mark of the event's newest change when it is an answer still to be sent.
fn respond_mark(write: &WriteMark) -> Option<&'static str> {
    if write.kind != WriteKind::Respond {
        return None;
    }
    match write.state {
        WriteState::Queued => Some("queued"),
        WriteState::Sending => Some("sending"),
        WriteState::Failed => Some("not sent, see :errors"),
        WriteState::Sent => None,
    }
}

/// An answer's word, as `rail calendar show` writes it; an attendee's `none` is `no answer`.
pub(super) fn word(response: Response) -> &'static str {
    match response {
        Response::None => "no answer",
        Response::Organizer => "organizer",
        Response::NeedsAction => "needs reply",
        Response::Accepted => "accepted",
        Response::Tentative => "tentative",
        Response::Declined => "declined",
    }
}

/// `Attendees: N (…)`, its counts in `COUNT_ORDER` without zeros; one line per attendee in the
/// daemon's order; and, when the reply left some out, a muted line saying how many. N and the
/// counts cover the attendees received.
fn attendee_lines(detail: &EventDetail) -> Vec<DetailLine> {
    let (attendees, left_out) = (&detail.attendees, detail.attendees_left_out);
    if attendees.is_empty() && left_out == 0 {
        return Vec::new();
    }
    let mut lines = vec![DetailLine::plain(count_line(attendees))];
    lines.extend(attendees.iter().map(attendee_line).map(DetailLine::plain));
    if left_out > 0 {
        let noun = if left_out == 1 {
            "attendee"
        } else {
            "attendees"
        };
        let text = format!("and {left_out} more {noun} Rail does not show");
        lines.push(DetailLine::muted(&text));
    }
    lines
}

fn count_line(attendees: &[AttendeeInfo]) -> String {
    let counts: Vec<String> = (COUNT_ORDER.iter())
        .filter_map(|&response| {
            let answered = attendees
                .iter()
                .filter(|attendee| attendee.response == response);
            let count = answered.count();
            (count > 0).then(|| format!("{count} {}", word(response)))
        })
        .collect();
    let total = attendees.len();
    if counts.is_empty() {
        format!("Attendees: {total}")
    } else {
        format!("Attendees: {total} ({})", counts.join(", "))
    }
}

/// The answer padded to `WORD_COLS`, then the name or else the address, and the role when it
/// is not `required`.
fn attendee_line(attendee: &AttendeeInfo) -> String {
    let who =
        present(attendee.name.as_ref()).map_or_else(|| escape(attendee.address.get()), escape);
    let role = match attendee.role {
        Role::Required => "",
        Role::Optional => " (optional)",
        Role::Resource => " (resource)",
    };
    format!("{:<WORD_COLS$} {who}{role}", word(attendee.response))
}

/// A blank line, then the description line by line, tabs expanded and escaped; then, when the
/// reply cut it, a muted line saying so.
fn body_lines(detail: &EventDetail) -> Vec<DetailLine> {
    let body = detail.body.as_ref().map_or("", |body| body.get().as_str());
    if body.is_empty() && !detail.body_cut {
        return Vec::new();
    }
    let mut lines = vec![DetailLine::plain(String::new())];
    lines.extend(
        body.lines()
            .map(|line| DetailLine::plain(escape(&expand_tabs(line)))),
    );
    if detail.body_cut {
        let kib = BODY_REPLY_BYTES / BYTES_PER_KIB;
        let text = format!("(the description goes on; Rail shows the first {kib} KiB)");
        lines.push(DetailLine::muted(&text));
    }
    lines
}

/// A provider field's text, unless it is absent or blank.
fn present(text: Option<&Untrusted<String>>) -> Option<&str> {
    let text = text.map(|text| text.get().as_str())?;
    (!text.trim().is_empty()).then_some(text)
}
