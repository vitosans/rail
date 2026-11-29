//! A route is a single versioned operation. A preview is evidence for exactly that request.

use rail_core::config::FieldKeys;
use rail_core::ops::splits::*;
use rail_core::splits::*;

use crate::tui::widgets::text_input::TextInput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteFocus {
    Destination,
    Scope,
    Cancel,
    Submit,
}

#[derive(Debug, Clone)]
pub(crate) struct RouteDraft {
    pub threads: Vec<ThreadRef>,
    pub source: Option<SplitId>,
    pub destination: Option<SplitId>,
    pub scope: SplitScope,
    pub anchor: Option<RoutingSender>,
    pub query: TextInput,
    pub focus: RouteFocus,
    pub remove_only: bool,
    pub preview: Option<(SplitRouteRequest, SplitRoutePreviewResponse)>,
}

impl RouteDraft {
    pub fn new(
        threads: Vec<ThreadRef>,
        source: Option<SplitId>,
        rules: Option<SplitRulesListResponse>,
        keys: FieldKeys,
    ) -> Self {
        let mut query = TextInput::default();
        query.set_keys(keys);
        Self {
            threads,
            source,
            destination: None,
            scope: SplitScope::Conversation,
            anchor: rules.and_then(|rules| rules.routing_sender),
            query,
            focus: RouteFocus::Destination,
            remove_only: false,
            preview: None,
        }
    }

    pub fn set_scope(&mut self, scope: SplitScope) -> bool {
        if scope != SplitScope::Conversation && (self.threads.len() != 1 || self.anchor.is_none()) {
            return false;
        }
        if self.scope != scope {
            self.preview = None;
        }
        self.scope = scope;
        true
    }

    pub fn step_scope(&mut self, backwards: bool) {
        let next = match (self.scope, backwards) {
            (SplitScope::Conversation, false) | (SplitScope::Domain, true) => SplitScope::Sender,
            (SplitScope::Sender, false) | (SplitScope::Conversation, true) => SplitScope::Domain,
            _ => SplitScope::Conversation,
        };
        self.set_scope(next);
    }

    pub fn fields(&self) -> Vec<RouteFocus> {
        if self.remove_only {
            vec![RouteFocus::Scope, RouteFocus::Cancel, RouteFocus::Submit]
        } else {
            vec![
                RouteFocus::Destination,
                RouteFocus::Scope,
                RouteFocus::Cancel,
                RouteFocus::Submit,
            ]
        }
    }

    pub fn step(&mut self, backwards: bool) {
        let fields = self.fields();
        let at = fields
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        self.focus = fields[if backwards {
            (at + fields.len() - 1) % fields.len()
        } else {
            (at + 1) % fields.len()
        }];
    }

    pub fn candidates(&self, snapshot: &SplitListResponse) -> Vec<SplitId> {
        let query = self.query.value().to_lowercase();
        snapshot
            .definitions
            .iter()
            .filter(|definition| {
                definition.enabled
                    && Some(definition.id) != self.source
                    && definition.name.to_lowercase().contains(&query)
            })
            .map(|definition| definition.id)
            .collect()
    }

    pub fn step_destination(&mut self, snapshot: &SplitListResponse, backwards: bool) {
        let ids = self.candidates(snapshot);
        if ids.is_empty() {
            self.destination = None;
            return;
        }
        let at = self
            .destination
            .and_then(|id| ids.iter().position(|candidate| *candidate == id));
        let next = match (at, backwards) {
            (Some(at), true) => at.saturating_sub(1),
            (Some(at), false) => (at + 1).min(ids.len() - 1),
            (None, _) => 0,
        };
        self.destination = Some(ids[next]);
        self.preview = None;
    }

    pub fn request(&self, snapshot: &SplitListResponse) -> Option<SplitRouteRequest> {
        let valid_id = |id| {
            snapshot
                .definitions
                .iter()
                .any(|split| split.id == id && split.enabled)
        };
        if !snapshot.local_routing_ready()
            || self.threads.is_empty()
            || self.threads.len() > 100
            || self.source.is_some_and(|id| !valid_id(id))
            || self.destination.is_some_and(|id| !valid_id(id))
            || (self.source.is_none() && self.destination.is_none())
            || self.source == self.destination
        {
            return None;
        }
        if !self.remove_only && self.destination.is_none() {
            return None;
        }
        if self.scope != SplitScope::Conversation
            && (self.threads.len() != 1 || self.anchor.is_none())
        {
            return None;
        }
        Some(SplitRouteRequest {
            threads: self.threads.clone(),
            source_split_id: self.source,
            destination_split_id: self.destination,
            scope: self.scope,
            expected_rules_revision: snapshot.rules_revision,
            expected_revision: snapshot.revision.clone(),
        })
    }

