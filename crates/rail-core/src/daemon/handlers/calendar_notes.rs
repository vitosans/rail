//! `calendar.notes`, `calendar.note` and `calendar.note.set`: the user's notes on days and on
//! event occurrences, which stay in Rail's database. No MCP tool reaches them. A note is made on
//! an event only while a read would show the event, and refused in `calendar.event`'s words
//! otherwise; a kept note is reached by its own id whatever its account's state. Reads run on
//! the blocking pool over their own reader connection; a write goes through the sync writer, so
//! its base check and its write share one transaction.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Serialize;

use super::calendar_read::{no_event, open, readable};
use super::reply_budget::{REPLY_BUDGET_BYTES, fill_to_budget};
use crate::config::Config;
use crate::daemon::registry::Call;
use crate::ops::notes::{digest, no_note, note_line, note_text};
use crate::ops::{
    CalendarNoteRequest, CalendarNotesRequest, DayNoteLine, EventNoteLine, NoteBody, NoteReply,
    NoteSetOutcome, NoteSetReply, NoteSetRequest, NoteTarget, NoteWhen, NotesReply, OpError,
    Untrusted, cut_line,
};
use crate::paths::Paths;
use crate::store::Store;
use crate::store::notes::{
    DayNoteRow, EventNoteRow, NoteKey, NoteStart, NoteWrite, NoteWritten, NotesRows, StoredNote,
};

pub(super) async fn notes(
    call: Call,
    request: CalendarNotesRequest,
) -> Result<NotesReply, OpError> {
    let span = request.checked()?;
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || {
            let (config, store) = open(&paths)?;
            let calendars = readable(&config, &store, None)?;
            let ids: Vec<i64> = calendars.iter().map(|c| c.id).collect();
            Ok(reply(store.notes_in(&span, &ids)?, &span.zone))
        })
        .await
}

pub(super) async fn note(call: Call, request: CalendarNoteRequest) -> Result<NoteReply, OpError> {
    request.target.checked()?;
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || {
            let stored = stored_note(&paths, request.target)?;
            Ok(NoteReply {
                note: stored.map(body),
            })
        })
        .await
}

/// The note `target` names. Only an event's note loads the config, to check that its calendar
/// is on; a day note or a kept note is read from the store alone, as `note_set` writes it.
fn stored_note(paths: &Paths, target: NoteTarget) -> Result<Option<StoredNote>, OpError> {
    match target {
        NoteTarget::Day { day } => Ok(Store::open_reader(&paths.db_file())?.day_note(&day)?),
        NoteTarget::Event { id } => {
            let (config, store) = open(paths)?;
            check_readable(&config, &store, id)?;
            Ok(store.note_of_event(id)?)
        }
        NoteTarget::Note { id } => {
            let store = Store::open_reader(&paths.db_file())?;
            Ok(Some(store.event_note(id)?.ok_or_else(|| no_note(id))?))
        }
    }
}

pub(super) async fn note_set(call: Call, request: NoteSetRequest) -> Result<NoteSetReply, OpError> {
    let text = note_text(&request.text)?;
    request.target.checked()?;
    let writer = call.ctx.sync.writer(&call.ctx).await?;
    let key = match request.target {
        NoteTarget::Day { day } => NoteKey::Day(day),
        NoteTarget::Event { id } => {
            let paths = call.ctx.paths.clone();
            call.ctx
                .blocking(move || {
                    let (config, store) = open(&paths)?;
                    check_readable(&config, &store, id)
                })
                .await?;
            NoteKey::Event(id)
        }
        NoteTarget::Note { id } => NoteKey::Note(id),
    };
    let write = NoteWrite {
        target: key.clone(),
        text,
        base: request.base,
    };
    let outcome = match writer.note(write).await? {
        NoteWritten::Saved { digest } => NoteSetOutcome::Saved { digest },
        NoteWritten::Removed => NoteSetOutcome::Removed,
        NoteWritten::Stale(current) => NoteSetOutcome::Stale {
            current: current.map(body),
        },
        NoteWritten::EventGone | NoteWritten::NoteGone => return Err(gone(&key)),
    };
    Ok(NoteSetReply { outcome })
}

