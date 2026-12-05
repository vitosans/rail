//! How each kind of queued change draws over a stored event: an answer as the account's own
//! response, a change as its new values, a deletion by hiding the event from a list. A new
//! event is drawn as a provisional event of its own, `-row`, until a read stores it. Every
//! live row (pending, inflight or sent) about an event draws in the order the rows were made;
//! a failed row only marks the event.

use jiff::Timestamp;
use jiff::civil::Date;

use super::calendar_outbox::{CalendarOutboxKind, CalendarOutboxState};
use super::calendar_overlay::ShownDetail;
use super::calendar_view::{EventDetailRow, EventRow};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{EventChanges, EventTimes, Guest};
use crate::calendar::model::{Answer, Attendee, EventStatus, EventTime, Response};
use crate::ops::{RowToken, WriteMark};

/// One outbox row as the overlay draws it.
pub(super) struct Overlay {
    /// The stored calendar the row's calendar is: the same account and remote id.
    pub(super) calendar_id: i64,
    pub(super) row: i64,
    pub(super) client_token: String,
    pub(super) kind: CalendarOutboxKind,
    pub(super) state: CalendarOutboxState,
    pub(super) scope: ChangeScope,
    pub(super) event_remote: Option<String>,
    pub(super) series_remote: Option<String>,
    /// The address of the account the row is for.
    pub(super) address: String,
    pub(super) change: CalendarChange,
}

/// The span a read of events asks for: the instants `[from, to)` for timed events and the
/// days `[from_date, to_date)` for all-day ones.
pub(super) struct Span {
    pub(super) from: Timestamp,
    pub(super) to: Timestamp,
    pub(super) from_date: Date,
    pub(super) to_date: Date,
}

/// Whether `time` meets `span` by `events_overlapping`'s own rule: a timed event that meets
/// `[from, to)` or lies at `from`, an all-day event that meets `[from_date, to_date)`.
pub(super) fn meets(time: &EventTime, span: &Span) -> bool {
    match time {
        EventTime::Timed { start, end, .. } => {
            *start < span.to && (*end > span.from || (end == start && *start >= span.from))
        }
        EventTime::AllDay { start, end } => *start < span.to_date && *end > span.from_date,
    }
}

impl Overlay {
    /// Whether the row is about `event`: its occurrence, or for scope `Series` any occurrence
    /// of its series, in the same calendar.
    pub(super) fn covers(&self, event: &EventRow) -> bool {
        if self.calendar_id != event.calendar_id {
            return false;
        }
        let series = self.scope == ChangeScope::Series
            && self.series_remote.is_some()
            && self.series_remote == event.series_remote;
        series || self.event_remote.as_deref() == Some(event.remote_id.as_str())
    }

    pub(super) fn mark(&self) -> WriteMark {
        WriteMark {
            row: RowToken {
                row: self.row,
                client_token: self.client_token.clone(),
            },
            kind: self.kind.into(),
            state: self.state.into(),
        }
    }

    /// Whether the row draws: pending, inflight or sent. A failed row only marks.
    fn is_live(&self) -> bool {
        self.state != CalendarOutboxState::Failed
    }

    /// The answer the row draws; none for a failed row, and for any change but an answer.
    pub(super) fn answer(&self) -> Option<Answer> {
        match &self.change {
            CalendarChange::Respond { answer, .. } if self.is_live() => Some(*answer),
            _ => None,
        }
    }

    /// The stored event a live change to one occurrence may move out of or into a span: its
    /// remote id, when the change sets new times.
    pub(super) fn moves(&self) -> Option<&str> {
        let CalendarChange::Update { changes, .. } = &self.change else {
            return None;
        };
        let one = self.is_live() && self.scope == ChangeScope::One;
        (one && changes.times.is_some()).then_some(self.event_remote.as_deref()?)
    }