    pub fn has_current_preview(
        &self,
        request: &SplitRouteRequest,
        known_view: SplitViewRevision,
    ) -> bool {
        self.preview.as_ref().is_some_and(|(preview, response)| {
            same_request(preview, request)
                && response.revision == request.expected_revision
                && response.rules_revision == request.expected_rules_revision
                && response.view_revision.0 >= known_view.0
        })
    }
}

pub(super) fn same_request(left: &SplitRouteRequest, right: &SplitRouteRequest) -> bool {
    left.threads == right.threads
        && left.source_split_id == right.source_split_id
        && left.destination_split_id == right.destination_split_id
        && left.scope == right.scope
        && left.expected_rules_revision == right.expected_rules_revision
        && left.expected_revision == right.expected_revision
}

pub(crate) fn precedence_notice(outcomes: &[RouteOutcome]) -> Option<&'static str> {
    let blocked = outcomes
        .iter()
        .filter(|outcome| !outcome.requested_effect_applied);
    let sources = blocked
        .flat_map(|outcome| {
            [
                outcome
                    .source_resolution
                    .as_ref()
                    .filter(|resolution| resolution.kind != ResolutionKind::Excluded),
                outcome
                    .destination_resolution
                    .as_ref()
                    .filter(|resolution| resolution.kind != ResolutionKind::Included),
            ]
        })
        .flatten()
        .map(|resolution| resolution.source)
        .collect::<Vec<_>>();
    if sources.contains(&ResolutionSource::Conversation) {
        Some("A conversation choice takes priority.")
    } else if sources.contains(&ResolutionSource::Sender) {
        Some("A sender choice takes priority.")
    } else if outcomes
        .iter()
        .any(|outcome| !outcome.requested_effect_applied)
    {
        Some("Review routing rules for the current result.")
    } else {
        None
    }
}

pub(crate) fn source_reason(
    resolution: &SplitResolution,
    anchor: Option<&RoutingSender>,
    question_version: Option<u32>,
) -> String {
    let reason = resolution_reason(resolution, anchor);
    if resolution.source == ResolutionSource::Model
        && let Some(version) = question_version
    {
        return format!("{reason} Question v{version}.");
    }
    reason
}

fn resolution_reason(resolution: &SplitResolution, anchor: Option<&RoutingSender>) -> String {
    match resolution.kind {
        ResolutionKind::Error => return "Classification failed for this split.".into(),
        ResolutionKind::Pending => return "Waiting for classification.".into(),
        ResolutionKind::Uncertain => return "Jev is uncertain about this split.".into(),
        ResolutionKind::Included | ResolutionKind::Excluded => {}
    }
    let verb = if resolution.kind == ResolutionKind::Included {
        "includes"
    } else {
        "excludes"
    };
    match resolution.source {
        ResolutionSource::Conversation => "You chose this for this conversation.".into(),
        ResolutionSource::Sender => anchor.map_or_else(
            || "Your sender rule applies.".into(),
            |anchor| format!("Your rule for {} {verb} it.", anchor.address),
        ),
        ResolutionSource::Domain => anchor.map_or_else(
            || "Your domain rule applies.".into(),
            |anchor| format!("Your rule for {} {verb} it.", anchor.domain),
        ),
        ResolutionSource::Filter if resolution.kind == ResolutionKind::Included => {
            "The local Rail filter matches this conversation.".into()
        }
        ResolutionSource::Filter => "The local Rail filter excludes this conversation.".into(),
        ResolutionSource::Personal => {
            format!("A local example for this account and split {verb} it.")
        }
        ResolutionSource::Model if resolution.kind == ResolutionKind::Included => {
            "Jev matched your criterion.".into()
        }
        ResolutionSource::Model => "Jev did not match your criterion.".into(),
        ResolutionSource::None => "This conversation is ineligible for this split.".into(),
    }
}
