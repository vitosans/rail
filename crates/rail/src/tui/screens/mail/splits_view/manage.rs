//! Split list, management controls, and sorting status shown on the manager's first page.

use std::borrow::Cow;

use super::{
    Clock, Icons, Rect, Refresh, Row, SplitFeatureState, SplitPauseReason, SplitUi, Theme, control,
    plain, text, wrapped,
};

impl SplitUi {
    pub(super) fn manage_rows(
        &self,
        rows: &mut Vec<Row>,
        width: usize,
        theme: &Theme,
        icons: Icons,
    ) {
        if self.snapshot.definitions.is_empty() {
            wrapped(
                rows,
                "Create a split to organize your inbox.",
                width,
                theme.text,
            );
        }
        self.manage_list(rows, width, theme, icons);
        self.manage_controls(rows, theme, icons);
        plain(
            rows,
            "Tab: actions   Enter: choose   Esc: close",
            theme.muted,
        );
    }

    fn manage_list(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        if width >= 58 {
            plain(
                rows,
                "   Name                     Status    Unsorted  Count",
                theme.muted,
            );
        }
        for split in &self.snapshot.definitions {
            control(
                rows,
                &self.definition_label(split, width),
                self.manage_focus == 0 && self.selected == Some(split.id),
                self.refresh == Refresh::Current,
                theme,
                icons,
            );
        }
    }

    fn definition_label(&self, split: &rail_core::splits::SplitDefinition, width: usize) -> String {
        let count = self
            .snapshot
            .counts
            .splits
            .get(&split.id)
            .copied()
            .flatten()
            .map_or_else(|| "...".into(), |count| count.to_string());
        let state = if split.enabled { "Enabled" } else { "Disabled" };
        if width >= 58 {
            format!(
                "{} {} {} {}",
                text::pad(&split.name, 26),
                text::pad(state, 9),
                text::pad(
                    if split.remove_from_unsorted {
                        "Remove"
                    } else {
                        "Keep"
                    },
                    8
                ),
                text::pad_left(&count, 6)
            )
        } else {
            format!(
                "{}  {state}  {count}",
                text::fit(&split.name, width.saturating_sub(22))
            )
        }
    }

    fn manage_controls(&self, rows: &mut Vec<Row>, theme: &Theme, icons: Icons) {
        let at = self.selected.and_then(|id| {
            self.snapshot
                .definitions
                .iter()
                .position(|split| split.id == id)
        });
        let enabled = at.is_some_and(|at| self.snapshot.definitions[at].enabled);
        let at = at.filter(|_| self.refresh == Refresh::Current);
        let controls = [
            ("New", self.snapshot.definitions.len() < 20),
            ("Edit", at.is_some()),
            (if enabled { "Disable" } else { "Enable" }, at.is_some()),
            ("Move up", at.is_some_and(|at| at > 0)),
            (
                "Move down",
                at.is_some_and(|at| at + 1 < self.snapshot.definitions.len()),
            ),
            ("Delete", at.is_some()),
            ("Close", true),
        ];
        for (index, (label, enabled)) in controls.into_iter().enumerate() {
            control(
                rows,
                label,
                self.manage_focus == index + 1,
                enabled,
                theme,
                icons,
            );
        }
    }

    pub(super) fn status_rows(
        &self,
        rows: &mut Vec<Row>,
        area: Rect,
        theme: &Theme,
        clock: &Clock,
    ) {
        if self.refresh != Refresh::Current || self.pending.is_some() {
            return;
        }
        let width = usize::from(area.width);
        if !self.snapshot.hosted_accounts.is_empty() {
            let accounts = self.snapshot.hosted_accounts.join(", ");
            let status = format!("Hosted sorting (TypeSafe): {accounts}");
            wrapped(rows, &status, width, theme.text);
        }
        let short_pause =
            area.height <= 10 && self.snapshot.feature_state == SplitFeatureState::Paused;
        match self.snapshot.feature_state {
            SplitFeatureState::Disabled => {
                return plain(
                    rows,
                    "Split inboxes are disabled. Definitions are kept.",
                    theme.muted,
                );
            }
            SplitFeatureState::SetupRequired => {
                return plain(rows, "Set up split inboxes to begin.", theme.muted);
            }
            SplitFeatureState::Paused => {
                wrapped(
                    rows,
                    &self.pause_message(clock, short_pause),
                    width,
                    theme.muted,
                );
                if !short_pause
                    && self.snapshot.service_status.pause_reason
                        == Some(SplitPauseReason::ProviderUnavailable)
                {
                    wrapped(
                        rows,
                        "You can still make corrections in Teach me.",
                        width,
                        theme.muted,
                    );
                }
            }
            SplitFeatureState::Ready => {}
        }
        self.sorting_progress_rows(rows, width, theme, short_pause);
    }

