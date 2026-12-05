//! A scripted calendar for engine tests: calendars and events in memory, each read served in
//! pages of `page_size` the way a provider pages, injected failures per page, a record of calls,
//! an optional delay per call with a count of the calls under way, and a switch that makes a
//! call panic. A read returns the events that overlap its window, compared as Google's
//! `timeMin` and `timeMax` do; an all-day event's dates are read at midnight UTC. An answer to
//! an invitation is recorded, fails when an error is queued for it, and otherwise shows on the
//! events it covers. An answer to an invitation in mail is recorded and given the outcome queued
//! for it, else taken as mailed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;

use super::calendar_edit::{self, EditBook};
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventChanges, EventDraft};
use crate::calendar::model::{
    Answer, CalendarWindow, EventStatus, EventTime, RemoteCalendar, RemoteEvent, Response,
};
use crate::provider::ProviderError;
use crate::provider::calendar::{
    CalendarProvider, Created, EventTarget, FreshEvent, InvitationOutcome, InvitationRequest,
    InvitationSent, KeyLookup,
};

/// A read the mock serves: the calendar list, or one calendar's events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CalendarCall {
    Calendars,
    Events(String),
}

/// One `answer_invitation` call, as the mock received it: the invitation as queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InvitationCall {
    pub calendar_remote: String,
    pub message_remote: String,
    pub label: String,
    pub starts_at: Option<i64>,
    pub start_date: Option<String>,
    pub answer: Answer,
    pub comment: Option<String>,
    pub notify: bool,
    pub check_first: bool,
}

/// One `respond` call, as the mock received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RespondCall {
    pub target: EventTarget,
    pub answer: Answer,
    pub comment: Option<String>,
    pub notify: bool,
    pub check_first: bool,
}

pub(crate) struct CalendarBook {
    pub calendars: Vec<RemoteCalendar>,
    /// Events by their calendar's remote id, in the order they were seeded.
    pub events: BTreeMap<String, Vec<RemoteEvent>>,
    /// Items one page carries (at least 1); an empty read is one page.
    pub page_size: usize,
    /// A failure for a call, after that many more successful pages of it.
    pub failures: VecDeque<(CalendarCall, usize, ProviderError)>,
    /// Every read, in order (failed ones too), with its window.
    pub calls: Vec<(CalendarCall, Option<CalendarWindow>)>,
    /// Pages served, across reads.
    pub pages_served: usize,
    /// How long each call takes before it is served.
    pub delay: Duration,
    /// Calls under way now, and the most seen at once.
    pub in_flight: usize,
    pub max_in_flight: usize,
    /// Every call panics (the lock released first), as a bug in a calendar task would.
    pub panic: bool,
    /// Every `respond` call, in order (failed ones too).
    pub responds: Vec<RespondCall>,
    /// For each `respond` call, how many reads `calls` held when it came: its place among the
    /// reads.
    pub respond_marks: Vec<usize>,
    /// Errors for the next `respond` calls, one per call, apart from the read failures.
    pub respond_failures: VecDeque<ProviderError>,
    /// Every `answer_invitation` call, in order, and how many reads `calls` held when each
    /// came.
    pub invitations: Vec<InvitationCall>,
    pub invitation_marks: Vec<usize>,
    /// The outcomes of the next `answer_invitation` calls, one per call; with none queued an
    /// answer goes by mail.
    pub invitation_outcomes: VecDeque<InvitationOutcome>,
    /// Creates, lookups by create key and deletes, and the series masters (`calendar_edit`).
    pub edits: EditBook,
}

