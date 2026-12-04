//! A meeting invitation's iCalendar object (RFC 5545), read for what Rail keeps of it: METHOD,
//! and from the first VEVENT its UID, SEQUENCE, RECURRENCE-ID, start and end, SUMMARY,
//! ORGANIZER, the ATTENDEE addresses and whether it repeats. Properties of other components
//! (VTIMEZONE, VALARM, a second VEVENT) are not read, nor is VTIMEZONE's offset table: a start in
//! a zone jiff does not know keeps its wall clock and zone name as text.
//!
//! The object is the sender's text. It is capped before it is read, and a value outside its
//! rule, a line of the event Rail cannot split, or an END that names another component than the
//! one open before the event has ended, drops the invitation rather than keeping part of it.
//! Only the first VCALENDAR is read. Only an ATTENDEE that is not one plain address is skipped
//! on its own, and a property given twice keeps its first value.

mod time;

use jiff::Timestamp;

use super::invitation::{InvitationFacts, InviteMethod, invitation_summary, invited_address};
use time::{Moment, moment, recurrence_id, starts};

/// The largest object Rail reads.
pub(crate) const MAX_ICS_BYTES: usize = 256 * 1024;
/// The most content lines (after unfolding) Rail reads.
pub(crate) const MAX_ICS_LINES: usize = 5_000;
/// The most ATTENDEE properties Rail reads; later ones are left unread.
pub(crate) const MAX_ATTENDEES: usize = 500;
/// The longest UID Rail keeps.
pub(crate) const MAX_UID_BYTES: usize = 1_024;
/// The longest zone name Rail keeps.
pub(crate) const MAX_TZID_BYTES: usize = 255;
/// The longest summary Rail keeps.
pub(crate) const MAX_SUMMARY_CHARS: usize = 500;

/// The scheme of an ORGANIZER or ATTENDEE address, in any case.
const MAILTO: &str = "mailto:";

/// What the invitation in `text` says; `None` for anything Rail does not keep: an object over
/// a cap, a METHOD other than REQUEST or CANCEL, no whole VEVENT, or a value outside its rule.
pub(crate) fn parse(text: &str) -> Option<InvitationFacts> {
    if text.len() > MAX_ICS_BYTES {
        return None;
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = Reader::default();
    for line in unfold(text)? {
        reader.read(&line)?;
    }
    reader.finish()
}

/// The instant a RECURRENCE-ID kept by `parse` names: a UTC time, or a time in a zone jiff
/// knows. `None` for a date, a time in no zone or in a zone jiff does not know, and anything
/// that is not a kept RECURRENCE-ID.
pub(crate) fn occurrence_start(written: &str) -> Option<Timestamp> {
    let line = format!("RECURRENCE-ID{written}");
    match moment(&Line::split(&line)?)? {
        Moment::At(at) => Some(at),
        Moment::Day(_) | Moment::Wall { .. } => None,
    }
}

/// The content lines of `text`: line ends CRLF or LF, a line starting with a space or a tab
/// continuing the one before. `None` past `MAX_ICS_LINES`.
fn unfold(text: &str) -> Option<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix([' ', '\t']) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
        } else if !raw.is_empty() {
            if lines.len() == MAX_ICS_LINES {
                return None;
            }
            lines.push(raw.to_string());
        }
    }
    Some(lines)
}

/// One content line: `NAME;PARAM=value;...:value`.
struct Line<'a> {
    name: String,
    params: Vec<(&'a str, &'a str)>,
    value: &'a str,
}

impl<'a> Line<'a> {
    /// `text` split at its first `:` outside a quoted parameter value; `None` without one.
    fn split(text: &'a str) -> Option<Self> {
        let mut quoted = false;
        let colon = text.bytes().position(|b| {
            quoted ^= b == b'"';
            b == b':' && !quoted
        })?;
        let mut parts = split_unquoted(&text[..colon], b';').into_iter();
        let name = parts.next().filter(|name| !name.is_empty())?;
        Some(Self {
            name: name.to_ascii_uppercase(),
            params: parts.filter_map(|param| param.split_once('=')).collect(),
            value: &text[colon + 1..],
        })
    }

    /// The parameter `name`'s value, without the quotes around it.
    fn param(&self, name: &str) -> Option<&'a str> {
        let (_, value) = self
            .params
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        Some(
            value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value),
        )
    }
}

