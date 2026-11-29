//! Pure precedence and safe fallback. This module reads no external state.

use super::{
    ResolutionKind, ResolutionSource, ResolveInput, RuleDecision, SplitDecision, SplitResolution,
};

/// Resolve a split with a semantic question.
#[must_use]
pub fn resolve_split(input: &ResolveInput) -> SplitResolution {
    resolve_with_filter_mode(input, false)
}

/// Resolve one split using [`super::SplitDefinition::is_filter_only`] from its definition.
/// A filter-only split uses the local match after manual overrides, without a prediction.
#[must_use]
pub fn resolve_with_filter_mode(input: &ResolveInput, filter_only: bool) -> SplitResolution {
    if !input.eligible || !input.split_enabled {
        return without_probability(ResolutionKind::Excluded, ResolutionSource::None);
    }
    for (choice, source) in [
        (input.conversation, ResolutionSource::Conversation),
        (input.sender, ResolutionSource::Sender),
        (input.domain, ResolutionSource::Domain),
    ] {
        if let Some(choice) = choice {
            let included = choice == RuleDecision::Include;
            return without_probability(
                if included {
                    ResolutionKind::Included
                } else {
                    ResolutionKind::Excluded
                },
                source,
            );
        }
    }
    if !input.filter_matches {
        return without_probability(ResolutionKind::Excluded, ResolutionSource::Filter);
    }
    if filter_only {
        return SplitResolution {
            kind: ResolutionKind::Included,
            source: ResolutionSource::Filter,
            probability: None,
            removal_safe: true,
        };
    }
    resolve_automatic(input)
}

fn without_probability(kind: ResolutionKind, source: ResolutionSource) -> SplitResolution {
    SplitResolution {
        kind,
        source,
        probability: None,
        removal_safe: kind == ResolutionKind::Included && source.is_manual(),
    }
}

fn resolve_automatic(input: &ResolveInput) -> SplitResolution {
    if !input.lower.is_finite()
        || !input.upper.is_finite()
        || input.lower < 0.0
        || input.lower >= input.upper
        || input.upper > 1.0
    {
        return without_probability(ResolutionKind::Error, ResolutionSource::None);
    }
    let Some(probability) = input.probability else {
        return without_probability(
            if input.error {
                ResolutionKind::Error
            } else {
                ResolutionKind::Pending
            },
            ResolutionSource::None,
        );
    };
    if !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
        return without_probability(ResolutionKind::Error, ResolutionSource::None);
    }
    let kind = if probability > input.upper {
        ResolutionKind::Included
    } else if probability < input.lower {
        ResolutionKind::Excluded
    } else {
        ResolutionKind::Uncertain
    };
    SplitResolution {
        kind,
        source: ResolutionSource::Jev,
        probability: Some(probability),
        removal_safe: kind == ResolutionKind::Included && input.completeness.is_complete(),
    }
}

/// `eligible` here means the provider inbox/snooze scope, irrespective of consent.
/// An unconsented inbox conversation has no custom inclusion and stays visible here.
#[must_use]
pub fn remains_unsorted(eligible: bool, decisions: &[SplitDecision]) -> bool {
    eligible
        && !decisions.iter().any(|decision| {
            decision.enabled
                && decision.remove_from_unsorted
                && decision.resolution.kind == ResolutionKind::Included
                && decision.resolution.removal_safe
        })
}
