use super::*;
use serde_json::{Value, json};

fn revision() -> Value {
    json!("a".repeat(64))
}

fn thread() -> Value {
    json!({"account_id":1,"account_address":"reader@example.test","thread_id":2,"remote_thread_id":"remote-2","incarnation":"00000000-0000-4000-8000-000000000001"})
}

#[test]
fn split_question_versions_are_explicitly_negotiated() {
    let old = json!({"thread": thread()});
    let request: SplitRulesListRequest = serde_json::from_value(old.clone()).unwrap();
    assert!(!request.include_question_versions);
    assert_eq!(serde_json::to_value(request).unwrap(), old);
    let detailed = json!({"thread": thread(), "include_question_versions": true});
    let request: SplitRulesListRequest = serde_json::from_value(detailed.clone()).unwrap();
    assert!(request.include_question_versions);
    assert_eq!(serde_json::to_value(request).unwrap(), detailed);
}

fn definition() -> Value {
    json!({"id":"10000000-0000-4000-8000-000000000001","name":"Billing","question":"private-criterion-marker","filter":"from:private@example.test","enabled":true,"hide_empty":false,"remove_from_unsorted":true})
}

#[test]
fn split_put_wire_requires_explicit_create_and_config_cas() {
    let sample = json!({"create":true,"definition":definition(),"expected_revision":revision()});
    let request: SplitPutRequest = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), sample);
    assert!(!format!("{request:?}").contains("private"));
    for field in ["create", "expected_revision"] {
        let mut invalid = sample.clone();
        invalid.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<SplitPutRequest>(invalid).is_err(),
            "missing {field}"
        );
    }
    let mut unknown = sample;
    unknown["upsert"] = json!(true);
    assert!(serde_json::from_value::<SplitPutRequest>(unknown).is_err());
}

#[test]
fn split_route_wire_keeps_rule_cas_independent_of_view_revision() {
    let sample = json!({"threads":[thread()],"source_split_id":null,"destination_split_id":"10000000-0000-4000-8000-000000000001","scope":"conversation","expected_rules_revision":9,"expected_revision":revision()});
    let request: SplitRouteRequest = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), sample);
    let mut unknown = sample.clone();
    unknown["expected_view_revision"] = json!(999);
    assert!(serde_json::from_value::<SplitRouteRequest>(unknown).is_err());
    let mut missing = sample;
    missing
        .as_object_mut()
        .unwrap()
        .remove("expected_rules_revision");
    assert!(serde_json::from_value::<SplitRouteRequest>(missing).is_err());
}

#[test]
fn split_teach_wire_binds_one_decision_to_the_observed_rebuild() {
    let epoch = json!({"generation": 3, "rebuild_id": "c610c160-41eb-4b47-aa1a-0a75731638d4"});
    let sample = json!({
        "thread": thread(), "split_id": "10000000-0000-4000-8000-000000000001",
        "decision": "exclude", "expected_revision": revision(),
        "expected_rules_revision": 9, "expected_epoch": epoch,
    });
    let request: SplitTeachApplyRequest = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), sample);
    let mut broad = sample.clone();
    broad["scope"] = json!("sender");
    assert!(serde_json::from_value::<SplitTeachApplyRequest>(broad).is_err());
    for key in ["generation", "rebuild_id"] {
        let mut missing = sample.clone();
        missing["expected_epoch"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert!(serde_json::from_value::<SplitTeachApplyRequest>(missing).is_err());
    }
    let mut undo = sample;
    let fields = undo.as_object_mut().unwrap();
    fields.remove("decision");
    fields.insert(
        "undo_token".into(),
        json!("00000000-0000-4000-8000-000000000002"),
    );
    assert!(serde_json::from_value::<SplitTeachUndoRequest>(undo.clone()).is_ok());
    undo.as_object_mut().unwrap().remove("thread");
    assert!(serde_json::from_value::<SplitTeachUndoRequest>(undo).is_err());
}

