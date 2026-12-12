//! What a saved event file comes to: nothing to send, a mistake, or the review printed before
//! the question with the request a yes sends; and what a queued save says. The file's text,
//! the draft and the changes never reach a log or a `Debug`.

use std::fs::File;
use std::io::{self, Read};

use rail_core::daemon::MAX_FRAME_BYTES;
use rail_core::ops::{
    CalendarCreateRequest, CalendarUpdateRequest, EventDetail, EventDraft, MAX_LINE_CHARS,
    OutboxId, RowToken, WriteScope, calendar_label, client_token,
};

use super::rsvp::queued_sentence;
use super::write::{added_line, file_message, titled};
use super::write_flow::{Daemon, Opened, Purpose, Save, Session};
use crate::cmd::account::escaped;
use crate::cmd::text::escape_field;
use crate::tui::event_file::changes::{changes, draft};
use crate::tui::event_file::summary::{
    ReviewRow, create_note, create_rows, update_notes, update_rows,
};
use crate::tui::event_file::{FileContext, Outcome, UNCHANGED};
use crate::tui::screens::compose::file::plain_line_ends;

/// A new event's file saved as it was first written.
const NOTHING_WRITTEN: &str = "Nothing written, so no event was added.";

/// What a saved file comes to.
pub(super) enum Saved {
    /// Nothing to send, in these words.
    Nothing(&'static str),
    /// A mistake to fix in the editor.
    Mistake(String),
    /// The file is gone, so nothing is left to save or edit, in these words.
    Gone(String),
    /// The review to print, the request a yes sends and the event's title after it.
    Review(String, Save, String),
}

impl<D: Daemon> Session<'_, D> {
    /// `opened`'s file read back: a new event's untouched text, or a change that changes
    /// nothing, sends nothing; else its first mistake, or its review.
    pub(super) fn saved(&self, opened: &Opened) -> Saved {
        let text = match File::open(opened.file.path()).and_then(read_capped) {
            Ok(Some(text)) => text,
            Ok(None) => return Saved::Mistake(too_long()),
            Err(error) => {
                let why = escaped(&error.to_string());
                let words = format!("could not read the event file back: {why}");
                return match error.kind() {
                    std::io::ErrorKind::NotFound => Saved::Gone(words),
                    _ => Saved::Mistake(words),
                };
            }
        };
        let context = &opened.context;
        match &opened.purpose {
            Purpose::Create { replaces, .. } if untouched(&text, &opened.first) => {
                Saved::Nothing(if replaces.is_some() {
                    UNCHANGED
                } else {
                    NOTHING_WRITTEN
                })
            }
            Purpose::Create { calendar, replaces } => match draft(&text, context) {
                Ok(draft) => {
                    let rows = create_rows(&calendar_label(calendar), &draft, &context.zone);
                    let note = create_note(&draft, &context.own_address);
                    let (review, title) = (printed(rows, note.into_iter()), draft.title.clone());
                    let request = self.create_request(calendar.id, draft, text, replaces.clone());
                    Saved::Review(review, Save::Create(Box::new(request)), title)
                }
                Err(error) => Saved::Mistake(file_message(&error)),
            },
            Purpose::Update {
                shown,
                scope,
                replaces,
            } => self.change_review(shown, *scope, replaces.as_ref(), context, &text),
        }
    }

