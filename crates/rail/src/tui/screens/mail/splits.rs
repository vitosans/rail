//! Pure split dialogs. Mail events provide snapshots and typed replies; no network or
//! authoritative routing state lives in a widget. The shared mail action layer owns undo.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use rail_core::config::FieldKeys;
use rail_core::ops::splits::*;
use rail_core::splits::*;

use crate::tui::data::splits_link::{SplitCommand, SplitEffect, SplitReply};

#[path = "splits_teach_bulk.rs"]
mod bulk_teach;
#[path = "splits_creation.rs"]
mod creation;
#[path = "splits_editor.rs"]
mod editor;
#[path = "splits_keys.rs"]
mod keys;
mod replies;
#[path = "splits_route.rs"]
mod routing;
#[path = "splits_teach.rs"]
mod teach;
#[cfg(test)]
#[path = "splits_test_api.rs"]
mod test_api;
#[cfg(test)]
pub(crate) use test_api::{test_teach_epoch, test_teach_reply};
#[path = "splits_view.rs"]
mod view;

pub(crate) use creation::CreationTarget;
pub(crate) use editor::{Editor, EditorField};
pub(crate) use keys::ManageAction;
pub(super) use replies::valid_outcomes;
pub(crate) use routing::{RouteDraft, RouteFocus};
pub(crate) use teach::TeachUndo;
pub(super) use teach::{OpeningTeach, selected_error};
pub(super) use view::draw_opening_bulk;

// Correlation survives closing one dialog and opening another while a reply is in flight.
static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Manage,
    ChooseCriterion,
    Editor,
    Route,
    Teach,
    TeachBulk,
    Rules,
    Delete { id: SplitId, confirm: bool },
    Discard { discard: bool },
}

#[derive(Default)]
pub(crate) struct UiOutcome {
    pub effect: Option<SplitEffect>,
    pub close: bool,
    pub notice: Option<SplitNotice>,
    pub refresh: bool,
    /// The caller falls back only if its active sidebar row has this identity.
    pub unavailable_split: Option<SplitId>,
}

pub(crate) struct SplitNotice {
    pub text: String,
    #[cfg(test)]
    pub undo_token: Option<UndoToken>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Current,
    View,
    Required,
}

impl Refresh {
    fn blocks(self, allowed_during_view_refresh: bool) -> bool {
        self == Self::Required || (self == Self::View && !allowed_during_view_refresh)
    }
}

pub(crate) struct SplitUi {
    pub snapshot: SplitListResponse,
    selected: Option<SplitId>,
    page: Page,
    editor: Option<Editor>,
    creation: Option<creation::CreationChoices>,
    route: Option<RouteDraft>,
    rules: Option<(ThreadRef, SplitRulesListResponse)>,
    teach: Option<teach::Teach>,
    bulk: Option<bulk_teach::BulkTeach>,
    field_keys: FieldKeys,
    manage_focus: usize,
    rules_focus: usize,
    known_view_revision: SplitViewRevision,
    pending: Option<SplitEffect>,
    error: Option<&'static str>,
    refresh: Refresh,
    refresh_failed: bool,
    closed: bool,
}

