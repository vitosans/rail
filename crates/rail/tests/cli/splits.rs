//! Split policy checks and the CLI and terminal journeys that exercise them.

use rail_core::splits::{
    InputCompleteness, PartialReason, RawConversation, RawMessage, ResolutionKind,
    ResolutionSource, ResolveInput, RuleDecision, SplitDecision, SplitResolution, canonical_input,
    remains_unsorted, resolve_split,
};
use serde_json::{Value, json};

#[path = "splits_g1_fixture.rs"]
mod g1_fixture;

#[path = "splits_g2_writer.rs"]
mod g2_writer;

#[path = "splits_g2_fixture.rs"]
mod g2_fixture;

#[path = "splits_lazy_counts.rs"]
mod lazy_counts;

#[path = "splits_g2_controlled.rs"]
mod g2_controlled;

#[path = "splits_g2_service.rs"]
mod g2_service;

#[path = "splits_g2_budget.rs"]
mod g2_budget;

#[path = "splits_g2_pages.rs"]
mod g2_pages;

#[path = "splits_g2_latch.rs"]
mod g2_latch;

#[path = "splits_g2_outbox.rs"]
mod g2_outbox;

#[path = "splits_g2_daemon_fixture.rs"]
mod g2_daemon_fixture;

#[path = "splits_g2_daemon.rs"]
mod g2_daemon;

#[path = "splits_g2_retry_ledger.rs"]
mod g2_retry_ledger;

#[path = "splits_g2_retirement.rs"]
mod g2_retirement;

#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[path = "splits_e01.rs"]
mod e01;

#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[path = "splits_e01_screen.rs"]
mod e01_screen;

#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[path = "splits_e01_terminal.rs"]
mod e01_terminal;

#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[path = "splits_teach_personalization_pty.rs"]
mod teach_personalization_pty;

#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[path = "splits_e03.rs"]
pub(super) mod e03;

fn input() -> ResolveInput {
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
    }
}

fn partial() -> InputCompleteness {
    InputCompleteness::partial([PartialReason::BodyMissing])
}

/// Decision-table oracle, specified from P06/P07/P09/P11. Each row has an
/// explicit applicability predicate; expected values never call production code.
fn oracle(case: &ResolveInput) -> Value {
    let manual = [
        (case.conversation, "conversation"),
        (case.sender, "sender"),
        (case.domain, "domain"),
    ];
    let winner = manual.into_iter().find(|(decision, _)| decision.is_some());
    let (kind, source, safe, probability) = if !case.eligible || !case.split_enabled {
        ("excluded", "none", false, None)
    } else if let Some((decision, source)) = winner {
        let included = decision == Some(RuleDecision::Include);
        (
            if included { "included" } else { "excluded" },
            source,
            included,
            None,
        )
    } else if !case.filter_matches {
        ("excluded", "filter", false, None)
    } else if let Some(probability) = case.probability {
        let band = [
            (probability < 0.3, "excluded"),
            (probability > 0.7, "included"),
            (true, "uncertain"),
        ];
        let kind = band.into_iter().find(|(applies, _)| *applies).unwrap().1;
        (
            kind,
            "model",
            kind == "included" && matches!(case.completeness, InputCompleteness::Complete),
            Some(probability),
        )
    } else {
        (
            if case.error { "error" } else { "pending" },
            "none",
            false,
            None,
        )
    };
    json!({"kind": kind, "source": source, "removal_safe": safe, "probability": probability})
}

fn observed(result: &SplitResolution) -> Value {
    json!({"kind": result.kind, "source": result.source,
        "removal_safe": result.removal_safe, "probability": result.probability})
}

fn decision(case: &ResolveInput, remove_from_unsorted: bool) -> SplitDecision {
    SplitDecision {
        enabled: case.split_enabled,
        remove_from_unsorted,
        resolution: resolve_split(case),
    }
}

