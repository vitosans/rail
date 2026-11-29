//! Immutable public-action capture, followed by a correlated read of singleton rules.

use std::collections::BTreeMap;

use rail_core::ops::{OpError, splits::*};
use rail_core::splits::{RuleDecision, SplitId, ThreadRef};

use super::{CreationTarget, MailScreen, OpeningTeach, Pending};
use crate::tui::app::Effect;
use crate::tui::data::split_jobs::CaptureRead;
use crate::tui::data::splits_link::{SplitCommand, SplitReply, split_error_code};
use crate::tui::data::{ReadError, ScopeChoice};
use crate::tui::keys::Action;
use crate::tui::screens::mail::Focus;
use crate::tui::screens::mail::split_public_actions::{
    PublicSplitAction, prepare_public_split_action,
};
use crate::tui::screens::mail::splits::selected_error;

pub(super) struct Capture {
    invocation: u64,
    epoch: u64,
    action: PublicSplitAction,
    snapshot: SplitListResponse,
    targets: Vec<ThreadRef>,
    source: Option<SplitId>,
    subject: Option<String>,
}

pub(super) fn public_action(action: Action) -> Option<PublicSplitAction> {
    Some(match action {
        Action::SplitMove => PublicSplitAction::Move,
        Action::SplitRemove => PublicSplitAction::Remove,
        Action::SplitExplain => PublicSplitAction::Explain,
        Action::SplitReset => PublicSplitAction::Reset,
        Action::SplitRetry => PublicSplitAction::Retry,
        _ => return None,
    })
}

struct CapturedTeaching {
    epoch: SplitTeachEpoch,
    lessons: BTreeMap<SplitId, RuleDecision>,
    proposals: BTreeMap<SplitId, SplitTeachProposal>,
}

impl Capture {
    fn accepts_rules(&self, rules: &SplitRulesListResponse, known_revision: i64) -> bool {
        let view_current = if self.action == PublicSplitAction::Explain {
            rules.view_revision.0 >= self.snapshot.view_revision.0
                && rules.view_revision.0 >= known_revision
        } else {
            rules.view_revision == self.snapshot.view_revision
        };
        view_current
            && rules.revision == self.snapshot.revision
            && rules.rules_revision == self.snapshot.rules_revision
    }
}

fn source_removed(snapshot: &SplitListResponse, source: Option<SplitId>) -> bool {
    source.is_some_and(|id| {
        !snapshot
            .definitions
            .iter()
            .any(|split| split.id == id && split.enabled)
    })
}

impl OpeningTeach {
    fn needs_read(&mut self, snapshot: &SplitListResponse) -> bool {
        if self.error.is_some() {
            return false;
        }
        if !matches!(
            snapshot.feature_state,
            SplitFeatureState::Ready | SplitFeatureState::Paused
        ) {
            self.error = Some("Split inboxes are unavailable for this conversation.");
            return false;
        }
        if source_removed(snapshot, self.source) {
            self.error =
                Some("The split you opened is no longer available. Close to choose another.");
            return false;
        }
        let stamp = (
            snapshot.revision.clone(),
            snapshot.rules_revision,
            snapshot.view_revision,
            snapshot.service_status.pause_reason,
        );
        if self.last_read.as_ref() == Some(&stamp) {
            return false;
        }
        self.last_read = Some(stamp);
        true
    }
}

fn selection_notice(action: PublicSplitAction, count: usize) -> Option<String> {
    if action == PublicSplitAction::Explain && count > MAX_TEACH_BULK_THREADS {
        Some(format!(
            "Teach me supports up to {MAX_TEACH_BULK_THREADS} selected conversations. Reduce the selection to review it."
        ))
    } else if !(1..=100).contains(&count) {
        Some("Select between 1 and 100 conversations for a split action.".into())
    } else if count != 1 && matches!(action, PublicSplitAction::Reset | PublicSplitAction::Retry) {
        Some("Select one conversation for this action.".into())
    } else {
        None
    }
}

fn same_snapshot(left: &SplitListResponse, right: &SplitListResponse) -> bool {
    left.revision == right.revision
        && left.rules_revision == right.rules_revision
        && left.view_revision == right.view_revision
        && left.feature_state == right.feature_state
}

