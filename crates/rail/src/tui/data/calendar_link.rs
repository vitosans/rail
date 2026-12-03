//! The calendar screen's daemon calls: turning an account's calendar on (a sign-in that asks
//! for the calendar permissions too, waited on and cancellable) and off, its reads, its queue
//! of changes (`calendar.writes`, `calendar.retry`), and answering an invitation
//! (`calendar.respond`, `calendar.undo`). Its connector is a second one to the daemon the mail
//! screen's link reaches; tests use `FakeCalendar`.

use std::fmt;

use jiff::civil::Date;
use rail_core::calendar::model::Answer;
use rail_core::daemon::Connector;
use rail_core::ops::op::{
    CalendarDisable, CalendarEnableBegin, CalendarEvent as EventOp, CalendarEvents, CalendarList,
    CalendarRespond, CalendarRetry, CalendarUndo, CalendarWrites, PendingCancel, PendingWait,
};
use rail_core::ops::{
    BeginResponse, CalendarDisableRequest, CalendarDisableResponse, CalendarEnableRequest,
    CalendarEventRequest, CalendarEventsRequest, CalendarEventsResponse, CalendarListRequest,
    CalendarListResponse, CalendarRespondRequest, CalendarRetryRequest, CalendarRetryResponse,
    CalendarUndoRequest, CalendarUndoResponse, CalendarWritesRequest, CalendarWritesResponse,
    CancelRequest, EventDetail, OpError, OutboxId, PendingId, RespondOutcome, RespondTarget,
    RowToken, WaitRequest, WaitResponse,
};

use super::job;
use crate::tui::app::{Effect, TaskResult, TaskSink};

/// One answer to the calendar screen.
pub enum CalendarEvent {
    /// `calendar.enable.begin` for `account`: the sign-in to wait on, or why it did not begin.
    Begun {
        account: String,
        result: Result<BeginResponse, OpError>,
    },
    /// `account`'s sign-in finished (done, failed or cancelled), or the wait itself failed.
    Waited {
        account: String,
        result: Result<WaitResponse, OpError>,
    },
    /// `pending.cancel` answered; the wait reports how the sign-in ended.
    Cancelled {
        result: Result<WaitResponse, OpError>,
    },
    /// `calendar.disable` for `account`.
    Disabled {
        account: String,
        result: Result<CalendarDisableResponse, OpError>,
    },
    /// `calendar.list`, request `id`.
    Listed {
        id: u64,
        result: Result<CalendarListResponse, OpError>,
    },
    /// `calendar.events` for the days `[range.0, range.1)`, request `id`.
    Events {
        id: u64,
        range: (Date, Date),
        result: Result<CalendarEventsResponse, OpError>,
    },
    /// `calendar.event`, request `id`. The detail is boxed: inline it would make every task
    /// result as large as it.
    Event {
        id: u64,
        result: Result<Box<EventDetail>, OpError>,
    },
    /// `calendar.writes` for every account with its calendar on: the queued changes.
    Writes {
        result: Result<CalendarWritesResponse, OpError>,
    },
    /// `calendar.retry` of the failed change `row`.
    Retried {
        row: OutboxId,
        result: Result<CalendarRetryResponse, OpError>,
    },
    /// `calendar.respond`, the screen's answer number `seq`, with what it sent: the notice names
    /// that, whatever is chosen now.
    Responded {
        seq: u64,
        sent: SentAnswer,
        result: Result<RespondOutcome, OpError>,
    },
    /// `calendar.undo` of the newest queued answer's rows.
    Undone {
        result: Result<CalendarUndoResponse, OpError>,
    },
}

/// What a `calendar.respond` sent: the answer, for a whole series or not, with a note or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentAnswer {
    pub answer: Answer,
    pub series: bool,
    pub noted: bool,
}

impl SentAnswer {
    fn of(request: &CalendarRespondRequest) -> Self {
        Self {
            answer: request.answer,
            series: matches!(request.target, RespondTarget::Event { series: true, .. }),
            noted: request.note.is_some(),
        }
    }
}

/// Names and outcomes only: the sign-in address, the events and the queued changes' titles and
/// errors stay out of the log.
impl fmt::Debug for CalendarEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, ok) = match self {
            Self::Begun { result, .. } => ("Begun", result.is_ok()),
            Self::Waited { result, .. } => ("Waited", result.is_ok()),
            Self::Cancelled { result } => ("Cancelled", result.is_ok()),
            Self::Disabled { result, .. } => ("Disabled", result.is_ok()),
            Self::Listed { result, .. } => ("Listed", result.is_ok()),
            Self::Events { result, .. } => ("Events", result.is_ok()),
            Self::Event { result, .. } => ("Event", result.is_ok()),
            Self::Writes { result } => ("Writes", result.is_ok()),
            Self::Retried { result, .. } => ("Retried", result.is_ok()),
            Self::Responded { result, .. } => ("Responded", result.is_ok()),
            Self::Undone { result } => ("Undone", result.is_ok()),
        };
        f.debug_struct(name).field("ok", &ok).finish()
    }
}

