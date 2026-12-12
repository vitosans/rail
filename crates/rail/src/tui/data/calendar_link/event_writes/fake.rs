//! The scripted daemon's side of the event writes and the reads for them, for tests.

use rail_core::ops::{
    CalendarChangeResponse, CalendarCreateRequest, CalendarDeleteRequest, CalendarUndoRequest,
    CalendarUndoResponse, CalendarUpdateRequest, CalendarWriteResponse, EventDetail, OpError,
    RowToken,
};

/// One event write, or read for one, the scripted daemon was asked for, boxed so the recorded
/// calls stay small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeEventWrite {
    Create(Box<CalendarCreateRequest>),
    Update(Box<CalendarUpdateRequest>),
    Delete(Box<CalendarDeleteRequest>),
    ReadForWrite { event: i64 },
    Change { row: RowToken },
    RemoveNew { row: RowToken },
}

/// Which of the scripted daemon's event writes, or reads for one, a test makes panic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeWriteCall {
    Create,
    Update,
    Delete,
    ReadForWrite,
    Change,
    RemoveNew,
}

impl FakeWriteCall {
    fn of(write: &FakeEventWrite) -> Self {
        match write {
            FakeEventWrite::Create(_) => Self::Create,
            FakeEventWrite::Update(_) => Self::Update,
            FakeEventWrite::Delete(_) => Self::Delete,
            FakeEventWrite::ReadForWrite { .. } => Self::ReadForWrite,
            FakeEventWrite::Change { .. } => Self::Change,
            FakeEventWrite::RemoveNew { .. } => Self::RemoveNew,
        }
    }
}

/// What the scripted daemon's event writes answer once a test sets it.
#[derive(Default)]
pub struct FakeWriteAnswers {
    create: Option<Result<CalendarWriteResponse, OpError>>,
    update: Option<Result<CalendarWriteResponse, OpError>>,
    delete: Option<Result<CalendarWriteResponse, OpError>>,
    change: Option<Result<CalendarChangeResponse, OpError>>,
    /// The calls that panic once recorded instead of answering.
    panics: Vec<FakeWriteCall>,
}

/// The scripted daemon's event writes: each is recorded in `calls`, and answered with the set
/// answer, else queued as row 1 under the request's token.
impl super::super::FakeCalendar {
    /// What every later `calendar.create` answers.
    pub fn create_answer(&self, result: Result<CalendarWriteResponse, OpError>) {
        self.event_writes.lock().unwrap().create = Some(result);
    }

    /// What every later `calendar.update` answers.
    pub fn update_answer(&self, result: Result<CalendarWriteResponse, OpError>) {
        self.event_writes.lock().unwrap().update = Some(result);
    }

    /// What every later `calendar.delete` answers.
    pub fn delete_answer(&self, result: Result<CalendarWriteResponse, OpError>) {
        self.event_writes.lock().unwrap().delete = Some(result);
    }

    /// What every later `calendar.change` answers; unset, it finds no such change.
    pub fn change_answer(&self, result: Result<CalendarChangeResponse, OpError>) {
        self.event_writes.lock().unwrap().change = Some(result);
    }

    /// Every later `call` panics once it is recorded, as a bug in the client would.
    pub fn panics_in(&self, call: FakeWriteCall) {
        self.event_writes.lock().unwrap().panics.push(call);
    }

    /// Every later `calendar.create` panics once it is recorded.
    pub fn create_panics(&self) {
        self.panics_in(FakeWriteCall::Create);
    }

    /// The event writes and the reads for them received, in order.
    pub fn event_writes(&self) -> Vec<FakeEventWrite> {
        let calls = self.calls.lock().unwrap();
        let writes = calls.iter().filter_map(|call| match call {
            super::super::FakeCalendarCall::EventWrite(write) => Some(write.clone()),
            _ => None,
        });
        writes.collect()
    }

