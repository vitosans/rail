use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

#[test]
fn split_identity_and_address_errors_are_permanent() {
    use crate::error::ErrorClass;
    assert_eq!(IdentityError::InvalidHash.class(), ErrorClass::Permanent);
    assert_eq!(IdentityError::InvalidUuid.class(), ErrorClass::Permanent);
    assert_eq!(AddressError::Invalid.class(), ErrorClass::Permanent);
    assert_eq!(AddressError::Multiple.class(), ErrorClass::Permanent);
}

#[test]
fn split_ids_are_canonical_immutable_and_reject_malformed_values() {
    let id: SplitId = "A0000000-0000-4000-8000-000000000001".parse().unwrap();
    assert_eq!(
        serde_json::to_value(id).unwrap(),
        json!("a0000000-0000-4000-8000-000000000001")
    );
    assert_eq!(id.to_string(), "a0000000-0000-4000-8000-000000000001");
    assert_eq!(id.question_id(), "split_a0000000000040008000000000000001");
    assert!("private-invalid-identifier".parse::<SplitId>().is_err());
    let revision = ConfigRevision::from_bytes(b"# config\n");
    assert_eq!(revision.as_str().len(), 64);
    assert_ne!(revision, ConfigRevision::from_bytes(b"# config\n\n"));
    assert!(serde_json::from_value::<ConfigRevision>(json!("not-sha256")).is_err());
}

#[test]
fn split_completeness_wire_is_sorted_unique_and_consistent() {
    assert_eq!(
        serde_json::to_value(InputCompleteness::Complete).unwrap(),
        json!({"status":"complete","reasons":[]})
    );
    let partial = InputCompleteness::partial([
        PartialReason::StateLimited,
        PartialReason::BodyMissing,
        PartialReason::BodyMissing,
    ]);
    assert_eq!(
        serde_json::to_value(&partial).unwrap(),
        json!({"status":"partial","reasons":["body_missing","state_limited"]})
    );
    assert!(!partial.is_complete());
    assert!(
        serde_json::from_value::<InputCompleteness>(
            json!({"status":"complete","reasons":["body_missing"]})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<InputCompleteness>(json!({"status":"partial","reasons":[]}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<InputCompleteness>(
            json!({"status":"partial","reasons":["unknown_reason"]})
        )
        .is_err()
    );
}

fn thread() -> ThreadRef {
    ThreadRef {
        account_id: 1,
        account_address: "private-marker@example.test".into(),
        thread_id: 2,
        remote_thread_id: "private-remote-marker".into(),
        incarnation: Uuid::from_u128(1),
    }
}

fn private_conversation(text: &str) -> RawConversation {
    RawConversation {
        thread: thread(),
        dirty_revision: 1,
        owner: text.into(),
        anchor: Some(normalize_sender("private-marker@example.test").unwrap()),
        messages: vec![RawMessage {
            remote_id: text.into(),
            local_id: 1,
            from_raw: text.into(),
            to_raw: text.into(),
            cc_raw: text.into(),
            subject: text.into(),
            date: Some(1),
            internal_date: 1,
            snippet: Some(text.into()),
            body_text: Some(text.into()),
            body_fetched: true,
            is_draft: false,
        }],
    }
}

fn private_claim(text: &str, canonical: &CanonicalInput) -> ClaimedEvaluation {
    let request = EvaluationRequest {
        collect_mail_evidence: false,
        state: canonical.state.clone(),
        questions: BTreeMap::from([(
            "split_00000000000000000000000000000001".into(),
            Question {
                instructions: QuestionInstructions {
                    task: text.into(),
                    criterion: text.into(),
                    context_rule: text.into(),
                },
            },
        )]),
    };
    let lease = LeaseToken {
        thread: thread(),
        lease_id: Uuid::from_u128(2),
        generation: RuntimeGeneration(1),
        dirty_revision: 1,
        input_hash: canonical.hash.clone(),
        question_template_version: 1,
        question_hashes: BTreeMap::new(),
    };
    ClaimedEvaluation {
        lease,
        request,
        lease_until: 45,
        attempt: 0,
    }
}

#[test]
fn split_content_boundaries_have_redacted_debug() {
    let text = "private-content-marker";
    let raw = private_conversation(text);
    let canonical = CanonicalInput {
        hash: InputHash::from_bytes(b"input"),
        state: json!({"body_text":text}),
        completeness: InputCompleteness::Complete,
    };
    let prepared = PreparedInput {
        thread: thread(),
        expected_dirty_revision: 1,
        canonical: canonical.clone(),
        anchor: raw.anchor.clone(),
    };
    let claimed = private_claim(text, &canonical);
    let request = &claimed.request;
    let lease = &claimed.lease;
    let outputs = [
        format!("{:?}", raw.thread),
        format!("{:?}", raw.messages[0]),
        format!("{raw:?}"),
        format!("{canonical:?}"),
        format!("{prepared:?}"),
        format!("{request:?}"),
        format!("{lease:?}"),
        format!("{claimed:?}"),
        format!("{:?}", request.questions.values().next().unwrap()),
    ];
    for output in outputs {
        assert!(!output.contains(text));
        assert!(!output.contains("private-marker@example.test"));
        assert!(!output.contains("private-remote-marker"));
    }
    let roundtrip: ClaimedEvaluation =
        serde_json::from_value(serde_json::to_value(&claimed).unwrap()).unwrap();
    assert_eq!(
        roundtrip.lease.thread.incarnation,
        claimed.lease.thread.incarnation
    );
    assert_eq!(roundtrip.request.state, claimed.request.state);
}

#[test]
fn split_snapshot_keeps_active_accounts_separate_from_consent() {
    let snapshot = SplitSnapshot {
        revision: ConfigRevision::from_bytes(b"config"),
        enabled: false,
        active_accounts: vec![
            SplitAccount {
                account_id: 1,
                address: "one@example.test".into(),
            },
            SplitAccount {
                account_id: 2,
                address: "two@example.test".into(),
            },
        ],
        consented_accounts: vec![1],
        daily_request_limit: 100,
        setup: None,
        definitions: Vec::new(),
    };
    let value = serde_json::to_value(&snapshot).unwrap();
    assert!(value.get("model").is_none());
    assert_eq!(value["active_accounts"].as_array().unwrap().len(), 2);
    assert_eq!(value["consented_accounts"], json!([1]));
    assert!(!format!("{snapshot:?}").contains("example.test"));
}

#[test]
fn evaluation_contracts_use_neutral_questions_and_explicit_template_versions() {
    let canonical = CanonicalInput {
        hash: InputHash::from_bytes(b"input"),
        state: json!({}),
        completeness: InputCompleteness::Complete,
    };
    let claimed = private_claim("criterion", &canonical);
    let mut request = serde_json::to_value(&claimed.request).unwrap();
    let question = &request["questions"]["split_00000000000000000000000000000001"];
    assert_eq!(question.as_object().unwrap().len(), 1);
    assert_eq!(question["instructions"]["criterion"], "criterion");
    assert!(request.get("model").is_none());
    request["model"] = json!("unsupported");
    assert!(serde_json::from_value::<EvaluationRequest>(request).is_err());
    let mut lease = serde_json::to_value(&claimed.lease).unwrap();
    assert!(lease.get("model").is_none());
    assert_eq!(lease["question_template_version"], 1);
    lease
        .as_object_mut()
        .unwrap()
        .remove("question_template_version");
    assert!(serde_json::from_value::<LeaseToken>(lease).is_err());
}
