//! A reward belongs to the selected proposal the terminal actually displayed.

use super::*;

impl SplitUi {
    pub(super) fn selected_proposal(&self) -> Option<&SplitTeachProposal> {
        let teach = self.teach.as_ref()?;
        let split = self.selected_teach_split()?;
        let (_, rules) = self.rules.as_ref()?;
        let resolution = rules.resolutions.get(&split.id)?;
        if rules.view_revision.0 < self.known_view_revision.0
            || split.is_filter_only()
            || resolution.source.is_manual()
            || resolution.source == ResolutionSource::Filter
        {
            return None;
        }
        teach.proposals.get(&split.id).filter(|proposal| {
            matches!(
                proposal.action,
                SplitTeachAction::Include | SplitTeachAction::Exclude
            )
        })
    }

    pub(in crate::tui::screens::mail::splits) fn prompt_proposal(
        &self,
    ) -> Option<&SplitTeachProposal> {
        let prompt = self.teach.as_ref()?.example_prompt.as_ref()?;
        prompt.proposal.as_ref().filter(|proposal| {
            proposal.source != SplitTeachProposalSource::Practice || prompt.practice_open
        })
    }

    pub(in crate::tui::screens::mail::splits) fn practice_available(&self) -> bool {
        self.teach
            .as_ref()
            .and_then(|teach| teach.example_prompt.as_ref())
            .is_some_and(|prompt| {
                !prompt.practice_open
                    && prompt.proposal.as_ref().is_some_and(|proposal| {
                        proposal.source == SplitTeachProposalSource::Practice
                    })
            })
    }

    pub(in crate::tui::screens::mail::splits) fn mark_proposal_displayed(&self, displayed: bool) {
        if let Some(prompt) = self
            .teach
            .as_ref()
            .and_then(|teach| teach.example_prompt.as_ref())
        {
            prompt.proposal_displayed.set(displayed);
        }
    }

    pub(super) fn proposal_key(&mut self, key: KeyCode) -> Option<UiOutcome> {
        let prompt = self.teach.as_mut()?.example_prompt.as_mut()?;
        if key == KeyCode::Char('p')
            && prompt
                .proposal
                .as_ref()
                .is_some_and(|proposal| proposal.source == SplitTeachProposalSource::Practice)
            && !prompt.practice_open
        {
            prompt.practice_open = true;
            return Some(UiOutcome::default());
        }
        if !prompt.proposal_displayed.get() {
            // A literal i/e can still save an explicit example without rewarding an unseen action.
            return None;
        }
        let feedback = match key {
            KeyCode::Enter => SplitTeachFeedback::Accept,
            KeyCode::Char('r') => SplitTeachFeedback::Reject,
            KeyCode::Char('i') => SplitTeachFeedback::CorrectInclude,
            KeyCode::Char('e') => SplitTeachFeedback::CorrectExclude,
            _ => return None,
        };
        let request = SplitTeachFeedbackRequest {
            thread: prompt.thread.clone(),
            split_id: prompt.split_id,
            proposal: prompt.proposal.clone()?,
            feedback,
            expected_revision: prompt.revision.clone(),
            expected_rules_revision: prompt.rules_revision,
            expected_epoch: prompt.epoch,
        };
        Some(self.send_teach_change(SplitCommand::TeachFeedback(request)))
    }
}
