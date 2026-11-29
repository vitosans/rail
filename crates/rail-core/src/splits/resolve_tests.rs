use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

use super::*;

#[derive(Deserialize)]
struct FixtureInput {
    eligible: bool,
    split_enabled: bool,
    conversation: Option<RuleDecision>,
    sender: Option<RuleDecision>,
    domain: Option<RuleDecision>,
    filter_matches: bool,
    probability: Option<f64>,
    error: bool,
    complete: bool,
    lower: f64,
    upper: f64,
    remove_from_unsorted: bool,
}

impl FixtureInput {
    fn resolve(&self) -> SplitResolution {
        resolve_split(&ResolveInput {
            eligible: self.eligible,
            split_enabled: self.split_enabled,
            conversation: self.conversation,
            sender: self.sender,
            domain: self.domain,
            filter_matches: self.filter_matches,
            probability: self.probability,
            error: self.error,
            completeness: if self.complete {
                InputCompleteness::Complete
            } else {
                InputCompleteness::partial([PartialReason::BodyMissing])
            },
            lower: self.lower,
            upper: self.upper,
        })
    }
}

fn base() -> ResolveInput {
    ResolveInput {
        eligible: true,
        split_enabled: true,
        conversation: None,
        sender: None,
        domain: None,
        filter_matches: true,
        probability: None,
        error: false,
        completeness: InputCompleteness::Complete,
        lower: 0.3,
        upper: 0.7,
    }
}

#[test]
fn split_d01_routing_fixtures() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../docs/jev-split-inboxes/fixtures/routing-cases.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let mut input = fixture["defaults"].as_object().unwrap().clone();
        input.extend(case["input"].as_object().unwrap().clone());
        let input: FixtureInput = serde_json::from_value(Value::Object(input)).unwrap();
        let resolved = input.resolve();
        assert_eq!(
            serde_json::to_value(resolved.kind).unwrap(),
            case["expected"]["kind"],
            "D01 {id}"
        );
        assert_eq!(
            serde_json::to_value(resolved.source).unwrap(),
            case["expected"]["source"],
            "D01 {id}"
        );
        assert_eq!(
            resolved.removal_safe,
            case["expected"]["removal_safe"].as_bool().unwrap(),
            "D01 {id}"
        );
        assert_eq!(
            remains_unsorted(
                input.eligible,
                &[SplitDecision {
                    enabled: input.split_enabled,
                    remove_from_unsorted: input.remove_from_unsorted,
                    resolution: resolved,
                }]
            ),
            case["expected"]["unsorted"].as_bool().unwrap(),
            "D01 {id}"
        );
    }
}

#[test]
fn split_d02_overlap_is_independent_of_order() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../docs/jev-split-inboxes/fixtures/routing-cases.json"
    ))
    .unwrap();
    for case in fixture["overlap_cases"].as_array().unwrap() {
        let mut questions: Vec<_> = case["probabilities"].as_object().unwrap().iter().collect();
        let expected: BTreeSet<_> = case["included"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for _ in 0..2 {
            let decisions: Vec<_> = questions
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str(),
                        SplitDecision {
                            enabled: true,
                            remove_from_unsorted: true,
                            resolution: resolve_split(&ResolveInput {
                                probability: value.as_f64(),
                                ..base()
                            }),
                        },
                    )
                })
                .collect();
            let included: BTreeSet<_> = decisions
                .iter()
                .filter(|(_, d)| d.resolution.kind == ResolutionKind::Included)
                .map(|(name, _)| *name)
                .collect();
            assert_eq!(included, expected, "D02 {}", case["id"]);
            assert_eq!(
                remains_unsorted(
                    true,
                    &decisions.into_iter().map(|(_, d)| d).collect::<Vec<_>>()
                ),
                case["unsorted"].as_bool().unwrap()
            );
            questions.reverse();
        }
    }
}

#[test]
fn split_d03_d04_every_manual_scope_permutation_defeats_probability_and_filter() {
    let choices = [
        None,
        Some(RuleDecision::Include),
        Some(RuleDecision::Exclude),
    ];
    for conversation in choices {
        for sender in choices {
            for domain in choices {
                let expected = expected_manual_decision(domain, sender, conversation);
                for probability in [0.0, 0.3, 0.5, 0.7, 1.0] {
                    for filter_matches in [false, true] {
                        let result = resolve_split(&ResolveInput {
                            conversation,
                            sender,
                            domain,
                            probability: Some(probability),
                            filter_matches,
                            completeness: InputCompleteness::partial([PartialReason::BodyMissing]),
                            ..base()
                        });
                        if let Some((decision, source)) = expected {
                            let kind = match decision {
                                RuleDecision::Include => ResolutionKind::Included,
                                RuleDecision::Exclude => ResolutionKind::Excluded,
                            };
                            assert_eq!(
                                result.kind, kind,
                                "D03/D04 {conversation:?} {sender:?} {domain:?}"
                            );
                            assert_eq!(result.source, source);
                            assert_eq!(result.removal_safe, decision == RuleDecision::Include);
                            assert_eq!(
                                result.probability, None,
                                "manual decisions do not expose irrelevant model evidence"
                            );
                        } else if !filter_matches {
                            assert_eq!(result.source, ResolutionSource::Filter);
                            assert_eq!(result.kind, ResolutionKind::Excluded);
                        } else {
                            assert_eq!(result.source, ResolutionSource::Jev);
                            assert!(!result.removal_safe);
                        }
                    }
                }
            }
        }
    }
}

