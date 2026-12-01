//! The calendar screen's daemon calls: turning an account's calendar on (a sign-in that asks
//! for the calendar permissions too, waited on and cancellable) and off. Its connector is a
//! second one to the daemon the mail screen's link reaches; tests use `FakeCalendar`.

use std::fmt;

use rail_core::daemon::Connector;
use rail_core::ops::op::{CalendarDisable, CalendarEnableBegin, PendingCancel, PendingWait};
use rail_core::ops::{
    BeginResponse, CalendarDisableRequest, CalendarDisableResponse, CalendarEnableRequest,
    CancelRequest, OpError, PendingId, WaitRequest, WaitResponse,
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
}

/// Names and outcomes only: the sign-in address stays out of the log.
impl fmt::Debug for CalendarEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, ok) = match self {
            Self::Begun { result, .. } => ("Begun", result.is_ok()),
            Self::Waited { result, .. } => ("Waited", result.is_ok()),
            Self::Cancelled { result } => ("Cancelled", result.is_ok()),
            Self::Disabled { result, .. } => ("Disabled", result.is_ok()),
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
}

/// A scripted daemon for the calendar screen's tests: it records each call and answers with
/// what a test set, or a sign-in that begins and finishes, and a disable that succeeds.
#[cfg(test)]
#[derive(Default)]
pub struct FakeCalendar {
    pub calls: std::sync::Mutex<Vec<FakeCalendarCall>>,
    pub begin: std::sync::Mutex<Option<Result<BeginResponse, OpError>>>,
    pub finish: std::sync::Mutex<Option<Result<WaitResponse, OpError>>>,
    pub disable: std::sync::Mutex<Option<Result<CalendarDisableResponse, OpError>>>,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCalendarCall {
    EnableBegin { account: String },
    Wait { id: PendingId },
    Cancel { id: PendingId },
    Disable { account: String },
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
            })
        });
        send(sink, CalendarEvent::Disabled { account, result });
    }
}