fn fixture_input(defaults: &Value, overrides: &Value) -> (ResolveInput, bool) {
    let mut fields = defaults.as_object().unwrap().clone();
    fields.extend(overrides.as_object().unwrap().clone());
    let complete = fields.remove("complete").unwrap().as_bool().unwrap();
    let removal = fields
        .remove("remove_from_unsorted")
        .unwrap()
        .as_bool()
        .unwrap();
    fields.insert(
        "completeness".into(),
        serde_json::to_value(if complete {
            InputCompleteness::Complete
        } else {
            partial()
        })
        .unwrap(),
    );
    (
        serde_json::from_value(Value::Object(fields)).unwrap(),
        removal,
    )
}

#[test]
fn split_qa_d01_fixture_and_independent_oracle_agree() {
    let fixtures: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rail-core/src/splits/fixtures/routing-cases.json"
    )))
    .unwrap();
    for case in fixtures["cases"].as_array().unwrap() {
        let (input, removal) = fixture_input(&fixtures["defaults"], &case["input"]);
        let expected = oracle(&input);
        for field in ["kind", "source", "removal_safe"] {
            assert_eq!(
                expected[field], case["expected"][field],
                "oracle {} {field}",
                case["id"]
            );
        }
        let result = decision(&input, removal);
        assert_eq!(observed(&result.resolution), expected, "D01 {}", case["id"]);
        let expected_unsorted = input.eligible
            && !(input.split_enabled
                && removal
                && expected["kind"] == "included"
                && expected["removal_safe"] == true);
        assert_eq!(
            expected_unsorted,
            case["expected"]["unsorted"].as_bool().unwrap()
        );
        assert_eq!(
            remains_unsorted(input.eligible, &[result]),
            expected_unsorted,
            "D01 {}",
            case["id"]
        );
    }
}

#[test]
fn split_qa_d03_d04_d07_exhaustive_precedence_and_eligibility() {
    let rules = [
        None,
        Some(RuleDecision::Include),
        Some(RuleDecision::Exclude),
    ];
    for conversation in rules {
        for sender in rules {
            for domain in rules {
                for bits in 0_u8..32 {
                    let input = ResolveInput {
                        conversation,
                        sender,
                        domain,
                        eligible: bits & 1 != 0,
                        split_enabled: bits & 2 != 0,
                        filter_matches: bits & 4 != 0,
                        completeness: if bits & 8 != 0 {
                            InputCompleteness::Complete
                        } else {
                            partial()
                        },
                        probability: Some(if bits & 16 != 0 { 1.0 } else { 0.0 }),
                        ..input()
                    };
                    assert_eq!(
                        observed(&resolve_split(&input)),
                        oracle(&input),
                        "D03/D04/D07: conversation={conversation:?} sender={sender:?} domain={domain:?} flags={bits}"
                    );
                }
            }
        }
    }
}

#[test]
fn split_qa_d05_adjacent_float_values_do_not_round_into_decisions() {
    for boundary in [0.3_f64, 0.7] {
        for bits in [
            boundary.to_bits() - 1,
            boundary.to_bits(),
            boundary.to_bits() + 1,
        ] {
            let input = ResolveInput {
                probability: Some(f64::from_bits(bits)),
                ..input()
            };
            assert_eq!(
                observed(&resolve_split(&input)),
                oracle(&input),
                "D05 bits={bits}"
            );
        }
    }
    for (probability, expected) in [
        (0.0, ResolutionKind::Excluded),
        (1.0, ResolutionKind::Included),
    ] {
        let input = ResolveInput {
            probability: Some(probability),
            ..input()
        };
        assert_eq!(
            resolve_split(&input).kind,
            expected,
            "D05 terminal endpoint"
        );
    }
}

#[test]
fn split_qa_current_valid_probability_wins_over_a_retry_error() {
    let input = ResolveInput {
        probability: Some(0.9),
        error: true,
        ..input()
    };
    let result = resolve_split(&input);
    assert_eq!(observed(&result), oracle(&input));
    assert_eq!(result.kind, ResolutionKind::Included);
    assert_eq!(result.source, ResolutionSource::Model);
}

