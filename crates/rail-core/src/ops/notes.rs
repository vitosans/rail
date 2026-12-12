//! Notes: private text the user writes for a day or for one event occurrence. They live in
//! Rail's database and are never sent to Google or Microsoft. `calendar.notes` lists a span's
//! notes by their first lines, `calendar.note` reads one whole, and `calendar.note.set` writes
//! or removes one.
//!
//! A note's text is the user's own and private: no type that carries it derives `Debug`, and
//! their own prints ids, kinds, lengths and digests. An event's title is provider text, so it
//! is `Untrusted` and cut to one line (`cut_line`).

use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::calendar::{EventSpan, checked_span, parse_date};
use super::{OpError, Untrusted};
use crate::calendar::event::no_fields;

/// The most bytes a note holds, after `normalize`. Even written as JSON escapes, six bytes for
/// each control character, the largest note fits one frame with room to spare.
pub const MAX_NOTE_BYTES: usize = 64 * 1024;
/// The most characters of a note's first line a list of notes carries.
pub const NOTE_LINE_CHARS: usize = 120;
/// The refusal of a note longer than `MAX_NOTE_BYTES`.
pub const NOTE_TOO_LARGE: &str = "A note is at most 64 KiB.";
/// The refusal of a note on an event that is not sent yet, which has no provider id to link to.
pub const NOT_SENT_YET: &str = "This event is not sent yet, so it cannot have a note.";
/// The refusal of a day that is not a date written `YYYY-MM-DD` in the years 1 to 9999.
const NOT_A_DAY: &str = "the day is not a date written YYYY-MM-DD";
/// The first year a day note may name.
const FIRST_YEAR: i16 = 1;
/// U+FEFF, which some editors write at the start of a file.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// `calendar.notes`: the notes of a span of local days, by their first lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarNotesRequest {
    /// The first day, `YYYY-MM-DD`, in `time_zone`.
    pub from: String,
    /// The day after the last, `YYYY-MM-DD`: it is not read. At most `MAX_EVENT_DAYS` after
    /// `from`.
    pub to: String,
    /// The IANA name of the zone the days are in, such as `America/Los_Angeles`.
    pub time_zone: String,
}

/// The answer to `calendar.notes`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotesReply {
    /// The span's day notes, by day.
    pub days: Vec<DayNoteLine>,
    /// The span's event notes: by first local day, all-day before timed, then the start, then
    /// the note id.
    pub events: Vec<EventNoteLine>,
    /// More notes fall in the span than the reply's byte budget holds; each list holds the
    /// earliest.
    pub truncated: bool,
}

/// A day's note, by its first line.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DayNoteLine {
    /// `YYYY-MM-DD`.
    pub day: String,
    /// The note's first line that is not blank, cut to `NOTE_LINE_CHARS` characters.
    pub first_line: String,
    /// The line was cut, or more lines follow it.
    pub more: bool,
}

/// An event's note, by its first line.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventNoteLine {
    /// The note's own id, which `NoteTarget::Note` names.
    pub note_id: i64,
    /// The event's id (`EventSummary::id`) when the event is readable now; `None` for a kept
    /// note, whose event is not.
    pub event_id: Option<i64>,
    /// The account's name, as the store has it.
    pub account: String,
    /// The event's title when the note last saw it, cut to `MAX_LINE_CHARS`.
    pub summary: Untrusted<String>,
    /// When the event starts, as the note last saw it.
    pub when: NoteWhen,
    /// The note's first line that is not blank, cut to `NOTE_LINE_CHARS` characters.
    pub first_line: String,
    /// The line was cut, or more lines follow it.
    pub more: bool,
}

/// When a noted event starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteWhen {
    /// At `starts_at`, Unix seconds.
    Timed { starts_at: i64 },
    /// All day, from `start_date` (`YYYY-MM-DD`).
    AllDay { start_date: String },
}

/// `calendar.note`: one note, whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarNoteRequest {
    /// Which note.
    pub target: NoteTarget,
}

/// The answer to `calendar.note`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteReply {
    /// `None` when there is no such note.
    pub note: Option<NoteBody>,
}

/// One note, whole.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteBody {
    /// The note as stored, already through `normalize`.
    pub text: String,
    /// `digest(text)`: the base (`NoteBase::Digest`) of a change written from this read.
    pub digest: String,
    /// When the note was last written, Unix seconds.
    pub updated_at: i64,
    /// An event note's own id; `None` for a day note.
    pub note_id: Option<i64>,
    /// An event note's title of its event, as the note last saw it, cut to `MAX_LINE_CHARS`;
    /// `None` for a day note.
    pub summary: Option<Untrusted<String>>,
}

/// `calendar.note.set`: write a note, or remove it with a text that is empty.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteSetRequest {
    /// Which note.
    pub target: NoteTarget,
    /// The new text, at most `MAX_NOTE_BYTES` after `normalize`. Empty after it removes the
    /// note.
    pub text: String,
    /// The note the text was written from. A note that changed since answers `Stale`.
    pub base: NoteBase,
}

