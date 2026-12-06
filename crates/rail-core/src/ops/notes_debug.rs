//! `Debug` for the note types that carry a note's text, an event's title or an account's name:
//! ids, kinds, times, lengths and digests only, never the text itself.

use std::fmt;

use super::Untrusted;
use super::notes::{
    DayNoteLine, EventNoteLine, NoteBody, NoteReply, NoteSetOutcome, NoteSetReply, NoteSetRequest,
    NotesReply,
};

/// The byte length of an optional field, for `Debug`: never its text.
fn length(text: Option<&Untrusted<String>>) -> Option<usize> {
    text.map(|text| text.get().len())
}

impl fmt::Debug for NotesReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotesReply")
            .field("days", &self.days)
            .field("events", &self.events)
            .field("truncated", &self.truncated)
            .finish()
    }
}

impl fmt::Debug for DayNoteLine {
    /// The day, a date and no text, and the line's length.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DayNoteLine")
            .field("day", &self.day)
            .field("first_line_len", &self.first_line.len())
            .field("more", &self.more)
            .finish()
    }
}

impl fmt::Debug for EventNoteLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventNoteLine")
            .field("note_id", &self.note_id)
            .field("event_id", &self.event_id)
            .field("account_len", &self.account.len())
            .field("summary_len", &self.summary.get().len())
            .field("when", &self.when)
            .field("first_line_len", &self.first_line.len())
            .field("more", &self.more)
            .finish()
    }
}

impl fmt::Debug for NoteReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteReply")
            .field("note", &self.note)
            .finish()
    }
}

impl fmt::Debug for NoteBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteBody")
            .field("text_len", &self.text.len())
            .field("digest", &self.digest)
            .field("updated_at", &self.updated_at)
            .field("note_id", &self.note_id)
            .field("summary_len", &length(self.summary.as_ref()))
            .finish()
    }
}

impl fmt::Debug for NoteSetRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteSetRequest")
            .field("target", &self.target)
            .field("text_len", &self.text.len())
            .field("base", &self.base)
            .finish()
    }
}

impl fmt::Debug for NoteSetReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteSetReply")
            .field("outcome", &self.outcome)
            .finish()
    }
}

impl fmt::Debug for NoteSetOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Saved { digest } => f.debug_struct("Saved").field("digest", digest).finish(),
            Self::Removed => f.write_str("Removed"),
            Self::Stale { current } => f.debug_struct("Stale").field("current", current).finish(),
        }
    }
}