#[test]
fn split_teach_proposal_names_the_on_device_learner_version() {
    let sample = json!({
        "action": "include", "source": "learned",
        "token": revision(), "learner_version": 4,
    });
    let proposal: SplitTeachProposal = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(proposal).unwrap(), sample);
    let mut hosted = sample;
    let fields = hosted.as_object_mut().unwrap();
    fields.remove("learner_version");
    fields.insert("model_version".into(), json!(4));
    assert!(serde_json::from_value::<SplitTeachProposal>(hosted).is_err());
}

#[test]
fn split_list_omitted_accounts_differ_from_an_empty_view() {
    let all: SplitListRequest = serde_json::from_value(json!({})).unwrap();
    let empty: SplitListRequest = serde_json::from_value(json!({"accounts":[]})).unwrap();
    assert_eq!(all.accounts, None);
    assert_eq!(empty.accounts, Some(vec![]));
}

#[test]
fn split_setup_secret_debug_and_mutation_unknown_fields_are_safe() {
    let sample = json!({"session_id":"00000000-0000-4000-8000-000000000001","backend":"file","api_key":"secret-test-marker"});
    let request: SplitSetupVerifyRequest = serde_json::from_value(sample.clone()).unwrap();
    assert!(!format!("{request:?}").contains("secret-test-marker"));
    assert!(!format!("{:?}", request.api_key).contains("secret-test-marker"));
    assert_eq!(serde_json::to_value(request).unwrap(), sample);
    let mut unknown = sample;
    unknown["endpoint"] = json!("https://untrusted.invalid");
    assert!(serde_json::from_value::<SplitSetupVerifyRequest>(unknown).is_err());
    let repair: SplitSetupVerifyRequest = serde_json::from_value(
        json!({"session_id":"00000000-0000-4000-8000-000000000001","backend":"file"}),
    )
    .unwrap();
    assert_eq!(repair.api_key, None);
}

#[test]
fn split_setup_settings_exposes_selection_and_reuse_without_credentials() {
    let sample = json!({
        "enabled":false,
        "accounts":["reader@example.test"],
        "available_accounts":[{"account_id":1,"address":"reader@example.test"},{"account_id":2,"address":"other@example.test"}],
        "default_backend":"keyring",
        "credential_state":"ready",
        "daily_request_limit":100,
        "setup":{"setup_version":1,"credential_backend":"file","credential_ref":"00000000-0000-4000-8000-000000000001"}
    });
    let settings: SplitSetupSettings = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(&settings).unwrap(), sample);
    assert!(!format!("{settings:?}").contains("example.test"));
    let mut with_secret = sample;
    with_secret["api_key"] = json!("must-not-be-returned");
    assert!(serde_json::from_value::<SplitSetupSettings>(with_secret).is_err());
}

#[test]
fn split_setup_future_version_survives_structural_parsing() {
    let sample = json!({"setup_version":2,"credential_backend":"file","credential_ref":"00000000-0000-4000-8000-000000000001"});
    let setup: SplitSetupRecord = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(setup).unwrap(), sample);
}

#[test]
fn setup_commit_rejects_client_supplied_consent_versions() {
    let mut sample = json!({
        "session_id": "00000000-0000-4000-8000-000000000001",
        "accounts": ["reader@example.test"],
        "daily_request_limit": 100,
        "enable": true,
        "expected_revision": revision(),
    });
    let request = serde_json::from_value::<SplitSetupCommitRequest>(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), sample);
    sample["consent_version"] = json!(1);
    assert!(serde_json::from_value::<SplitSetupCommitRequest>(sample).is_err());
}

#[test]
fn split_put_requires_every_definition_field_while_toml_defaults_remain() {
    for field in [
        "name",
        "question",
        "filter",
        "enabled",
        "hide_empty",
        "remove_from_unsorted",
    ] {
        let mut short = definition();
        short.as_object_mut().unwrap().remove(field);
        let request = json!({"create":false,"definition":short,"expected_revision":revision()});
        assert!(
            serde_json::from_value::<SplitPutRequest>(request).is_err(),
            "RPC must require {field}"
        );
    }
    let minimal =
        json!({"id":"10000000-0000-4000-8000-000000000001","name":"Billing","question":"Billing?"});
    let configured: SplitDefinition = serde_json::from_value(minimal).unwrap();
    assert!(configured.enabled);
    assert!(!configured.remove_from_unsorted);
}