#[test]
fn split_qa_d02_j05_q02_overlapping_partial_and_manual_decisions() {
    let complete = ResolveInput {
        probability: Some(0.95),
        ..input()
    };
    let incomplete = ResolveInput {
        probability: Some(0.91),
        completeness: partial(),
        ..input()
    };
    let manual = ResolveInput {
        conversation: Some(RuleDecision::Include),
        completeness: partial(),
        ..input()
    };
    let mut decisions = vec![decision(&complete, false), decision(&incomplete, true)];
    assert!(
        decisions
            .iter()
            .all(|entry| entry.resolution.kind == ResolutionKind::Included)
    );
    assert!(
        remains_unsorted(true, &decisions),
        "only the incomplete match requests removal"
    );
    decisions.push(decision(&manual, true));
    for _ in 0..decisions.len() {
        assert!(
            !remains_unsorted(true, &decisions),
            "the explicit manual inclusion removes safely"
        );
        decisions.rotate_left(1);
    }
    assert!(
        !remains_unsorted(false, &decisions),
        "D07: no custom decisions create inbox eligibility"
    );
}

#[test]
fn split_qa_unconsented_inbox_uses_separate_unsorted_eligibility() {
    let custom = ResolveInput {
        eligible: false,
        conversation: Some(RuleDecision::Include),
        ..input()
    };
    let result = decision(&custom, true);
    assert_eq!(result.resolution.kind, ResolutionKind::Excluded);
    assert!(
        remains_unsorted(true, &[result]),
        "P16: lack of consent does not hide inbox mail"
    );
}

fn raw_message(index: i64) -> RawMessage {
    RawMessage {
        remote_id: format!("qa-remote-message-{index}"),
        local_id: index + 1,
        from_raw: "sender@example.test".into(),
        to_raw: "reader@example.test".into(),
        cc_raw: String::new(),
        subject: format!("subject-{index}"),
        date: Some(1_700_000_000 + index),
        internal_date: (1_700_000_000 + index) * 1000,
        snippet: Some("synthetic snippet".into()),
        body_text: Some(format!("synthetic body {index}")),
        body_fetched: true,
        is_draft: false,
    }
}

