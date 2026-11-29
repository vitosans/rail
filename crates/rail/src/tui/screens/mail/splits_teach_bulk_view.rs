//! Render complete review rows before authorizing their corresponding feedback.

use super::super::bulk_teach::{BulkTeach, Review, Stage, signed_proposal};
use super::*;
use rail_core::ops::splits::{
    SplitTeachAction, SplitTeachBulkRow, SplitTeachProposal, SplitTeachProposalSource,
};

impl SplitUi {
    pub(super) fn draw_bulk(
        &self,
        frame: &mut Frame,
        modal: TeachModal,
        theme: &Theme,
        icons: Icons,
        undo: TeachUndo,
    ) {
        let Some(bulk) = &self.bulk else { return };
        let mut rows = self.bulk_header(bulk, &modal, theme);
        if matches!(bulk.stage, Stage::Choose) {
            self.bulk_choice_rows(&mut rows, bulk, modal.width, theme, icons);
            modal.draw(frame, theme, rows);
            return;
        }
        if let Some(split) = self
            .snapshot
            .definitions
            .iter()
            .find(|split| Some(split.id) == bulk.split)
        {
            wrapped(
                &mut rows,
                &format!("Split: {}", split.name),
                modal.width,
                theme.accent,
            );
        }
        if let Stage::Review(review) = &bulk.stage {
            draw_review(frame, modal, theme, rows, review, self.can_send(true));
        } else {
            bulk_status_rows(&mut rows, bulk, modal.width, theme, undo);
            modal.draw(frame, theme, rows);
        }
    }

    fn bulk_header(&self, bulk: &BulkTeach, modal: &TeachModal, theme: &Theme) -> Vec<Row> {
        let mut rows = Vec::new();
        let width = modal.width;
        if modal.compact && !matches!(bulk.stage, Stage::Review(_)) {
            plain(&mut rows, self.title(), theme.accent);
        }
        if let Some(error) = self.error {
            wrapped(&mut rows, error, width, theme.error);
        }
        if self.refresh == Refresh::Required {
            wrapped(
                &mut rows,
                if self.refresh_failed {
                    "Could not refresh split choices. Esc closes."
                } else {
                    "Refreshing split choices…"
                },
                width,
                theme.muted,
            );
        }
        rows
    }

    fn bulk_choice_rows(
        &self,
        rows: &mut Vec<Row>,
        bulk: &BulkTeach,
        width: usize,
        theme: &Theme,
        icons: Icons,
    ) {
        let count = bulk.threads.len();
        let prompt = format!("Choose a split for {count} selected conversations.");
        wrapped(rows, &prompt, width, theme.text);
        let mut choices = self.bulk_choices().peekable();
        let unavailable = if !self.teach_allowed() {
            Some(("Local teaching is unavailable. Esc closes.", theme.error))
        } else if choices.peek().is_none() {
            Some(("No enabled split is available. Esc closes.", theme.muted))
        } else {
            None
        };
        if let Some((notice, style)) = unavailable {
            wrapped(rows, notice, width, style);
            return;
        }
        wrapped(
            rows,
            "One filing choice will confirm or correct the suggestions you review.",
            width,
            theme.text,
        );
        wrapped(
            rows,
            "Up/Down Choose split   Enter Review   Esc Close",
            width,
            theme.muted,
        );
        for split in choices {
            let selected = Some(split.id) == bulk.split;
            control(rows, &split.name, selected, true, theme, icons);
        }
    }
}

fn bulk_status_rows(
    rows: &mut Vec<Row>,
    bulk: &BulkTeach,
    width: usize,
    theme: &Theme,
    undo: TeachUndo,
) {
    let status = match &bulk.stage {
        Stage::Loading => "Reading selected conversations…".to_owned(),
        Stage::Saving(_) => format!("Saving {} conversations…", bulk.threads.len()),
        Stage::Saved(_) => format!("Saved {} conversations.", bulk.threads.len()),
        Stage::Undone => "Group undone.".to_owned(),
        Stage::Choose | Stage::Review(_) => unreachable!(),
    };
    wrapped(rows, &status, width, theme.text);
    if let Stage::Saved(counts) = &bulk.stage {
        for (label, count) in [
            ("Feedback queued for learning", counts.signed),
            ("Unsigned examples saved", counts.examples),
            ("Filed only", counts.file_only),
        ] {
            if count > 0 {
                wrapped(rows, &format!("{label}: {count}"), width, theme.text);
            }
        }
    }
    let keys = match (&bulk.stage, undo) {
        (Stage::Saved(_), TeachUndo::Available) => "u Undo group   Esc Close",
        (Stage::Saved(_), TeachUndo::Undoing) => "Undoing group…   Esc Close",
        (Stage::Loading, _) => "s Change split   Esc Close",
        _ => "Esc Close",
    };
    wrapped(rows, keys, width, theme.muted);
}