#[test]
fn split_put_schema_requires_the_same_full_definition_as_deserialization() {
    let schema = serde_json::to_value(schemars::schema_for!(SplitPutRequest)).unwrap();
    let reference = schema["properties"]["definition"]["$ref"].as_str().unwrap();
    let target = schema
        .pointer(reference.strip_prefix('#').unwrap())
        .unwrap();
    let required = target["required"].as_array().unwrap();
    for field in [
        "id",
        "name",
        "question",
        "filter",
        "enabled",
        "hide_empty",
        "remove_from_unsorted",
    ] {
        assert!(
            required.contains(&json!(field)),
            "schema must require {field}"
        );
    }
    for key in ["lower", "upper"] {
        assert!(target["properties"].get(key).is_none());
        let mut explicit = definition();
        explicit[key] = json!(0.5);
        let request = json!({"create":true,"definition":explicit,"expected_revision":revision()});
        assert!(serde_json::from_value::<SplitPutRequest>(request).is_err());
    }
}

#[test]
fn split_preview_reuses_route_request_but_never_returns_undo() {
    let sample = json!({"threads":[thread()],"source_split_id":null,"destination_split_id":"10000000-0000-4000-8000-000000000001","scope":"sender","expected_rules_revision":9,"expected_revision":revision()});
    let request: SplitRoutePreviewRequest = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), sample);
    let response = json!({"revision":revision(),"view_revision":5,"rules_revision":9,"affected_conversations":2,"selected_outcomes":[]});
    let preview: SplitRoutePreviewResponse = serde_json::from_value(response.clone()).unwrap();
    assert_eq!(serde_json::to_value(preview).unwrap(), response);
    let mut invalid = response;
    invalid["undo_token"] = json!("00000000-0000-4000-8000-000000000001");
    assert!(serde_json::from_value::<SplitRoutePreviewResponse>(invalid).is_err());
}

#[test]
fn split_cleanup_warning_identifies_only_the_temporary_reference() {
    let sample = json!({"cancelled":true,"cleanup_warning":{"code":"credential_cleanup_failed","credential_ref":"00000000-0000-4000-8000-000000000001"}});
    let response: SplitSetupCancelResponse = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(serde_json::to_value(response).unwrap(), sample);
}

#[test]
fn consent_request_defaults_confirm_and_plan() {
    let sample = json!({
        "session_id": "00000000-0000-4000-8000-000000000001",
        "accounts": ["reader@example.test"],
    });
    let request: SplitSetupConsentRequest = serde_json::from_value(sample).unwrap();
    assert!(!request.confirm);
    assert_eq!(request.plan, None);
}

#[test]
fn consent_request_rejects_unknown_fields() {
    let sample = json!({
        "session_id": "00000000-0000-4000-8000-000000000001",
        "accounts": ["reader@example.test"],
        "confirm": true,
        "plan": "plan-digest",
        "consent_version": 1,
    });
    assert!(serde_json::from_value::<SplitSetupConsentRequest>(sample).is_err());
}

#[test]
fn consent_request_debug_hides_addresses() {
    let request = SplitSetupConsentRequest {
        session_id: SetupSessionId::new(),
        accounts: vec!["reader@example.test".into()],
        confirm: true,
        plan: Some("Accounts: reader@example.test".into()),
    };
    assert!(!format!("{request:?}").contains("example.test"));
}

#[test]
fn consent_response_debug_hides_addresses() {
    let response = SplitSetupConsentResponse {
        accounts: vec!["reader@example.test".into()],
    };
    assert!(!format!("{response:?}").contains("example.test"));
}
