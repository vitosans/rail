//! The calendar link's scripted daemon, for tests.

use jiff::civil::Date;
use rail_core::ops::{
    BeginResponse, CalendarDisableResponse, CalendarEventsRequest, CalendarEventsResponse,
    CalendarListResponse, CalendarRespondRequest, CalendarRetryResponse, CalendarUndoRequest,
    CalendarUndoResponse, CalendarWritesRequest, CalendarWritesResponse, EventDetail, OpError,
    PendingId, RespondOutcome, RowToken, WaitResponse,
};

use super::{CalendarEvent, send};
use crate::tui::app::{TaskResult, TaskSink};

/// A held `calendar.respond`'s reply, made when a test answers it.
pub type HeldReply = Box<dyn FnOnce(Result<RespondOutcome, OpError>) -> TaskResult + Send>;

/// A scripted daemon for the calendar screen's tests: it records each call and answers with
/// what a test set, or a sign-in that begins and finishes, and a disable that succeeds. Reads
/// are recorded apart, in `reads`, and answered with the set events and calendars (none until
/// set), a set failure, or nothing while held. `calendar.event` answers the set detail, else
/// the set summary with nothing more, else not found; its own failure overrides both. The
/// queue is apart from the reads: `calendar.writes` and `calendar.retry` are recorded in
/// `calls`, never held, and answered with the set changes (none until set) or the queue's own
/// failure, and with the set retry answer once, else a retry that succeeds. `calendar.respond`
/// is recorded there too, and answered with the set answer, else queued as row 1 under the
/// request's token, or held for the test to answer; `calendar.undo` too, answered with the set
/// answer, else every row undone.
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
    /// The `calendar.respond` replies waiting for `answer_held`, while replies are held.
    held: std::sync::Mutex<Option<Vec<HeldReply>>>,
    /// Every later `calendar.undo`'s answer, once set.
    pub(super) undo: std::sync::Mutex<Option<Result<CalendarUndoResponse, OpError>>>,
    pub reads: std::sync::Mutex<Vec<FakeRead>>,
    answers: std::sync::Mutex<FakeAnswers>,
    /// What the event writes answer (`event_writes.rs`).
    pub(super) event_writes: std::sync::Mutex<super::event_writes::FakeWriteAnswers>,
    pub note_reads: std::sync::Mutex<Vec<super::notes::FakeNoteRead>>,
    pub(super) note_answers: std::sync::Mutex<super::notes::FakeNoteAnswers>,
}

/// One read the fake was asked for.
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
    EventWrite(super::event_writes::FakeEventWrite),
}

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

    pub(super) fn enable(&self, sink: &TaskSink, account: String) {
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

    pub(super) fn wait(&self, sink: &TaskSink, account: String, id: PendingId) {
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

    pub(super) fn cancel(&self, sink: &TaskSink, id: PendingId) {
        self.record(FakeCalendarCall::Cancel { id: id.clone() });
        let result = Ok(Self::answer(id, rail_core::ops::PendingState::Cancelled));
        send(sink, CalendarEvent::Cancelled { result });
    }

    pub(super) fn disable(&self, sink: &TaskSink, account: String) {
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

    /// Every later read, the notes reads too, is recorded and left unanswered; a test answers it.
    pub fn hold_reads(&self) {
        self.answers.lock().unwrap().held = true;
    }

    pub(super) fn reads_held(&self) -> bool {
        self.answers.lock().unwrap().held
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

    pub(super) fn list(&self, sink: &TaskSink, id: u64) {
        self.reads.lock().unwrap().push(FakeRead::List { id });
        let answer = self.read_answer(|a| CalendarListResponse {
            calendars: a.calendars.clone(),
        });
        if let Some(result) = answer {
            send(sink, CalendarEvent::Listed { id, result });
        }
    }

    pub(super) fn events(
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

    pub(super) fn event(&self, sink: &TaskSink, id: u64, event: i64) {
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
    pub(super) fn event_answer(&self, event: i64) -> Option<Result<EventDetail, OpError>> {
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
                etag: None,
            })
        };
        let found = set.cloned().or_else(bare);
        Some(found.ok_or_else(|| OpError::not_found("no stored event has that id")))
    }
}

/// The queue's answers.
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

    pub(super) fn writes(&self, sink: &TaskSink, request: &CalendarWritesRequest) {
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

    pub(super) fn retry(&self, sink: &TaskSink, row: &RowToken) {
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

    /// Every later `calendar.respond` is recorded and its reply held until `answer_held`.
    pub fn hold_responds(&self) {
        *self.held.lock().unwrap() = Some(Vec::new());
    }

    /// The held replies, answered with `result`, for the test to hand to the screen.
    pub fn answer_held(&self, result: &Result<RespondOutcome, OpError>) -> Vec<TaskResult> {
        let held = self.held.lock().unwrap().as_mut().map(std::mem::take);
        let replies = held.unwrap_or_default().into_iter();
        replies.map(|reply| reply(result.clone())).collect()
    }

    /// `request`'s reply made by `reply`, or `None` while replies are held.
    pub(super) fn respond(
        &self,
        request: CalendarRespondRequest,
        reply: HeldReply,
    ) -> Option<TaskResult> {
        let row = RowToken {
            row: 1,
            client_token: request.client_token.clone(),
        };
        self.record(FakeCalendarCall::Respond { request });
        if let Some(held) = self.held.lock().unwrap().as_mut() {
            held.push(reply);
            return None;
        }
        let set = self.respond.lock().unwrap().clone();
        Some(reply(set.unwrap_or(Ok(RespondOutcome::Queued {
            row,
            occurrence: None,
        }))))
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

    pub(super) fn undo(
        &self,
        request: CalendarUndoRequest,
    ) -> Result<CalendarUndoResponse, OpError> {
        let undone = request.rows.iter().map(|row| row.row).collect();
        self.record(FakeCalendarCall::Undo { rows: request.rows });
        let set = self.undo.lock().unwrap().clone();
        set.unwrap_or(Ok(CalendarUndoResponse {
            undone,
            too_late: Vec::new(),
            in_doubt: Vec::new(),
        }))
    }
}
