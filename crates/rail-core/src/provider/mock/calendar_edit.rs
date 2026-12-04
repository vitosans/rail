//! The calendar mock's writes: creates, lookups by create key and deletes, each recorded, each
//! failing when an error is queued for it. A create makes its event in the book: a repeating
//! one as a series master, which no read lists (as no provider's view does), and its first
//! occurrence. A delete removes what a provider's delete of its target would.

use std::collections::{BTreeMap, HashMap, VecDeque};

use jiff::Timestamp;
use jiff::civil::Date;

use super::calendar::{CalendarBook, MockCalendar, timed_event};
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventDraft, EventTimes, Guest};
use crate::calendar::model::{Attendee, EventTime, RemoteEvent, Response};
use crate::provider::ProviderError;
use crate::provider::calendar::{Created, EventTarget, KeyLookup};

/// The etag of a seeded series master, and of an event a create makes.
const MASTER_ETAG: &str = "m1";
const MADE_ETAG: &str = "e0";

/// One `create` call, as the mock received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CreateCall {
    pub calendar_remote: String,
    pub draft: EventDraft,
    pub zone: String,
    pub key: String,
}

/// One `created` call, as the mock received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LookupCall {
    pub calendar_remote: String,
    pub key: String,
}

/// The writes' records, the answers and errors queued for them, and the series masters.
#[derive(Default)]
pub(crate) struct EditBook {
    /// Every call, in order (failed ones too); a delete as its target.
    pub creates: Vec<CreateCall>,
    pub lookups: Vec<LookupCall>,
    pub deletes: Vec<EventTarget>,
    /// Errors for the next calls, one per call, ahead of any answer.
    pub create_failures: VecDeque<ProviderError>,
    pub lookup_failures: VecDeque<ProviderError>,
    pub delete_failures: VecDeque<ProviderError>,
    /// Answers for the next creates, one per call, in place of making the event.
    pub create_answers: VecDeque<Created>,
    /// The answer to every lookup of a key, in place of what the creates made.
    pub lookup_answers: HashMap<String, KeyLookup>,
    /// The id the next create that makes an event makes it under.
    pub created_id: Option<String>,
    /// How many events creates have made: the `n` of `created-<n>`.
    pub made: usize,
    /// Each key a create made an event under: the calendar and the event's id.
    pub keys: HashMap<String, (String, String)>,
    /// Series masters by their calendar's remote id.
    pub masters: BTreeMap<String, Vec<RemoteEvent>>,
}

impl MockCalendar {
    /// The id the next create that makes an event makes it under.
    pub(crate) fn set_created_id(&self, id: &str) {
        self.with(|book| book.edits.created_id = Some(id.to_string()));
    }

    /// Fail the next `create` call not already given an error.
    pub(crate) fn fail_create(&self, error: ProviderError) {
        self.with(|book| book.edits.create_failures.push_back(error));
    }

    /// Answer the next `create` call not already given an answer with `answer`.
    pub(crate) fn queue_create(&self, answer: Created) {
        self.with(|book| book.edits.create_answers.push_back(answer));
    }

    /// Fail the next `created` call not already given an error.
    pub(crate) fn fail_created(&self, error: ProviderError) {
        self.with(|book| book.edits.lookup_failures.push_back(error));
    }

    /// Answer every `created` call for `key` with `answer`.
    pub(crate) fn set_lookup(&self, key: &str, answer: KeyLookup) {
        self.with(|book| book.edits.lookup_answers.insert(key.to_string(), answer));
    }

    /// Fail the next `delete` call not already given an error.
    pub(crate) fn fail_delete(&self, error: ProviderError) {
        self.with(|book| book.edits.delete_failures.push_back(error));
    }

    /// A series' own event in the calendar `calendar_remote`.
    pub(crate) fn seed_master(&self, calendar_remote: &str, event: RemoteEvent) {
        self.with(|book| {
            let masters = book.edits.masters.entry(calendar_remote.to_string());
            masters.or_default().push(event);
        });
    }

    /// The series masters of the calendar `calendar_remote`.
    pub(crate) fn masters(&self, calendar_remote: &str) -> Vec<RemoteEvent> {
        self.with(|book| {
            let masters = book.edits.masters.get(calendar_remote);
            masters.cloned().unwrap_or_default()
        })
    }

    pub(crate) fn creates(&self) -> Vec<CreateCall> {
        self.with(|book| book.edits.creates.clone())
    }

    pub(crate) fn lookups(&self) -> Vec<LookupCall> {
        self.with(|book| book.edits.lookups.clone())
    }

    pub(crate) fn deletes(&self) -> Vec<EventTarget> {
        self.with(|book| book.edits.deletes.clone())
    }
}

/// A series' own event as a provider addresses it: timed from `start` to `end` (Unix seconds),
/// with no series of its own and the etag `m1`.
pub(crate) fn series_master(remote: &str, start: i64, end: i64) -> RemoteEvent {
    RemoteEvent {
        etag: Some(MASTER_ETAG.into()),
        ..timed_event(remote, start, end)
    }
}