fn raw_conversation(count: i64) -> RawConversation {
    RawConversation {
        thread: serde_json::from_value(json!({
            "account_id": 1, "account_address": "reader@example.test",
            "thread_id": 2, "remote_thread_id": "qa-remote-thread",
            "incarnation": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap(),
        dirty_revision: 1,
        owner: "reader@example.test".into(),
        anchor: None,
        messages: (0..count).map(raw_message).collect(),
    }
}

#[test]
fn split_qa_g1_j03_semantic_state_excludes_storage_and_routing_identity() {
    let mut raw = raw_conversation(3);
    let original = canonical_input(&raw).unwrap();
    raw.thread.account_id = 90;
    raw.thread.thread_id = 91;
    raw.thread.incarnation = "00000000-0000-4000-8000-000000000099".parse().unwrap();
    raw.dirty_revision += 1;
    raw.anchor = Some(rail_core::splits::RoutingSender {
        address: "other-anchor@example.test".into(),
        domain: "example.test".into(),
    });
    raw.messages.reverse();
    for message in &mut raw.messages {
        message.local_id += 100;
    }
    let mut draft = raw_message(100);
    draft.is_draft = true;
    raw.messages.push(draft);
    let same = canonical_input(&raw).unwrap();
    assert_eq!(same.hash, original.hash, "J03 storage tokens and drafts");
    assert_eq!(same.state, original.state, "J03 stable chronological state");
    raw.messages[0].remote_id = "qa-remote-replacement".into();
    let replacement = canonical_input(&raw).unwrap();
    assert_ne!(
        replacement.hash, original.hash,
        "J03 retained remote identity"
    );
    assert_eq!(
        replacement.state, original.state,
        "J03 remote IDs stay local"
    );
    let wire = serde_json::to_string(&replacement.state).unwrap();
    assert!(!wire.contains("qa-remote-"));
    assert!(!wire.contains("other-anchor"));
}

#[test]
fn split_qa_g1_j04_byte_cap_omissions_do_not_enter_the_hash_envelope() {
    let mut raw = raw_conversation(24);
    for message in &mut raw.messages {
        message.body_text = Some("\u{0001}".repeat(2048));
    }
    let original = canonical_input(&raw).unwrap();
    assert!(serde_json::to_vec(&original.state).unwrap().len() <= 24 * 1024);
    let messages = original.state["messages"].as_array().unwrap();
    assert!(!messages.is_empty() && messages.len() < 24);
    assert_eq!(messages.last().unwrap()["subject"], "subject-23");
    assert!(
        original.state["completeness"]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("state_limited"))
    );
    let omitted = 24 - messages.len();
    for message in &mut raw.messages[..omitted] {
        message.remote_id.push_str("-replaced");
        message.body_text = Some("\u{0002}".repeat(2048));
    }
    let changed_omissions = canonical_input(&raw).unwrap();
    assert_eq!(
        changed_omissions.state, original.state,
        "J04 omitted evidence"
    );
    assert_eq!(
        changed_omissions.hash, original.hash,
        "J03 post-cap envelope"
    );
    raw.messages.last_mut().unwrap().body_text = Some("\u{0002}".repeat(2048));
    let changed_newest = canonical_input(&raw).unwrap();
    assert_ne!(changed_newest.hash, original.hash, "J03 retained evidence");
    for (position, message) in messages.iter().enumerate() {
        assert_eq!(message["position"], position);
    }
}

fn split_config_text(setup: u32, enabled: bool) -> String {
    format!(
        r#"# Synthetic QA fixture; preserve this comment.
[[accounts]]
name = "reader"
kind = "gmail"
address = "reader@example.test"
client_id = "synthetic-client"

[split_inboxes]
enabled = {enabled}
accounts = ["reader@example.test"]
daily_request_limit = 100

[split_inboxes.setup]
setup_version = {setup}
credential_backend = "file"
credential_ref = "00000000-0000-4000-8000-000000000001"
"#
    )
}

#[test]
fn split_qa_g1_c04_future_setup_records_remain_loadable_without_rewriting() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.toml");
    for setup in [2, u32::MAX] {
        for enabled in [false, true] {
            let text = split_config_text(setup, enabled);
            std::fs::write(&path, &text).unwrap();
            let loaded = rail_core::config::load(&path);
            assert!(
                loaded.is_ok(),
                "C-BOOT-01: structural read must preserve future versions, even enabled=true"
            );
            let loaded = loaded.unwrap();
            let saved = loaded.split_inboxes.setup.as_ref().unwrap();
            assert_eq!(saved.setup_version, setup);
            assert_eq!(
                loaded.split_inboxes.validate_setup_settings(),
                Err(rail_core::ops::splits::SplitPauseReason::UnsupportedSetup)
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "C04 no rewrite"
            );
        }
    }
}

#[test]
fn split_qa_g1_c01_legacy_config_load_does_not_create_split_state() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.toml");
    let text = "# Keep this legacy file byte-for-byte.\n[general]\nhints = false\n";
    std::fs::write(&path, text).unwrap();
    let loaded = rail_core::config::load(&path).unwrap();
    assert!(!loaded.general.hints);
    assert!(!loaded.split_inboxes.enabled);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

fn evaluation_fixture() -> rail_core::splits::EvaluationRequest {
    let definition = serde_json::from_value(json!({
        "id": "10000000-0000-4000-8000-000000000001",
        "name": "Billing",
        "question": "Is this a bill?"
    }))
    .unwrap();
    rail_core::splits::input::evaluation_request(
        &canonical_input(&raw_conversation(1)).unwrap(),
        &[definition],
    )
    .unwrap()
}

fn response_with_answer(request: &rail_core::splits::EvaluationRequest, answer: &str) -> String {
    let answers = request
        .questions
        .keys()
        .map(|id| format!("{}:{answer}", serde_json::to_string(id).unwrap()))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"model\":\"jev-1.14.0\",\"answers\":{{{answers}}}}}")
}