impl MailScreen {
    pub(super) fn split_creation_target(&self) -> Option<CreationTarget> {
        let message = match self.focus {
            Focus::List => None,
            Focus::Reader => {
                let current = self.reader.as_ref()?.message_at_cursor()?;
                Some((current.id, current.remote_id.clone()))
            }
            Focus::Sidebar | Focus::Compose => return None,
        };
        let mut targets = self.targets().into_iter();
        let (thread_id, picked) = targets.next()?;
        targets.next().is_none().then_some(CreationTarget {
            thread_id,
            account_id: picked.account_id,
            message,
            split_ref: picked.split_ref,
        })
    }

    /// A newer ordinary editor or modal owns input even after it closes. Retire both
    /// stages now so its later dismissal cannot revive an old split action.
    pub(in crate::tui::screens::mail) fn yield_split_capture_to_ui(&mut self) {
        if self.competing_split_ui() {
            if self.split.opening_teach.is_some() {
                self.cancel_opening_teach();
            }
            if matches!(
                self.split.intent,
                Some(super::Intent::Create(Some(_)) | super::Intent::TeachBulk { .. })
            ) {
                self.split.intent = None;
            }
            self.split.capture = None;
            self.split
                .pending
                .retain(|_, pending| !matches!(pending, Pending::Rules { .. }));
            self.status.dismiss("Checking the selected conversations…");
        }
    }

    pub(super) fn public_split_available(&self, action: PublicSplitAction) -> bool {
        self.modal.is_none() && self.split_capture_ready(action)
    }

    pub(in crate::tui::screens::mail) fn unavailable_split_capture_actions(&self) -> Vec<Action> {
        Action::ALL
            .iter()
            .copied()
            .filter(|&action| {
                public_action(action).is_some_and(|capture| !self.split_capture_ready(capture))
            })
            .collect()
    }

    fn split_capture_ready(&self, action: PublicSplitAction) -> bool {
        if self.competing_split_editor()
            || !matches!(self.focus, Focus::List | Focus::Reader)
            || (!self.split.snapshot_current && action != PublicSplitAction::Explain)
        {
            return false;
        }
        let Some(snapshot) = self.split.snapshot.as_ref() else {
            return action == PublicSplitAction::Explain
                && self.split.last_status.map_or_else(
                    || {
                        self.ctx.split_setup_recorded
                            || self
                                .list
                                .selected()
                                .is_some_and(|row| row.split_ref.is_some())
                            || self
                                .reader
                                .as_ref()
                                .is_some_and(|reader| reader.detail().split_ref.is_some())
                    },
                    |(state, ..)| {
                        matches!(state, SplitFeatureState::Ready | SplitFeatureState::Paused)
                    },
                );
        };
        let ready = match snapshot.feature_state {
            SplitFeatureState::Ready => true,
            SplitFeatureState::Paused => {
                snapshot.local_routing_ready()
                    || matches!(
                        action,
                        PublicSplitAction::Explain | PublicSplitAction::Retry
                    )
            }
            _ => false,
        };
        ready
            && (action != PublicSplitAction::Remove
                || matches!(self.scope, ScopeChoice::Split { .. }))
    }

    pub(super) fn public_split_action(&mut self, action: PublicSplitAction) -> Vec<Effect> {
        // A new invocation may replace an unfinished capture, but never another dialog.
        if !self.public_split_available(action) || self.split_control_busy() {
            return Vec::new();
        }
        self.split.capture = None;
        self.split
            .pending
            .retain(|_, pending| !matches!(pending, Pending::Rules { .. }));
        let picked = self.targets();
        if let Some(notice) = selection_notice(action, picked.len()) {
            self.status.notify(notice, self.tick);
            return Vec::new();
        }
        let targets = picked
            .into_iter()
            .map(|(id, picked)| {
                picked.split_ref.filter(|reference| {
                    reference.thread_id == id && reference.account_id == picked.account_id
                })
            })
            .collect::<Option<Vec<_>>>();
        let Some(targets) = targets else {
            if action == PublicSplitAction::Explain {
                self.status.notify(
                    "This conversation has no current split identity. Refresh the Inbox and select it again.",
                    self.tick,
                );
                return Vec::new();
            }
            return self.public_capture_unavailable();
        };
        let source = match self.scope {
            ScopeChoice::Split { id, .. } => Some(id),
            _ => None,
        };
        if action == PublicSplitAction::Explain {
            return self.open_selected_teach(targets, source);
        }
        let snapshot = self
            .split
            .snapshot
            .clone()
            .expect("available split snapshot");
        let capture = self.next_public_capture(action, snapshot, targets, source, None);
        self.status
            .notify("Checking the selected conversations…", self.tick);
        self.start_capture(capture)
    }