fn send(sink: &TaskSink, event: CalendarEvent) {
    // The loop is gone only when Rail is quitting: nobody is left to tell.
    let _ = sink.send(TaskResult::Calendar(event));
}

#[derive(Clone)]
enum Link {
    Daemon(Connector),
    #[cfg(test)]
    Fake(std::sync::Arc<FakeCalendar>),
}

/// The calendar screen's way to the daemon.
#[derive(Clone)]
pub struct CalendarLink {
    link: Link,
}

impl CalendarLink {
    pub fn new(connector: Connector) -> Self {
        Self {
            link: Link::Daemon(connector),
        }
    }

    #[cfg(test)]
    pub fn fake(fake: std::sync::Arc<FakeCalendar>) -> Self {
        Self {
            link: Link::Fake(fake),
        }
    }

    /// Begin `account`'s sign-in with the calendar permissions; the daemon opens the browser.
    pub fn enable(&self, account: String) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let request = CalendarEnableRequest {
                    account: account.clone(),
                    open_browser: true,
                };
                let result = connector.call::<CalendarEnableBegin>(&request).await;
                send(&sink, CalendarEvent::Begun { account, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.enable(&sink, account) }),
        }
    }

    /// Wait until the sign-in `id` finishes: each `pending.wait` returns after at most five
    /// minutes, so it is asked again until the state is final.
    pub fn wait(&self, account: String, id: PendingId) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let request = WaitRequest {
                    id,
                    timeout_secs: None,
                };
                let result = loop {
                    match connector.call::<PendingWait>(&request).await {
                        Ok(answer) if !answer.state.is_finished() => {}
                        other => break other,
                    }
                };
                send(&sink, CalendarEvent::Waited { account, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.wait(&sink, account, id) }),
        }
    }

    /// Cancel the sign-in `id`, unless its save has begun.
    pub fn cancel(&self, id: PendingId) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<PendingCancel>(&CancelRequest { id }).await;
                send(&sink, CalendarEvent::Cancelled { result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.cancel(&sink, id) }),
        }
    }

    /// Turn `account`'s calendar off; the daemon removes its stored calendars and events.
    pub fn disable(&self, account: String) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let request = CalendarDisableRequest {
                    account: account.clone(),
                };
                let result = connector.call::<CalendarDisable>(&request).await;
                send(&sink, CalendarEvent::Disabled { account, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.disable(&sink, account) }),
        }
    }

    /// Read every stored calendar of the accounts with their calendar on, as request `id`.
    pub fn list(&self, id: u64) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let request = CalendarListRequest { account: None };
                let result = connector.call::<CalendarList>(&request).await;
                send(&sink, CalendarEvent::Listed { id, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.list(&sink, id) }),
        }
    }

    /// Read every calendar's events on the local days `[range.0, range.1)` in the zone named
    /// `time_zone`, as request `id`.
    pub fn events(&self, id: u64, range: (Date, Date), time_zone: String) -> Effect {
        let request = CalendarEventsRequest {
            from: range.0.to_string(),
            to: range.1.to_string(),
            time_zone,
            account: None,
            calendars: None,
        };
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarEvents>(&request).await;
                send(&sink, CalendarEvent::Events { id, range, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => {
                job(move |sink| async move { fake.events(&sink, id, range, request) })
            }
        }
    }

    /// Read the stored event `event` with its description and attendees, as request `id`.
    pub fn event(&self, id: u64, event: i64) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let request = CalendarEventRequest { id: event };
                let result = connector.call::<EventOp>(&request).await.map(Box::new);
                send(&sink, CalendarEvent::Event { id, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.event(&sink, id, event) }),
        }
    }

    /// Read the queued changes of every account with its calendar on.
    pub fn writes(&self) -> Effect {
        let request = CalendarWritesRequest { account: None };
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarWrites>(&request).await;
                send(&sink, CalendarEvent::Writes { result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.writes(&sink, &request) }),
        }
    }

    /// Queue the failed change `row` again, due now.
    pub fn retry(&self, row: RowToken) -> Effect {
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let id = row.row;
                let result = connector
                    .call::<CalendarRetry>(&CalendarRetryRequest { row })
                    .await;
                send(&sink, CalendarEvent::Retried { row: id, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.retry(&sink, &row) }),
        }
    }

    /// Queue the answer `request` gives; its reply carries `seq` back.
    pub fn respond(&self, request: CalendarRespondRequest, seq: u64) -> Effect {
        let sent = SentAnswer::of(&request);
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarRespond>(&request).await;
                send(&sink, CalendarEvent::Responded { seq, sent, result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move {
                let result = fake.respond(request);
                send(&sink, CalendarEvent::Responded { seq, sent, result });
            }),
        }
    }

    /// Take back the queued `rows`, each named with the token it was queued under.
    pub fn undo(&self, rows: Vec<RowToken>) -> Effect {
        let request = CalendarUndoRequest { rows };
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarUndo>(&request).await;
                send(&sink, CalendarEvent::Undone { result });
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move {
                let result = fake.undo(request);
                send(&sink, CalendarEvent::Undone { result });
            }),
        }
    }
}