// Build the test oracle in increasing specificity, so later manual rules win.
fn expected_manual_decision(
    domain: Option<RuleDecision>,
    sender: Option<RuleDecision>,
    conversation: Option<RuleDecision>,
) -> Option<(RuleDecision, ResolutionSource)> {
    let mut expected = None;
    for (decision, source) in [
        (domain, ResolutionSource::Domain),
        (sender, ResolutionSource::Sender),
        (conversation, ResolutionSource::Conversation),
    ] {
        if let Some(decision) = decision {
            expected = Some((decision, source));
        }
    }
    expected
}

#[test]
fn split_d05_strict_thresholds_without_rounding() {
    for (probability, kind) in [
        (0.0, ResolutionKind::Excluded),
        (0.2999, ResolutionKind::Excluded),
        (0.3, ResolutionKind::Uncertain),
        (0.5, ResolutionKind::Uncertain),
        (0.7, ResolutionKind::Uncertain),
        (0.7001, ResolutionKind::Included),
        (1.0, ResolutionKind::Included),
    ] {
        let result = resolve_split(&ResolveInput {
            probability: Some(probability),
            ..base()
        });
        assert_eq!(result.kind, kind, "D05 {probability}");
        assert_eq!(result.probability, Some(probability));
        assert_eq!(result.removal_safe, kind == ResolutionKind::Included);
    }
    for probability in [0.0, 1.0] {
        assert_eq!(
            resolve_split(&ResolveInput {
                lower: 0.0,
                upper: 1.0,
                probability: Some(probability),
                ..base()
            })
            .kind,
            ResolutionKind::Uncertain
        );
    }
}

#[test]
fn split_d07_eligibility_precedes_even_a_manual_include() {
    for source in 0..3 {
        let mut input = ResolveInput {
            eligible: false,
            probability: Some(1.0),
            ..base()
        };
        match source {
            0 => input.conversation = Some(RuleDecision::Include),
            1 => input.sender = Some(RuleDecision::Include),
            _ => input.domain = Some(RuleDecision::Include),
        }
        let result = resolve_split(&input);
        assert_eq!(
            result.kind,
            ResolutionKind::Excluded,
            "D07 non-inbox/snoozed/ineligible"
        );
        assert_eq!(result.source, ResolutionSource::None);
        assert!(!result.removal_safe);
        assert!(!remains_unsorted(
            false,
            &[SplitDecision {
                enabled: true,
                remove_from_unsorted: true,
                resolution: result
            }]
        ));
    }
}

#[test]
fn split_invalid_evidence_is_never_removal_authority() {
    for probability in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.001, 1.001] {
        let result = resolve_split(&ResolveInput {
            probability: Some(probability),
            ..base()
        });
        assert_eq!(result.kind, ResolutionKind::Error);
        assert_eq!(result.probability, None);
        assert!(!result.removal_safe);
    }
    for (lower, upper) in [
        (0.7, 0.3),
        (0.5, 0.5),
        (-0.1, 0.7),
        (0.3, 1.1),
        (f64::NAN, 0.7),
        (0.3, f64::INFINITY),
    ] {
        let result = resolve_split(&ResolveInput {
            lower,
            upper,
            probability: Some(1.0),
            ..base()
        });
        assert_eq!(result.kind, ResolutionKind::Error);
        assert!(!result.removal_safe);
    }
}

#[test]
fn split_unsorted_requires_an_enabled_safe_inclusion_and_removal_preference() {
    let included = resolve_split(&ResolveInput {
        probability: Some(1.0),
        ..base()
    });
    let uncertain = resolve_split(&ResolveInput {
        probability: Some(0.5),
        ..base()
    });
    for enabled in [false, true] {
        for remove_from_unsorted in [false, true] {
            assert_eq!(
                remains_unsorted(
                    true,
                    &[SplitDecision {
                        enabled,
                        remove_from_unsorted,
                        resolution: included.clone()
                    }]
                ),
                !(enabled && remove_from_unsorted)
            );
        }
    }
    assert!(!remains_unsorted(
        true,
        &[
            SplitDecision {
                enabled: true,
                remove_from_unsorted: true,
                resolution: uncertain
            },
            SplitDecision {
                enabled: true,
                remove_from_unsorted: true,
                resolution: included
            },
        ]
    ));
    assert!(remains_unsorted(true, &[]));
}
