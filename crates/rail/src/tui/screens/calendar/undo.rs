//! `z` over the calendar: the newest queued answer, while its grace lasts, goes back with
//! `calendar.undo`, and its answer gets mail's words. While an answer is still out, `z` waits
//! for its reply. Mail keeps its own record, so each screen's `z` takes back its own.

use std::time::Instant;

use rail_core::ops::{CalendarUndoResponse, OpError, RowToken, UNDO_DOUBT, UNDO_GRACE};

use super::CalendarScreen;
use crate::tui::app::Effect;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;

/// What `z` says with no queued answer to take back.
const NOTHING_TO_UNDO: &str = "Nothing to undo.";
/// What `z` says from when it takes an answer back, or waits to, until the daemon answers.
const UNDOING: &str = "undoing…";

/// The newest queued answer, while `z` can take it back.
pub(super) struct LastWrite {
    /// The rows the daemon queued, each with the token it was queued under.
    pub(super) rows: Vec<RowToken>,
    /// When `UNDO_GRACE` of wall time has passed: ticks stop while the terminal is suspended,
    /// so `until` alone could offer `z` after the answer was sent.
    deadline: Instant,
    /// The tick the undo notice runs out at.
    until: usize,
}

impl LastWrite {
    /// An answer queued as `row`, with `occurrence` too when a series answer also changed the
    /// occurrence shown, at `tick`.
    pub(super) fn new(row: RowToken, occurrence: Option<RowToken>, tick: usize) -> Self {
        Self {
            rows: std::iter::once(row).chain(occurrence).collect(),
            deadline: Instant::now() + UNDO_GRACE,
            until: tick + UNDO_TICKS,
        }
    }
}

impl CalendarScreen {
    /// `z`: while an answer is out, wait for its reply, which takes it back once queued; else
    /// take back the newest queued answer.
    pub(super) fn undo(&mut self) -> Vec<Effect> {
        if self.answers.waiting.is_some() {
            self.answers.undo_wanted = true;
            self.status.notify(UNDOING, self.tick);
            return Vec::new();
        }
        self.take_back()
    }

    /// The newest queued answer back, all its rows in one request, while its grace lasts.
    /// Either way the record is spent.
    pub(super) fn take_back(&mut self) -> Vec<Effect> {
        let Some(last) = self.answers.last.take() else {
            self.status.notify(NOTHING_TO_UNDO, self.tick);
            return Vec::new();
        };
        if Instant::now() >= last.deadline || self.tick >= last.until {
            self.status.notify("Too late to undo.", self.tick);
            return Vec::new();
        }
        self.status.notify(UNDOING, self.tick);
        vec![self.ctx.link.undo(last.rows)]
    }

    /// `calendar.undo` answered: mail's words for what came back.
    pub(super) fn undone(&mut self, result: Result<CalendarUndoResponse, OpError>) {
        match result {
            Ok(answer) => {
                if !answer.in_doubt.is_empty() {
                    self.status
                        .error(UNDO_DOUBT.to_string(), self.ctx.clock.now(), self.tick);
                }
                let late = !answer.too_late.is_empty();
                let text = match (late, answer.undone.is_empty()) {
                    (true, false) => "undone in part: some were already sent",
                    (true, true) => "too late to undo",
                    (false, _) => "undone",
                };
                self.status.notify(text, self.tick);
            }
            Err(error) => {
                tracing::warn!(code = ?error.code, "a calendar undo request failed");
                let text = format!("Could not undo: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }
}

#[cfg(test)]
impl CalendarScreen {
    /// As if the terminal was suspended past the grace: the ticks did not move.
    pub(super) fn pass_undo_deadline(&mut self) {
        if let Some(last) = self.answers.last.as_mut() {
            last.deadline = Instant::now();
        }
    }
}
