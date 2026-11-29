//! Shared split actions, response correlation and overlays over the existing mail screen.

use std::collections::BTreeMap;

use crossterm::event::KeyEvent;
use rail_core::ops::{OpError, splits::*};
use rail_core::splits::setup::SetupWizard;
use rail_core::splits::{ConfigRevision, SplitId, ThreadRef};

use super::MailScreen;
use super::split_setup_flow::{SetupFlow, setup_mode};
use super::splits::{CreationTarget, ManageAction, OpeningTeach, SplitUi, TeachUndo, UiOutcome};
use crate::tui::app::Effect;
use crate::tui::data::ScopeChoice;
use crate::tui::data::split_jobs::SplitEvent;
use crate::tui::data::splits_link::{SplitCommand, SplitReply, UndoRequest, split_error_code};
use crate::tui::keys::Action;

#[path = "split_capture_flow.rs"]
mod capture;
mod cleanup;
mod snapshot;

#[cfg(test)]
#[path = "split_parent_tests.rs"]
mod tests;

pub(super) enum Intent {
    SetEnabled(bool),
    Cleanup,
    Settings,
    Manage,
    TeachBulk {
        threads: Vec<ThreadRef>,
        source: Option<SplitId>,
    },
    Create(Option<CreationTarget>),
    CreateAfterSetup,
    Edit,
}

enum Pending {
    List {
        epoch: u64,
    },
    Enable(bool),
    Cleanup {
        delete_key: bool,
    },
    Manage {
        instance: u64,
        ticket: u64,
        action_seq: Option<u64>,
        creation: Option<PendingCreation>,
    },
    Undo {
        action_seq: u64,
        request: UndoRequest,
        epoch: u64,
    },
    Rules {
        invocation: u64,
    },
    PublicRetry {
        invocation: u64,
        epoch: u64,
    },
}

struct PendingCreation {
    epoch: u64,
    id: SplitId,
    expected_revision: ConfigRevision,
}

#[derive(Default)]
pub(super) struct SplitState {
    pub snapshot: Option<SplitListResponse>,
    pub setup: Option<SetupFlow>,
    pub manager: Option<(u64, SplitUi)>,
    pub opening_teach: Option<OpeningTeach>,
    pub intent: Option<Intent>,
    cleanup_after_disable: Option<ConfigRevision>,
    pending: BTreeMap<u64, Pending>,
    latest_list: u64,
    pub known_revision: i64,
    epoch: u64,
    snapshot_due: bool,
    last_status: Option<(SplitFeatureState, u64, u64, Option<i64>)>,
    status_after_capture: Option<SplitStatusNotice>,
    pub(super) snapshot_current: bool,
    // A membership or counter change does not invalidate the revision used by split.put.
    definitions_current: bool,
    capture: Option<capture::Capture>,
    public_invocation: u64,
}

impl MailScreen {
    pub(super) fn split_overlay_open(&self) -> bool {
        self.split.setup.is_some()
            || self.split.manager.is_some()
            || self.split.opening_teach.is_some()
            || matches!(self.split.intent, Some(Intent::TeachBulk { .. }))
    }

    pub(super) fn split_enabled(&self) -> bool {
        self.split.snapshot.as_ref().is_some_and(|snapshot| {
            matches!(
                snapshot.feature_state,
                SplitFeatureState::Ready | SplitFeatureState::Paused
            )
        })
    }