impl fmt::Debug for SplitUi {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SplitUi")
            .field("page", &self.page)
            .field("busy", &self.pending.is_some())
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl SplitUi {
    pub fn new(snapshot: SplitListResponse, field_keys: FieldKeys) -> Self {
        let manage_focus = usize::from(snapshot.definitions.is_empty());
        Self {
            selected: snapshot.definitions.first().map(|split| split.id),
            known_view_revision: snapshot.view_revision,
            snapshot,
            page: Page::Manage,
            editor: None,
            creation: None,
            route: None,
            rules: None,
            teach: None,
            bulk: None,
            field_keys,
            manage_focus,
            rules_focus: 0,
            pending: None,
            error: None,
            refresh: Refresh::Current,
            refresh_failed: false,
            closed: false,
        }
    }

    /// A newer view retires a preview. A delayed notice may describe the preview's own view.
    /// Keep pending commits alive so their authoritative reply can still carry an undo token.
    pub fn observe_changed(&mut self, revision: SplitViewRevision) -> UiOutcome {
        if self.closed || revision.0 <= self.known_view_revision.0 {
            return UiOutcome::default();
        }
        self.known_view_revision = revision;
        if let Some(route) = &mut self.route {
            route.preview = None;
        }
        UiOutcome {
            refresh: true,
            ..UiOutcome::default()
        }
    }

    /// Retire this connection's UI work, without guessing whether a pending write committed.
    /// The parent rejects old-epoch snapshots and supplies a fresh list before reapply.
    pub fn connection_lost(&mut self) -> UiOutcome {
        if self.closed {
            return UiOutcome::default();
        }
        self.invalidate_teach();
        let saving_group = self
            .pending
            .as_ref()
            .is_some_and(|work| matches!(work.command, SplitCommand::TeachBulkApply(_)));
        self.bulk_connection_lost();
        self.pending = None;
        if let Some(route) = &mut self.route {
            route.preview = None;
        }
        self.refresh = Refresh::Required;
        self.error = Some(if saving_group {
            "Connection lost before group filing was confirmed. Check the conversations before trying again."
        } else {
            "Connection lost. Your choices are kept; refresh and review before trying again."
        });
        UiOutcome {
            refresh: true,
            ..UiOutcome::default()
        }
    }

    /// Fence new sends until a snapshot arrives without discarding a pending commit.
    pub fn require_snapshot(&mut self) {
        self.invalidate_teach();
        self.invalidate_bulk_review();
        if self
            .pending
            .as_ref()
            .is_some_and(|work| matches!(work.command, SplitCommand::TeachRead(_)))
        {
            self.pending = None;
        }
        self.invalidate_route_preview();
        self.refresh = Refresh::Required;
    }

    /// Fence writes while the parent reads the list. The notice or returned revisions
    /// determine whether an accepted preview is stale.
    pub fn refresh_view(&mut self) {
        if self.refresh == Refresh::Current {
            self.refresh = Refresh::View;
        }
    }

    pub(super) fn invalidate_route_preview(&mut self) {
        self.pending
            .take_if(|work| matches!(work.command, SplitCommand::Preview(_)));
        if let Some(route) = &mut self.route {
            route.preview = None;
        }
    }

    pub fn snapshot_failed(&mut self) {
        if self.page == Page::TeachBulk {
            // A failed background List fences writes. Keep a completed, immutable read so
            // an equivalent snapshot can restore it without repeating a long review.
            self.refresh = Refresh::Required;
        } else {
            self.require_snapshot();
        }
        self.refresh_failed = true;
    }
    pub fn snapshot_refreshing(&mut self) {
        self.refresh_failed = false;
    }

    pub fn refresh(&mut self, snapshot: SplitListResponse) {
        self.refresh_list(snapshot, false);
    }

    pub fn refresh_list(&mut self, snapshot: SplitListResponse, more_due: bool) {
        self.known_view_revision.0 = self.known_view_revision.0.max(snapshot.view_revision.0);
        self.refresh_selection(&snapshot);
        let routing_changed = self.snapshot.revision != snapshot.revision
            || self.snapshot.rules_revision != snapshot.rules_revision
            || self.snapshot.feature_state != snapshot.feature_state
            || self.snapshot.service_status.pause_reason != snapshot.service_status.pause_reason;
        if routing_changed || !snapshot.local_routing_ready() {
            self.invalidate_route_preview();
        } else if let Some(route) = &mut self.route {
            route
                .preview
                .take_if(|(_, preview)| preview.view_revision.0 < self.known_view_revision.0);
        }
        if routing_changed {
            self.invalidate_teach();
            self.invalidate_bulk_review();
        }
        if let Some(editor) = &mut self.editor
            && std::mem::take(&mut editor.reload_after_conflict)
            && let Some(current) = snapshot
                .definitions
                .iter()
                .find(|split| split.id == editor.id)
            && editor.review_peer_edit(current)
        {
            self.error = Some(editor::REVIEW_PEER_EDIT);
        }
        self.snapshot = snapshot;
        self.refresh_bulk_selection();
        if self.snapshot.definitions.is_empty() && self.manage_focus == 0 {
            self.manage_focus = 1;
        }
        if !self.snapshot.local_routing_ready() {
            self.rules_focus = 1;
        }
        if more_due {
            self.refresh_view();
        } else {
            self.refresh = Refresh::Current;
        }
    }

    fn refresh_selection(&mut self, snapshot: &SplitListResponse) {
        if snapshot
            .definitions
            .iter()
            .any(|split| Some(split.id) == self.selected)
        {
            return;
        }
        let previous = self
            .snapshot
            .definitions
            .iter()
            .position(|split| Some(split.id) == self.selected)
            .unwrap_or(0);
        self.selected = snapshot
            .definitions
            .get(previous)
            .or_else(|| snapshot.definitions.last())
            .map(|split| split.id);
    }

    fn can_send(&self, allowed_during_view_refresh: bool) -> bool {
        !self.closed && self.pending.is_none() && !self.refresh.blocks(allowed_during_view_refresh)
    }

    fn send(&mut self, command: SplitCommand) -> Option<SplitEffect> {
        // The daemon checks the editor's config revision even while counts are refreshing.
        let during_view_refresh = (self.page == Page::Editor
            && matches!(&command, SplitCommand::Put(_)))
            || (self.page == Page::Teach
                && matches!(
                    command,
                    SplitCommand::TeachApply(_)
                        | SplitCommand::TeachFeedback(_)
                        | SplitCommand::TeachRead(_)
                ))
            || (self.page == Page::TeachBulk
                && matches!(
                    command,
                    SplitCommand::TeachBulkRead(_) | SplitCommand::TeachBulkApply(_)
                ));
        if !self.can_send(during_view_refresh) {
            return None;
        }
        let ticket = next_ticket()?;
        let effect = SplitEffect { ticket, command };
        self.pending = Some(effect.clone());
        self.error = None;
        Some(effect)
    }

    pub fn manage(&mut self, action: ManageAction) -> Option<SplitEffect> {
        if self.pending.is_some()
            || self.closed
            || (action != ManageAction::New && self.refresh != Refresh::Current)
        {
            return None;
        }
        if action == ManageAction::New {
            if self.snapshot.definitions.len() >= 20 {
                self.error = Some("You can configure up to 20 splits.");
                return None;
            }
            self.editor = Some(Editor::new(None, self.field_keys));
            self.page = Page::Editor;
            return None;
        }
        let definition = self
            .snapshot
            .definitions
            .iter()
            .find(|split| Some(split.id) == self.selected)?
            .clone();
        match action {
            ManageAction::New => None,
            ManageAction::Edit => {
                self.editor = Some(Editor::new(Some(definition), self.field_keys));
                self.page = Page::Editor;
                None
            }
            ManageAction::Toggle => self.send(SplitCommand::Put(SplitPutRequest {
                create: false,
                definition: SplitDefinition {
                    enabled: !definition.enabled,
                    ..definition
                },
                expected_revision: self.snapshot.revision.clone(),
            })),
            ManageAction::Up | ManageAction::Down => self.reorder(action == ManageAction::Up),
            ManageAction::Delete => {
                self.page = Page::Delete {
                    id: definition.id,
                    confirm: false,
                };
                None
            }
        }
    }

    fn reorder(&mut self, up: bool) -> Option<SplitEffect> {
        let mut ids = self
            .snapshot
            .definitions
            .iter()
            .map(|split| split.id)
            .collect::<Vec<_>>();
        let at = ids.iter().position(|id| Some(*id) == self.selected)?;
        let next = if up {
            at.checked_sub(1)?
        } else {
            (at + 1 < ids.len()).then_some(at + 1)?
        };
        ids.swap(at, next);
        self.send(SplitCommand::Reorder(SplitReorderRequest {
            split_ids: ids,
            expected_revision: self.snapshot.revision.clone(),
        }))
    }

    pub fn open_route(
        &mut self,
        threads: Vec<ThreadRef>,
        source: Option<SplitId>,
        rules: Option<SplitRulesListResponse>,
    ) -> bool {
        if self.pending.is_some()
            || !self.snapshot.local_routing_ready()
            || threads.is_empty()
            || threads.len() > 100
        {
            return false;
        }
        if rules.as_ref().is_some_and(|rules| {
            rules.revision != self.snapshot.revision
                || rules.rules_revision != self.snapshot.rules_revision
        }) {
            self.error = Some("Routing choices changed. Refresh and try again.");
            return false;
        }
        self.route = Some(RouteDraft::new(threads, source, rules, self.field_keys));
        self.page = Page::Route;
        self.error = None;
        true
    }

    pub fn open_remove(
        &mut self,
        threads: Vec<ThreadRef>,
        source: SplitId,
        rules: Option<SplitRulesListResponse>,
    ) -> bool {
        if !self.open_route(threads, Some(source), rules) {
            return false;
        }
        if let Some(route) = &mut self.route {
            route.remove_only = true;
            route.focus = RouteFocus::Scope;
        }
        true
    }

    pub fn preview_route(&mut self) -> Option<SplitEffect> {
        let request = self.route.as_ref()?.request(&self.snapshot)?;
        self.send(SplitCommand::Preview(request))
    }

    fn route_needs_preview(&self) -> bool {
        self.route.as_ref().is_some_and(|route| {
            route.scope != SplitScope::Conversation
                && route.request(&self.snapshot).is_some_and(|request| {
                    !route.has_current_preview(&request, self.known_view_revision)
                })
        })
    }

    pub fn submit_route(&mut self) -> Option<SplitEffect> {
        let route = self.route.as_ref()?;
        let request = route.request(&self.snapshot)?;
        if request.scope != SplitScope::Conversation
            && !route.has_current_preview(&request, self.known_view_revision)
        {
            self.error = Some("Review a current preview before applying this rule.");
            return None;
        }
        self.send(SplitCommand::Route(request))
    }

    pub fn open_rules(&mut self, thread: ThreadRef, rules: SplitRulesListResponse) {
        if self.pending.is_some() || self.closed {
            return;
        }
        // A general Rules reply may replace this shared display. Teach must reacquire its
        // own authority even when both operations report identical revision numbers.
        self.invalidate_teach();
        self.known_view_revision.0 = self.known_view_revision.0.max(rules.view_revision.0);
        self.rules = Some((thread, rules));
        self.rules_focus = usize::from(!self.snapshot.local_routing_ready());
        self.page = Page::Rules;
        self.error = None;
    }

    pub fn reset_rules(
        &mut self,
        split_id: Option<SplitId>,
        scope: SplitScope,
    ) -> Option<SplitEffect> {
        if !self.snapshot.local_routing_ready() {
            return None;
        }
        let (thread, rules) = self.rules.as_ref()?;
        if scope != SplitScope::Conversation
            && (split_id.is_none() || rules.routing_sender.is_none())
        {
            return None;
        }
        if rules.revision != self.snapshot.revision
            || rules.rules_revision != self.snapshot.rules_revision
        {
            return self.send(SplitCommand::Rules(SplitRulesListRequest {
                thread: thread.clone(),
                include_question_versions: true,
            }));
        }
        self.send(SplitCommand::Reset(SplitRulesResetRequest {
            thread: thread.clone(),
            split_id,
            scope,
            expected_rules_revision: rules.rules_revision,
            expected_revision: rules.revision.clone(),
        }))
    }

    pub fn retry(&mut self, thread: ThreadRef) -> Option<SplitEffect> {
        self.send(SplitCommand::Retry(SplitRetryRequest {
            thread: Some(thread),
        }))
    }

    fn resettable_rules(&self) -> Vec<&ApplicableRule> {
        if !self.snapshot.local_routing_ready() {
            return Vec::new();
        }
        let Some((_, rules)) = &self.rules else {
            return Vec::new();
        };
        rules
            .applicable_rules
            .iter()
            .filter(|rule| rule.scope == SplitScope::Conversation || rules.routing_sender.is_some())
            .collect()
    }
}

fn next_ticket() -> Option<u64> {
    let mut ticket = NEXT_TICKET.load(Ordering::Relaxed);
    loop {
        let next = ticket.checked_add(1)?;
        match NEXT_TICKET.compare_exchange_weak(ticket, next, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => return Some(ticket),
            Err(current) => ticket = current,
        }
    }
}
fn committed(text: String, _undo_token: Option<UndoToken>) -> UiOutcome {
    UiOutcome {
        notice: Some(SplitNotice {
            text,
            #[cfg(test)]
            undo_token: _undo_token,
        }),
        refresh: true,
        ..UiOutcome::default()
    }
}

fn saved_message(state: SplitApplyState) -> &'static str {
    match state {
        SplitApplyState::Applied => "Saved.",
        SplitApplyState::SavedPendingReconcile => {
            "Saved. Routing is paused while Rail applies the change."
        }
        SplitApplyState::SetupRequired => "Set up split inboxes to continue.",
        SplitApplyState::RepairRequired => "Reconnect Jev to continue sorting.",
    }
}

