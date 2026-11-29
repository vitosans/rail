//! Stable split row population and current-scope repair from authoritative list replies.

use super::sidebar_tree::{RowKey, RowKind, SidebarRow};
use super::splits::visible_splits;
use super::{MailScreen, Place};
use crate::tui::app::Effect;
use crate::tui::data::ScopeChoice;
use rail_core::ops::splits::{SplitFeatureState, SplitListResponse, SplitPauseReason};
use rail_core::store::view::PageAt;

fn row(id: Option<rail_core::splits::SplitId>, label: String, count: Option<u64>) -> SidebarRow {
    SidebarRow {
        kind: RowKind::Split(id),
        key: RowKey::Split(id),
        label,
        depth: 0,
        count,
        foldable: false,
        folded: false,
        parents: Vec::new(),
    }
}

fn heading(snapshot: &SplitListResponse) -> SidebarRow {
    let label = match (snapshot.feature_state, snapshot.service_status.pause_reason) {
        (SplitFeatureState::Paused, Some(SplitPauseReason::ReconcilePending)) => {
            "SPLITS · indexing"
        }
        (SplitFeatureState::Paused, Some(SplitPauseReason::BudgetPaused)) => "SPLITS · daily limit",
        (SplitFeatureState::Paused, Some(SplitPauseReason::ProviderUnavailable)) => {
            "SPLITS · Jev unavailable"
        }
        (SplitFeatureState::Paused, _) => "SPLITS · paused",
        _ if !snapshot.hosted_accounts.is_empty() => "SPLITS · hosted",
        _ => "SPLITS",
    };
    SidebarRow {
        kind: RowKind::Heading("SPLITS"),
        key: RowKey::Heading("SPLITS"),
        label: label.into(),
        depth: 0,
        count: None,
        foldable: false,
        folded: false,
        parents: Vec::new(),
    }
}

fn rows(snapshot: &SplitListResponse, scope: &ScopeChoice, current: bool) -> Vec<SidebarRow> {
    let mut rows = vec![heading(snapshot)];
    // During reconciliation the store can return an Inbox fallback total.
    let unsorted = if current
        && snapshot.service_status.pause_reason != Some(SplitPauseReason::ReconcilePending)
    {
        snapshot.counts.unsorted
    } else {
        None
    };
    if unsorted != Some(0) {
        rows.push(row(None, "Unsorted".into(), unsorted));
    }
    let selected = match scope {
        ScopeChoice::Split { id, .. } => Some(*id),
        _ => None,
    };
    let visible = visible_splits(snapshot, selected);
    for definition in snapshot
        .definitions
        .iter()
        .filter(|definition| visible.contains(&definition.id))
    {
        let count = snapshot
            .counts
            .splits
            .get(&definition.id)
            .copied()
            .flatten();
        rows.push(row(Some(definition.id), definition.name.clone(), count));
    }
    rows
}

impl MailScreen {
    pub(super) fn rebuild_split_rows(&mut self) {
        let Some(snapshot) = &self.split.snapshot else {
            return;
        };
        let rows = if self.split_enabled() {
            rows(snapshot, &self.scope, self.split.snapshot_current)
        } else {
            Vec::new()
        };
        self.sidebar.set_split_rows(rows);
        self.refresh_palette_split_actions();
    }

    pub(super) fn unsorted_visible(&self) -> bool {
        self.sidebar
            .split_rows()
            .any(|row| row.key == RowKey::Split(None))
    }

    pub(super) fn split_inbox_fallback(&self) -> ScopeChoice {
        if self.unsorted_visible() {
            ScopeChoice::Unsorted
        } else {
            ScopeChoice::Unified
        }
    }

    pub(super) fn refresh_split_rows(&mut self) -> Vec<Effect> {
        self.rebuild_split_rows();
        let enabled = self.split_enabled();
        let Some(snapshot) = &self.split.snapshot else {
            return Vec::new();
        };
        let fallback = self.split_inbox_fallback();
        match &mut self.scope {
            ScopeChoice::Split { id, name } if enabled => {
                if let Some(definition) = snapshot
                    .definitions
                    .iter()
                    .find(|d| d.id == *id && d.enabled)
                {
                    *name = definition.name.clone();
                    return Vec::new();
                }
            }
            ScopeChoice::Unsorted if fallback == ScopeChoice::Unsorted => return Vec::new(),
            ScopeChoice::Split { .. } | ScopeChoice::Unsorted => {}
            _ => return Vec::new(),
        }
        self.scope = fallback;
        self.sidebar.point_at(&self.scope);
        self.list.cancel_loading();
        vec![self.read_list(PageAt::First, Place::Keep)]
    }

    pub(super) fn next_split(&mut self, forward: bool) -> Vec<Effect> {
        let scopes = self.sidebar.split_scopes();
        if scopes.is_empty() {
            return Vec::new();
        }
        let selected = scopes.iter().position(|scope| scope == &self.scope);
        let index = match (selected, forward) {
            (Some(index), true) => (index + 1) % scopes.len(),
            (Some(index), false) => (index + scopes.len() - 1) % scopes.len(),
            (None, true) => 0,
            (None, false) => scopes.len() - 1,
        };
        self.set_scope(scopes[index].clone())
    }
}
