//! Public correction actions over the existing split dialogs and typed effects.

use std::collections::BTreeSet;

use rail_core::config::FieldKeys;
use rail_core::ops::splits::{SplitFeatureState, SplitListResponse, SplitRulesListResponse};
use rail_core::splits::{SplitId, ThreadRef};

use super::splits::{SplitUi, UiOutcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PublicSplitAction {
    Move,
    Remove,
    Explain,
    Reset,
    Retry,
}

/// The parent captures every eligible, consented Inbox selection without dropping rows
/// and correlates a singleton's rules read to that immutable identity. The daemon fences
/// changes after capture. This leaf neither reconstructs eligibility nor performs I/O.
pub(crate) fn prepare_public_split_action(
    action: PublicSplitAction,
    snapshot: SplitListResponse,
    threads: Vec<ThreadRef>,
    source: Option<SplitId>,
    rules: Option<SplitRulesListResponse>,
    field_keys: FieldKeys,
) -> Result<(Option<SplitUi>, UiOutcome), &'static str> {
    validate_readiness(action, &snapshot)?;
    validate_selection(action, &threads)?;
    validate_source(action, &snapshot, source)?;
    let rules = if threads.len() == 1 { rules } else { None };
    validate_rules(action, &snapshot, rules.as_ref())?;
    let mut ui = SplitUi::new(snapshot, field_keys);
    match action {
        PublicSplitAction::Move => {
            if !ui.open_route(threads, source, rules) {
                return Err("Split choices changed. Refresh and try again.");
            }
        }
        PublicSplitAction::Remove => {
            let source = source.ok_or("Remove is available only in a custom split.")?;
            if !ui.open_remove(threads, source, rules) {
                return Err("Split choices changed. Refresh and try again.");
            }
        }
        PublicSplitAction::Explain | PublicSplitAction::Reset => {
            let thread = threads.into_iter().next().ok_or("Select a conversation.")?;
            let rules = rules.ok_or("Routing rules are unavailable. Refresh and try again.")?;
            if action == PublicSplitAction::Explain {
                ui.open_teach(thread, rules, source);
            } else {
                ui.open_rules(thread, rules);
            }
        }
        PublicSplitAction::Retry => {
            let thread = threads.into_iter().next().ok_or("Select a conversation.")?;
            let effect = ui
                .retry(thread)
                .ok_or("Retry is unavailable. Refresh and try again.")?;
            let outcome = UiOutcome {
                effect: Some(effect),
                ..UiOutcome::default()
            };
            return Ok((None, outcome));
        }
    }
    Ok((Some(ui), UiOutcome::default()))
}

fn validate_readiness(
    action: PublicSplitAction,
    snapshot: &SplitListResponse,
) -> Result<(), &'static str> {
    match snapshot.feature_state {
        SplitFeatureState::Ready => Ok(()),
        SplitFeatureState::Paused
            if snapshot.local_routing_ready()
                || matches!(
                    action,
                    PublicSplitAction::Explain | PublicSplitAction::Retry
                ) =>
        {
            Ok(())
        }
        SplitFeatureState::Paused => Err("Split routing is paused. Review split inbox settings."),
        SplitFeatureState::Disabled | SplitFeatureState::SetupRequired => {
            Err("Enable split inboxes before using this action.")
        }
    }
}

fn validate_selection(
    action: PublicSplitAction,
    threads: &[ThreadRef],
) -> Result<(), &'static str> {
    if threads.is_empty() {
        return Err("Select a conversation.");
    }
    if threads.len() > 100 {
        return Err("Select at most 100 conversations for a split action.");
    }
    if threads
        .iter()
        .map(|thread| thread.thread_id)
        .collect::<BTreeSet<_>>()
        .len()
        != threads.len()
    {
        return Err("The conversation selection changed. Refresh and try again.");
    }
    if threads.len() != 1
        && matches!(
            action,
            PublicSplitAction::Explain | PublicSplitAction::Reset | PublicSplitAction::Retry
        )
    {
        return Err("Select one conversation for this action.");
    }
    Ok(())
}

fn validate_source(
    action: PublicSplitAction,
    snapshot: &SplitListResponse,
    source: Option<SplitId>,
) -> Result<(), &'static str> {
    if !matches!(action, PublicSplitAction::Move | PublicSplitAction::Remove) {
        return Ok(());
    }
    if action == PublicSplitAction::Remove && source.is_none() {
        return Err("Remove is available only in a custom split.");
    }
    let enabled = |id| {
        snapshot
            .definitions
            .iter()
            .any(|split| split.id == id && split.enabled)
    };
    if source.is_some_and(|id| !enabled(id)) {
        return Err("This split is no longer available. Refresh and try again.");
    }
    if action == PublicSplitAction::Move
        && !snapshot
            .definitions
            .iter()
            .any(|split| split.enabled && Some(split.id) != source)
    {
        return Err("No enabled destination split is available.");
    }
    Ok(())
}

fn validate_rules(
    action: PublicSplitAction,
    snapshot: &SplitListResponse,
    rules: Option<&SplitRulesListResponse>,
) -> Result<(), &'static str> {
    if action == PublicSplitAction::Retry {
        return Ok(());
    }
    let Some(rules) = rules else {
        return if matches!(
            action,
            PublicSplitAction::Explain | PublicSplitAction::Reset
        ) {
            Err("Routing rules are unavailable. Refresh and try again.")
        } else {
            Ok(())
        };
    };
    if rules.revision != snapshot.revision
        || rules.rules_revision != snapshot.rules_revision
        || rules.view_revision.0 < snapshot.view_revision.0
    {
        return Err("Routing choices changed. Refresh and try again.");
    }
    Ok(())
}

#[cfg(test)]
#[path = "split_public_actions_tests.rs"]
mod tests;
