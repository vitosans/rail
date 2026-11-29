//! In-place correction of one captured conversation. An answer names one split;
//! neither the current mail cursor nor any other membership is a routing input.

use std::{borrow::Cow, cell::Cell, collections::BTreeMap};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::*;

#[path = "splits_teach_proposal.rs"]
mod proposal;

/// One keypress owns one target until the dialog closes or its validated rules arrive.
pub(in crate::tui::screens::mail) struct OpeningTeach {
    pub thread: ThreadRef,
    pub source: Option<SplitId>,
    pub subject: Option<String>,
    pub error: Option<&'static str>,
    pub read_notice: Option<&'static str>,
    pub last_read: Option<(
        ConfigRevision,
        RulesRevision,
        SplitViewRevision,
        Option<SplitPauseReason>,
    )>,
}

pub(super) struct Teach {
    pub selected: Option<SplitId>,
    pub subject: Option<String>,
    pub(super) lessons: BTreeMap<SplitId, RuleDecision>,
    proposals: BTreeMap<SplitId, SplitTeachProposal>,
    example_prompt: Option<ExamplePrompt>,
    epoch: Option<SplitTeachEpoch>,
    verified: bool,
    retired: bool,
    feedback: Option<TeachFeedback>,
}

/// The confirmation owns the authority shown when it opened. A concurrent edit
/// requires a new confirmation, even if the same split ID is still selected.
struct ExamplePrompt {
    thread: ThreadRef,
    split_id: SplitId,
    revision: ConfigRevision,
    rules_revision: RulesRevision,
    epoch: SplitTeachEpoch,
    proposal: Option<SplitTeachProposal>,
    practice_open: bool,
    /// Arm feedback keys only after the account, split and action fit on screen.
    proposal_displayed: Cell<bool>,
}

enum TeachFeedback {
    Message(String),
    Applied(RulesRevision, String, Option<ExampleChange>),
    Undone(RulesRevision, Option<SplitId>),
}

enum ExampleChange {
    Save(SplitId, RuleDecision),
    Feedback(SplitId, RuleDecision),
    Forget(SplitId),
}

impl ExampleChange {
    fn readback(&self, lessons: &BTreeMap<SplitId, RuleDecision>) -> &'static str {
        match self {
            Self::Feedback(id, decision) if lessons.get(id) == Some(decision) => {
                "Feedback saved. Local learning queued."
            }
            Self::Feedback(..) => "The saved feedback changed. Review this split.",
            Self::Save(id, decision) => match lessons.get(id) {
                Some(saved) if saved == decision => "Local example saved.",
                None => "No example saved. This choice applies only to this conversation.",
                Some(_) => "The saved example changed. Review this split.",
            },
            Self::Forget(id) if !lessons.contains_key(id) => "Local example forgotten.",
            Self::Forget(_) => "The example is still saved. Review this split.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TeachIntent {
    Conversation,
    Example,
    Forget,
}

impl Teach {
    pub(super) fn feedback(
        &self,
        displayed: RulesRevision,
        latest: RulesRevision,
    ) -> Option<Cow<'_, str>> {
        let text = match self.feedback.as_ref()? {
            TeachFeedback::Message(message) => message.as_str(),
            TeachFeedback::Applied(revision, ..) if latest.0 > revision.0 => return None,
            TeachFeedback::Applied(revision, message, example)
                if self.verified && displayed == *revision =>
            {
                if let Some(change) = example {
                    if matches!(change, ExampleChange::Forget(_)) {
                        return Some(Cow::Borrowed(change.readback(&self.lessons)));
                    }
                    return Some(Cow::Owned(format!(
                        "{message} {}",
                        change.readback(&self.lessons)
                    )));
                }
                message.as_str()
            }
            TeachFeedback::Applied(_, _, Some(ExampleChange::Forget(_))) => {
                "Checking saved examples..."
            }
            TeachFeedback::Applied(_, _, Some(ExampleChange::Feedback(..))) => {
                "Feedback saved. Local learning queued."
            }
            TeachFeedback::Applied(..) => "Choice saved. Checking current membership.",
            TeachFeedback::Undone(revision, _) if latest.0 > revision.0 => return None,
            TeachFeedback::Undone(revision, split) if self.verified && displayed == *revision => {
                self.restored_feedback(*split)
            }
            TeachFeedback::Undone(..) => "Undo saved. Refreshing membership...",
        };
        Some(Cow::Borrowed(text))
    }

