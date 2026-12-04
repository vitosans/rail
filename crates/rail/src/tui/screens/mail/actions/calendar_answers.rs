//! An invitation's answer from mail's reader as an undo record: the record opens when the
//! answer is sent, waiting for the calendar's reply, so `z` never reaches past it to an earlier
//! action. A queued answer's rows become the record's (taken back at once when `z` came first);
//! an answer already given and a refusal spend the record and say so in the calendar's words;
//! a reply for a record a later action replaced only says what it did. `calendar.undo`'s answer
//! is read as mail's own undo's.

use std::iter;

use rail_core::ops::{ActionUndoResponse, CalendarUndoResponse, OpError, RespondOutcome, RowToken};

use super::{LastAction, Record, UNDO_TICKS};
use crate::tui::app::Effect;
use crate::tui::data::{MailAnswer, SentAnswer};
use crate::tui::keys::Action;
use crate::tui::screens::calendar::{done, verb};
use crate::tui::screens::mail::MailScreen;

impl MailScreen {
    /// An invitation's answer sent: from now it is the record `z` takes back, waiting for the
    /// calendar's reply, its grace counted from now. Its seq, for the reply to name.
    pub(in crate::tui::screens::mail) fn calendar_record(&mut self) -> u64 {
        self.actions.seq += 1;
        let seq = self.actions.seq;
        let revision = self.actions.selection.revision();
        let mut record = LastAction::new(seq, 1, self.tick + UNDO_TICKS, Vec::new(), revision);
        record.pending = 1;
        record.kind = Record::Calendar;
        self.replace_last(record);
        seq
    }

    /// The calendar link answered for an invitation's answer, or for its undo.
    pub(super) fn calendar_answered(&mut self, answer: MailAnswer) -> Vec<Effect> {
        match answer {
            MailAnswer::Responded { seq, sent, result } => self.responded(seq, sent, result),
            MailAnswer::Undone { seq, result } => self.calendar_undo_answered(seq, result),
        }
    }

    /// `z` on an invitation's answer once it is queued: `calendar.undo` for its rows.
    pub(super) fn undo_calendar(&mut self, rows: Vec<RowToken>) -> Vec<Effect> {
        let Some(last) = self.actions.last.as_mut() else {
            return Vec::new();
        };
        last.undos += 1;
        vec![self.ctx.calendar.undo_for_mail(last.seq, rows)]
    }

    /// `calendar.respond` answered for record `seq`: queued rows go to the record; an answer
    /// already given and a refusal spend it, and their notice says why, also after `z`.
    fn responded(
        &mut self,
        seq: u64,
        sent: SentAnswer,
        result: Result<RespondOutcome, OpError>,
    ) -> Vec<Effect> {
        let rows = match result {
            Ok(RespondOutcome::Queued { row, occurrence }) => {
                iter::once(row).chain(occurrence).collect()
            }
            Ok(RespondOutcome::Already) => {
                self.spend_calendar_record(seq);
                let text = format!("You already {}.", verb(sent.answer));
                self.status.notify(text, self.tick);
                return Vec::new();
            }
            Err(error) => {
                self.spend_calendar_record(seq);
                self.action_error("answer", &error);
                return Vec::new();
            }
        };
        self.answer_queued(seq, rows, sent)
    }

    /// The answer of record `seq` was queued as `rows`: they are taken back at once if `z` came
    /// first, else kept for `z`, and the notice says what was sent while the grace lasts.
    fn answer_queued(&mut self, seq: u64, rows: Vec<RowToken>, sent: SentAnswer) -> Vec<Effect> {
        let Some(last) = self.actions.last.as_mut().filter(|l| l.seq == seq) else {
            return self.replaced_answer_queued(seq, rows, sent);
        };
        last.pending = last.pending.saturating_sub(1);
        if last.undo_wanted {
            return self.undo_calendar(rows);
        }
        last.rows = rows;
        let left = last.until.saturating_sub(self.tick);
        let key = self.ctx.keymap.label(Action::GlobalUndo);
        let text = format!("{} · {key} undoes", done(sent));
        self.status.notify_for(text, self.tick, left);
        Vec::new()
    }

    /// A later action replaced record `seq` before its answer was queued as `rows`: they are
    /// taken back if `z` was pressed for it, as a replaced thread action's are; else the notice
    /// only says what was sent, since `z` now takes back the later action.
    fn replaced_answer_queued(
        &mut self,
        seq: u64,
        rows: Vec<RowToken>,
        sent: SentAnswer,
    ) -> Vec<Effect> {
        let wanted = self.actions.replaced.get_mut(&seq).is_some_and(|old| {
            old.pending = old.pending.saturating_sub(1);
            old.undos += usize::from(old.undo_wanted);
            old.undo_wanted
        });
        self.drop_older_if_done(seq);
        if wanted {
            return vec![self.ctx.calendar.undo_for_mail(seq, rows)];
        }
        self.status.notify(done(sent), self.tick);
        Vec::new()
    }

    /// Record `seq`'s answer was not queued: the record, current or replaced, is spent.
    fn spend_calendar_record(&mut self, seq: u64) {
        if self.actions.last.as_ref().is_some_and(|l| l.seq == seq) {
            self.actions.last = None;
        } else if let Some(old) = self.actions.replaced.get_mut(&seq) {
            old.pending = old.pending.saturating_sub(1);
            self.drop_older_if_done(seq);
        }
    }

    /// `calendar.undo` answered for an invitation's answer: read as mail's own undo's answer,
    /// which has the same two lists.
    fn calendar_undo_answered(
        &mut self,
        seq: u64,
        result: Result<CalendarUndoResponse, OpError>,
    ) -> Vec<Effect> {
        let result = result.map(|answer| ActionUndoResponse {
            undone: answer.undone,
            too_late: answer.too_late,
        });
        self.undo_answered(seq, result)
    }
}
