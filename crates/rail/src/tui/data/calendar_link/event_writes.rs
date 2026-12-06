//! The calendar screen's event writes through its link: `calendar.create`, and the scripted
//! daemon's side of it for tests. Its answers reach the screen as `CalendarEvent::EventWrite`.

use std::fmt;
use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use rail_core::ops::op::CalendarCreate;
use rail_core::ops::{CalendarCreateRequest, CalendarWriteResponse, OpError};

use super::{CalendarEvent, CalendarLink, Link, job, send};
use crate::tui::app::Effect;

/// What a save whose call panicked answers; the panic's own words go to the supervisor.
const PANICKED: &str = "the save stopped on an internal error";

/// One event write answered.
pub enum EventWriteAnswer {
    /// `calendar.create`, the screen's save number `seq`.
    Created {
        seq: u64,
        result: Result<CalendarWriteResponse, OpError>,
    },
}

/// Names and outcomes only: the row's token stays out of the log.
impl fmt::Debug for EventWriteAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created { seq, result } => f
                .debug_struct("Created")
                .field("seq", seq)
                .field("ok", &result.is_ok())
                .finish(),
        }
    }
}

impl CalendarLink {
    /// Queue the new event `request` describes; its answer carries `seq` back. A call that
    /// panics still answers, as an internal error, so the box waiting on it opens again; the
    /// panic then goes on to the job's supervisor.
    pub fn create(&self, request: CalendarCreateRequest, seq: u64) -> Effect {
        let answer =
            move |result| CalendarEvent::EventWrite(EventWriteAnswer::Created { seq, result });
        let link = self.link.clone();
        job(move |sink| async move {
            let call = async move {
                match link {
                    Link::Daemon(connector) => connector.call::<CalendarCreate>(&request).await,
                    #[cfg(test)]
                    Link::Fake(fake) => fake.create(request),
                }
            };
            match AssertUnwindSafe(call).catch_unwind().await {
                Ok(result) => send(&sink, answer(result)),
                Err(panic) => {
                    send(&sink, answer(Err(OpError::internal(PANICKED))));
                    std::panic::resume_unwind(panic);
                }
            }
        })
    }
}

/// One event write the scripted daemon was asked for, boxed so the recorded calls stay small.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeEventWrite {
    Create(Box<CalendarCreateRequest>),
}

/// What the scripted daemon's event writes answer once a test sets it.
#[cfg(test)]
#[derive(Default)]
pub struct FakeWriteAnswers {
    create: Option<Result<CalendarWriteResponse, OpError>>,
    /// Every later `calendar.create` panics instead of answering.
    create_panics: bool,
}

/// The scripted daemon's event writes: each is recorded in `calls`, and answered with the set
/// answer, else queued as row 1 under the request's token.
#[cfg(test)]
impl super::FakeCalendar {
    /// What every later `calendar.create` answers.
    pub fn create_answer(&self, result: Result<CalendarWriteResponse, OpError>) {
        self.event_writes.lock().unwrap().create = Some(result);
    }

    /// Every later `calendar.create` panics once it is recorded, as a bug in the client would.
    pub fn create_panics(&self) {
        self.event_writes.lock().unwrap().create_panics = true;
    }

    /// The `calendar.create` requests received, in order.
    pub fn create_requests(&self) -> Vec<CalendarCreateRequest> {
        let calls = self.calls.lock().unwrap();
        let requests = calls.iter().filter_map(|call| match call {
            super::FakeCalendarCall::EventWrite(FakeEventWrite::Create(request)) => {
                Some(request.as_ref().clone())
            }
            _ => None,
        });
        requests.collect()
    }

    fn create(&self, request: CalendarCreateRequest) -> Result<CalendarWriteResponse, OpError> {
        let row = rail_core::ops::RowToken {
            row: 1,
            client_token: request.client_token.clone(),
        };
        let call = super::FakeCalendarCall::EventWrite(FakeEventWrite::Create(Box::new(request)));
        self.calls.lock().unwrap().push(call);
        let answers = self.event_writes.lock().unwrap();
        let (set, panics) = (answers.create.clone(), answers.create_panics);
        // Unlocked first, so the panic leaves the lock usable.
        drop(answers);
        assert!(!panics, "the fake's calendar.create panics");
        set.unwrap_or(Ok(CalendarWriteResponse { row }))
    }
}