/// Refuse an event no readable calendar holds, in `calendar.event`'s words, so an event of a
/// calendar that is off reads as one that never existed.
fn check_readable(config: &Config, store: &Store, id: i64) -> Result<(), OpError> {
    let Some(detail) = store.event_detail(id)? else {
        return Err(no_event(id));
    };
    let calendars = readable(config, store, None)?;
    if calendars.iter().any(|c| c.id == detail.event.calendar_id) {
        return Ok(());
    }
    Err(no_event(id))
}

/// The refusal of a write whose event or note the store no longer holds.
pub(super) fn gone(key: &NoteKey) -> OpError {
    match key {
        NoteKey::Event(id) => no_event(*id),
        NoteKey::Note(id) => no_note(*id),
        // A day note is never gone: the store answers `Saved`, `Removed` or `Stale` for one.
        NoteKey::Day(_) => OpError::internal("the store answered gone for a day note"),
    }
}

/// A stored note as a reply carries it, with the digest of its text.
fn body(note: StoredNote) -> NoteBody {
    NoteBody {
        digest: digest(&note.body),
        text: note.body,
        updated_at: note.updated_at,
        note_id: note.note_id,
        summary: note
            .summary
            .map(|summary| Untrusted::new(cut_line(summary))),
    }
}

/// The span's notes as lines: days by day, events by `note_order_key`, each list filled to the
/// reply's budget, days first.
fn reply(rows: NotesRows, zone: &TimeZone) -> NotesReply {
    let mut events = rows.events;
    events.sort_by_cached_key(|row| note_order_key(&row.start, row.note_id, zone));
    let days = rows.days.into_iter().map(day_line).collect();
    let (days, days_cut) = fill_to_budget(days, REPLY_BUDGET_BYTES);
    let left = REPLY_BUDGET_BYTES.saturating_sub(encoded_len(&days));
    let events = events.into_iter().map(event_line).collect();
    let (events, events_cut) = fill_to_budget(events, left);
    NotesReply {
        days,
        events,
        truncated: days_cut || events_cut,
    }
}

/// The `serde_json` length of `value`; one that does not encode leaves no room.
fn encoded_len<T: Serialize>(value: &T) -> usize {
    match serde_json::to_vec(value) {
        Ok(encoded) => encoded.len(),
        Err(error) => {
            tracing::warn!(%error, "a reply's day notes failed to encode; no event notes follow");
            usize::MAX
        }
    }
}

fn day_line(row: DayNoteRow) -> DayNoteLine {
    let (first_line, more) = note_line(&row.body);
    DayNoteLine {
        day: row.day,
        first_line,
        more,
    }
}

fn event_line(row: EventNoteRow) -> EventNoteLine {
    let (first_line, more) = note_line(&row.body);
    let when = match row.start {
        NoteStart::Timed(at) => NoteWhen::Timed {
            starts_at: at.as_second(),
        },
        NoteStart::AllDay(day) => NoteWhen::AllDay {
            start_date: day.to_string(),
        },
    };
    EventNoteLine {
        note_id: row.note_id,
        event_id: row.event_id,
        account: cut_line(row.account),
        summary: Untrusted::new(cut_line(row.summary)),
        when,
        first_line,
        more,
    }
}

/// A note's place in a reply, by its copy of its event's start: the first local day in
/// `zone`, all-day notes before timed ones, then the start, then the note id. It mirrors
/// `order_key` in `calendar_read.rs`, so notes and events list alike: a change to one changes
/// the other.
fn note_order_key(start: &NoteStart, note_id: i64, zone: &TimeZone) -> (Date, bool, i64, i64) {
    match start {
        NoteStart::AllDay(day) => (*day, false, 0, note_id),
        NoteStart::Timed(at) => {
            let day = at.to_zoned_datetime(zone.clone()).date();
            (day, true, at.as_second(), note_id)
        }
    }
}
