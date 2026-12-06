//! The calendar screen's event writes through its link: `calendar.create`, `calendar.update`
//! and `calendar.delete`, the reads a change is made from (`calendar.event` and
//! `calendar.change`), and `calendar.undo` of one new event, each answered on its own arm; and
//! the scripted daemon's side of them for tests. Their answers reach the screen as
//! `CalendarEvent::EventWrite`.

use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use rail_core::ops::op::{
    CalendarChangeRead, CalendarCreate, CalendarDelete, CalendarEvent as EventOp, CalendarUndo,
    CalendarUpdate,
};
use rail_core::ops::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarCreateRequest, CalendarDeleteRequest,
    CalendarEventRequest, CalendarUndoRequest, CalendarUndoResponse, CalendarUpdateRequest,
    CalendarWriteResponse, EventDetail, OpError, RowToken,
};

use super::{CalendarEvent, CalendarLink, Link, job, send};
use crate::tui::app::Effect;

#[cfg(test)]
mod fake;
#[cfg(test)]
pub use fake::{FakeEventWrite, FakeWriteAnswers, FakeWriteCall};

/// What a write whose call panicked answers; the panic's own words go to the supervisor.
const PANICKED: &str = "the save stopped on an internal error";
/// What a read whose call panicked answers.
const READ_PANICKED: &str = "the read stopped on an internal error";

/// One event write, or a read for one, answered; `seq` is the screen's number for it.
pub enum EventWriteAnswer {
    /// `calendar.create`.
    Created {
        seq: u64,
        result: Result<CalendarWriteResponse, OpError>,
    },
    /// `calendar.update`.
    Updated {
        seq: u64,
        result: Result<CalendarWriteResponse, OpError>,
    },
    /// `calendar.event`, read for a change.
    Read {
        seq: u64,
        result: Result<Box<EventDetail>, OpError>,
    },
    /// `calendar.change`.
    Change {
        seq: u64,
        result: Result<Box<CalendarChangeResponse>, OpError>,
    },
    /// `calendar.delete`.
    Deleted {
        seq: u64,
        result: Result<CalendarWriteResponse, OpError>,
    },
    /// `calendar.undo` of one new event.
    Removed {
        seq: u64,
        result: Result<CalendarUndoResponse, OpError>,
    },
}

/// Names and outcomes only: the row's token and the event's text stay out of the log.
impl fmt::Debug for EventWriteAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, seq, ok) = match self {
            Self::Created { seq, result } => ("Created", seq, result.is_ok()),
            Self::Updated { seq, result } => ("Updated", seq, result.is_ok()),
            Self::Read { seq, result } => ("Read", seq, result.is_ok()),
            Self::Change { seq, result } => ("Change", seq, result.is_ok()),
            Self::Deleted { seq, result } => ("Deleted", seq, result.is_ok()),
            Self::Removed { seq, result } => ("Removed", seq, result.is_ok()),
        };
        f.debug_struct(name)
            .field("seq", seq)
            .field("ok", &ok)
            .finish()
    }
}

/// `call` as a job whose result `answer` turns into the screen's answer. A call that panics
/// still answers, as the internal error `panicked`, so a screen waiting on it goes on; the
/// panic then goes on to the job's supervisor. A call that gives `None` answers nothing: only
/// the scripted daemon does, while its reads are held.
fn guarded<T, C, A>(call: C, panicked: &'static str, answer: A) -> Effect
where
    T: Send + 'static,
    C: Future<Output = Option<Result<T, OpError>>> + Send + 'static,
    A: FnOnce(Result<T, OpError>) -> EventWriteAnswer + Send + 'static,
{
    job(move |sink| async move {
        match AssertUnwindSafe(call).catch_unwind().await {
            Ok(Some(result)) => send(&sink, CalendarEvent::EventWrite(answer(result))),
            Ok(None) => {}
            Err(panic) => {
                let failed = answer(Err(OpError::internal(panicked)));
                send(&sink, CalendarEvent::EventWrite(failed));
                std::panic::resume_unwind(panic);
            }
        }
    })
}

impl CalendarLink {
    /// Queue the new event `request` describes; its answer carries `seq` back.
    pub fn create(&self, request: CalendarCreateRequest, seq: u64) -> Effect {
        let link = self.link.clone();
        let call = async move {
            Some(match link {
                Link::Daemon(connector) => connector.call::<CalendarCreate>(&request).await,
                #[cfg(test)]
                Link::Fake(fake) => fake.create(request),
            })
        };
        guarded(call, PANICKED, move |result| EventWriteAnswer::Created {
            seq,
            result,
        })
    }

    /// Queue the change `request` describes; its answer carries `seq` back.
    pub fn update(&self, request: CalendarUpdateRequest, seq: u64) -> Effect {
        let link = self.link.clone();
        let call = async move {
            Some(match link {
                Link::Daemon(connector) => connector.call::<CalendarUpdate>(&request).await,
                #[cfg(test)]
                Link::Fake(fake) => fake.update(request),
            })
        };
        guarded(call, PANICKED, move |result| EventWriteAnswer::Updated {
            seq,
            result,
        })
    }

    /// Read the stored event `event` afresh for a change or a deletion, answered on its own arm
    /// so the inspector's read never takes it.
    pub fn read_for_write(&self, event: i64, seq: u64) -> Effect {
        let link = self.link.clone();
        let call = async move {
            match link {
                Link::Daemon(connector) => {
                    let request = CalendarEventRequest { id: event };
                    Some(connector.call::<EventOp>(&request).await)
                }
                #[cfg(test)]
                Link::Fake(fake) => fake.read_for_write(event),
            }
        };
        guarded(
            call,
            READ_PANICKED,
            move |result: Result<EventDetail, _>| EventWriteAnswer::Read {
                seq,
                result: result.map(Box::new),
            },
        )
    }

    /// Read the queued change `row` back, to open it again.
    pub fn change(&self, row: RowToken, seq: u64) -> Effect {
        let link = self.link.clone();
        let call = async move {
            Some(match link {
                Link::Daemon(connector) => {
                    let request = CalendarChangeRequest { row };
                    connector.call::<CalendarChangeRead>(&request).await
                }
                #[cfg(test)]
                Link::Fake(fake) => fake.change(row),
            })
        };
        guarded(
            call,
            READ_PANICKED,
            move |result: Result<CalendarChangeResponse, _>| EventWriteAnswer::Change {
                seq,
                result: result.map(Box::new),
            },
        )
    }

    /// Queue the deletion `request` describes; its answer carries `seq` back.
    pub fn delete(&self, request: CalendarDeleteRequest, seq: u64) -> Effect {
        let link = self.link.clone();
        let call = async move {
            Some(match link {
                Link::Daemon(connector) => connector.call::<CalendarDelete>(&request).await,
                #[cfg(test)]
                Link::Fake(fake) => fake.delete(request),
            })
        };
        guarded(call, PANICKED, move |result| EventWriteAnswer::Deleted {
            seq,
            result,
        })
    }

    /// Take back the new event queued as `row`, which no try has sent yet.
    pub fn remove_new(&self, row: RowToken, seq: u64) -> Effect {
        let link = self.link.clone();
        let call = async move {
            Some(match link {
                Link::Daemon(connector) => {
                    let request = CalendarUndoRequest { rows: vec![row] };
                    connector.call::<CalendarUndo>(&request).await
                }
                #[cfg(test)]
                Link::Fake(fake) => fake.remove_new(row),
            })
        };
        guarded(call, PANICKED, move |result| EventWriteAnswer::Removed {
            seq,
            result,
        })
    }
}