pub(crate) fn visible_splits(
    snapshot: &SplitListResponse,
    selected: Option<SplitId>,
) -> Vec<SplitId> {
    if snapshot.feature_state == SplitFeatureState::Disabled {
        return vec![];
    }
    snapshot
        .definitions
        .iter()
        .filter(|split| {
            split.enabled
                && (!split.hide_empty
                    || Some(split.id) == selected
                    || !snapshot.local_routing_ready()
                    || snapshot.counts.splits.get(&split.id) != Some(&Some(0)))
        })
        .map(|split| split.id)
        .collect()
}

pub(super) fn error_message(error: SplitErrorCode) -> &'static str {
    match error {
        SplitErrorCode::InvalidDefinition => "Check the split fields and try again.",
        SplitErrorCode::Conflict => {
            "Choices changed elsewhere. Your draft is kept; refresh and apply it again."
        }
        SplitErrorCode::NotFound => {
            "This split or conversation is no longer available. Refresh to review."
        }
        SplitErrorCode::SetupRequired => "Set up split inboxes to continue.",
        SplitErrorCode::CredentialUnavailable | SplitErrorCode::AuthFailed => {
            "Reconnect Jev to continue sorting."
        }
        SplitErrorCode::RateLimited => "Sorting is delayed. Your mail is still available.",
        SplitErrorCode::BudgetPaused => "Sorting paused at today's request limit.",
        SplitErrorCode::InvalidResponse => {
            "Rail received an invalid reply. Your choices are kept; refresh to review."
        }
        SplitErrorCode::InputLimited => "Some messages are missing or shortened.",
        SplitErrorCode::UndoConflict => {
            "Could not undo because these choices changed. Open routing rules to review."
        }
        SplitErrorCode::UndoExpired => "This undo expired. Open routing rules to review.",
        SplitErrorCode::SchemaTooNew => "Upgrade Rail to open this split inbox database.",
        SplitErrorCode::DamagedSchema => "Rail found a damaged split inbox database.",
        SplitErrorCode::SchemaInUse => {
            "Another database object uses split storage. Rail kept the split data."
        }
        SplitErrorCode::StorageFailed => {
            "Could not save these choices. Your draft is kept. Try again."
        }
    }
}