    fn pause_message(&self, clock: &Clock, short: bool) -> Cow<'static, str> {
        let status = &self.snapshot.service_status;
        match status.pause_reason {
            Some(SplitPauseReason::BudgetPaused) => format!(
                "Sorting paused. {}/{} daily requests used. Resets {}.",
                status.requests_started_today,
                status.daily_request_limit,
                clock.ahead(status.budget_reset_at)
            )
            .into(),
            Some(SplitPauseReason::ProviderUnavailable) => match (status.next_retry_at, short) {
                (Some(at), true) => format!("Jev unavailable. Retry {}.", clock.ahead(at)).into(),
                (None, true) => "Checking Jev availability.".into(),
                (Some(at), false) => format!(
                    "Jev is temporarily unavailable. Rail will retry {}.",
                    clock.ahead(at)
                )
                .into(),
                (None, false) => "Checking whether Jev is available.".into(),
            },
            Some(SplitPauseReason::RateLimited) => match status.next_retry_at {
                Some(at) => format!(
                    "Jev requested a pause. Sorting resumes {}.",
                    clock.ahead(at)
                )
                .into(),
                None => "Jev requested a pause.".into(),
            },
            Some(SplitPauseReason::AuthFailed | SplitPauseReason::CredentialUnavailable) => {
                "Reconnect Jev to continue sorting.".into()
            }
            Some(SplitPauseReason::ReconcilePending) => {
                "Preparing the local split index. Sorting starts when it is ready.".into()
            }
            Some(SplitPauseReason::UnsupportedModel) => {
                "Jev returned a different model. Sorting is paused.".into()
            }
            Some(SplitPauseReason::StorageFailed) => {
                "Rail could not access its local split index.".into()
            }
            _ => "Sorting is paused. Your mail is still available.".into(),
        }
    }

    fn sorting_progress_rows(
        &self,
        rows: &mut Vec<Row>,
        width: usize,
        theme: &Theme,
        short_pause: bool,
    ) {
        let status = &self.snapshot.service_status;
        let pending = status.pending_count;
        let errors = status.error_count;
        if short_pause && (pending > 0 || errors > 0) {
            let style = if errors > 0 { theme.error } else { theme.muted };
            wrapped(
                rows,
                &format!("{pending} waiting / {errors} failed"),
                width,
                style,
            );
            return;
        }
        if pending > 0 {
            let stage = if self.snapshot.feature_state == SplitFeatureState::Ready {
                "left to sort."
            } else {
                "waiting for sorting"
            };
            wrapped(
                rows,
                &format!("{pending} {} {stage}", conversation_noun(pending)),
                width,
                theme.muted,
            );
        }
        if errors > 0 {
            wrapped(
                rows,
                &format!(
                    "{errors} {} could not be sorted.",
                    conversation_noun(errors)
                ),
                width,
                theme.error,
            );
        }
        if pending == 0 && errors == 0 && self.snapshot.feature_state == SplitFeatureState::Ready {
            wrapped(rows, &self.settled_split_status(), width, theme.muted);
        }
    }

    fn settled_split_status(&self) -> String {
        let mut enabled = 0;
        let mut populated = 0;
        for split in self
            .snapshot
            .definitions
            .iter()
            .filter(|split| split.enabled)
        {
            let Some(count) = self
                .snapshot
                .counts
                .splits
                .get(&split.id)
                .copied()
                .flatten()
            else {
                return "Sorting queue empty. Updating split counts.".into();
            };
            enabled += 1;
            populated += usize::from(count > 0);
        }
        match (enabled, populated) {
            (0, _) => "Create or enable a split to start sorting.".into(),
            (_, 0) => "Sorting queue empty. No matches in the enabled splits.".into(),
            (1, _) => "Sorting queue empty. The enabled split has matches.".into(),
            _ => format!(
                "Sorting queue empty. {populated} of {enabled} enabled splits have matches."
            ),
        }
    }
}

fn conversation_noun(count: u64) -> &'static str {
    if count == 1 {
        "conversation"
    } else {
        "conversations"
    }
}
