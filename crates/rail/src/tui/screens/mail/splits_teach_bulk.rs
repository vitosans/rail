//! One immutable proposal read for the conversations marked when Teach me opened.

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;

use super::*;
use crate::tui::data::splits_link::valid_bulk_teach_commit;

pub(super) struct BulkTeach {
    pub(super) threads: Vec<ThreadRef>,
    pub(super) split: Option<SplitId>,
    pub(super) stage: Stage,
}

pub(super) enum Stage {
    Choose,
    Loading,
    Review(Review),
    Saving(BulkCounts),
    Saved(BulkCounts),
    Undone,
}

#[derive(Clone, Copy, Default)]
pub(super) struct BulkCounts {
    pub(super) signed: usize,
    pub(super) examples: usize,
    pub(super) file_only: usize,
}

pub(super) struct Review {
    pub(super) read: SplitTeachBulkReadResponse,
    pub(super) first: usize,
    pub(super) seen: Vec<Cell<bool>>,
    pub(super) page_len: Cell<usize>,
    pub(super) armed: Cell<bool>,
    pub(super) practice_key_visible: Cell<bool>,
    pub(super) practice: bool,
    area: Cell<Option<Rect>>,
}

impl Review {
    fn new(read: SplitTeachBulkReadResponse) -> Self {
        Self {
            seen: (0..read.rows.len()).map(|_| Cell::new(false)).collect(),
            read,
            first: 0,
            page_len: Cell::new(0),
            armed: Cell::new(false),
            practice_key_visible: Cell::new(false),
            practice: false,
            area: Cell::new(None),
        }
    }

    pub(super) fn reviewed(&self) -> usize {
        self.seen.iter().filter(|seen| seen.get()).count()
    }

    pub(super) fn offers_practice(&self) -> bool {
        self.read.rows.iter().any(|row| {
            row.can_learn
                && row.proposal.as_ref().is_some_and(|p| {
                    p.source == SplitTeachProposalSource::Practice
                        && p.action != SplitTeachAction::Abstain
                })
        })
    }

    fn clear_seen(&self) {
        self.armed.set(false);
        self.practice_key_visible.set(false);
        for seen in &self.seen {
            seen.set(false);
        }
    }

    fn counts(&self) -> BulkCounts {
        let mut counts = BulkCounts::default();
        for row in &self.read.rows {
            if !row.can_learn {
                counts.file_only += 1;
            } else if signed_proposal(row, self.practice).is_some() {
                counts.signed += 1;
            } else {
                counts.examples += 1;
            }
        }
        counts
    }

    fn navigate(&mut self, code: KeyCode) {
        let step = self.page_len.get().max(1);
        let last = self.read.rows.len() - 1;
        let position = match code {
            KeyCode::Up => self.first.saturating_sub(1),
            KeyCode::Down => (self.first + 1).min(last),
            KeyCode::Left | KeyCode::PageUp => self.first.saturating_sub(step),
            KeyCode::Right | KeyCode::PageDown => (self.first + step).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => return,
        };
        if position != self.first {
            self.first = position;
            self.armed.set(false);
            self.practice_key_visible.set(false);
        }
    }

    fn key(&mut self, code: KeyCode) -> Option<(SplitCommand, Stage)> {
        match code {
            KeyCode::Char('p') if self.practice_key_visible.get() => {
                self.practice = !self.practice;
                self.first = 0;
                self.clear_seen();
            }
            KeyCode::Char(choice @ ('i' | 'e')) => {
                let decision = if choice == 'i' {
                    RuleDecision::Include
                } else {
                    RuleDecision::Exclude
                };
                let request = self.apply(decision)?;
                return Some((
                    SplitCommand::TeachBulkApply(request),
                    Stage::Saving(self.counts()),
                ));
            }
            _ => self.navigate(code),
        }
        None
    }

    fn apply(&self, decision: RuleDecision) -> Option<SplitTeachBulkApplyRequest> {
        if !self.armed.get() || self.reviewed() != self.read.rows.len() {
            return None;
        }
        Some(SplitTeachBulkApplyRequest {
            split_id: self.read.split_id,
            decision,
            expected_revision: self.read.revision.clone(),
            expected_rules_revision: self.read.rules_revision,
            expected_epoch: self.read.epoch,
            items: self
                .read
                .rows
                .iter()
                .map(|row| SplitTeachBulkItem {
                    thread: row.thread.clone(),
                    review_token: row.review_token.clone(),
                    proposal: signed_proposal(row, self.practice).cloned(),
                })
                .collect(),
        })
    }
}