    /// The `calendar.create` requests received, in order.
    pub fn create_requests(&self) -> Vec<CalendarCreateRequest> {
        let writes = self.event_writes().into_iter();
        let requests = writes.filter_map(|write| match write {
            FakeEventWrite::Create(request) => Some(*request),
            _ => None,
        });
        requests.collect()
    }

    /// The `calendar.update` requests received, in order.
    pub fn update_requests(&self) -> Vec<CalendarUpdateRequest> {
        let writes = self.event_writes().into_iter();
        let requests = writes.filter_map(|write| match write {
            FakeEventWrite::Update(request) => Some(*request),
            _ => None,
        });
        requests.collect()
    }

    /// The `calendar.delete` requests received, in order.
    pub fn delete_requests(&self) -> Vec<CalendarDeleteRequest> {
        let writes = self.event_writes().into_iter();
        let requests = writes.filter_map(|write| match write {
            FakeEventWrite::Delete(request) => Some(*request),
            _ => None,
        });
        requests.collect()
    }

    /// `write` recorded, then the panic a test set for its call. The lock is let go first, so
    /// the panic leaves it usable.
    fn record_write(&self, write: FakeEventWrite) {
        let call = FakeWriteCall::of(&write);
        let recorded = super::super::FakeCalendarCall::EventWrite(write);
        self.calls.lock().unwrap().push(recorded);
        let panics = self.event_writes.lock().unwrap().panics.contains(&call);
        assert!(!panics, "the fake's {call:?} panics");
    }

    /// The set answer, else row 1 under `token`.
    fn queued(
        set: Option<Result<CalendarWriteResponse, OpError>>,
        token: &str,
    ) -> Result<CalendarWriteResponse, OpError> {
        let row = RowToken {
            row: 1,
            client_token: token.to_string(),
        };
        set.unwrap_or(Ok(CalendarWriteResponse { row }))
    }

    pub(super) fn create(
        &self,
        request: CalendarCreateRequest,
    ) -> Result<CalendarWriteResponse, OpError> {
        let token = request.client_token.clone();
        self.record_write(FakeEventWrite::Create(Box::new(request)));
        let set = self.event_writes.lock().unwrap().create.clone();
        Self::queued(set, &token)
    }

    pub(super) fn update(
        &self,
        request: CalendarUpdateRequest,
    ) -> Result<CalendarWriteResponse, OpError> {
        let token = request.client_token.clone();
        self.record_write(FakeEventWrite::Update(Box::new(request)));
        let set = self.event_writes.lock().unwrap().update.clone();
        Self::queued(set, &token)
    }

    pub(super) fn delete(
        &self,
        request: CalendarDeleteRequest,
    ) -> Result<CalendarWriteResponse, OpError> {
        let token = request.client_token.clone();
        self.record_write(FakeEventWrite::Delete(Box::new(request)));
        let set = self.event_writes.lock().unwrap().delete.clone();
        Self::queued(set, &token)
    }

    /// Answered from the events `set_event` holds, as `calendar.event` is; `None` while reads
    /// are held.
    pub(super) fn read_for_write(&self, event: i64) -> Option<Result<EventDetail, OpError>> {
        self.record_write(FakeEventWrite::ReadForWrite { event });
        self.event_answer(event)
    }

    pub(super) fn change(&self, row: RowToken) -> Result<CalendarChangeResponse, OpError> {
        let id = row.row;
        self.record_write(FakeEventWrite::Change { row });
        let set = self.event_writes.lock().unwrap().change.clone();
        set.unwrap_or_else(|| Err(OpError::not_found(format!("no queued change r{id}"))))
    }

    /// Recorded as itself and as the `calendar.undo` it is, and answered as that is.
    pub(super) fn remove_new(&self, row: RowToken) -> Result<CalendarUndoResponse, OpError> {
        self.record_write(FakeEventWrite::RemoveNew { row: row.clone() });
        self.undo(CalendarUndoRequest { rows: vec![row] })
    }
}