    /// The event a live new event draws until a read stores it: the draft's own times only
    /// (a repeating one's first occurrence), with the id `-row`, the row's chosen id if any,
    /// and the account as organizer. `None` for any other row, and for times this build
    /// cannot read.
    pub(super) fn provisional(&self) -> Option<EventRow> {
        let CalendarChange::Create { draft, zone, .. } = &self.change else {
            return None;
        };
        if !self.is_live() {
            return None;
        }
        Some(EventRow {
            id: -self.row,
            calendar_id: self.calendar_id,
            remote_id: self.event_remote.clone().unwrap_or_default(),
            series_remote: None,
            summary: draft.title.clone(),
            location: text(&draft.place),
            time: event_time(&draft.times, zone)?,
            status: EventStatus::Confirmed,
            my_response: Response::Organizer,
            organizer_name: None,
            organizer_address: Some(self.address.clone()),
            join_url: None,
        })
    }

    /// `provisional`'s event with its description as the body, its guests not answered yet,
    /// no etag, and the row's mark.
    pub(super) fn provisional_detail(&self) -> Option<ShownDetail> {
        let event = self.provisional()?;
        let CalendarChange::Create { draft, .. } = &self.change else {
            return None;
        };
        let detail = EventDetailRow {
            event,
            body: text(&draft.description),
            etag: None,
        };
        Some(ShownDetail {
            detail,
            attendees: draft.guests.iter().map(not_answered).collect(),
            write: Some(self.mark()),
        })
    }

    /// `event` with the row drawn over it, and whether the row hides it from a list.
    fn drawn_over(&self, event: EventRow) -> (EventRow, bool) {
        match &self.change {
            CalendarChange::Respond { answer, .. } => {
                let my_response = Response::from(*answer);
                (
                    EventRow {
                        my_response,
                        ..event
                    },
                    false,
                )
            }
            CalendarChange::Update { changes, zone, .. } => (changed(event, changes, zone), false),
            CalendarChange::Delete => (event, true),
            CalendarChange::Create { .. } => (event, false),
        }
    }

    /// `body` and `attendees` with the row drawn over them; `own` is the account's address.
    fn drawn_over_detail(
        &self,
        body: Option<String>,
        attendees: Vec<Attendee>,
        own: Option<&str>,
    ) -> (Option<String>, Vec<Attendee>) {
        match &self.change {
            CalendarChange::Respond { answer, .. } => match own {
                Some(own) => (body, answered(attendees, own, *answer)),
                None => (body, attendees),
            },
            CalendarChange::Update { changes, .. } => {
                let body = match &changes.description {
                    Some(description) => text(&description.after),
                    None => body,
                };
                (body, guests_changed(attendees, changes))
            }
            CalendarChange::Delete | CalendarChange::Create { .. } => (body, attendees),
        }
    }
}

/// What the rows make of one event: it as they draw it, whether one hides it from a list,
/// and the mark of its newest row of any state.
pub(super) struct Drawn {
    pub(super) event: EventRow,
    pub(super) hidden: bool,
    pub(super) write: Option<WriteMark>,
}

/// `event` with every live row about it drawn over it in id order. The rows are in id order.
pub(super) fn draw(event: EventRow, rows: &[Overlay]) -> Drawn {
    let covering: Vec<&Overlay> = rows.iter().filter(|row| row.covers(&event)).collect();
    let write = covering.last().map(|row| row.mark());
    let live = covering.into_iter().filter(|row| row.is_live());
    let (event, hidden) = live.fold((event, false), |(event, hidden), row| {
        let (event, hides) = row.drawn_over(event);
        (event, hidden || hides)
    });
    Drawn {
        event,
        hidden,
        write,
    }
}

/// One stored event with its body and attendees, drawn as `draw` draws it; an answer also
/// changes the attendee at the account's address `own`. A deletion hides nothing here. A live
/// change draws values no stored version holds, so the detail then names no version (`etag`
/// None) and the next change made from it is judged field by field.
pub(super) fn draw_detail(
    detail: EventDetailRow,
    attendees: Vec<Attendee>,
    rows: &[Overlay],
    own: Option<&str>,
) -> ShownDetail {
    let drawn = draw(detail.event.clone(), rows);
    let live: Vec<&Overlay> = (rows.iter())
        .filter(|row| row.is_live() && row.covers(&detail.event))
        .collect();
    let changed = (live.iter()).any(|row| matches!(row.change, CalendarChange::Update { .. }));
    let (body, attendees) = (live.into_iter())
        .fold((detail.body, attendees), |(body, attendees), row| {
            row.drawn_over_detail(body, attendees, own)
        });
    ShownDetail {
        detail: EventDetailRow {
            event: drawn.event,
            body,
            etag: detail.etag.filter(|_| !changed),
        },
        attendees,
        write: drawn.write,
    }
}