/// `text` split at each `separator` outside double quotes.
fn split_unquoted(text: &str, separator: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut quoted, mut start) = (false, 0);
    for (i, b) in text.bytes().enumerate() {
        if b == b'"' {
            quoted = !quoted;
        } else if b == separator && !quoted {
            parts.push(&text[start..i]);
            start = i + 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Where in the object a line is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Component {
    Calendar,
    /// The first VEVENT.
    Event,
    /// Any other component: VTIMEZONE, VALARM, a second VEVENT.
    Other,
}

/// What the first VEVENT said, as it is read.
#[derive(Default)]
struct Event {
    /// The properties already read, each kept with its first value.
    seen: Vec<&'static str>,
    uid: Option<String>,
    sequence: i32,
    recurrence_id: Option<String>,
    recurring: bool,
    organizer: Option<String>,
    attendees: Vec<String>,
    /// ATTENDEE properties read so far, good or not.
    scanned: usize,
    summary: Option<String>,
    start: Option<Moment>,
    end: Option<Moment>,
    /// Its END was read.
    ended: bool,
}

/// A component begun and not yet ended.
struct Open {
    component: Component,
    /// The name its BEGIN gave, which its END must give.
    name: String,
}

#[derive(Default)]
struct Reader {
    stack: Vec<Open>,
    method: Option<InviteMethod>,
    method_seen: bool,
    event: Option<Event>,
    /// The first VCALENDAR has ended: nothing after it is read.
    closed: bool,
}

impl Reader {
    /// Take in one content line; `None` drops the invitation.
    fn read(&mut self, text: &str) -> Option<()> {
        if self.closed {
            return Some(());
        }
        let top = self.stack.last().map(|open| open.component);
        let Some(line) = Line::split(text) else {
            // A line of the event that does not split could be any of its properties.
            return (top != Some(Component::Event)).then_some(());
        };
        match line.name.as_str() {
            "BEGIN" => self.begin(line.value),
            "END" => return self.end(line.value),
            _ if top == Some(Component::Calendar) => return self.calendar(&line),
            _ if top == Some(Component::Event) => return self.event.as_mut()?.read(&line),
            _ => {}
        }
        Some(())
    }

    fn begin(&mut self, value: &str) {
        let at_top = self.stack.is_empty();
        let in_calendar =
            matches!(self.stack.as_slice(), [open] if open.component == Component::Calendar);
        let component = if at_top && value.eq_ignore_ascii_case("VCALENDAR") {
            Component::Calendar
        } else if in_calendar && self.event.is_none() && value.eq_ignore_ascii_case("VEVENT") {
            self.event = Some(Event::default());
            Component::Event
        } else {
            Component::Other
        };
        self.stack.push(Open {
            component,
            name: value.to_string(),
        });
    }

    /// Close the component `value` names; `None` drops the invitation when that is not the one
    /// open and the event has not ended. Once it has, such an END is passed over.
    fn end(&mut self, value: &str) -> Option<()> {
        let names_open = self
            .stack
            .last()
            .is_some_and(|open| open.name.eq_ignore_ascii_case(value));
        if !names_open {
            return self
                .event
                .as_ref()
                .is_some_and(|event| event.ended)
                .then_some(());
        }
        match self.stack.pop().map(|open| open.component) {
            Some(Component::Event) => {
                if let Some(event) = self.event.as_mut() {
                    event.ended = true;
                }
            }
            Some(Component::Calendar) => self.closed = true,
            _ => {}
        }
        Some(())
    }

    /// A property of the calendar itself: only METHOD is read.
    fn calendar(&mut self, line: &Line) -> Option<()> {
        if line.name != "METHOD" || self.method_seen {
            return Some(());
        }
        self.method_seen = true;
        let method = if line.value.eq_ignore_ascii_case("REQUEST") {
            InviteMethod::Request
        } else if line.value.eq_ignore_ascii_case("CANCEL") {
            InviteMethod::Cancel
        } else {
            return None;
        };
        self.method = Some(method);
        Some(())
    }

    fn finish(self) -> Option<InvitationFacts> {
        let method = self.method?;
        let event = self.event.filter(|event| event.ended)?;
        Some(InvitationFacts {
            ical_uid: Some(event.uid?),
            sequence: event.sequence,
            recurrence_id: event.recurrence_id,
            recurring: event.recurring,
            organizer: event.organizer,
            attendees: event.attendees,
            summary: event.summary,
            starts: starts(event.start, event.end.as_ref()),
            ..InvitationFacts::new(method)
        })
    }
}

impl Event {
    /// Whether `name` is read for the first time (and is now seen).
    fn first(&mut self, name: &'static str) -> bool {
        let new = !self.seen.contains(&name);
        if new {
            self.seen.push(name);
        }
        new
    }

    /// Take in one property of the event; `None` drops the invitation.
    fn read(&mut self, line: &Line) -> Option<()> {
        if line.name == "ATTENDEE" {
            self.attendee(line.value);
            return Some(());
        }
        let Some(name) = KEPT.iter().copied().find(|name| *name == line.name) else {
            return Some(());
        };
        if !self.first(name) {
            return Some(());
        }
        match name {
            "UID" => self.uid = Some(uid(line.value)?),
            "SEQUENCE" => self.sequence = line.value.parse().ok().filter(|n| *n >= 0)?,
            "RECURRENCE-ID" => self.recurrence_id = Some(recurrence_id(line)?),
            "RRULE" => self.recurring = true,
            "DTSTART" => self.start = moment(line),
            "DTEND" => self.end = moment(line),
            "SUMMARY" => self.summary = invitation_summary(&unescape(line.value)),
            "ORGANIZER" => self.organizer = Some(calendar_address(line.value)?),
            _ => {}
        }
        Some(())
    }

    fn attendee(&mut self, value: &str) {
        if self.scanned == MAX_ATTENDEES {
            return;
        }
        self.scanned += 1;
        if let Some(address) = calendar_address(value) {
            self.attendees.push(address);
        }
    }
}

/// The event's properties Rail reads once each.
const KEPT: [&str; 8] = [
    "UID",
    "SEQUENCE",
    "RECURRENCE-ID",
    "RRULE",
    "DTSTART",
    "DTEND",
    "SUMMARY",
    "ORGANIZER",
];

/// A TEXT value with RFC 5545's escapes undone: `\\` `\;` `\,` `\n` `\N`. Any other backslash
/// is kept as it is.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(escaped @ ('\\' | ';' | ',')) => out.push(escaped),
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    out
}

/// A UID: 1 to `MAX_UID_BYTES` bytes, no control character.
fn uid(value: &str) -> Option<String> {
    let uid = unescape(value);
    let kept = !uid.is_empty() && uid.len() <= MAX_UID_BYTES && !uid.chars().any(char::is_control);
    kept.then_some(uid)
}

/// `mailto:` (in any case) and one plain address, lower-cased.
fn calendar_address(value: &str) -> Option<String> {
    let scheme = value.get(..MAILTO.len())?;
    if !scheme.eq_ignore_ascii_case(MAILTO) {
        return None;
    }
    invited_address(&value[MAILTO.len()..])
}
