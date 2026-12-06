//! The event file: an event written as a short file of headers, a blank line and its
//! description, the way mail is written. Rail renders the file from the event a read gave,
//! reads back what the user saved, and keeps only the fields the user changed. Nothing here
//! logs the file: it holds the user's own text and the provider's.

pub mod changes;
pub mod disk;
#[cfg(test)]
mod disk_tests;
#[cfg(test)]
mod edit_tests;
mod guests;
#[cfg(test)]
mod guests_tests;
#[cfg(test)]
mod reopen_tests;
pub mod summary;
#[cfg(test)]
mod summary_tests;
pub mod template;
#[cfg(test)]
mod template_tests;
#[cfg(test)]
mod tests;
mod values;
#[cfg(test)]
mod values_tests;

use rail_core::calendar::event_rules::{LINK_KEPT, MIXED_TIMES, NO_REPEAT_CHANGE, SERIES_TIMES};
use rail_core::config::AccountKind;
use rail_core::ops::{EventChanges, EventDetail, MeetingKind, Repeat, plain_description};

pub use values::FileTime;

use crate::tui::screens::compose::file::{
    header_fields, one_line, plain_line_ends, split_addresses,
};

/// What a save that changed nothing says.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the calendar's edit flow opens edit files through it"
    )
)]
pub const UNCHANGED: &str = "No changes, so nothing was saved.";
/// A new event's file without a Start or an End.
const NEEDS_TIMES: &str = "An event needs a Start and an End.";
const START_FORM: &str =
    "Start is not a date and time written YYYY-MM-DD HH:MM, or a date written YYYY-MM-DD.";
const END_FORM: &str =
    "End is not a date and time written YYYY-MM-DD HH:MM, or a date written YYYY-MM-DD.";
/// Days in the file's form that Rail cannot hold, such as a last day with no day after it.
const DAYS_OUT_OF_RANGE: &str = "The days are outside the range of dates Rail handles.";
const MEETING_FORM: &str = "Meeting is no, meet or teams.";
const REPEAT_FORM: &str = "Repeat is no, daily, weekdays, weekly, every 2 weeks, monthly or \
    yearly, optionally followed by until YYYY-MM-DD or N times.";

/// A header of the event file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Header {
    Title,
    Start,
    End,
    Where,
    Guests,
    Optional,
    Meeting,
    Repeat,
}

/// The headers in the order Rail writes them.
const HEADERS: [Header; 8] = [
    Header::Title,
    Header::Start,
    Header::End,
    Header::Where,
    Header::Guests,
    Header::Optional,
    Header::Meeting,
    Header::Repeat,
];

impl Header {
    fn name(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Start => "Start",
            Self::End => "End",
            Self::Where => "Where",
            Self::Guests => "Guests",
            Self::Optional => "Optional",
            Self::Meeting => "Meeting",
            Self::Repeat => "Repeat",
        }
    }

    /// The header called `name`, ASCII case ignored.
    fn named(name: &str) -> Option<Self> {
        HEADERS
            .into_iter()
            .find(|header| header.name().eq_ignore_ascii_case(name))
    }

    /// The words refusing this header in a file of `mode`, for an event with a meeting link when
    /// `has_link`: times in a series, a repeat in an edit, a meeting beside a link.
    fn refusal(self, mode: FileMode, has_link: bool) -> Option<&'static str> {
        match self {
            Self::Start | Self::End if mode == FileMode::EditSeries => Some(SERIES_TIMES),
            Self::Repeat if mode != FileMode::Create => Some(NO_REPEAT_CHANGE),
            Self::Meeting if has_link => Some(LINK_KEPT),
            _ => None,
        }
    }
}

/// Which file Rail writes: a new event, one event or occurrence, or a whole series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileMode {
    Create,
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "unused until the edit flow calls it, though Rust 1.90 counts it as used"
        )
    )]
    EditOne,
    EditSeries,
}

/// What the file is written and read for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContext {
    pub mode: FileMode,
    /// The IANA zone the file's times are written and read in.
    pub zone: String,
    /// The account's address, left out of the guest lists.
    pub own_address: String,
    /// The calendar can make a meeting link.
    pub offer_meeting: bool,
    /// The account's provider, for the words that send a change elsewhere.
    pub provider: AccountKind,
}

/// Why a saved file cannot be used: `line` (from 1) for a header written wrong, none for a
/// value a rule refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileError {
    pub line: Option<usize>,
    pub message: String,
}

/// What a saved edit file changes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "unused until the edit flow calls it, though Rust 1.90 counts it as used"
    )
)]
pub enum Outcome {
    Unchanged,
    Changed(Box<EventChanges>),
}

/// A saved file's headers in their own forms, before any rule on their values. A header the
/// file leaves out is `None`; the meeting and the repeat are `None` for `no` too.
#[derive(Default, PartialEq, Eq)]
pub struct ParsedFile {
    pub title: Option<String>,
    pub start: Option<FileTime>,
    pub end: Option<FileTime>,
    pub place: Option<String>,
    /// The `Guests` entries as written.
    pub guests: Option<Vec<String>>,
    /// The `Optional` entries as written.
    pub optional: Option<Vec<String>>,
    pub meeting: Option<MeetingKind>,
    pub repeat: Option<Repeat>,
    /// Everything after the blank line, with plain line ends and its end trimmed.
    pub description: String,
}