/// This single projection drives both the displayed vote and the submitted signature.
pub(super) fn signed_proposal(
    row: &SplitTeachBulkRow,
    practice: bool,
) -> Option<&SplitTeachProposal> {
    row.proposal.as_ref().filter(|proposal| {
        row.can_learn
            && (practice || proposal.source != SplitTeachProposalSource::Practice)
            && matches!(
                proposal.action,
                SplitTeachAction::Include | SplitTeachAction::Exclude
            )
    })
}

impl SplitUi {
    pub(crate) fn open_bulk_teach(&mut self, threads: Vec<ThreadRef>, source: Option<SplitId>) {
        let split = source
            .filter(|id| self.bulk_choices().any(|split| split.id == *id))
            .or_else(|| self.bulk_choices().next().map(|split| split.id));
        self.bulk = Some(BulkTeach {
            threads,
            split,
            stage: Stage::Choose,
        });
        self.page = Page::TeachBulk;
    }

    pub(super) fn bulk_choices(&self) -> impl Iterator<Item = &SplitDefinition> {
        self.snapshot
            .definitions
            .iter()
            .filter(|split| split.enabled)
    }

    pub(super) fn refresh_bulk_selection(&mut self) {
        let Some(bulk) = &self.bulk else { return };
        if matches!(bulk.stage, Stage::Choose)
            && !self
                .bulk_choices()
                .any(|split| Some(split.id) == bulk.split)
        {
            let first = self.bulk_choices().next().map(|split| split.id);
            self.bulk.as_mut().expect("bulk chooser").split = first;
        }
    }

    pub(in crate::tui::screens::mail) fn begin_bulk_frame(&self, area: Rect) {
        if let Some(BulkTeach {
            stage: Stage::Review(review),
            ..
        }) = &self.bulk
        {
            review.armed.set(false);
            review.practice_key_visible.set(false);
            if review.area.replace(Some(area)) != Some(area) {
                review.clear_seen();
                review.page_len.set(0);
            }
        }
    }

    pub(super) fn invalidate_bulk_review(&mut self) {
        if let Some(bulk) = &mut self.bulk
            && matches!(bulk.stage, Stage::Review(_) | Stage::Loading)
        {
            bulk.stage = Stage::Choose;
            self.error = Some("Split choices changed. Review the selection again.");
            if self
                .pending
                .as_ref()
                .is_some_and(|work| matches!(work.command, SplitCommand::TeachBulkRead(_)))
            {
                self.pending = None;
            }
        }
    }

    pub(super) fn bulk_failed(&mut self) {
        if let Some(bulk) = &mut self.bulk {
            bulk.stage = Stage::Choose;
        }
    }

    pub(super) fn bulk_connection_lost(&mut self) {
        if let Some(bulk) = &mut self.bulk
            && matches!(
                bulk.stage,
                Stage::Saving(_) | Stage::Loading | Stage::Review(_)
            )
        {
            bulk.stage = Stage::Choose;
        }
    }

    pub(super) fn bulk_key(&mut self, key: KeyEvent) -> UiOutcome {
        if key.kind != KeyEventKind::Press || key.modifiers != KeyModifiers::NONE {
            return UiOutcome::default();
        }
        let Some(bulk) = self.bulk.as_mut() else {
            return UiOutcome::default();
        };
        let transition = match (&mut bulk.stage, key.code) {
            (Stage::Review(_) | Stage::Loading, KeyCode::Char('s')) => {
                bulk.stage = Stage::Choose;
                self.pending = None;
                self.error = None;
                return UiOutcome::default();
            }
            (Stage::Choose, KeyCode::Up | KeyCode::Down) => {
                let selected = bulk.split;
                self.move_bulk_choice(selected, key.code);
                return UiOutcome::default();
            }
            (Stage::Choose, KeyCode::Enter) => self
                .bulk_read_command()
                .map(|command| (command, Stage::Loading)),
            (Stage::Review(review), code) => review.key(code),
            _ => None,
        };
        let Some((command, next)) = transition else {
            return UiOutcome::default();
        };
        let effect = self.send(command);
        if effect.is_some() {
            self.bulk.as_mut().expect("bulk dialog").stage = next;
        }
        UiOutcome {
            effect,
            ..UiOutcome::default()
        }
    }

