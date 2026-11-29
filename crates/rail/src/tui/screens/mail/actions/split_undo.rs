//! Split commits in the existing global action order, independent of overlay lifetime.

use std::time::{Duration, Instant};

use rail_core::ops::{
    OpError,
    splits::{SplitErrorCode, SplitTeachBulkUndoRequest, SplitTeachUndoRequest, SplitUndoResponse},
};
use rail_core::splits::{RulesRevision, SplitId, ThreadRef};

use super::{LastAction, MailScreen, Record};
use crate::tui::app::Effect;
use crate::tui::data::splits_link::{
    SplitCommand, SplitReply, UndoRequest, split_error_code, valid_bulk_teach_commit,
    valid_teach_commit,
};
use crate::tui::screens::mail::selection::{Picked, Selection};
use crate::tui::screens::mail::splits::{TeachUndo, valid_outcomes};

const SPLIT_UNDO_TICKS: usize = 2_400;
const SPLIT_UNDO_GRACE: Duration = Duration::from_secs(600);

pub(super) struct SplitUndo {
    instance: u64,
    command: SplitCommand,
    undo: Option<UndoRequest>,
}

/// Identifies the original dialog and lesson independently of the global undo slot.
struct UndoOrigin {
    group_owner: Option<u64>,
    teach_target: Option<(u64, ThreadRef)>,
    lesson: Option<SplitId>,
}

impl UndoOrigin {
    fn new(record: &LastAction, request: &UndoRequest, current_connection: bool) -> Self {
        let split = record.split.as_ref();
        let current = split.filter(|_| current_connection);
        let group_owner = current
            .filter(|_| matches!(request, UndoRequest::TeachBulk(_)))
            .map(|split| split.instance);
        let teach_target =
            current.and_then(|split| Some((split.instance, split.conversation()?.clone())));
        let lesson = split.and_then(|split| match &split.command {
            SplitCommand::TeachApply(request)
                if request.learn_similar || request.forget_example =>
            {
                Some(request.split_id)
            }
            SplitCommand::TeachFeedback(request) => Some(request.split_id),
            _ => None,
        });
        Self {
            group_owner,
            teach_target,
            lesson,
        }
    }
}

impl SplitUndo {
    fn conversation(&self) -> Option<&rail_core::splits::ThreadRef> {
        match &self.command {
            SplitCommand::TeachApply(request) => Some(&request.thread),
            SplitCommand::TeachFeedback(request) => Some(&request.thread),
            SplitCommand::Route(request)
                if request.scope == rail_core::splits::SplitScope::Conversation
                    && request.threads.len() == 1 =>
            {
                request.threads.first()
            }
            SplitCommand::Reset(request)
                if request.scope == rail_core::splits::SplitScope::Conversation =>
            {
                Some(&request.thread)
            }
            _ => None,
        }
    }

    fn take_selection(&self, selection: &mut Selection) -> Vec<(i64, Picked)> {
        match &self.command {
            SplitCommand::TeachBulkApply(request) => {
                selection.take_conversations(request.items.iter().map(|item| &item.thread))
            }
            SplitCommand::Route(request) => selection.take_conversations(&request.threads),
            SplitCommand::Reset(request) => selection.take_conversations([&request.thread]),
            _ => selection.take_conversations(self.conversation()),
        }
    }

    fn committed_undo(&self, reply: &SplitReply) -> Option<UndoRequest> {
        match (&self.command, reply) {
            (SplitCommand::TeachBulkApply(request), SplitReply::Route(answer))
                if valid_bulk_teach_commit(request, answer) =>
            {
                Some(UndoRequest::TeachBulk(SplitTeachBulkUndoRequest {
                    threads: request
                        .items
                        .iter()
                        .map(|item| item.thread.clone())
                        .collect(),
                    split_id: request.split_id,
                    expected_epoch: request.expected_epoch,
                    expected_revision: request.expected_revision.clone(),
                    expected_rules_revision: answer.rules_revision,
                    undo_token: answer.undo_token,
                }))
            }
            (SplitCommand::Route(request), SplitReply::Route(answer))
                if valid_outcomes(request, &answer.selected_outcomes) =>
            {
                Some(UndoRequest::General(answer.undo_token))
            }
            (command, SplitReply::Route(answer)) => {
                let request = command
                    .teach_filing()
                    .filter(|request| valid_teach_commit(request, answer))?;
                Some(UndoRequest::Selected(SplitTeachUndoRequest {
                    thread: request.thread.clone(),
                    split_id: request.split_id,
                    expected_epoch: request.expected_epoch,
                    expected_revision: request.expected_revision.clone(),
                    expected_rules_revision: answer.rules_revision,
                    undo_token: answer.undo_token,
                }))
            }
            (SplitCommand::Reset(_), SplitReply::Reset(answer)) => {
                Some(UndoRequest::General(answer.undo_token))
            }
            _ => None,
        }
    }
}