/// `event` with `changes`' title, place and times; times entered in `zone`, and kept as
/// stored when this build cannot read the new ones.
fn changed(event: EventRow, changes: &EventChanges, zone: &str) -> EventRow {
    let summary = match &changes.title {
        Some(title) => title.after.clone(),
        None => event.summary.clone(),
    };
    let location = match &changes.place {
        Some(place) => text(&place.after),
        None => event.location.clone(),
    };
    let time = (changes.times.as_ref())
        .and_then(|times| event_time(&times.after, zone))
        .unwrap_or_else(|| event.time.clone());
    EventRow {
        summary,
        location,
        time,
        ..event
    }
}

/// `attendees` with the guests `changes` removes dropped, their roles changed, and the guests
/// it adds put last, not answered yet; an added guest already there only takes the role.
/// Addresses compare without regard to ASCII case.
fn guests_changed(attendees: Vec<Attendee>, changes: &EventChanges) -> Vec<Attendee> {
    let same = |attendee: &Attendee, address: &str| attendee.address.eq_ignore_ascii_case(address);
    let role_of = |attendee: &Attendee| {
        let moved = (changes.role_changed.iter()).find(|c| same(attendee, c.address.get()));
        let added = changes
            .added
            .iter()
            .find(|guest| same(attendee, &guest.address));
        (moved.map(|c| c.role)).or(added.map(|guest| guest.role))
    };
    let kept = (attendees.into_iter())
        .filter(|attendee| {
            !changes
                .removed
                .iter()
                .any(|gone| same(attendee, gone.get()))
        })
        .map(|attendee| match role_of(&attendee) {
            Some(role) => Attendee { role, ..attendee },
            None => attendee,
        })
        .collect::<Vec<_>>();
    let new = (changes.added.iter())
        .filter(|guest| !kept.iter().any(|attendee| same(attendee, &guest.address)))
        .map(not_answered)
        .collect::<Vec<_>>();
    kept.into_iter().chain(new).collect()
}

/// `attendees` with `answer` as the response of the one at the account's address `own`,
/// compared without regard to ASCII case as Rail compares addresses. An answer given through
/// another address (an alias, a group) changes no attendee until the re-read.
fn answered(attendees: Vec<Attendee>, own: &str, answer: Answer) -> Vec<Attendee> {
    let response = Response::from(answer);
    (attendees.into_iter())
        .map(|attendee| {
            if attendee.address.eq_ignore_ascii_case(own) {
                Attendee {
                    response,
                    ..attendee
                }
            } else {
                attendee
            }
        })
        .collect()
}

fn not_answered(guest: &Guest) -> Attendee {
    Attendee {
        address: guest.address.clone(),
        name: guest.name.clone(),
        role: guest.role,
        response: Response::NeedsAction,
    }
}

/// `times` as the model keeps them, a timed event in `zone`; `None` when this build cannot
/// read them.
fn event_time(times: &EventTimes, zone: &str) -> Option<EventTime> {
    Some(match times {
        EventTimes::Timed { starts_at, ends_at } => EventTime::Timed {
            start: Timestamp::from_second(*starts_at).ok()?,
            end: Timestamp::from_second(*ends_at).ok()?,
            zone: Some(zone.to_string()),
        },
        EventTimes::AllDay {
            start_date,
            end_date,
        } => EventTime::AllDay {
            start: start_date.parse().ok()?,
            end: end_date.parse().ok()?,
        },
    })
}

/// A text field as an event keeps it: none when empty.
fn text(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}
