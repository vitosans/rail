//! A scripted calendar for engine tests: calendars and events in memory, each read served in
//! pages of `page_size` the way a provider pages, injected failures per page, a record of calls,
//! an optional delay per read with a count of the reads under way, and a switch that makes a
//! read panic. A read returns the events that overlap its window, compared as Google's
//! `timeMin` and `timeMax` do; an all-day event's dates are read at midnight UTC.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;

use crate::calendar::model::{
    CalendarWindow, EventStatus, EventTime, RemoteCalendar, RemoteEvent, Response,
};
use crate::provider::ProviderError;
use crate::provider::calendar::CalendarProvider;

/// A read the mock serves: the calendar list, or one calendar's events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CalendarCall {
    Calendars,
    Events(String),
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
    /// How long each read takes before it is served.
    pub delay: Duration,
    /// Reads under way now, and the most seen at once.
    pub in_flight: usize,
    pub max_in_flight: usize,
    /// Every read panics (the lock released first), as a bug in a calendar task would.
    pub panic: bool,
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

    /// Count the read as under way for the book's `delay`; panic when the book says so.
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
}