impl MailScreen {
    /// Called only after a Route/Reset transport effect was created successfully.
    pub(in crate::tui::screens::mail) fn reserve_split_undo(
        &mut self,
        command: SplitCommand,
        instance: u64,
    ) -> u64 {
        self.actions.seq += 1;
        let seq = self.actions.seq;
        let split = SplitUndo {
            instance,
            command,
            undo: None,
        };
        let selected = if self.begin_list_action() {
            split.take_selection(&mut self.actions.selection)
        } else {
            Vec::new()
        };
        let mut record = LastAction::new(
            seq,
            0,
            self.tick + SPLIT_UNDO_TICKS,
            selected,
            self.actions.selection.revision(),
        );
        record.kind = Record::Split;
        record.split = Some(split);
        record.pending = 1;
        record.deadline = Instant::now() + SPLIT_UNDO_GRACE;
        self.replace_last(record);
        seq
    }

    pub(in crate::tui::screens::mail) fn split_undo_available(&self) -> bool {
        self.actions.last.as_ref().is_some_and(|record| {
            record.kind == Record::Split
                && !record.undo_wanted
                && self.tick < record.until
                && Instant::now() < record.deadline
                && record
                    .split
                    .as_ref()
                    .is_some_and(|split| split.undo.is_some())
        })
    }

