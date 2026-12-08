//! The calendar screen's daemon calls: turning an account's calendar on (a sign-in that asks
//! for the calendar permissions too, waited on and cancellable) and off, its reads, its queue
//! of changes (`calendar.writes`, `calendar.retry`), and answering an invitation
//! (`calendar.respond`, `calendar.undo`), which mail's reader does too, its replies going to
//! mail. Its connector is a second one to the daemon the mail screen's link reaches; tests use
//! `FakeCalendar`.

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

use super::{MailEvent, job};
use crate::tui::app::{Effect, TaskResult, TaskSink};

pub(super) mod event_writes;
#[cfg(test)]
#[path = "calendar_link_fake.rs"]
mod fake;
pub(super) mod notes;

pub use event_writes::EventWriteAnswer;
#[cfg(test)]
pub use fake::{FakeCalendar, FakeCalendarCall, FakeRead, HeldReply};
pub use notes::NoteEvent;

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
    /// A new event, a change or a removal queued, or why not.
    EventWrite(EventWriteAnswer),
    /// A span's notes or one note read, or why not.
    Notes(NoteEvent),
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
            Self::EventWrite(answer) => return fmt::Debug::fmt(answer, f),
            Self::Notes(event) => return fmt::Debug::fmt(event, f),
        };
        f.debug_struct(name).field("ok", &ok).finish()
    }
}

/// The calendar link's answers to mail, whose reader answers invitations through it.
pub enum MailAnswer {
    /// `calendar.respond` for an invitation, with what it sent, for mail's undo record `seq`.
    Responded {
        seq: u64,
        sent: SentAnswer,
        result: Result<RespondOutcome, OpError>,
    },
    /// `calendar.undo` for mail's undo record `seq`.
    Undone {
        seq: u64,
        result: Result<CalendarUndoResponse, OpError>,
    },
}

/// Names and outcomes only, as `CalendarEvent`'s.
impl fmt::Debug for MailAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, ok) = match self {
            Self::Responded { result, .. } => ("Responded", result.is_ok()),
            Self::Undone { result, .. } => ("Undone", result.is_ok()),
        };
        f.debug_struct(name).field("ok", &ok).finish()
    }
}

fn send(sink: &TaskSink, event: CalendarEvent) {
    deliver(sink, TaskResult::Calendar(event));
}

fn deliver(sink: &TaskSink, result: TaskResult) {
    // The loop is gone only when Rail is quitting: nobody is left to tell.
    let _ = sink.send(result);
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
        self.respond_then(request, move |sent, result| {
            TaskResult::Calendar(CalendarEvent::Responded { seq, sent, result })
        })
    }

    /// `respond` for an invitation answered from mail's reader: the reply goes to mail, naming
    /// its undo record `seq`.
    pub fn respond_for_mail(&self, request: CalendarRespondRequest, seq: u64) -> Effect {
        self.respond_then(request, move |sent, result| {
            TaskResult::Mail(MailEvent::Calendar(MailAnswer::Responded {
                seq,
                sent,
                result,
            }))
        })
    }

    /// Take back the queued `rows`, each named with the token it was queued under.
    pub fn undo(&self, rows: Vec<RowToken>) -> Effect {
        self.undo_then(rows, |result| {
            TaskResult::Calendar(CalendarEvent::Undone { result })
        })
    }

    /// `undo` of mail's undo record `seq`: the reply goes to mail.
    pub fn undo_for_mail(&self, seq: u64, rows: Vec<RowToken>) -> Effect {
        self.undo_then(rows, move |result| {
            TaskResult::Mail(MailEvent::Calendar(MailAnswer::Undone { seq, result }))
        })
    }

    /// `calendar.respond`, its reply handed to the screen `reply` names.
    fn respond_then<F>(&self, request: CalendarRespondRequest, reply: F) -> Effect
    where
        F: FnOnce(SentAnswer, Result<RespondOutcome, OpError>) -> TaskResult + Send + 'static,
    {
        let sent = SentAnswer::of(&request);
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarRespond>(&request).await;
                deliver(&sink, reply(sent, result));
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move {
                let reply: HeldReply = Box::new(move |result| reply(sent, result));
                if let Some(result) = fake.respond(request, reply) {
                    deliver(&sink, result);
                }
            }),
        }
    }

    /// `calendar.undo`, its reply handed to the screen `reply` names.
    fn undo_then<F>(&self, rows: Vec<RowToken>, reply: F) -> Effect
    where
        F: FnOnce(Result<CalendarUndoResponse, OpError>) -> TaskResult + Send + 'static,
    {
        let request = CalendarUndoRequest { rows };
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarUndo>(&request).await;
                deliver(&sink, reply(result));
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move {
                deliver(&sink, reply(fake.undo(request)));
            }),
        }
    }
}

#[cfg(test)]
#[path = "calendar_link_tests.rs"]
mod tests;