impl FileError {
    fn at(line: usize, message: impl Into<String>) -> Self {
        Self {
            line: Some(line),
            message: message.into(),
        }
    }

    fn value(message: impl Into<String>) -> Self {
        Self {
            line: None,
            message: message.into(),
        }
    }
}

impl ParsedFile {
    /// Takes `value` as `header`'s, when it is in the header's form.
    fn read(&mut self, header: Header, value: &str) -> Result<(), &'static str> {
        match header {
            Header::Title => self.title = Some(value.to_string()),
            Header::Start => self.start = Some(values::file_time(value).ok_or(START_FORM)?),
            Header::End => self.end = Some(values::file_time(value).ok_or(END_FORM)?),
            Header::Where => self.place = Some(value.to_string()),
            Header::Guests => self.guests = Some(split_addresses(value)),
            Header::Optional => self.optional = Some(split_addresses(value)),
            Header::Meeting => self.meeting = values::meeting(value)?,
            Header::Repeat => self.repeat = values::repeat(value)?,
        }
        Ok(())
    }

    /// The file, when its Start and End are of one form, and a new event's are both there.
    fn checked(self, mode: FileMode) -> Result<Self, FileError> {
        match (self.start, self.end) {
            (Some(start), Some(end)) if start.is_day() != end.is_day() => {
                Err(FileError::value(MIXED_TIMES))
            }
            (None, _) | (_, None) if mode == FileMode::Create => Err(FileError::value(NEEDS_TIMES)),
            _ => Ok(self),
        }
    }
}

/// The file of `shown`, written for `ctx.mode` in `ctx.zone`.
#[must_use]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "unused until the edit flow calls it, though Rust 1.90 counts it as used"
    )
)]
pub fn render(shown: &EventDetail, ctx: &FileContext) -> String {
    render_with(shown, ctx, None)
}

/// The file of `shown`, its `Meeting` asking for `meeting` when the event has no link.
fn render_with(shown: &EventDetail, ctx: &FileContext, meeting: Option<MeetingKind>) -> String {
    let event = &shown.event;
    let mut lines = vec![line(Header::Title, &one_line(event.summary.get()))];
    let times = values::file_times(&event.when, &ctx.zone);
    if let Some((start, end)) = times.filter(|_| ctx.mode != FileMode::EditSeries) {
        lines.push(line(Header::Start, &start.to_string()));
        lines.push(line(Header::End, &end.to_string()));
    }
    let place = event.location.as_ref().map(|place| one_line(place.get()));
    lines.push(line(Header::Where, place.as_deref().unwrap_or_default()));
    let (guests, optional) = guests::guest_values(&shown.attendees, &ctx.own_address);
    lines.push(line(Header::Guests, &guests));
    lines.push(line(Header::Optional, &optional));
    let word = match meeting {
        Some(kind) => Some(values::meeting_word(kind)),
        None => ctx.offer_meeting.then_some(values::NO),
    };
    if let (None, Some(word)) = (&event.join_url, word) {
        lines.push(line(Header::Meeting, word));
    }
    let body = shown.body.as_ref().map(|body| plain_line_ends(body.get()));
    format!(
        "{}\n\n{}",
        lines.join("\n"),
        body.as_deref().unwrap_or_default()
    )
}

/// `Name: value`, or `Name:` for an empty value.
fn line(header: Header, value: &str) -> String {
    if value.is_empty() {
        format!("{}:", header.name())
    } else {
        format!("{}: {value}", header.name())
    }
}

/// `text`'s headers in their own forms, each checked against `ctx.mode` and against
/// `has_link` (the event has a meeting link).
///
/// # Errors
/// The first header written wrong, with its line, then a missing or mixed Start and End.
pub fn parse(text: &str, ctx: &FileContext, has_link: bool) -> Result<ParsedFile, FileError> {
    let (fields, body) =
        header_fields(text).map_err(|error| FileError::at(error.line, error.message))?;
    let mut file = ParsedFile {
        description: plain_description(&body),
        ..ParsedFile::default()
    };
    let mut seen = Vec::with_capacity(HEADERS.len());
    for field in &fields {
        let Some(header) = Header::named(&field.name) else {
            let unknown = format!("unknown header {:?}", field.name);
            return Err(FileError::at(field.line, unknown));
        };
        if seen.contains(&header) {
            let twice = format!("{} is given twice; keep one.", header.name());
            return Err(FileError::at(field.line, twice));
        }
        seen.push(header);
        if let Some(words) = header.refusal(ctx.mode, has_link) {
            return Err(FileError::at(field.line, words));
        }
        (file.read(header, &field.value)).map_err(|words| FileError::at(field.line, words))?;
    }
    file.checked(ctx.mode)
}