    pub(super) fn split_action_available(&self, action: Action) -> bool {
        if let Some(action) = capture::public_action(action) {
            return self.public_split_available(action);
        }
        let can_create = self.split.last_status.map_or_else(
            || self.split_enabled(),
            |(state, ..)| matches!(state, SplitFeatureState::Ready | SplitFeatureState::Paused),
        );
        match action {
            Action::SplitToggle => self.focus != super::Focus::Compose,
            Action::SplitSetup => self.ctx.split_setup_recorded || self.split_enabled(),
            Action::SplitCleanup => self.split.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.feature_state == SplitFeatureState::Disabled
                    && (self.ctx.split_setup_recorded || !snapshot.definitions.is_empty())
            }),
            Action::SplitManage => self.ctx.split_setup_recorded || can_create,
            Action::SplitCreate => can_create,
            Action::SplitNext | Action::SplitPrevious => self.sidebar.split_rows().next().is_some(),
            Action::SplitEdit => {
                self.split_enabled() && matches!(self.scope, ScopeChoice::Split { .. })
            }
            _ => true,
        }
    }

    pub(super) fn split_action_description(&self, action: Action) -> &'static str {
        match action {
            Action::SplitToggle if self.split_enabled() => {
                "Disable split inboxes (stop sending email content to TypeSafe)"
            }
            Action::SplitSetup
                if self
                    .split
                    .snapshot
                    .as_ref()
                    .is_some_and(|snapshot| setup_mode(snapshot) == SplitSetupMode::Repair) =>
            {
                "Repair Jev setup"
            }
            _ => action.description(),
        }
    }

    pub(super) fn split_action(&mut self, action: Action) -> Option<Vec<Effect>> {
        if let Some(action) = capture::public_action(action) {
            return Some(self.public_split_action(action));
        }
        let intent = match action {
            Action::SplitToggle => Intent::SetEnabled(!self.split_enabled()),
            Action::SplitCleanup => Intent::Cleanup,
            Action::SplitSetup => Intent::Settings,
            Action::SplitManage => Intent::Manage,
            Action::SplitCreate => Intent::Create(self.split_creation_target()),
            Action::SplitEdit => Intent::Edit,
            Action::SplitNext | Action::SplitPrevious => {
                return Some(self.next_split(action == Action::SplitNext));
            }
            _ => return None,
        };
        if !self.split_action_available(action) || self.split_control_busy() {
            return Some(Vec::new());
        }
        self.split.capture = None;
        if matches!(intent, Intent::Create(_) | Intent::Manage)
            && self.split.definitions_current
            && let Some(snapshot) = self.split.snapshot.clone()
        {
            let mut effects = self.open_split_manager(intent, snapshot);
            effects.extend(self.read_split_snapshot());
            return Some(effects);
        }
        self.split.intent = Some(intent);
        Some(self.read_split_snapshot())
    }

    fn split_control_busy(&self) -> bool {
        self.split.intent.is_some()
            || self.split_overlay_open()
            || self
                .split
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::Enable(_) | Pending::Cleanup { .. }))
    }

    fn split_send(&mut self, command: SplitCommand, mut pending: Pending) -> Vec<Effect> {
        let seq = self.next_seq();
        let retained = (matches!(pending, Pending::Manage { .. })
            && matches!(
                command,
                SplitCommand::Route(_)
                    | SplitCommand::Reset(_)
                    | SplitCommand::TeachApply(_)
                    | SplitCommand::TeachFeedback(_)
                    | SplitCommand::TeachBulkApply(_)
            ))
        .then(|| command.clone());
        let changes_definitions = matches!(
            command,
            SplitCommand::Enable(_)
                | SplitCommand::Put(_)
                | SplitCommand::Delete(_)
                | SplitCommand::Reorder(_)
        );
        let Some(effect) = self.ctx.link.split_command(seq, command) else {
            return Vec::new();
        };
        if changes_definitions {
            self.split.definitions_current = false;
        }
        if let Some(command) = retained
            && let Pending::Manage {
                action_seq,
                instance,
                ..
            } = &mut pending
        {
            *action_seq = Some(self.reserve_split_undo(command, *instance));
        }
        if matches!(pending, Pending::List { .. }) {
            self.split.latest_list = seq;
        }
        self.split.pending.insert(seq, pending);
        vec![effect]
    }

    pub(super) fn send_split_undo(&mut self, action_seq: u64, request: UndoRequest) -> Vec<Effect> {
        self.split_send(
            request.command(),
            Pending::Undo {
                action_seq,
                request,
                epoch: self.split.epoch,
            },
        )
    }

    pub(super) fn split_event(&mut self, event: SplitEvent) -> Vec<Effect> {
        match event {
            SplitEvent::CreationContext { instance, result } => {
                if let Some((id, manager)) = &mut self.split.manager
                    && *id == instance
                {
                    manager.finish_creation_context(result.ok().flatten());
                }
                Vec::new()
            }
            SplitEvent::Captured { invocation, result } => self.split_captured(invocation, result),
            SplitEvent::Connected {
                instance,
                epoch,
                result,
            } => self.split_setup_connected(instance, epoch, result),
            SplitEvent::Setup {
                instance,
                epoch,
                event,
            } => self.split_setup_answer(instance, epoch, event),
            SplitEvent::Command { seq, result } => self.split_answer(seq, result),
        }
    }

    fn split_answer(&mut self, seq: u64, result: Result<SplitReply, OpError>) -> Vec<Effect> {
        let Some(pending) = self.split.pending.remove(&seq) else {
            return Vec::new();
        };
        match pending {
            Pending::List { epoch } => self.split_list_answer(seq, epoch, result),
            Pending::Enable(enabled) => self.split_enabled_reply(enabled, result),
            Pending::Cleanup { delete_key } => self.split_cleanup_reply(delete_key, result),
            Pending::Manage {
                instance,
                ticket,
                action_seq,
                creation,
            } => {
                let mut effects = self.apply_created_split(creation, &result);
                effects.extend(self.split_manager_reply(instance, ticket, action_seq, result));
                effects
            }
            Pending::Undo {
                action_seq,
                request,
                epoch,
            } => self.split_undo_answer(action_seq, request, epoch == self.split.epoch, result),
            Pending::Rules { invocation } => self.public_rules_answer(invocation, result),
            Pending::PublicRetry { invocation, epoch } => {
                self.public_retry_answer(invocation, epoch, result)
            }
        }
    }

    pub(super) fn refresh_teach_membership(&mut self) -> Vec<Effect> {
        let Some((instance, manager)) = self.split.manager.as_mut() else {
            return Vec::new();
        };
        let instance = *instance;
        let Some(effect) = manager.refresh_teach() else {
            return Vec::new();
        };
        self.split_manager_outcome(
            instance,
            UiOutcome {
                effect: Some(effect),
                ..UiOutcome::default()
            },
        )
    }

    fn apply_split_intent(&mut self, intent: Intent) -> Vec<Effect> {
        let Some(snapshot) = self.split.snapshot.clone() else {
            return Vec::new();
        };
        match intent {
            Intent::SetEnabled(enabled) => self.split_send(
                SplitCommand::Enable(SplitEnableRequest {
                    enabled,
                    expected_revision: snapshot.revision,
                }),
                Pending::Enable(enabled),
            ),
            Intent::Settings => {
                let mode = setup_mode(&snapshot);
                self.open_split_setup(SetupWizard::new(mode, snapshot.revision))
            }
            Intent::Cleanup => {
                self.offer_split_cleanup(&snapshot);
                Vec::new()
            }
            Intent::Create(_) if !self.split_enabled() => {
                self.status
                    .notify("Split inboxes are currently unavailable.", self.tick);
                Vec::new()
            }
            Intent::CreateAfterSetup if !snapshot.local_routing_ready() => {
                self.status.notify(
                    "Split inboxes are currently unavailable. Check Manage splits for status.",
                    self.tick,
                );
                Vec::new()
            }
            Intent::Manage
            | Intent::Create(_)
            | Intent::CreateAfterSetup
            | Intent::Edit
            | Intent::TeachBulk { .. } => self.open_split_manager(intent, snapshot),
        }
    }

    fn open_split_manager(&mut self, intent: Intent, snapshot: SplitListResponse) -> Vec<Effect> {
        let instance = self.next_seq();
        let mut manager = SplitUi::new(snapshot, self.ctx.field_keys);
        if let ScopeChoice::Split { id, .. } = self.scope {
            manager.select(id);
        }
        let mut effects = Vec::new();
        match intent {
            Intent::TeachBulk { threads, source } => manager.open_bulk_teach(threads, source),
            Intent::Create(Some(target)) => {
                let thread = target.thread_id;
                let message = target.message.as_ref().map(|(id, _)| *id);
                if manager.open_creation_context(target) {
                    effects.push(
                        self.ctx
                            .store
                            .split_creation_context(instance, thread, message),
                    );
                }
            }
            Intent::Create(None) | Intent::CreateAfterSetup => {
                manager.manage(ManageAction::New);
            }
            Intent::Edit => {
                manager.manage(ManageAction::Edit);
            }
            _ => {}
        }
        self.split.manager = Some((instance, manager));
        self.chord.clear();
        effects
    }

    fn split_enabled_reply(
        &mut self,
        enabled: bool,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        match result {
            Ok(SplitReply::Enable(answer)) => {
                if enabled && let Some(model) = SetupWizard::from_enable(&answer) {
                    self.ctx.split_setup_recorded = false;
                    return self.open_split_setup(model);
                }
                if answer.state == SplitApplyState::RepairRequired {
                    self.ctx.split_setup_recorded = true;
                    return self.open_split_setup(SetupWizard::new(
                        SplitSetupMode::Repair,
                        answer.revision,
                    ));
                }
                if !enabled
                    && matches!(
                        answer.state,
                        SplitApplyState::Applied | SplitApplyState::SavedPendingReconcile
                    )
                {
                    self.split.cleanup_after_disable = Some(answer.revision);
                }
                self.status.notify(
                    match answer.state {
                        SplitApplyState::SavedPendingReconcile => {
                            "Split inbox settings saved; still applying."
                        }
                        SplitApplyState::Applied if enabled => "Split inboxes enabled.",
                        SplitApplyState::Applied => "Split inboxes disabled.",
                        SplitApplyState::SetupRequired | SplitApplyState::RepairRequired => {
                            "Split inbox setup needs attention."
                        }
                    },
                    self.tick,
                );
            }
            _ => self.status.notify(
                "Split inbox settings were not confirmed. Reload before trying again.",
                self.tick,
            ),
        }
        self.read_split_snapshot()
    }

    pub(super) fn split_manager_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
        let teach_undo = self.teach_undo_state();
        if teach_undo == TeachUndo::Available
            && key.kind == KeyEventKind::Press
            && key.code == KeyCode::Char('u')
            && key.modifiers == KeyModifiers::NONE
        {
            return self.mail_action(Action::GlobalUndo).unwrap_or_default();
        }
        if teach_undo == TeachUndo::Undoing
            && matches!(key.code, KeyCode::Char('i' | 'e' | 'r' | 't' | 'f'))
        {
            return Vec::new();
        }
        let teach_control = self.split_teach_control(key);
        if teach_control {
            self.chord.clear();
        }
        if !teach_control && key.kind != KeyEventKind::Release && self.split_manager_undo_keys() {
            use crate::tui::keys::{Resolved, View};
            match self
                .ctx
                .keymap
                .resolve(&[View::Global], &mut self.chord, key)
            {
                Resolved::Action(Action::GlobalUndo) => {
                    return self.mail_action(Action::GlobalUndo).unwrap_or_default();
                }
                Resolved::Pending => return Vec::new(),
                _ => {}
            }
        }
        let Some((instance, manager)) = self.split.manager.as_mut() else {
            return Vec::new();
        };
        let instance = *instance;
        let outcome = manager.key(key);
        self.split_manager_outcome(instance, outcome)
    }

    fn split_teach_control(&self, key: KeyEvent) -> bool {
        use crossterm::event::{KeyCode, KeyModifiers};
        let Some((_, manager)) = self.split.manager.as_ref() else {
            return false;
        };
        let bulk = manager.page() == super::splits::Page::TeachBulk;
        if !bulk && manager.teach_thread().is_none() {
            return false;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => true,
            _ if key.modifiers != KeyModifiers::NONE => false,
            KeyCode::Char('i' | 'e' | 'r' | 't' | 'u' | 'f') => true,
            KeyCode::Enter
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Char('p' | 's') => bulk,
            _ => false,
        }
    }

    fn split_manager_undo_keys(&self) -> bool {
        if self.teach_undo_state() == TeachUndo::Available {
            return true;
        }
        let Some((instance, manager)) = self.split.manager.as_ref() else {
            return false;
        };
        manager.page() == super::splits::Page::Manage
            || (manager.is_busy()
                && self.split.pending.values().any(|pending| match pending {
                    Pending::Manage {
                        instance: owner,
                        action_seq: Some(_),
                        ..
                    } => owner == instance,
                    _ => false,
                }))
    }

    pub(super) fn split_paste(&mut self, text: &str) -> Vec<Effect> {
        if let Some(setup) = self.split.setup.as_mut() {
            setup.screen.paste(text);
            return Vec::new();
        }
        let Some((instance, manager)) = self.split.manager.as_mut() else {
            return Vec::new();
        };
        let instance = *instance;
        let outcome = manager.paste(text);
        self.split_manager_outcome(instance, outcome)
    }

    fn split_manager_reply(
        &mut self,
        instance: u64,
        ticket: u64,
        action_seq: Option<u64>,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        // A current Preview is a read; invalidated snapshots still need refresh.
        let teach_read = matches!(
            &result,
            Ok(SplitReply::TeachRead(_) | SplitReply::TeachBulkRead(_))
        );
        let refresh_after_success = result.is_ok()
            && !teach_read
            && (!self.split.snapshot_current || !matches!(&result, Ok(SplitReply::Preview(_))));
        let (notice_current, mut effects) = action_seq.map_or((true, Vec::new()), |seq| {
            self.split_commit_answer(seq, &result)
        });
        let mut outcome = self
            .split
            .manager
            .as_mut()
            .filter(|(id, _)| *id == instance)
            .map(|(_, ui)| match result {
                Ok(reply) => ui.finish(ticket, Ok(reply)),
                Err(error) => ui.command_failed(ticket, split_error_code(&error), &error.message),
            });
        if !notice_current && let Some(outcome) = outcome.as_mut() {
            outcome.notice = None;
        }
        if let Some(outcome) = outcome {
            effects.extend(self.split_manager_outcome(instance, outcome));
        } else if action_seq.is_some() && notice_current && !self.split_overlay_open() {
            self.status.notify("Split choices saved. Undo", self.tick);
        }
        if refresh_after_success {
            effects.extend(self.read_split_snapshot());
            effects.extend(self.dirty());
        }
        effects
    }

    fn split_manager_outcome(&mut self, instance: u64, outcome: UiOutcome) -> Vec<Effect> {
        let mut effects = Vec::new();
        if outcome.unavailable_split.is_some_and(
            |unavailable| matches!(self.scope, ScopeChoice::Split { id, .. } if id == unavailable),
        ) {
            effects.extend(self.set_scope(ScopeChoice::Unsorted));
        }
        if let Some(notice) = outcome.notice {
            self.status.notify(notice.text, self.tick);
        }
        if let Some(effect) = outcome.effect {
            let creation = match &effect.command {
                SplitCommand::Put(put) if put.create => Some(PendingCreation {
                    epoch: self.split.epoch,
                    id: put.definition.id,
                    expected_revision: put.expected_revision.clone(),
                }),
                _ => None,
            };
            effects.extend(self.split_send(
                effect.command,
                Pending::Manage {
                    instance,
                    ticket: effect.ticket,
                    action_seq: None,
                    creation,
                },
            ));
        }
        if outcome.close {
            self.split.manager = None;
        }
        if outcome.refresh {
            effects.extend(self.read_split_snapshot());
        }
        effects
    }

    fn apply_created_split(
        &mut self,
        creation: Option<PendingCreation>,
        result: &Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        let (Some(creation), Ok(SplitReply::Put(put)), Some(snapshot)) =
            (creation, result, self.split.snapshot.as_mut())
        else {
            return Vec::new();
        };
        if creation.epoch != self.split.epoch
            || creation.id != put.definition.id
            || creation.expected_revision != snapshot.revision
        {
            return Vec::new();
        }
        snapshot.definitions.push(put.definition.clone());
        snapshot.revision.clone_from(&put.revision);
        // A List started before the commit could otherwise restore the old definitions.
        // The normal successful-write path immediately requests a fresh List for counts.
        self.split
            .pending
            .retain(|_, request| !matches!(request, Pending::List { .. }));
        self.refresh_split_rows()
    }
}