/// A scripted daemon for the calendar screen's tests: it records each call and answers with
/// what a test set, or a sign-in that begins and finishes, and a disable that succeeds. Reads
/// are recorded apart, in `reads`, and answered with the set events and calendars (none until
/// set), a set failure, or nothing while held. `calendar.event` answers the set detail, else
/// the set summary with nothing more, else not found; its own failure overrides both. The
/// queue is apart from the reads: `calendar.writes` and `calendar.retry` are recorded in
/// `calls`, never held, and answered with the set changes (none until set) or the queue's own
/// failure, and with the set retry answer once, else a retry that succeeds. `calendar.respond`
/// is recorded there too, and answered with the set answer, else queued as row 1 under the
/// request's token; `calendar.undo` too, answered with the set answer, else every row undone.
#[cfg(test)]
#[derive(Default)]
pub struct FakeCalendar {
    pub calls: std::sync::Mutex<Vec<FakeCalendarCall>>,
    pub begin: std::sync::Mutex<Option<Result<BeginResponse, OpError>>>,
    pub finish: std::sync::Mutex<Option<Result<WaitResponse, OpError>>>,
    pub disable: std::sync::Mutex<Option<Result<CalendarDisableResponse, OpError>>>,
    /// The next `calendar.retry`'s answer; taken once.
    pub retry: std::sync::Mutex<Option<Result<CalendarRetryResponse, OpError>>>,
    /// Every later `calendar.respond`'s answer, once set.
    respond: std::sync::Mutex<Option<Result<RespondOutcome, OpError>>>,
    /// Every later `calendar.undo`'s answer, once set.
    undo: std::sync::Mutex<Option<Result<CalendarUndoResponse, OpError>>>,
    pub reads: std::sync::Mutex<Vec<FakeRead>>,
    answers: std::sync::Mutex<FakeAnswers>,
}

/// One read the fake was asked for.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeRead {
    List {
        id: u64,
    },
    Events {
        id: u64,
        range: (Date, Date),
        time_zone: String,
    },
    /// `calendar.event` for the event `event`, request `id`.
    Event {
        id: u64,
        event: i64,
    },
}

/// What the fake's reads answer.
#[cfg(test)]
#[derive(Default)]
struct FakeAnswers {
    events: Vec<rail_core::ops::EventSummary>,
    truncated: bool,
    calendars: Vec<rail_core::ops::CalendarInfo>,
    failure: Option<String>,
    held: bool,
    details: Vec<EventDetail>,
    event_failure: Option<OpError>,
    writes: Vec<rail_core::ops::QueuedWrite>,
    writes_truncated: bool,
    writes_failure: Option<OpError>,
}

/// One call the fake was asked for, reads aside; `Writes` names the account of the
/// `calendar.writes` request the daemon would have received, `None` for every account.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCalendarCall {
    EnableBegin { account: String },
    Wait { id: PendingId },
    Cancel { id: PendingId },
    Disable { account: String },
    Writes { account: Option<String> },
    Retry { row: RowToken },
    Respond { request: CalendarRespondRequest },
    Undo { rows: Vec<RowToken> },
}

#[cfg(test)]
impl FakeCalendar {
    /// The id every scripted sign-in has.
    pub const ID: &str = "p1";

    fn record(&self, call: FakeCalendarCall) {
        self.calls.lock().unwrap().push(call);
    }

    fn answer(id: PendingId, state: rail_core::ops::PendingState) -> WaitResponse {
        WaitResponse {
            id,
            kind: rail_core::ops::PendingKind::Login,
            state,
        }
    }