    pub(in crate::tui::screens::mail) fn split_undo_label(&self) -> &'static str {
        match self
            .actions
            .last
            .as_ref()
            .and_then(|record| record.split.as_ref())
            .and_then(|split| split.undo.as_ref())
        {
            Some(UndoRequest::TeachBulk(_)) => "Undo group teaching",
            _ => "Undo split move",
        }
    }

    /// Offer inline Undo only for the conversation or group that created the current record.
    pub(in crate::tui::screens::mail) fn teach_undo_state(&self) -> TeachUndo {
        let Some((instance, ui)) = self.split.manager.as_ref() else {
            return TeachUndo::Unavailable;
        };
        if ui.example_prompt_open() {
            return TeachUndo::Unavailable;
        }
        if ui.page() == crate::tui::screens::mail::splits::Page::TeachBulk {
            let Some(record) = self.actions.last.as_ref().filter(|record| {
                self.tick < record.until && Instant::now() < record.deadline
                    && record.split.as_ref().is_some_and(|split| split.instance == *instance
                        && matches!(&split.undo, Some(UndoRequest::TeachBulk(request)) if ui.matches_bulk_undo(request)))
            }) else { return TeachUndo::Unavailable };
            return if record.undo_wanted {
                TeachUndo::Undoing
            } else {
                TeachUndo::Available
            };
        }
        let Some(thread) = ui.teach_thread() else {
            return TeachUndo::Unavailable;
        };
        let Some(record) = self.actions.last.as_ref().filter(|record| {
            self.tick < record.until
                && Instant::now() < record.deadline
                && record.split.as_ref().is_some_and(|split| {
                    split.instance == *instance && split.conversation() == Some(thread)
                        && match &split.command {
                            command @ (SplitCommand::TeachApply(_) | SplitCommand::TeachFeedback(_)) => record.undo_wanted
                                || (ui.matches_teach_action(command)
                                    && !matches!(split.undo.as_ref(), Some(UndoRequest::Selected(undo)) if undo.expected_rules_revision != ui.snapshot.rules_revision)),
                            _ => ui.snapshot.local_routing_ready(),
                        }
                })
        }) else {
            return TeachUndo::Unavailable;
        };
        if record.undo_wanted {
            TeachUndo::Undoing
        } else {
            TeachUndo::Available
        }
    }

    /// The same GlobalUndo entry point handles a split record and a pending early press.
    pub(super) fn undo_split_action(&mut self) -> Vec<Effect> {
        let Some(mut record) = self.actions.last.take() else {
            return Vec::new();
        };
        if record.undo_wanted {
            self.actions.last = Some(record);
            return Vec::new();
        }
        if Instant::now() >= record.deadline || self.tick >= record.until {
            self.status.notify("Too late to undo.", self.tick);
            return Vec::new();
        }
        record.undo_wanted = true;
        self.status.notify("undoing…", self.tick);
        let effects = self.queue_split_undo(&mut record);
        self.actions.last = Some(record);
        effects
    }

    fn queue_split_undo(&mut self, record: &mut LastAction) -> Vec<Effect> {
        if record.pending > 0 || record.undos > 0 {
            return Vec::new();
        }
        let Some(request) = record.split.as_ref().and_then(|split| split.undo.clone()) else {
            return Vec::new();
        };
        let effects = self.send_split_undo(record.seq, request);
        if effects.is_empty() {
            record.undo_wanted = false;
        } else {
            record.undos = 1;
        }
        effects
    }

    /// True allows the current overlay's success notice; old replies cannot replace it.
    pub(in crate::tui::screens::mail) fn split_commit_answer(
        &mut self,
        seq: u64,
        result: &Result<SplitReply, OpError>,
    ) -> (bool, Vec<Effect>) {
        let Some((current, mut record)) = self.take_split_record(seq) else {
            return (false, Vec::new());
        };
        let undo = result.as_ref().ok().and_then(|reply| {
            record
                .split
                .as_ref()
                .and_then(|split| split.committed_undo(reply))
        });
        let Some(undo) = undo else {
            if current {
                if result
                    .as_ref()
                    .is_err_and(|error| split_error_code(error).is_some())
                {
                    self.actions
                        .selection
                        .restore(record.selection_revision, record.selected);
                }
                self.status.notify(
                    "Split choices were not confirmed. Open routing rules to review.",
                    self.tick,
                );
            }
            return (false, Vec::new());
        };
        record.pending = 0;
        if let Some(split) = record.split.as_mut() {
            split.undo = Some(undo);
        }
        // The server remains authoritative if the commit preceded delivery of its token.
        record.until = self.tick + SPLIT_UNDO_TICKS;
        record.deadline = Instant::now() + SPLIT_UNDO_GRACE;
        let notice = current && !record.undo_wanted;
        let effects = if record.undo_wanted {
            self.queue_split_undo(&mut record)
        } else {
            Vec::new()
        };
        self.keep_split_record(current, record);
        (notice, effects)
    }

    fn take_split_record(&mut self, seq: u64) -> Option<(bool, LastAction)> {
        if self
            .actions
            .last
            .as_ref()
            .is_some_and(|record| record.seq == seq && record.kind == Record::Split)
        {
            self.actions.last.take().map(|record| (true, record))
        } else {
            self.actions
                .replaced
                .remove(&seq)
                .filter(|record| record.kind == Record::Split)
                .map(|record| (false, record))
        }
    }

    fn keep_split_record(&mut self, current: bool, record: LastAction) {
        if current {
            self.actions.last = Some(record);
        } else if record.pending > 0 || record.undos > 0 {
            self.actions.replaced.insert(record.seq, record);
        }
    }

    pub(in crate::tui::screens::mail) fn split_undo_answer(
        &mut self,
        seq: u64,
        request: UndoRequest,
        current_connection: bool,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        let Some((current, record)) = self.take_pending_undo(seq, &request) else {
            return Vec::new();
        };
        let selected = matches!(request, UndoRequest::Selected(_));
        let origin = UndoOrigin::new(&record, &request, current_connection);
        let feedback = match result {
            Ok(SplitReply::Undo(answer)) if confirms_undo(&request, &answer) => {
                self.apply_undo_revision(&origin, &answer, current_connection);
                let message = match request {
                    UndoRequest::TeachBulk(_) => "Group undone.",
                    UndoRequest::Selected(_) => "Undo saved.",
                    UndoRequest::General(_) => "Split choices restored.",
                };
                current.then_some((message, Some(answer.rules_revision)))
            }
            other => self
                .reject_split_undo(current, record, &origin, selected, &other)
                .map(|message| (message, None)),
        };
        let mut effects = Vec::new();
        if let Some((message, revision)) = feedback {
            effects =
                self.show_undo_feedback(&origin, selected, current_connection, message, revision);
        }
        effects.extend(self.read_split_snapshot());
        effects.extend(self.dirty());
        effects
    }

    fn take_pending_undo(&mut self, seq: u64, request: &UndoRequest) -> Option<(bool, LastAction)> {
        let (current, mut record) = self.take_split_record(seq)?;
        if record.undos != 1
            || record
                .split
                .as_ref()
                .and_then(|split| split.undo.as_ref())
                .map(UndoRequest::token)
                != Some(request.token())
        {
            self.keep_split_record(current, record);
            return None;
        }
        record.undos = 0;
        Some((current, record))
    }

    fn apply_undo_revision(
        &mut self,
        origin: &UndoOrigin,
        answer: &SplitUndoResponse,
        current_connection: bool,
    ) {
        if current_connection {
            self.split.known_revision = self.split.known_revision.max(answer.view_revision.0);
        }
        if let Some((instance, manager)) = self.split.manager.as_mut() {
            if origin.group_owner == Some(*instance) {
                manager.bulk_undone(answer);
            }
            if origin.teach_target.as_ref().is_some_and(|(owner, thread)| {
                instance == owner && manager.teach_thread() == Some(thread)
            }) {
                manager.observe_revisions(answer.view_revision, answer.rules_revision);
            }
        }
    }

    fn reject_split_undo(
        &mut self,
        current: bool,
        mut record: LastAction,
        origin: &UndoOrigin,
        selected: bool,
        result: &Result<SplitReply, OpError>,
    ) -> Option<&'static str> {
        let code = result.as_ref().err().and_then(split_error_code);
        let feedback = current.then(|| {
            let message = match result {
                Ok(_) if selected => crate::tui::screens::mail::splits::selected_error(
                    Some(SplitErrorCode::InvalidResponse),
                    "",
                ),
                Err(error) if selected && code.is_some() => {
                    crate::tui::screens::mail::splits::selected_error(code, &error.message)
                }
                _ => undo_failure(code),
            };
            if let Some((instance, manager)) = self.split.manager.as_mut()
                && origin.group_owner == Some(*instance)
            {
                manager.bulk_undo_failed(message);
            }
            message
        });
        if !matches!(
            code,
            Some(SplitErrorCode::UndoConflict | SplitErrorCode::UndoExpired)
        ) {
            record.undo_wanted = false;
            self.keep_split_record(current, record);
        }
        feedback
    }

    fn show_undo_feedback(
        &mut self,
        origin: &UndoOrigin,
        selected: bool,
        current_connection: bool,
        mut message: &'static str,
        revision: Option<RulesRevision>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut show_status = !selected || (current_connection && !self.split_overlay_open());
        if let (Some((owner, thread)), Some((instance, manager))) =
            (&origin.teach_target, self.split.manager.as_mut())
            && *instance == *owner
            && manager.teach_thread() == Some(thread)
        {
            show_status = true;
            if let Some(revision) = revision {
                manager.teach_undo_committed(revision, origin.lesson);
                message = "Undo saved.";
                effects = self.refresh_teach_membership();
            } else {
                manager.require_snapshot();
                manager.teach_feedback(message);
            }
        }
        if show_status {
            self.status.notify(message, self.tick);
        }
        effects
    }
}

fn confirms_undo(request: &UndoRequest, answer: &SplitUndoResponse) -> bool {
    match request {
        UndoRequest::Selected(origin) => answer.rules_revision.0 > origin.expected_rules_revision.0,
        UndoRequest::TeachBulk(origin) => {
            answer.rules_revision.0 > origin.expected_rules_revision.0
        }
        UndoRequest::General(_) => true,
    }
}

fn undo_failure(code: Option<SplitErrorCode>) -> &'static str {
    match code {
        Some(SplitErrorCode::UndoConflict) => {
            "Could not undo because these choices changed. Open routing rules to review."
        }
        Some(SplitErrorCode::UndoExpired) => "This undo expired. Open routing rules to review.",
        _ => "Split undo was not confirmed. Try Undo again or open routing rules to review.",
    }
}