    fn next_public_capture(
        &mut self,
        action: PublicSplitAction,
        snapshot: SplitListResponse,
        targets: Vec<ThreadRef>,
        source: Option<SplitId>,
        subject: Option<String>,
    ) -> Capture {
        let invocation = self.next_seq();
        self.split.public_invocation = invocation;
        Capture {
            invocation,
            epoch: self.split.epoch,
            action,
            snapshot,
            targets,
            source,
            subject,
        }
    }

    fn open_selected_teach(
        &mut self,
        targets: Vec<ThreadRef>,
        source: Option<SplitId>,
    ) -> Vec<Effect> {
        if targets.len() > 1 {
            let intent = super::Intent::TeachBulk {
                threads: targets,
                source,
            };
            if (self.split.snapshot_current || self.split.definitions_current)
                && let Some(snapshot) = self.split.snapshot.clone()
            {
                return self.open_split_manager(intent, snapshot);
            }
            self.split.intent = Some(intent);
            self.chord.clear();
            self.status.notify(
                "Loading split choices for the selected conversations… Esc cancels.",
                self.tick,
            );
            return self.read_split_snapshot();
        }
        let thread = &targets[0];
        let subject = self.teach_subject(thread);
        self.split.opening_teach = Some(OpeningTeach {
            thread: thread.clone(),
            source,
            subject,
            error: None,
            read_notice: None,
            last_read: None,
        });
        self.chord.clear();
        if !self.split.snapshot_current && !self.split.definitions_current {
            if self
                .split
                .pending
                .values()
                .any(|work| matches!(work, Pending::List { epoch } if *epoch == self.split.epoch))
            {
                return Vec::new();
            }
            return self.read_split_snapshot();
        }
        self.read_opening_teach()
    }

    fn teach_subject(&self, target: &ThreadRef) -> Option<String> {
        self.reader
            .as_ref()
            .filter(|reader| {
                self.focus == Focus::Reader && reader.detail().split_ref.as_ref() == Some(target)
            })
            .map(|reader| reader.detail().subject.clone())
            .or_else(|| {
                self.list
                    .rows()
                    .iter()
                    .find(|row| row.split_ref.as_ref() == Some(target))
                    .map(|row| row.subject.clone())
            })
    }