    fn enable(&self, sink: &TaskSink, account: String) {
        self.record(FakeCalendarCall::EnableBegin {
            account: account.clone(),
        });
        let result = self.begin.lock().unwrap().take().unwrap_or_else(|| {
            Ok(BeginResponse {
                id: PendingId(Self::ID.into()),
                kind: rail_core::ops::PendingKind::Login,
                url: "https://accounts.example.com/sign-in".into(),
                opened: true,
            })
        });
        send(sink, CalendarEvent::Begun { account, result });
    }

    fn wait(&self, sink: &TaskSink, account: String, id: PendingId) {
        self.record(FakeCalendarCall::Wait { id: id.clone() });
        let result = self.finish.lock().unwrap().take().unwrap_or_else(|| {
            let outcome = rail_core::ops::PendingOutcome::Consented {
                tenant: String::new().into(),
            };
            Ok(Self::answer(
                id,
                rail_core::ops::PendingState::Done { outcome },
            ))
        });
        send(sink, CalendarEvent::Waited { account, result });
    }

    fn cancel(&self, sink: &TaskSink, id: PendingId) {
        self.record(FakeCalendarCall::Cancel { id: id.clone() });
        let result = Ok(Self::answer(id, rail_core::ops::PendingState::Cancelled));
        send(sink, CalendarEvent::Cancelled { result });
    }

    fn disable(&self, sink: &TaskSink, account: String) {
        self.record(FakeCalendarCall::Disable {
            account: account.clone(),
        });
        let result = self.disable.lock().unwrap().take().unwrap_or_else(|| {
            Ok(CalendarDisableResponse {
                account: account.clone(),
                dropped: 0,
            })
        });
        send(sink, CalendarEvent::Disabled { account, result });
    }

    /// The events every later `calendar.events` answers, and whether they are cut short.
    pub fn set_events(&self, events: Vec<rail_core::ops::EventSummary>, truncated: bool) {
        let mut answers = self.answers.lock().unwrap();
        answers.events = events;
        answers.truncated = truncated;
    }

    /// The calendars every later `calendar.list` answers.
    pub fn set_calendars(&self, calendars: Vec<rail_core::ops::CalendarInfo>) {
        self.answers.lock().unwrap().calendars = calendars;
    }

    /// Every later read fails with `message`.
    pub fn fail_reads(&self, message: &str) {
        self.answers.lock().unwrap().failure = Some(message.into());
    }

    /// Every later read is recorded and left unanswered; a test answers it by hand.
    pub fn hold_reads(&self) {
        self.answers.lock().unwrap().held = true;
    }

    /// The set failure, or `None` while reads are held: then nothing is sent.
    fn read_answer<T>(&self, ok: impl FnOnce(&FakeAnswers) -> T) -> Option<Result<T, OpError>> {
        let answers = self.answers.lock().unwrap();
        if answers.held {
            return None;
        }
        Some(match &answers.failure {
            Some(message) => Err(OpError::internal(message.clone())),
            None => Ok(ok(&answers)),
        })
    }

    fn list(&self, sink: &TaskSink, id: u64) {
        self.reads.lock().unwrap().push(FakeRead::List { id });
        let answer = self.read_answer(|a| CalendarListResponse {
            calendars: a.calendars.clone(),
        });
        if let Some(result) = answer {
            send(sink, CalendarEvent::Listed { id, result });
        }
    }

    fn events(
        &self,
        sink: &TaskSink,
        id: u64,
        range: (Date, Date),
        request: CalendarEventsRequest,
    ) {
        let time_zone = request.time_zone;
        self.reads.lock().unwrap().push(FakeRead::Events {
            id,
            range,
            time_zone,
        });
        let answer = self.read_answer(|a| CalendarEventsResponse {
            events: a.events.clone(),
            truncated: a.truncated,
        });
        if let Some(result) = answer {
            send(sink, CalendarEvent::Events { id, range, result });
        }
    }

    /// The detail every later `calendar.event` for its event answers.
    pub fn set_event(&self, detail: EventDetail) {
        let mut answers = self.answers.lock().unwrap();
        answers
            .details
            .retain(|held| held.event.id != detail.event.id);
        answers.details.push(detail);
    }

    /// Every later `calendar.event` fails with `message`.
    pub fn fail_event(&self, message: &str) {
        self.answers.lock().unwrap().event_failure = Some(OpError::internal(message));
    }

    /// Every later `calendar.event` finds no such event, as after a sync removed it.
    pub fn missing_event(&self) {
        let error = OpError::not_found("no stored event has that id");
        self.answers.lock().unwrap().event_failure = Some(error);
    }