    /// The review of `text` as a change to `shown` in `scope`, or why there is none.
    fn change_review(
        &self,
        shown: &EventDetail,
        scope: WriteScope,
        replaces: Option<&RowToken>,
        context: &FileContext,
        text: &str,
    ) -> Saved {
        let changed = match changes(shown, text, context) {
            Ok(Outcome::Changed(changed)) => *changed,
            Ok(Outcome::Unchanged) => return Saved::Nothing(UNCHANGED),
            Err(error) => return Saved::Mistake(file_message(&error)),
        };
        let (summary, when) = self.heading(&shown.event);
        let series = scope == WriteScope::Series;
        let rows = update_rows(summary, when.as_deref(), series, &changed, &context.zone);
        let guests = (shown.attendees.iter()).map(|a| (a.address.get().as_str(), a.role));
        let notes = update_notes(guests, &changed, &context.own_address);
        let review = printed(
            rows.iter().map(ReviewRow::joined).collect(),
            notes.into_iter(),
        );
        let title =
            (changed.title.as_ref()).map_or_else(|| summary.to_string(), |t| t.after.clone());
        let request = CalendarUpdateRequest {
            event: shown.event.id,
            scope,
            base_etag: shown.etag.clone().filter(|_| scope == WriteScope::One),
            changes: changed,
            zone: self.zone_name.clone(),
            replaces: replaces.cloned(),
            grace: false,
            client_token: client_token(),
        };
        Saved::Review(review, Save::Update(Box::new(request)), title)
    }

    /// `calendar.create` for `draft` from `text` on `calendar`, with no grace and a new token.
    pub(super) fn create_request(
        &self,
        calendar: i64,
        draft: EventDraft,
        text: String,
        replaces: Option<RowToken>,
    ) -> CalendarCreateRequest {
        CalendarCreateRequest {
            calendar,
            draft,
            zone: self.zone_name.clone(),
            text,
            replaces,
            grace: false,
            client_token: client_token(),
        }
    }
}

/// An event file's text, read no further than a byte past `MAX_FRAME_BYTES`, as no request could
/// carry more: `None` when it is longer. Bytes that are not UTF-8 are an `InvalidData` error.
pub(super) fn read_capped(source: impl Read) -> io::Result<Option<String>> {
    let (mut bytes, cap) = (Vec::new(), MAX_FRAME_BYTES as u64 + 1);
    source.take(cap).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Ok(None);
    }
    let invalid = |error| io::Error::new(io::ErrorKind::InvalidData, error);
    String::from_utf8(bytes).map(Some).map_err(invalid)
}

/// What Rail says of an event file longer than `read_capped` reads.
pub(super) fn too_long() -> String {
    let kib = MAX_FRAME_BYTES / 1024;
    format!("the event file is longer than {kib} KiB")
}

/// The text saved is the text first written, line ends and trailing newlines aside.
fn untouched(text: &str, first: &str) -> bool {
    let plain = |text: &str| plain_line_ends(text).trim_end_matches('\n').to_string();
    plain(text) == plain(first)
}

/// `rows`, then `notes` after a blank line, each escaped on its own line.
pub(super) fn printed(rows: Vec<String>, notes: impl Iterator<Item = String>) -> String {
    let mut lines = rows;
    let notes: Vec<String> = notes.collect();
    if !notes.is_empty() {
        lines.push(String::new());
        lines.extend(notes);
    }
    let escaped: Vec<String> = (lines.iter())
        .map(|line| escape_field(line, MAX_LINE_CHARS))
        .collect();
    escaped.join("\n")
}

/// What a queued save says: the event added, or the changes saved, then the queue sentence.
pub(super) fn saved_line(purpose: &Purpose, title: &str, row: OutboxId) -> String {
    let named = titled(title);
    let said = match purpose {
        Purpose::Create {
            calendar,
            replaces: None,
        } => return added_line(title, calendar, row),
        Purpose::Create {
            replaces: Some(old),
            ..
        } => format!(
            "Saved the new event \"{named}\" again (replaces r{}).",
            old.row
        ),
        Purpose::Update {
            replaces: Some(old),
            ..
        } => format!(
            "Saved your changes to \"{named}\" again (replaces r{}).",
            old.row
        ),
        Purpose::Update { shown, scope, .. } => {
            let series = if *scope == WriteScope::Series {
                " for the series"
            } else {
                ""
            };
            format!(
                "Saved your changes to \"{named}\" (#{}){series}.",
                shown.event.id
            )
        }
    };
    format!("{said} {}", queued_sentence(row))
}