/// `create`, played on `book`: recorded; then a queued error, else a queued answer (which makes
/// nothing), else the event made under `set_created_id`'s id or `created-<n>`. A one-off is one
/// listed event; a series is a master and its first occurrence, `<id>-1`. The key is kept for
/// `created`.
pub(super) fn create(
    book: &mut CalendarBook,
    calendar_remote: &str,
    draft: &EventDraft,
    zone: &str,
    key: &str,
) -> Result<Created, ProviderError> {
    let edits = &mut book.edits;
    edits.creates.push(CreateCall {
        calendar_remote: calendar_remote.to_string(),
        draft: draft.clone(),
        zone: zone.to_string(),
        key: key.to_string(),
    });
    if let Some(error) = edits.create_failures.pop_front() {
        return Err(error);
    }
    if let Some(answer) = edits.create_answers.pop_front() {
        return Ok(answer);
    }
    let time = made_time(&draft.times, zone)?;
    edits.made += 1;
    let id = (edits.created_id.take()).unwrap_or_else(|| format!("created-{}", edits.made));
    let calendar = calendar_remote.to_string();
    let kept = (calendar.clone(), id.clone());
    edits.keys.insert(key.to_string(), kept);
    let event = made_event(draft, &id, time);
    let listed = seed(book, &calendar, event, draft.repeat.is_some());
    book.events.entry(calendar).or_default().push(listed);
    Ok(Created::Made(Some(id)))
}

/// `event` as the read lists it: itself for a one-off, or, for a series, its first occurrence,
/// `event` itself kept as the master in `calendar`'s masters.
fn seed(book: &mut CalendarBook, calendar: &str, event: RemoteEvent, repeats: bool) -> RemoteEvent {
    if !repeats {
        return event;
    }
    let first = RemoteEvent {
        remote_id: format!("{}-1", event.remote_id),
        series_remote: Some(event.remote_id.clone()),
        ..event.clone()
    };
    let masters = book.edits.masters.entry(calendar.to_string());
    masters.or_default().push(event);
    first
}

/// `created`, played on `book`: recorded; then a queued error, else `set_lookup`'s answer for
/// `key`, else `Live` while the event a create made under `key` is still listed or a master,
/// else `Absent`.
pub(super) fn created(
    book: &mut CalendarBook,
    calendar_remote: &str,
    key: &str,
) -> Result<KeyLookup, ProviderError> {
    book.edits.lookups.push(LookupCall {
        calendar_remote: calendar_remote.to_string(),
        key: key.to_string(),
    });
    if let Some(error) = book.edits.lookup_failures.pop_front() {
        return Err(error);
    }
    if let Some(answer) = book.edits.lookup_answers.get(key) {
        return Ok(answer.clone());
    }
    let Some((calendar, id)) = book.edits.keys.get(key) else {
        return Ok(KeyLookup::Absent);
    };
    let holds = |events: Option<&Vec<RemoteEvent>>| {
        events.is_some_and(|events| events.iter().any(|event| event.remote_id == *id))
    };
    if holds(book.events.get(calendar)) || holds(book.edits.masters.get(calendar)) {
        Ok(KeyLookup::Live(id.clone()))
    } else {
        Ok(KeyLookup::Absent)
    }
}

/// `delete`, played on `book`: recorded; then a queued error, else `One` removes the listed
/// event `addressed()` names, and `Series` the master it names and every listed occurrence of
/// that series. `NotFound` when nothing was removed.
pub(super) fn delete(book: &mut CalendarBook, target: &EventTarget) -> Result<(), ProviderError> {
    book.edits.deletes.push(target.clone());
    if let Some(error) = book.edits.delete_failures.pop_front() {
        return Err(error);
    }
    let addressed = target.addressed()?;
    let calendar = &target.calendar_remote;
    let removed = match target.scope {
        ChangeScope::One => remove(book.events.get_mut(calendar), |event| {
            event.remote_id == addressed
        }),
        ChangeScope::Series => {
            let occurrences = remove(book.events.get_mut(calendar), |event| {
                event.series_remote.as_deref() == Some(addressed)
            });
            let master = remove(book.edits.masters.get_mut(calendar), |event| {
                event.remote_id == addressed
            });
            occurrences || master
        }
    };
    removed.then_some(()).ok_or(ProviderError::NotFound)
}

/// Remove the events of `events` that `gone` picks; whether there were any.
fn remove(events: Option<&mut Vec<RemoteEvent>>, gone: impl Fn(&RemoteEvent) -> bool) -> bool {
    let Some(events) = events else {
        return false;
    };
    let before = events.len();
    events.retain(|event| !gone(event));
    events.len() != before
}

/// The event `draft` makes under the id `id` at `time`: the user organizes it, its guests have
/// not answered, and an empty place or description is none.
fn made_event(draft: &EventDraft, id: &str, time: EventTime) -> RemoteEvent {
    let text = |value: &str| (!value.is_empty()).then(|| value.to_string());
    RemoteEvent {
        etag: Some(MADE_ETAG.into()),
        summary: draft.title.clone(),
        location: text(&draft.place),
        body: text(&draft.description),
        time,
        my_response: Response::Organizer,
        attendees: draft.guests.iter().map(attendee).collect(),
        ..timed_event(id, 0, 0)
    }
}

/// `times` as the model keeps them; a timed event in `zone`.
fn made_time(times: &EventTimes, zone: &str) -> Result<EventTime, ProviderError> {
    let unreadable = || ProviderError::permanent("the mock calendar cannot read the draft's times");
    let instant = |second: i64| Timestamp::from_second(second).map_err(|_| unreadable());
    let day = |text: &str| text.parse::<Date>().map_err(|_| unreadable());
    Ok(match times {
        EventTimes::Timed { starts_at, ends_at } => EventTime::Timed {
            start: instant(*starts_at)?,
            end: instant(*ends_at)?,
            zone: Some(zone.to_string()),
        },
        EventTimes::AllDay {
            start_date,
            end_date,
        } => EventTime::AllDay {
            start: day(start_date)?,
            end: day(end_date)?,
        },
    })
}

fn attendee(guest: &Guest) -> Attendee {
    Attendee {
        address: guest.address.clone(),
        name: guest.name.clone(),
        role: guest.role,
        response: Response::NeedsAction,
    }
}