    fn event(&self, sink: &TaskSink, id: u64, event: i64) {
        self.reads
            .lock()
            .unwrap()
            .push(FakeRead::Event { id, event });
        if let Some(result) = self.event_answer(event) {
            let result = result.map(Box::new);
            send(sink, CalendarEvent::Event { id, result });
        }
    }

    /// `None` while reads are held.
    fn event_answer(&self, event: i64) -> Option<Result<EventDetail, OpError>> {
        let answers = self.answers.lock().unwrap();
        if answers.held {
            return None;
        }
        if let Some(error) = &answers.event_failure {
            return Some(Err(error.clone()));
        }
        let set = answers.details.iter().find(|d| d.event.id == event);
        let bare = || {
            let summary = answers.events.iter().find(|e| e.id == event)?;
            Some(EventDetail {
                event: summary.clone(),
                body: None,
                body_cut: false,
                attendees: Vec::new(),
                attendees_left_out: 0,
            })
        };
        let found = set.cloned().or_else(bare);
        Some(found.ok_or_else(|| OpError::not_found("no stored event has that id")))
    }
}

/// The queue's answers.
#[cfg(test)]
impl FakeCalendar {
    /// The changes every later `calendar.writes` answers, and whether the answer is cut short.
    pub fn set_writes(&self, writes: Vec<rail_core::ops::QueuedWrite>, truncated: bool) {
        let mut answers = self.answers.lock().unwrap();
        answers.writes = writes;
        answers.writes_truncated = truncated;
    }

    /// Every later `calendar.writes` fails with `message`; `None` lets them answer again.
    pub fn fail_writes(&self, message: Option<&str>) {
        self.answers.lock().unwrap().writes_failure = message.map(OpError::internal);
    }

    fn writes(&self, sink: &TaskSink, request: &CalendarWritesRequest) {
        let account = request.account.clone();
        self.record(FakeCalendarCall::Writes { account });
        let answers = self.answers.lock().unwrap();
        let result = match &answers.writes_failure {
            Some(error) => Err(error.clone()),
            None => Ok(CalendarWritesResponse {
                writes: answers.writes.clone(),
                truncated: answers.writes_truncated,
            }),
        };
        drop(answers);
        send(sink, CalendarEvent::Writes { result });
    }

    fn retry(&self, sink: &TaskSink, row: &RowToken) {
        self.record(FakeCalendarCall::Retry { row: row.clone() });
        let set = self.retry.lock().unwrap().take();
        let result = set.unwrap_or(Ok(CalendarRetryResponse { retried: true }));
        send(
            sink,
            CalendarEvent::Retried {
                row: row.row,
                result,
            },
        );
    }

    /// What every later `calendar.respond` answers.
    pub fn respond_answer(&self, result: Result<RespondOutcome, OpError>) {
        *self.respond.lock().unwrap() = Some(result);
    }

    /// The `calendar.respond` requests received, in order.
    pub fn respond_requests(&self) -> Vec<CalendarRespondRequest> {
        let calls = self.calls.lock().unwrap();
        let requests = calls.iter().filter_map(|call| match call {
            FakeCalendarCall::Respond { request } => Some(request.clone()),
            _ => None,
        });
        requests.collect()
    }

    fn respond(&self, request: CalendarRespondRequest) -> Result<RespondOutcome, OpError> {
        let row = RowToken {
            row: 1,
            client_token: request.client_token.clone(),
        };
        self.record(FakeCalendarCall::Respond { request });
        let set = self.respond.lock().unwrap().clone();
        set.unwrap_or(Ok(RespondOutcome::Queued {
            row,
            occurrence: None,
        }))
    }

    /// What every later `calendar.undo` answers.
    pub fn undo_answer(&self, result: Result<CalendarUndoResponse, OpError>) {
        *self.undo.lock().unwrap() = Some(result);
    }

    /// The rows of each `calendar.undo` received, in order.
    pub fn undo_requests(&self) -> Vec<Vec<RowToken>> {
        let calls = self.calls.lock().unwrap();
        let requests = calls.iter().filter_map(|call| match call {
            FakeCalendarCall::Undo { rows } => Some(rows.clone()),
            _ => None,
        });
        requests.collect()
    }

    fn undo(&self, request: CalendarUndoRequest) -> Result<CalendarUndoResponse, OpError> {
        let undone = request.rows.iter().map(|row| row.row).collect();
        self.record(FakeCalendarCall::Undo { rows: request.rows });
        let set = self.undo.lock().unwrap().clone();
        set.unwrap_or(Ok(CalendarUndoResponse {
            undone,
            too_late: Vec::new(),
        }))
    }
}

#[cfg(test)]
#[path = "calendar_link_tests.rs"]
mod tests;