/// The answer to `calendar.note.set`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteSetReply {
    /// What the write did.
    pub outcome: NoteSetOutcome,
}

/// What `calendar.note.set` did.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteSetOutcome {
    /// The note holds the text, written now or already equal to it; `digest` is its digest.
    Saved { digest: String },
    /// There is no note: removed now, or there was none.
    Removed,
    /// The note changed since the base, so nothing was written. `current` is the note now;
    /// `None` when it was removed meanwhile.
    Stale { current: Option<NoteBody> },
}

/// Which note a request names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NoteTarget {
    /// The note of `day` (`YYYY-MM-DD`, from 0001-01-01 to 9999-12-31), the same day on every
    /// calendar.
    Day { day: String },
    /// The note of the event `id` (`EventSummary::id`), which must be readable now.
    Event { id: i64 },
    /// The event note `id` (`EventNoteLine::note_id`), whatever its event's state. A write
    /// never creates one.
    Note { id: i64 },
}

/// The note a new text was written from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NoteBase {
    // No note. Read through `no_fields`: serde reads a tagged unit variant without checking
    // for stray keys. Plain comments, so the schema keeps no description here.
    #[serde(deserialize_with = "no_fields")]
    Empty,
    /// The note whose digest is `digest` (`NoteBody::digest`).
    Digest { digest: String },
    // Whatever is stored, which the text replaces. Read through `no_fields`.
    #[serde(deserialize_with = "no_fields")]
    Any,
}

impl CalendarNotesRequest {
    /// The span, checked as `calendar.events` checks its own, in the same words.
    ///
    /// # Errors
    /// `InvalidInput`, saying which check failed.
    pub fn checked(&self) -> Result<EventSpan, OpError> {
        checked_span(&self.from, &self.to, &self.time_zone)
    }
}

impl NoteTarget {
    /// The checks that need no store: a day written `YYYY-MM-DD` in the years 1 to 9999, and an
    /// event that is sent (an id of zero or more).
    ///
    /// # Errors
    /// `InvalidInput`, in words that never quote the request.
    pub fn checked(&self) -> Result<(), OpError> {
        match self {
            Self::Day { day } => checked_day(day),
            Self::Event { id } if *id < 0 => Err(OpError::invalid_input(NOT_SENT_YET)),
            Self::Event { .. } | Self::Note { .. } => Ok(()),
        }
    }
}

/// A day as `parse_date` reads one, in year 1 or later: jiff also knows year 0.
fn checked_day(day: &str) -> Result<(), OpError> {
    match parse_date(day, "the day") {
        Ok(date) if date.year() >= FIRST_YEAR => Ok(()),
        _ => Err(OpError::invalid_input(NOT_A_DAY)),
    }
}

/// The refusal of a note id that names no note.
#[must_use]
pub fn no_note(id: i64) -> OpError {
    OpError::not_found(format!("no note k{id}"))
}

/// `text` as Rail stores, digests and compares a note: one leading byte-order mark dropped,
/// CRLF and then a lone CR turned into LF, and whitespace trimmed from the end. Leading spaces
/// and blank lines inside are kept.
#[must_use]
pub fn normalize(text: &str) -> String {
    let text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
    let lines = text.replace("\r\n", "\n").replace('\r', "\n");
    lines.trim_end().to_string()
}

/// `normalize(text)`, refused when it is longer than `MAX_NOTE_BYTES`.
///
/// # Errors
/// `InvalidInput` `NOTE_TOO_LARGE`.
pub fn note_text(text: &str) -> Result<String, OpError> {
    let text = normalize(text);
    if text.len() > MAX_NOTE_BYTES {
        return Err(OpError::invalid_input(NOTE_TOO_LARGE));
    }
    Ok(text)
}

/// The lowercase hex SHA-256 of `text`'s UTF-8 bytes.
#[must_use]
pub fn digest(text: &str) -> String {
    let bytes = Sha256::digest(text.as_bytes());
    bytes.iter().fold(String::new(), |mut hex, byte| {
        // Writing into a `String` cannot fail.
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

/// The first line of `text` that is not blank, trimmed at both ends and cut to
/// `NOTE_LINE_CHARS` characters with no ellipsis; and whether more follows: the line was cut,
/// or a later line is not blank.
#[must_use]
pub fn note_line(text: &str) -> (String, bool) {
    let mut lines = text
        .lines()
        .map(str::trim)
        .skip_while(|line| line.is_empty());
    let Some(first) = lines.next() else {
        return (String::new(), false);
    };
    let cut = first.chars().nth(NOTE_LINE_CHARS).is_some();
    let line = first.chars().take(NOTE_LINE_CHARS).collect();
    (line, cut || lines.any(|line| !line.is_empty()))
}