    fn move_bulk_choice(&mut self, selected: Option<SplitId>, key: KeyCode) {
        let choices = self
            .bulk_choices()
            .map(|split| split.id)
            .collect::<Vec<_>>();
        let current = choices
            .iter()
            .position(|&id| Some(id) == selected)
            .unwrap_or(0);
        let pos = if key == KeyCode::Up {
            current.saturating_sub(1)
        } else {
            (current + 1).min(choices.len().saturating_sub(1))
        };
        self.bulk.as_mut().expect("bulk dialog").split = choices.get(pos).copied();
        self.error = None;
    }

    fn bulk_read_command(&self) -> Option<SplitCommand> {
        let bulk = self.bulk.as_ref()?;
        let split_id = bulk.split?;
        if !(2..=MAX_TEACH_BULK_THREADS).contains(&bulk.threads.len())
            || !self.teach_allowed()
            || !self.bulk_choices().any(|split| split.id == split_id)
        {
            return None;
        }
        Some(SplitCommand::TeachBulkRead(SplitTeachBulkReadRequest {
            threads: bulk.threads.clone(),
            split_id,
            expected_revision: self.snapshot.revision.clone(),
        }))
    }

    pub(super) fn bulk_read_done(
        &mut self,
        request: SplitTeachBulkReadRequest,
        answer: SplitTeachBulkReadResponse,
    ) -> UiOutcome {
        let current = self.teach_allowed()
            && self
                .bulk_choices()
                .any(|split| split.id == request.split_id)
            && self.bulk.as_ref().is_some_and(|bulk| {
                matches!(bulk.stage, Stage::Loading)
                    && bulk.split == Some(request.split_id)
                    && bulk.threads == request.threads
            })
            && answer.revision == request.expected_revision
            && answer.revision == self.snapshot.revision
            && answer.rules_revision == self.snapshot.rules_revision
            && answer.split_id == request.split_id
            && answer
                .rows
                .iter()
                .map(|row| &row.thread)
                .eq(&request.threads)
            && answer
                .rows
                .iter()
                .all(|row| row.can_learn || row.proposal.is_none())
            && request
                .threads
                .iter()
                .enumerate()
                .all(|(pos, thread)| !request.threads[..pos].contains(thread));
        if !current {
            self.bulk_failed();
            self.error =
                Some("The selection changed. Refresh and review every conversation again.");
            return UiOutcome {
                refresh: true,
                ..UiOutcome::default()
            };
        }
        self.bulk.as_mut().expect("verified bulk read").stage = Stage::Review(Review::new(answer));
        UiOutcome::default()
    }

    pub(super) fn bulk_saved(
        &mut self,
        request: &SplitTeachBulkApplyRequest,
        answer: &SplitRouteResponse,
    ) -> UiOutcome {
        if !valid_bulk_teach_commit(request, answer) {
            self.bulk_failed();
            self.error = Some(
                "Group filing was not confirmed. Review the conversations before trying again.",
            );
            return UiOutcome {
                refresh: true,
                ..UiOutcome::default()
            };
        }
        let Some(BulkTeach {
            stage: Stage::Saving(counts),
            ..
        }) = self.bulk.as_ref()
        else {
            return UiOutcome::default();
        };
        let counts = *counts;
        self.observe_revisions(answer.view_revision, answer.rules_revision);
        self.bulk.as_mut().expect("pending bulk save").stage = Stage::Saved(counts);
        committed(
            format!("Saved {} conversations.", request.items.len()),
            Some(answer.undo_token),
        )
    }

    pub(in crate::tui::screens::mail) fn matches_bulk_undo(
        &self,
        request: &SplitTeachBulkUndoRequest,
    ) -> bool {
        self.bulk.as_ref().is_some_and(|bulk| {
            matches!(bulk.stage, Stage::Saved(_))
                && bulk.split == Some(request.split_id)
                && bulk.threads == request.threads
                && self.snapshot.revision == request.expected_revision
                && self.snapshot.rules_revision == request.expected_rules_revision
        })
    }

    pub(in crate::tui::screens::mail) fn bulk_undone(&mut self, answer: &SplitUndoResponse) {
        self.observe_revisions(answer.view_revision, answer.rules_revision);
        if let Some(bulk) = &mut self.bulk {
            bulk.stage = Stage::Undone;
        }
    }

    pub(in crate::tui::screens::mail) fn bulk_undo_failed(&mut self, message: &'static str) {
        self.error = Some(message);
    }
}