    fn restored_feedback(&self, split: Option<SplitId>) -> &'static str {
        let Some(split) = split else {
            return "Split choices restored.";
        };
        match self.lessons.get(&split) {
            Some(RuleDecision::Include) => "Split choices restored. Saved example: Include.",
            Some(RuleDecision::Exclude) => "Split choices restored. Saved example: Exclude.",
            None => "Split choices restored. No example saved for this split.",
        }
    }

    fn retire(&mut self) {
        self.verified = false;
        self.retired = true;
        self.feedback = None;
    }

    fn reconcile_feedback(
        &mut self,
        shown: &SplitRulesListResponse,
        answer: &SplitRulesListResponse,
    ) {
        let matches_reply = matches!(
            self.feedback,
            Some(TeachFeedback::Undone(revision, _) | TeachFeedback::Applied(revision, ..))
                if revision == answer.rules_revision
        );
        if shown.revision != answer.revision
            || (shown.rules_revision != answer.rules_revision && !matches_reply)
        {
            self.feedback = None;
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TeachUndo {
    #[default]
    Unavailable,
    Available,
    Undoing,
}

impl SplitUi {
    pub fn open_teach(
        &mut self,
        thread: ThreadRef,
        rules: SplitRulesListResponse,
        source: Option<SplitId>,
    ) {
        self.open_rules(thread, rules);
        let enabled = || {
            self.snapshot
                .definitions
                .iter()
                .filter(|split| split.enabled)
        };
        self.teach = Some(Teach {
            selected: source.or_else(|| {
                enabled()
                    .find(|split| {
                        self.rules
                            .as_ref()
                            .is_some_and(|(_, rules)| rules.resolutions.contains_key(&split.id))
                    })
                    .or_else(|| enabled().next())
                    .map(|split| split.id)
            }),
            subject: None,
            lessons: BTreeMap::new(),
            proposals: BTreeMap::new(),
            example_prompt: None,
            epoch: None,
            verified: false,
            retired: false,
            feedback: None,
        });
        self.page = Page::Teach;
    }

    pub(in crate::tui::screens::mail) fn set_teach_authority(
        &mut self,
        epoch: SplitTeachEpoch,
        lessons: BTreeMap<SplitId, RuleDecision>,
        proposals: BTreeMap<SplitId, SplitTeachProposal>,
    ) {
        if let Some(teach) = &mut self.teach {
            teach.epoch = Some(epoch);
            teach.lessons = lessons;
            teach.proposals = proposals;
            teach.verified = true;
        }
    }

    pub(super) fn invalidate_teach(&mut self) {
        if let Some(teach) = &mut self.teach {
            teach.verified = false;
        }
    }

    pub(in crate::tui::screens::mail) fn matches_teach_action(
        &self,
        command: &SplitCommand,
    ) -> bool {
        let (id, revision, epoch, forget) = match command {
            SplitCommand::TeachApply(r) => (
                r.split_id,
                &r.expected_revision,
                r.expected_epoch,
                r.forget_example,
            ),
            SplitCommand::TeachFeedback(r) => {
                (r.split_id, &r.expected_revision, r.expected_epoch, false)
            }
            _ => return false,
        };
        // The Undo owner has already matched this dialog instance and captured conversation.
        (self.teach_writable()
            || (forget && self.teach_allowed() && self.teach_membership_current()))
            && &self.snapshot.revision == revision
            && self
                .teach
                .as_ref()
                .is_some_and(|teach| teach.selected == Some(id) && teach.epoch == Some(epoch))
    }

    pub fn set_teach_subject(&mut self, subject: Option<String>) {
        if let Some(teach) = &mut self.teach {
            teach.subject = subject.filter(|value| !value.trim().is_empty());
        }
    }

    pub fn teach_thread(&self) -> Option<&ThreadRef> {
        self.rules
            .as_ref()
            .filter(|_| self.page == Page::Teach)
            .map(|(thread, _)| thread)
    }

    pub fn teach_feedback(&mut self, message: &str) {
        if let Some(teach) = &mut self.teach {
            teach.feedback = Some(TeachFeedback::Message(message.into()));
        }
    }

    pub(in crate::tui::screens::mail) fn teach_undo_committed(
        &mut self,
        revision: RulesRevision,
        lesson: Option<SplitId>,
    ) {
        if let Some(teach) = &mut self.teach {
            teach.verified = false;
            teach.feedback = Some(TeachFeedback::Undone(revision, lesson));
        }
    }

    pub(super) fn teach_allowed(&self) -> bool {
        use SplitPauseReason::*;
        self.snapshot.local_routing_ready()
            || (self.snapshot.feature_state == SplitFeatureState::Paused
                && matches!(
                    self.snapshot.service_status.pause_reason,
                    Some(
                        CredentialUnavailable
                            | AuthFailed
                            | RateLimited
                            | BudgetPaused
                            | InvalidResponse
                            | UnsupportedModel
                            | ReconcilePending
                    )
                ))
    }

    pub(super) fn teach_writable(&self) -> bool {
        self.teach_allowed()
            && self.teach_membership_current()
            && self
                .teach
                .as_ref()
                .and_then(|teach| teach.selected)
                .is_some_and(|id| {
                    self.snapshot
                        .definitions
                        .iter()
                        .any(|split| split.id == id && split.enabled)
                        && self
                            .rules
                            .as_ref()
                            .is_some_and(|(_, rules)| rules.resolutions.contains_key(&id))
                })
    }

    pub(super) fn teach_membership_current(&self) -> bool {
        self.teach.as_ref().is_some_and(|teach| teach.verified)
            && self
                .rules
                .as_ref()
                .is_some_and(|(_, rules)| self.teach_config_current(rules))
    }

    fn teach_config_current(&self, rules: &SplitRulesListResponse) -> bool {
        self.refresh != Refresh::Required
            && rules.revision == self.snapshot.revision
            && rules.rules_revision == self.snapshot.rules_revision
    }

    pub fn refresh_teach(&mut self) -> Option<SplitEffect> {
        let (thread, rules) = self.rules.as_ref()?;
        if self.page != Page::Teach
            || self.teach.as_ref()?.retired
            || !self.teach_allowed()
            || (self.teach_membership_current()
                && rules.view_revision.0 >= self.known_view_revision.0)
        {
            return None;
        }
        self.send(SplitCommand::TeachRead(SplitTeachReadRequest {
            thread: thread.clone(),
            expected_revision: self.snapshot.revision.clone(),
        }))
    }

    pub(super) fn teach_key(&mut self, key: KeyEvent) -> UiOutcome {
        if self.example_prompt_open() {
            return self.example_key(key);
        }
        let Some(teach) = &mut self.teach else {
            return UiOutcome::default();
        };
        match key.code {
            KeyCode::Down | KeyCode::Up | KeyCode::Tab | KeyCode::BackTab => {
                let ids: Vec<_> = self
                    .snapshot
                    .definitions
                    .iter()
                    .filter(|split| split.enabled)
                    .map(|split| split.id)
                    .collect();
                if !ids.is_empty() {
                    let index = ids.iter().position(|id| Some(*id) == teach.selected);
                    let backwards = matches!(key.code, KeyCode::Up | KeyCode::BackTab);
                    let next = match (index, backwards) {
                        (Some(at), true) => (at + ids.len() - 1) % ids.len(),
                        (Some(at), false) => (at + 1) % ids.len(),
                        (None, true) => ids.len() - 1,
                        (None, false) => 0,
                    };
                    teach.selected = Some(ids[next]);
                }
            }
            KeyCode::Char(ch)
                if key.kind == KeyEventKind::Press && key.modifiers == KeyModifiers::NONE =>
            {
                match ch {
                    'i' | 'e' => return self.teach_answer(ch == 'i', TeachIntent::Conversation),
                    't' => self.open_example_prompt(),
                    'r' if self.pending.is_none() => {
                        // The named rule/reset controls remain a separate deliberate action.
                        self.page = Page::Rules;
                        self.rules_focus = usize::from(!self.snapshot.local_routing_ready());
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        UiOutcome::default()
    }

    fn example_key(&mut self, key: KeyEvent) -> UiOutcome {
        if key.kind != KeyEventKind::Press
            || key.modifiers != KeyModifiers::NONE
            || !self.example_prompt_current()
        {
            return UiOutcome::default();
        }
        if let Some(outcome) = self.proposal_key(key.code) {
            return outcome;
        }
        match key.code {
            KeyCode::Char(ch @ ('i' | 'e')) if self.can_teach_example() => {
                self.teach_answer(ch == 'i', TeachIntent::Example)
            }
            KeyCode::Char('f') => {
                self.selected_lesson()
                    .map_or_else(UiOutcome::default, |decision| {
                        self.teach_answer(decision == RuleDecision::Include, TeachIntent::Forget)
                    })
            }
            _ => UiOutcome::default(),
        }
    }

    pub(in crate::tui::screens::mail) fn example_prompt_open(&self) -> bool {
        self.teach
            .as_ref()
            .is_some_and(|t| t.example_prompt.is_some())
    }

    pub(super) fn close_example_prompt(&mut self) -> bool {
        self.teach
            .as_mut()
            .is_some_and(|teach| teach.example_prompt.take().is_some())
    }

    pub(super) fn selected_teach_split(&self) -> Option<&SplitDefinition> {
        let id = self.teach.as_ref()?.selected?;
        self.snapshot
            .definitions
            .iter()
            .find(|split| split.enabled && split.id == id)
    }

    pub(super) fn can_teach_example(&self) -> bool {
        self.teach_writable()
            && self
                .selected_teach_split()
                .is_some_and(|split| !split.is_filter_only())
    }

    pub(super) fn example_available(&self) -> bool {
        self.can_teach_example()
            || (self.teach_allowed()
                && self.teach_membership_current()
                && self.selected_teach_split().is_some()
                && self.selected_lesson().is_some())
    }

    fn open_example_prompt(&mut self) {
        if !self.example_available() {
            return;
        }
        let Some(thread) = self.teach_thread().cloned() else {
            return;
        };
        let proposal = self.selected_proposal().cloned();
        if let Some(teach) = &mut self.teach
            && let (Some(split_id), Some(epoch)) = (teach.selected, teach.epoch)
        {
            teach.example_prompt = Some(ExamplePrompt {
                thread,
                split_id,
                epoch,
                revision: self.snapshot.revision.clone(),
                rules_revision: self.snapshot.rules_revision,
                proposal,
                practice_open: false,
                proposal_displayed: Cell::new(false),
            });
        }
    }

    pub(super) fn example_prompt_current(&self) -> bool {
        self.example_available()
            && self.teach.as_ref().is_some_and(|teach| {
                teach.example_prompt.as_ref().is_some_and(|prompt| {
                    self.teach_thread() == Some(&prompt.thread)
                        && teach.selected == Some(prompt.split_id)
                        && teach.epoch == Some(prompt.epoch)
                        && self.snapshot.revision == prompt.revision
                        && self.snapshot.rules_revision == prompt.rules_revision
                        && prompt.proposal.as_ref() == self.selected_proposal()
                })
            })
    }

    pub(super) fn selected_lesson(&self) -> Option<RuleDecision> {
        let teach = self.teach.as_ref()?;
        teach.lessons.get(&teach.selected?).copied()
    }

    fn teach_answer(&mut self, include: bool, intent: TeachIntent) -> UiOutcome {
        let Some((thread, rules)) = self.rules.as_ref() else {
            return UiOutcome::default();
        };
        if !self.teach_allowed() {
            self.error = Some("Split choices are unavailable. Review split inbox settings.");
            return UiOutcome::default();
        }
        if !self.teach_membership_current() {
            let effect = self.refresh_teach();
            return UiOutcome {
                refresh: self.refresh == Refresh::Required,
                effect,
                ..UiOutcome::default()
            };
        }
        let Some(id) = self.selected_teach_split().map(|split| split.id) else {
            self.error = Some("Choose an available split first.");
            return UiOutcome::default();
        };
        if intent != TeachIntent::Forget && !rules.resolutions.contains_key(&id) {
            self.error = Some(
                "This split has no current choice for this conversation. Choose another split.",
            );
            return UiOutcome::default();
        }
        let decision = if include {
            RuleDecision::Include
        } else {
            RuleDecision::Exclude
        };
        if self.choice_already_saved(rules, id, decision, intent) {
            return self.report_saved_choice(intent);
        }
        let Some(expected_epoch) = self.teach.as_ref().and_then(|teach| teach.epoch) else {
            return UiOutcome::default();
        };
        let request = SplitTeachApplyRequest {
            thread: thread.clone(),
            split_id: id,
            decision,
            learn_similar: intent == TeachIntent::Example,
            forget_example: intent == TeachIntent::Forget,
            expected_rules_revision: rules.rules_revision,
            expected_revision: rules.revision.clone(),
            expected_epoch,
        };
        self.send_teach_change(SplitCommand::TeachApply(request))
    }

    fn choice_already_saved(
        &self,
        rules: &SplitRulesListResponse,
        id: SplitId,
        decision: RuleDecision,
        intent: TeachIntent,
    ) -> bool {
        let already_saved = match intent {
            TeachIntent::Conversation => true,
            TeachIntent::Example => self
                .teach
                .as_ref()
                .is_some_and(|teach| teach.lessons.get(&id) == Some(&decision)),
            TeachIntent::Forget => false,
        };
        let kind = match decision {
            RuleDecision::Include => ResolutionKind::Included,
            RuleDecision::Exclude => ResolutionKind::Excluded,
        };
        already_saved
            && rules.resolutions.get(&id).is_some_and(|result| {
                result.source == ResolutionSource::Conversation && result.kind == kind
            })
    }

    fn report_saved_choice(&mut self, intent: TeachIntent) -> UiOutcome {
        self.error = None;
        self.close_example_prompt();
        self.teach_feedback(if intent == TeachIntent::Example {
            "This example is already saved for this split."
        } else {
            "This conversation already has that choice."
        });
        UiOutcome::default()
    }

    fn send_teach_change(&mut self, command: SplitCommand) -> UiOutcome {
        // The daemon checks the saved authority, including the exact proposal for feedback.
        // Retire a background read so a sorting update never eats this key. Its ticket
        // cannot overwrite the commit; the store checks identity, eligibility and revisions.
        if self
            .pending
            .as_ref()
            .is_some_and(|read| matches!(read.command, SplitCommand::TeachRead(_)))
        {
            self.pending = None;
        }
        let effect = self.send(command);
        if effect.is_some() {
            self.close_example_prompt();
        }
        UiOutcome {
            effect,
            ..UiOutcome::default()
        }
    }

    pub(super) fn teach_committed(
        &mut self,
        request: &SplitTeachApplyRequest,
        answer: &SplitRouteResponse,
        proposal_feedback: bool,
    ) -> UiOutcome {
        if !crate::tui::data::splits_link::valid_teach_commit(request, answer) {
            self.invalidate_teach();
            self.error = Some(error_message(SplitErrorCode::InvalidResponse));
            return UiOutcome {
                refresh: true,
                ..UiOutcome::default()
            };
        }
        let feedback = self.committed_teach_message(request, answer);
        if let Some(teach) = &mut self.teach {
            teach.verified = false;
            teach.feedback = Some(TeachFeedback::Applied(
                answer.rules_revision,
                feedback,
                if proposal_feedback {
                    Some(ExampleChange::Feedback(request.split_id, request.decision))
                } else if request.learn_similar {
                    Some(ExampleChange::Save(request.split_id, request.decision))
                } else {
                    request
                        .forget_example
                        .then_some(ExampleChange::Forget(request.split_id))
                },
            ));
        }
        self.observe_revisions(answer.view_revision, answer.rules_revision);
        let mut outcome = committed(
            if proposal_feedback {
                "Feedback saved. Local learning queued."
            } else if request.forget_example {
                "Checking saved examples..."
            } else {
                "Choice saved. Checking current membership."
            }
            .into(),
            Some(answer.undo_token),
        );
        outcome.effect = self.refresh_teach();
        outcome
    }

    fn committed_teach_message(
        &self,
        request: &SplitTeachApplyRequest,
        answer: &SplitRouteResponse,
    ) -> String {
        if request.forget_example {
            return String::new();
        }
        let current = self.snapshot.revision == request.expected_revision
            && answer.view_revision.0 >= self.known_view_revision.0
            && answer.rules_revision.0 >= self.snapshot.rules_revision.0;
        if current
            && let Some(split) = self
                .snapshot
                .definitions
                .iter()
                .find(|split| split.id == request.split_id && split.enabled)
        {
            match request.decision {
                RuleDecision::Include => format!("Included in {}.", split.name),
                RuleDecision::Exclude => format!("Excluded from {}.", split.name),
            }
        } else {
            "Choice saved. Checking current membership.".into()
        }
    }

    pub(super) fn teach_rules_done(
        &mut self,
        request: SplitTeachReadRequest,
        response: SplitTeachReadResponse,
    ) -> UiOutcome {
        if self.teach_thread() != Some(&request.thread) {
            return UiOutcome::default();
        }
        let Some(teach) = self.teach.as_mut() else {
            return UiOutcome::default();
        };
        if response.thread != request.thread
            || response.rules.revision != request.expected_revision
            || teach.epoch.is_some_and(|epoch| epoch != response.epoch)
        {
            teach.retire();
            self.error = Some(
                "This conversation or split configuration changed. Close and reopen Teach me.",
            );
            return UiOutcome::default();
        }
        let answer = response.rules;
        if answer.view_revision.0 < self.known_view_revision.0
            || answer.rules_revision.0 < self.snapshot.rules_revision.0
        {
            teach.verified = false;
            return UiOutcome {
                refresh: true,
                ..UiOutcome::default()
            };
        }
        if let Some((_, shown)) = &self.rules {
            teach.reconcile_feedback(shown, &answer);
        }
        let refresh = answer.revision != self.snapshot.revision
            || answer.rules_revision != self.snapshot.rules_revision;
        teach.epoch = Some(response.epoch);
        teach.verified = !refresh;
        teach.lessons = response.lessons;
        teach.proposals = response.proposals;
        self.known_view_revision.0 = self.known_view_revision.0.max(answer.view_revision.0);
        self.rules = Some((request.thread, answer));
        self.error = None;
        UiOutcome {
            refresh,
            ..UiOutcome::default()
        }
    }
}

pub(in crate::tui::screens::mail) fn selected_error(
    code: Option<SplitErrorCode>,
    reason: &str,
) -> &'static str {
    match code {
        Some(SplitErrorCode::InputLimited) => match reason {
            "selected conversation has more than 100 messages" => {
                "This conversation exceeds the local teaching limit of 100 messages."
            }
            "selected conversation exceeds the local limit for routing headers or associations" => {
                "The routing headers or folder and label data exceed the local teaching limit."
            }
            "split configuration history exceeds the local inspection limit during reconciliation" => {
                "Split configuration history exceeds the local teaching limit during indexing."
            }
            _ => "The local teaching check reached its input limit.",
        },
        Some(SplitErrorCode::NotFound) => {
            "This conversation or split is no longer available. Refresh the Inbox and select it again."
        }
        Some(SplitErrorCode::Conflict) => {
            "This conversation or its split choices changed. Close and reopen Teach me."
        }
        Some(SplitErrorCode::SetupRequired) => {
            "Split teaching is unavailable. Check split inbox settings and consent."
        }
        Some(code) => error_message(code),
        None => {
            "Could not verify this conversation's current split choices. Close and reopen Teach me."
        }
    }
}