    /// Only a new publication or a reconnect can retry the same pending dialog.
    pub(super) fn read_opening_teach(&mut self) -> Vec<Effect> {
        if self.split.capture.as_ref().is_some_and(|capture| {
            capture.action == PublicSplitAction::Explain
                && (!self.capture_current(capture.invocation)
                    || self
                        .split
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| source_removed(snapshot, capture.source)))
        }) {
            self.retire_opening_teach_read();
        }
        if self.split.capture.is_some()
            || !(self.split.snapshot_current || self.split.definitions_current)
        {
            return Vec::new();
        }
        let (Some(snapshot), Some(opening)) =
            (&self.split.snapshot, self.split.opening_teach.as_mut())
        else {
            return Vec::new();
        };
        if !opening.needs_read(snapshot) {
            return Vec::new();
        }
        let snapshot = snapshot.clone();
        let targets = vec![opening.thread.clone()];
        let source = opening.source;
        let subject = opening.subject.clone();
        let capture = self.next_public_capture(
            PublicSplitAction::Explain,
            snapshot,
            targets,
            source,
            subject,
        );
        self.start_teach_read(capture)
    }

    fn start_teach_read(&mut self, capture: Capture) -> Vec<Effect> {
        if capture.snapshot.service_status.pause_reason == Some(SplitPauseReason::ReconcilePending)
        {
            // A global capture requires publication. The selected read validates this exact
            // Inbox identity and its current rules together in its own store snapshot.
            let request = SplitTeachReadRequest {
                thread: capture.targets[0].clone(),
                expected_revision: capture.snapshot.revision.clone(),
            };
            let invocation = capture.invocation;
            self.split.capture = Some(capture);
            self.split_send(
                SplitCommand::TeachRead(request),
                Pending::Rules { invocation },
            )
        } else {
            self.start_capture(capture)
        }
    }

    fn start_capture(&mut self, capture: Capture) -> Vec<Effect> {
        let effect = self.ctx.store.capture_split_targets(
            capture.invocation,
            capture.snapshot.clone(),
            capture.targets.clone(),
            capture.action == PublicSplitAction::Explain,
        );
        self.split.capture = Some(capture);
        vec![effect]
    }

    fn competing_split_ui(&self) -> bool {
        self.modal.is_some() || self.competing_split_editor()
    }

    fn competing_split_editor(&self) -> bool {
        self.compose.is_some()
            || self.focus == Focus::Compose
            || self.composing.pending.is_some()
            || self.actions.picking.is_some()
    }

    fn capture_current(&self, invocation: u64) -> bool {
        !self.competing_split_ui()
            && matches!(self.focus, Focus::List | Focus::Reader)
            && self.split.capture.as_ref().is_some_and(|capture| {
                let teach = capture.action == PublicSplitAction::Explain;
                (self.split.snapshot_current || (teach && self.split.definitions_current))
                    && capture.invocation == invocation
                    && capture.epoch == self.split.epoch
                    && self.split.snapshot.as_ref().is_some_and(|snapshot| {
                        same_snapshot(snapshot, &capture.snapshot)
                            || (teach
                                && snapshot.revision == capture.snapshot.revision
                                && snapshot.rules_revision == capture.snapshot.rules_revision
                                && snapshot.feature_state == capture.snapshot.feature_state)
                    })
            })
    }

    pub(super) fn split_captured(
        &mut self,
        invocation: u64,
        result: Result<CaptureRead, ReadError>,
    ) -> Vec<Effect> {
        if self
            .split
            .capture
            .as_ref()
            .is_none_or(|capture| capture.invocation != invocation)
        {
            return Vec::new();
        }
        if self.opening_teach()
            && (matches!(result, Ok(CaptureRead::PublicationChanged))
                || (matches!(result, Ok(CaptureRead::Current))
                    && !self.capture_current(invocation)))
        {
            self.split.capture = None;
            return self.read_split_snapshot();
        }
        if !self.capture_current(invocation) || !matches!(result, Ok(CaptureRead::Current)) {
            return self.public_capture_unavailable();
        }
        let capture = self.split.capture.as_ref().expect("current capture");
        if capture.targets.len() == 1 && capture.action != PublicSplitAction::Retry {
            let thread = capture.targets[0].clone();
            let command = if capture.action == PublicSplitAction::Explain {
                SplitCommand::TeachRead(SplitTeachReadRequest {
                    thread,
                    expected_revision: capture.snapshot.revision.clone(),
                })
            } else {
                SplitCommand::Rules(SplitRulesListRequest {
                    thread,
                    include_question_versions: true,
                })
            };
            let effects = self.split_send(command, Pending::Rules { invocation });
            if effects.is_empty() {
                return self.public_capture_unavailable();
            }
            effects
        } else {
            self.mount_public_capture(invocation, None, None)
        }
    }

    pub(super) fn public_rules_answer(
        &mut self,
        invocation: u64,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        let Some(capture) = &self.split.capture else {
            return Vec::new();
        };
        if capture.invocation != invocation {
            return Vec::new();
        }
        let teach = capture.action == PublicSplitAction::Explain;
        let (rules, authority) = match result {
            Ok(SplitReply::TeachRead(answer))
                if teach && capture.targets.first() == Some(&answer.thread) =>
            {
                (
                    answer.rules,
                    Some(CapturedTeaching {
                        epoch: answer.epoch,
                        lessons: answer.lessons,
                        proposals: answer.proposals,
                    }),
                )
            }
            Ok(SplitReply::Rules(rules)) if !teach => (rules, None),
            Err(error) if teach => {
                self.split.capture = None;
                if let Some(opening) = &mut self.split.opening_teach {
                    opening.error = Some(selected_error(split_error_code(&error), &error.message));
                }
                return Vec::new();
            }
            _ => return self.public_capture_unavailable(),
        };
        if !self.capture_current(invocation)
            || !capture.accepts_rules(&rules, self.split.known_revision)
        {
            if self.opening_teach() {
                self.split.capture = None;
                return self.read_split_snapshot();
            }
            return self.public_capture_unavailable();
        }
        self.mount_public_capture(invocation, Some(rules), authority)
    }

    fn mount_public_capture(
        &mut self,
        invocation: u64,
        rules: Option<SplitRulesListResponse>,
        authority: Option<CapturedTeaching>,
    ) -> Vec<Effect> {
        if !self.capture_current(invocation) {
            return self.public_capture_unavailable();
        }
        let capture = self.split.capture.take().expect("current public action");
        match prepare_public_split_action(
            capture.action,
            capture.snapshot,
            capture.targets,
            capture.source,
            rules,
            self.ctx.field_keys,
        ) {
            Ok((Some(mut ui), outcome)) => {
                if let Some(teaching) = authority {
                    ui.set_teach_authority(teaching.epoch, teaching.lessons, teaching.proposals);
                }
                ui.set_teach_subject(capture.subject);
                self.split.opening_teach = None;
                self.split.manager = Some((invocation, ui));
                self.chord.clear();
                self.status.dismiss("Checking the selected conversations…");
                self.split_manager_outcome(invocation, outcome)
            }
            Ok((None, outcome)) => outcome.effect.map_or_else(Vec::new, |effect| {
                self.split_send(
                    effect.command,
                    Pending::PublicRetry {
                        invocation,
                        epoch: capture.epoch,
                    },
                )
            }),
            Err(notice) => {
                if let Some(opening) = self.split.opening_teach.as_mut() {
                    opening.error = Some(notice);
                } else {
                    self.status.notify(notice, self.tick);
                }
                Vec::new()
            }
        }
    }

    pub(super) fn invalidate_public_capture(&mut self) {
        if self.opening_teach() {
            self.retire_opening_teach_read();
            return;
        }
        if self.split.capture.is_some() {
            drop(self.public_capture_unavailable());
        }
    }

    pub(super) fn invalidate_view_capture(&mut self) {
        if !self
            .split
            .capture
            .as_ref()
            .is_some_and(|capture| capture.action == PublicSplitAction::Explain)
        {
            self.invalidate_public_capture();
        }
    }

    fn opening_teach(&self) -> bool {
        self.split.opening_teach.is_some()
    }

    pub(in crate::tui::screens::mail) fn cancel_opening_teach(&mut self) {
        self.retire_opening_teach_read();
        self.split.opening_teach = None;
    }

    pub(super) fn retire_opening_teach_read(&mut self) {
        if let Some(opening) = self.split.opening_teach.as_mut() {
            self.split.capture = None;
            self.split
                .pending
                .retain(|_, pending| !matches!(pending, Pending::Rules { .. }));
            opening.last_read = None;
        }
    }

    fn public_capture_unavailable(&mut self) -> Vec<Effect> {
        self.split.capture = None;
        self.split
            .pending
            .retain(|_, pending| !matches!(pending, Pending::Rules { .. }));
        if let Some(opening) = self.split.opening_teach.as_mut() {
            opening.error = Some("Could not load this conversation's current split choices.");
            return Vec::new();
        }
        self.status.notify(
            "The selected conversations or split choices changed. Refresh and try again.",
            self.tick,
        );
        Vec::new()
    }

    pub(super) fn public_retry_answer(
        &mut self,
        invocation: u64,
        epoch: u64,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        if invocation != self.split.public_invocation || epoch != self.split.epoch {
            return Vec::new();
        }
        let notice = match result {
            Ok(SplitReply::Retry(answer)) if answer.paused_reason.is_some() => {
                if answer.queued == 0 {
                    "Split evaluation is paused; no retry was queued."
                } else {
                    "Retry queued; split evaluation is still paused."
                }
            }
            Ok(SplitReply::Retry(answer)) if answer.queued > 0 => "Split evaluation retry queued.",
            Ok(SplitReply::Retry(_)) => "No split evaluation retry was queued.",
            _ => "Retry was not confirmed. Refresh before trying again.",
        };
        self.status.notify(notice, self.tick);
        self.read_split_snapshot()
    }
}