fn draw_review(
    frame: &mut Frame,
    modal: TeachModal,
    theme: &Theme,
    mut rows: Vec<Row>,
    review: &Review,
    writable: bool,
) {
    let width = modal.width;
    let height = usize::from(modal.height);
    let total = review.read.rows.len();
    let mut keys = review_keys(review, width, theme);
    let mut choices = Vec::new();
    wrapped(
        &mut choices,
        "i Include all   e Exclude all",
        width,
        theme.accent,
    );
    // Reserve the confirmation keys even on the last page so revealing them cannot push
    // out a proposal the user is about to judge. No focused row scrolls this layout.
    let body_end = height.saturating_sub(1 + keys.len() + choices.len());
    let painted = append_review_page(&mut rows, review, width, body_end, theme);
    let reviewed = review.reviewed();
    if painted == 0 {
        wrapped(
            &mut rows,
            "Enlarge the terminal to see this conversation and its suggestion.",
            width,
            theme.error,
        );
    }
    plain(
        &mut rows,
        &format!("Reviewed {reviewed}/{total}"),
        theme.muted,
    );
    if painted > 0 && reviewed == total && writable {
        rows.append(&mut choices);
        review.armed.set(true);
    }
    rows.append(&mut keys);
    review
        .practice_key_visible
        .set(review.offers_practice() && rows.len() <= height);
    modal.draw(frame, theme, rows);
}

fn review_keys(review: &Review, width: usize, theme: &Theme) -> Vec<Row> {
    let mut keys = Vec::new();
    wrapped(
        &mut keys,
        "Up/Down Rows  s Change split  Esc Close",
        width,
        theme.muted,
    );
    if review.offers_practice() {
        let label = if review.practice {
            "p Hide practice suggestions"
        } else {
            "p Show practice suggestions"
        };
        wrapped(&mut keys, label, width, theme.muted);
    }
    keys
}

fn append_review_page(
    rows: &mut Vec<Row>,
    review: &Review,
    width: usize,
    body_end: usize,
    theme: &Theme,
) -> usize {
    let mut painted = 0;
    if width >= 20 && rows.iter().all(|row| row.fits(width)) {
        for (index, row) in review.read.rows.iter().enumerate().skip(review.first) {
            let item = review_item(row, review.practice, width, theme);
            if rows.len() + item.len() > body_end || item.iter().any(|line| !line.fits(width)) {
                break;
            }
            rows.extend(item);
            review.seen[index].set(true);
            painted += 1;
        }
    }
    review.page_len.set(painted);
    painted
}

fn review_item(row: &SplitTeachBulkRow, practice: bool, width: usize, theme: &Theme) -> Vec<Row> {
    let mut rows = Vec::new();
    let subject = if row.subject.trim().is_empty() {
        "(no subject)"
    } else {
        &row.subject
    };
    // The local id remains in full even when a long subject needs an ellipsis.
    let id = format!("#{}", row.thread.thread_id);
    wrapped(
        &mut rows,
        &format!(
            "{id}  {}",
            text::fit(subject, width.saturating_sub(id.len() + 2))
        ),
        width,
        theme.text,
    );
    wrapped(
        &mut rows,
        &format!("Account: {}", row.thread.account_address),
        width,
        theme.muted,
    );
    if !row.can_learn {
        wrapped(
            &mut rows,
            "File only. No learning for this conversation.",
            width,
            theme.muted,
        );
    } else if let Some(proposal) = signed_proposal(row, practice) {
        review_proposal(&mut rows, proposal, width, theme);
    } else {
        wrapped(
            &mut rows,
            "No local suggestion. Unsigned example.",
            width,
            theme.muted,
        );
    }
    rows
}

fn review_proposal(
    rows: &mut Vec<Row>,
    proposal: &SplitTeachProposal,
    width: usize,
    theme: &Theme,
) {
    let decision = match proposal.action {
        SplitTeachAction::Include => "Include",
        SplitTeachAction::Exclude => "Exclude",
        SplitTeachAction::Abstain => unreachable!(),
    };
    let (label, source) = match proposal.source {
        SplitTeachProposalSource::Learned => (
            "Local suggestion",
            format!("Local model v{}", proposal.model_version),
        ),
        SplitTeachProposalSource::CurrentFiling => (
            "Local suggestion",
            "Based on the current filing.".to_owned(),
        ),
        SplitTeachProposalSource::Practice => (
            "Practice suggestion",
            "Example filing for practice.".to_owned(),
        ),
    };
    wrapped(rows, &format!("{label}: {decision}"), width, theme.accent);
    wrapped(rows, &source, width, theme.muted);
}