#[test]
fn split_qa_g1_j02_duplicate_decoded_question_ids_are_rejected_from_raw_bytes() {
    let request = evaluation_fixture();
    let valid = response_with_answer(&request, r#"{"type":"noul","noul":0.9}"#);
    assert!(rail_core::splits::jev::validate_response(valid.as_bytes(), &request).is_ok());
    let id = request.questions.keys().next().unwrap();
    let needle = format!("\"{id}\":");
    let alias = format!(
        "\"\\u0073{}\":{{\"type\":\"noul\",\"noul\":0.1}},{needle}",
        id.strip_prefix('s').unwrap()
    );
    let duplicated = valid.replacen(&needle, &alias, 1);
    assert_ne!(duplicated, valid, "J02 fixture must contain the duplicate");
    assert!(
        rail_core::splits::jev::validate_response(duplicated.as_bytes(), &request).is_err(),
        "J02 JSON escape aliases cannot overwrite one probability with another"
    );
}

#[test]
fn split_qa_g1_j02_duplicate_decoded_answer_fields_are_rejected_and_redacted() {
    let request = evaluation_fixture();
    for answer in [
        r#"{"type":"noul","noul":0.1,"n\u006ful":0.9}"#,
        r#"{"type":"noul","t\u0079pe":"noul","noul":0.9}"#,
        r#"{"type":"noul","noul":"QA_PRIVATE_RESPONSE_MARKER"}"#,
    ] {
        let response = response_with_answer(&request, answer);
        let error = rail_core::splits::jev::validate_response(response.as_bytes(), &request)
            .expect_err("J02 whole malformed batch must fail");
        assert!(!format!("{error:?} {error}").contains("QA_PRIVATE_RESPONSE_MARKER"));
    }
}

#[test]
fn split_qa_g1_j04_invalid_envelope_stays_partial_and_floors_negative_time() {
    let mut raw = raw_conversation(1);
    raw.messages[0].from_raw = "reader@example.test\r\nQA_PRIVATE_HEADER".into();
    raw.messages[0].date = Some(i64::MAX);
    raw.messages[0].internal_date = -1;
    let input = canonical_input(&raw).unwrap();
    assert_eq!(input.state["messages"][0]["from"], Value::Null);
    assert_eq!(input.state["messages"][0]["direction"], "received");
    assert_eq!(
        input.state["messages"][0]["sent_at"],
        "1969-12-31T23:59:59Z"
    );
    assert_eq!(input.state["completeness"]["status"], "partial");
    assert!(
        !serde_json::to_string(&input.state)
            .unwrap()
            .contains("QA_PRIVATE_HEADER")
    );
    assert!(
        input.state["completeness"]["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("headers_truncated"))
    );
}

#[test]
fn split_qa_g1_s12_readonly_broad_preview_counts_conversations_and_specific_winners() {
    use rail_core::store::splits::preview_route;
    let (store, snapshot) = g1_fixture::store();
    let broad = g1_fixture::broad_request(&store, &snapshot);
    let writes = store.conn().total_changes();
    store
        .conn()
        .pragma_update(None, "query_only", true)
        .unwrap();
    let preview = preview_route(store.conn(), &broad).unwrap();
    store
        .conn()
        .pragma_update(None, "query_only", false)
        .unwrap();
    assert_eq!(
        store.conn().total_changes(),
        writes,
        "S12 no temporary writes"
    );
    assert_eq!(
        preview.affected_conversations, 2,
        "S12 two conversations, not split rows"
    );
    assert_eq!(preview.selected_outcomes.len(), 1);
    let selected = &preview.selected_outcomes[0];
    assert!(!selected.requested_effect_applied);
    let destination = selected.destination_resolution.as_ref().unwrap();
    assert_eq!(destination.kind, ResolutionKind::Excluded);
    assert_eq!(destination.source, ResolutionSource::Conversation);
    let committed = g1_fixture::commit(&store, &broad, 12);
    assert_eq!(
        committed.affected_conversations,
        preview.affected_conversations
    );
    assert_eq!(committed.selected_outcomes, preview.selected_outcomes);
    assert_eq!(
        g1_fixture::membership(&store, 3, snapshot.definitions[1].id),
        "included"
    );
    assert_eq!(
        g1_fixture::membership(&store, 2, snapshot.definitions[1].id),
        "pending"
    );
}

#[test]
fn split_qa_g1_s12_stale_preview_is_not_permission_for_a_later_write() {
    use rail_core::store::splits::{SplitStoreError, preview_route, route, runtime};
    let (store, snapshot) = g1_fixture::store();
    let original = g1_fixture::request(&store, &snapshot, &[1]);
    assert_eq!(
        preview_route(store.conn(), &original)
            .unwrap()
            .affected_conversations,
        1
    );
    let newer = g1_fixture::request(&store, &snapshot, &[3]);
    g1_fixture::commit(&store, &newer, 20);
    let revision = runtime(store.conn()).unwrap().rules_revision;
    let transaction = store.conn().unchecked_transaction().unwrap();
    assert!(matches!(
        route(&transaction, &original, 21),
        Err(SplitStoreError::Conflict)
    ));
    transaction.commit().unwrap();
    assert_eq!(runtime(store.conn()).unwrap().rules_revision, revision);
    assert_eq!(
        g1_fixture::membership(&store, 1, snapshot.definitions[0].id),
        "pending"
    );
    assert_eq!(
        g1_fixture::membership(&store, 3, snapshot.definitions[0].id),
        "included"
    );
}

#[test]
fn split_qa_g1_s07_retained_mail_cannot_restore_removed_account_identity() {
    use rail_core::splits::ConfigRevision;
    use rail_core::store::splits::{SplitStoreError, route, thread_ref};
    let (mut store, original_snapshot) = g1_fixture::store();
    let original = g1_fixture::request(&store, &original_snapshot, &[1]);
    let old_thread = original.threads[0].clone();
    g1_fixture::commit(&store, &original, 10);
    let mut removed = original_snapshot.clone();
    removed
        .active_accounts
        .retain(|account| account.account_id != 1);
    removed.consented_accounts.retain(|account| *account != 1);
    removed.revision = ConfigRevision::from_bytes(b"QA removed account");
    g1_fixture::grant(&mut store, &removed, 11);
    g1_fixture::reconcile(&store, &removed);
    assert!(thread_ref(store.conn(), 1).unwrap().is_none());
    assert_eq!(
        g1_fixture::count(&store, "SELECT count(*) FROM messages WHERE account_id=1"),
        2,
        "S07 retain cached mail"
    );
    let mut readded = original_snapshot;
    readded.revision = ConfigRevision::from_bytes(b"QA readded account");
    g1_fixture::grant(&mut store, &readded, 12);
    g1_fixture::reconcile(&store, &readded);
    let mut stale = g1_fixture::request(&store, &readded, &[1]);
    assert_ne!(stale.threads[0].incarnation, old_thread.incarnation);
    stale.threads[0] = old_thread;
    let transaction = store.conn().unchecked_transaction().unwrap();
    assert!(matches!(
        route(&transaction, &stale, 20),
        Err(SplitStoreError::Conflict)
    ));
    transaction.commit().unwrap();
    assert_eq!(
        g1_fixture::count(
            &store,
            "SELECT count(*) FROM split_rules WHERE account_id=1"
        ),
        0,
        "S07 no rule resurrection"
    );
}

#[test]
fn split_qa_g1_j04_repository_text_preserves_nul_and_utf8_cap_semantics() {
    use rail_core::store::splits;

    let (store, _) = g1_fixture::store();
    let thread = splits::thread_ref(store.conn(), 1).unwrap().unwrap();
    for content in [
        String::new(),
        "\0alpha".to_owned(),
        "alpha\0omega".to_owned(),
        format!("{}\0{}", "é".repeat(255), "🚋".repeat(700)),
        format!("\0{}", "🚋".repeat(900)),
    ] {
        store
            .conn()
            .execute(
                "UPDATE messages SET subject=?1,snippet=?1,body_text=?1 WHERE id=1",
                [&content],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT OR IGNORE INTO split_verified_bodies(message_id) VALUES (1)",
                [],
            )
            .unwrap();
        let mut full = raw_conversation(1);
        full.thread = thread.clone();
        full.messages[0].subject = content.clone();
        full.messages[0].snippet = Some(content.clone());
        full.messages[0].body_text = Some(content);
        let expected = canonical_input(&full).unwrap();
        let bounded = splits::raw_conversation(store.conn(), &thread).unwrap();
        let actual = canonical_input(&bounded).unwrap();
        assert_eq!(actual.state, expected.state, "J04 bounded text fidelity");
        assert_eq!(actual.hash, expected.hash, "J03 exact retained evidence");
        assert_eq!(actual.completeness, expected.completeness);
    }
}