impl Default for CalendarBook {
    fn default() -> Self {
        Self {
            calendars: Vec::new(),
            events: BTreeMap::new(),
            page_size: 100,
            failures: VecDeque::new(),
            calls: Vec::new(),
            pages_served: 0,
            delay: Duration::ZERO,
            in_flight: 0,
            max_in_flight: 0,
            panic: false,
            responds: Vec::new(),
            respond_marks: Vec::new(),
            respond_failures: VecDeque::new(),
            invitations: Vec::new(),
            invitation_marks: Vec::new(),
            invitation_outcomes: VecDeque::new(),
            edits: EditBook::default(),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct MockCalendar {
    pub book: Arc<Mutex<CalendarBook>>,
}

impl MockCalendar {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, CalendarBook> {
        self.book.lock().unwrap()
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut CalendarBook) -> R) -> R {
        f(&mut self.lock())
    }

    /// A calendar the account has.
    pub(crate) fn seed_calendar(&self, calendar: RemoteCalendar) {
        self.lock().calendars.push(calendar);
    }

    /// Whether the seeded calendar `calendar_remote` can make a meeting link.
    pub(crate) fn set_can_meet(&self, calendar_remote: &str, can_meet: bool) {
        let mut book = self.lock();
        let mut seeded = book.calendars.iter_mut();
        let calendar = seeded.find(|calendar| calendar.remote_id == calendar_remote);
        let calendar = calendar.expect("set_can_meet names a seeded calendar");
        calendar.can_meet = can_meet;
    }

    /// An event in the calendar `calendar_remote`.
    pub(crate) fn seed_event(&self, calendar_remote: &str, event: RemoteEvent) {
        self.lock()
            .events
            .entry(calendar_remote.to_string())
            .or_default()
            .push(event);
    }

    pub(crate) fn fail_next(&self, call: CalendarCall, error: ProviderError) {
        self.fail_after(call, 0, error);
    }

    /// Fail the call after `pages` more successful pages of it.
    pub(crate) fn fail_after(&self, call: CalendarCall, pages: usize, error: ProviderError) {
        self.lock().failures.push_back((call, pages, error));
    }

    pub(crate) fn calls(&self) -> Vec<(CalendarCall, Option<CalendarWindow>)> {
        self.lock().calls.clone()
    }

    /// Fail the next `respond` call not already given an error.
    pub(crate) fn fail_respond(&self, error: ProviderError) {
        self.lock().respond_failures.push_back(error);
    }

    /// The outcome of the next `answer_invitation` call not already given one.
    pub(crate) fn answer_invitations_with(&self, outcome: InvitationOutcome) {
        self.lock().invitation_outcomes.push_back(outcome);
    }

    pub(crate) fn invitations(&self) -> Vec<InvitationCall> {
        self.lock().invitations.clone()
    }

    /// For each `answer_invitation` call, the number of reads made before it.
    pub(crate) fn invitation_marks(&self) -> Vec<usize> {
        self.lock().invitation_marks.clone()
    }

    pub(crate) fn responds(&self) -> Vec<RespondCall> {
        self.lock().responds.clone()
    }

    /// For each `respond` call, the number of reads made before it.
    pub(crate) fn respond_marks(&self) -> Vec<usize> {
        self.lock().respond_marks.clone()
    }

    /// Count the call as under way for the book's `delay`; panic when the book says so.
    async fn take_time(&self) {
        let (delay, panic) = {
            let mut book = self.lock();
            book.in_flight += 1;
            book.max_in_flight = book.max_in_flight.max(book.in_flight);
            (book.delay, book.panic)
        };
        assert!(!panic, "the mock calendar was told to panic");
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        self.lock().in_flight -= 1;
    }
}

/// An owned calendar the user can write to, shown, named after its id, in UTC.
pub(crate) fn own_calendar(remote: &str) -> RemoteCalendar {
    RemoteCalendar {
        remote_id: remote.into(),
        name: format!("Calendar {remote}"),
        color: Some("#336699".into()),
        is_primary: false,
        can_write: true,
        can_meet: true,
        selected: true,
        time_zone: Some("UTC".into()),
    }
}

/// A confirmed timed event the user accepted, from `start` to `end` (Unix seconds), no guests.
pub(crate) fn timed_event(remote: &str, start: i64, end: i64) -> RemoteEvent {
    let at = |second: i64| Timestamp::from_second(second).unwrap();
    RemoteEvent {
        remote_id: remote.into(),
        series_remote: None,
        ical_uid: None,
        etag: None,
        summary: format!("Event {remote}"),
        location: None,
        body: None,
        time: EventTime::Timed {
            start: at(start),
            end: at(end),
            zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::Accepted,
        organizer_name: None,
        organizer_address: None,
        join_url: None,
        attendees: Vec::new(),
    }
}

/// An all-day event from `start` up to `end`, which is exclusive.
pub(crate) fn all_day_event(remote: &str, start: Date, end: Date) -> RemoteEvent {
    RemoteEvent {
        time: EventTime::AllDay { start, end },
        ..timed_event(remote, 0, 0)
    }
}

impl CalendarBook {
    /// Serve a read of `items` items page by page; the first page a queued failure for `call`
    /// falls on fails the whole read.
    fn serve(&mut self, call: &CalendarCall, items: usize) -> Result<(), ProviderError> {
        let pages = items.div_ceil(self.page_size.max(1)).max(1);
        for _ in 0..pages {
            self.page(call)?;
        }
        Ok(())
    }

    fn page(&mut self, call: &CalendarCall) -> Result<(), ProviderError> {
        if let Some(index) = self.failures.iter().position(|(c, _, _)| c == call) {
            match self.failures[index].1 {
                0 => {
                    let (_, _, error) = self.failures.remove(index).unwrap();
                    return Err(error);
                }
                _ => self.failures[index].1 -= 1,
            }
        }
        self.pages_served += 1;
        Ok(())
    }

    /// Set `answer` as the user's on the events `target` covers: its occurrence, or every
    /// occurrence of its series. `NotFound` when the calendar or the event is not the mock's.
    fn answer(&mut self, target: &EventTarget, answer: Answer) -> Result<(), ProviderError> {
        let addressed = target.addressed()?;
        let known = self
            .calendars
            .iter()
            .any(|calendar| calendar.remote_id == target.calendar_remote);
        let events = self
            .events
            .get_mut(&target.calendar_remote)
            .filter(|_| known)
            .ok_or(ProviderError::NotFound)?;
        let mut found = false;
        for event in events.iter_mut().filter(|event| match target.scope {
            ChangeScope::One => event.remote_id == addressed,
            ChangeScope::Series => event.series_remote.as_deref() == Some(addressed),
        }) {
            event.my_response = Response::from(answer);
            found = true;
        }
        found.then_some(()).ok_or(ProviderError::NotFound)
    }
}

/// Whether `time` overlaps `window`: it ends after the window starts and starts before the
/// window ends.
fn overlaps(time: &EventTime, window: &CalendarWindow) -> bool {
    let (start, end) = match time {
        EventTime::Timed { start, end, .. } => (*start, *end),
        EventTime::AllDay { start, end } => (utc_midnight(*start), utc_midnight(*end)),
    };
    end > window.from && start < window.to
}

fn utc_midnight(date: Date) -> Timestamp {
    TimeZone::UTC
        .to_timestamp(date.to_datetime(Time::midnight()))
        .unwrap()
}

#[async_trait::async_trait]
impl CalendarProvider for MockCalendar {
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>, ProviderError> {
        self.take_time().await;
        let mut book = self.lock();
        book.calls.push((CalendarCall::Calendars, None));
        let listed = book.calendars.clone();
        book.serve(&CalendarCall::Calendars, listed.len())?;
        Ok(listed)
    }

    async fn events(
        &self,
        calendar_remote: &str,
        window: CalendarWindow,
    ) -> Result<Vec<RemoteEvent>, ProviderError> {
        self.take_time().await;
        let mut book = self.lock();
        let call = CalendarCall::Events(calendar_remote.to_string());
        book.calls.push((call.clone(), Some(window)));
        let found: Vec<RemoteEvent> = book
            .events
            .get(calendar_remote)
            .into_iter()
            .flatten()
            .filter(|event| overlaps(&event.time, &window))
            .cloned()
            .collect();
        book.serve(&call, found.len())?;
        let known = book
            .calendars
            .iter()
            .any(|calendar| calendar.remote_id == calendar_remote);
        known.then_some(found).ok_or(ProviderError::NotFound)
    }

    async fn respond(
        &self,
        target: &EventTarget,
        answer: Answer,
        comment: Option<&str>,
        notify: bool,
        check_first: bool,
    ) -> Result<(), ProviderError> {
        self.take_time().await;
        let mut book = self.lock();
        book.responds.push(RespondCall {
            target: target.clone(),
            answer,
            comment: comment.map(str::to_string),
            notify,
            check_first,
        });
        let reads = book.calls.len();
        book.respond_marks.push(reads);
        if let Some(error) = book.respond_failures.pop_front() {
            return Err(error);
        }
        book.answer(target, answer)
    }

    async fn answer_invitation(&self, request: &InvitationRequest<'_>) -> InvitationOutcome {
        self.take_time().await;
        let mut book = self.lock();
        book.invitations.push(InvitationCall {
            calendar_remote: request.calendar_remote.to_string(),
            message_remote: request.reply.message_remote.clone(),
            label: request.label.to_string(),
            starts_at: request.starts_at,
            start_date: request.start_date.map(str::to_string),
            answer: request.answer,
            comment: request.comment.map(str::to_string),
            notify: request.notify,
            check_first: request.check_first,
        });
        let reads = book.calls.len();
        book.invitation_marks.push(reads);
        book.invitation_outcomes
            .pop_front()
            .unwrap_or(InvitationOutcome {
                found: None,
                result: Ok(InvitationSent::Emailed),
            })
    }

    async fn create(
        &self,
        calendar_remote: &str,
        draft: &EventDraft,
        zone: &str,
        key: &str,
    ) -> Result<Created, ProviderError> {
        self.take_time().await;
        calendar_edit::create(&mut self.lock(), calendar_remote, draft, zone, key)
    }

    async fn created(&self, calendar_remote: &str, key: &str) -> Result<KeyLookup, ProviderError> {
        self.take_time().await;
        calendar_edit::created(&mut self.lock(), calendar_remote, key)
    }

    async fn delete(&self, target: &EventTarget) -> Result<(), ProviderError> {
        self.take_time().await;
        calendar_edit::delete(&mut self.lock(), target)
    }

    async fn event(&self, target: &EventTarget) -> Result<FreshEvent, ProviderError> {
        self.take_time().await;
        calendar_edit::event(&mut self.lock(), target)
    }

    async fn update(
        &self,
        target: &EventTarget,
        changes: &EventChanges,
        zone: &str,
        fresh: &FreshEvent,
    ) -> Result<(), ProviderError> {
        self.take_time().await;
        calendar_edit::update(&mut self.lock(), target, changes, zone, fresh)
    }
}
