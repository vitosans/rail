//! Public split configuration and routing contracts.

use std::path::Path;

use rail_core::config::{ConfigError, parse, remove_account};
use rail_core::splits::{
    InputCompleteness, PartialReason, RawMessage, ResolutionKind, ResolutionSource, ResolveInput,
    SplitDecision, remains_unsorted, resolve_split, resolve_with_filter_mode,
};

#[test]
fn unreadable_cached_body_cannot_remove_a_positive_prediction_from_unsorted() {
    let mut message = RawMessage {
        remote_id: "synthetic".into(),
        local_id: 1,
        from_raw: "sender@example.test".into(),
        to_raw: "reader@example.test".into(),
        cc_raw: String::new(),
        subject: "Invoice".into(),
        date: None,
        internal_date: 0,
        snippet: None,
        body_text: Some(rail_core::sync::UNREADABLE_BODY.into()),
        body_fetched: true,
        is_draft: false,
    };
    let missing = message.readable_body().unwrap_err();
    assert_eq!(missing, PartialReason::BodyMissing);
    let prediction = resolve_split(&ResolveInput {
        eligible: true,
        split_enabled: true,
        conversation: None,
        sender: None,
        domain: None,
        filter_matches: true,
        probability: Some(0.95),
        error: false,
        completeness: InputCompleteness::partial([missing]),
    });
    assert_eq!(prediction.kind, ResolutionKind::Included);
    assert!(remains_unsorted(
        true,
        &[SplitDecision {
            enabled: true,
            remove_from_unsorted: true,
            resolution: prediction,
        }]
    ));
    message.body_text = Some("Readable body".into());
    assert_eq!(message.readable_body(), Ok("Readable body"));
    message.body_fetched = false;
    assert_eq!(message.readable_body(), Err(PartialReason::BodyMissing));
    message.body_fetched = true;
    message.body_text = None;
    assert_eq!(message.readable_body(), Err(PartialReason::BodyMissing));
}

#[test]
fn configured_local_filter_resolves_without_a_semantic_prediction() {
    let config = parse(
        r#"
[[split_inboxes.splits]]
id = "20000000-0000-4000-8000-000000000001"
name = "Billing"
question = ""
filter = "from:billing@example.test"
"#,
        Path::new("synthetic-config.toml"),
    )
    .unwrap();
    let split = &config.split_inboxes.splits[0];
    for (filter_matches, expected) in [
        (true, ResolutionKind::Included),
        (false, ResolutionKind::Excluded),
    ] {
        let input = ResolveInput {
            eligible: true,
            split_enabled: split.enabled,
            conversation: None,
            sender: None,
            domain: None,
            filter_matches,
            probability: None,
            error: false,
            completeness: InputCompleteness::Complete,
        };
        let result = resolve_with_filter_mode(&input, split.is_filter_only());
        assert_eq!(result.kind, expected);
        assert_eq!(result.source, ResolutionSource::Filter);
        assert_eq!(result.probability, None);
        assert_eq!(result.removal_safe, filter_matches);
    }
}

#[test]
fn split_config_typed_errors_do_not_echo_private_values() {
    let marker = "PRIVATE_SPLIT_VALUE_MARKER";
    for field in ["enabled", "daily_request_limit", "accounts", "splits"] {
        let text = format!("[split_inboxes]\n{field} = \"{marker}\"\n");
        let error = parse(&text, Path::new("synthetic-config.toml")).unwrap_err();
        assert!(matches!(error, ConfigError::Parse { line, .. } if line > 0));
        assert!(
            error.to_string().contains(field),
            "missing {field}: {error}"
        );
        assert!(
            !format!("{error:?} {error}").contains(marker),
            "split parse diagnostics must omit private field values"
        );
    }
}

#[test]
fn split_config_account_removal_clears_only_that_accounts_selection() {
    let path = Path::new("synthetic-config.toml");
    let text = r#"# Keep the unrelated comment.
[general]
editor = "nvim"

[[accounts]]
name = "first"
kind = "gmail"
address = "first@example.test"
client_id = "synthetic"

[[accounts]]
name = "second"
kind = "gmail"
address = "second@example.test"
client_id = "synthetic"

[split_inboxes]
enabled = false
accounts = ["first@example.test", "second@example.test"] # Selected accounts.
daily_request_limit = 37

[split_inboxes.setup]
setup_version = 2
credential_backend = "file"
credential_ref = "10000000-0000-4000-8000-000000000001"

[[split_inboxes.splits]]
id = "20000000-0000-4000-8000-000000000001"
name = "Decisions"
question = "Is a decision requested?"
"#;
    let before = parse(text, path).unwrap();
    let edited = remove_account(text, path, "first").unwrap();
    let after = parse(&edited, path).unwrap();
    assert_eq!(after.accounts.len(), 1);
    assert_eq!(after.split_inboxes.accounts, ["second@example.test"]);
    assert_eq!(after.split_inboxes.setup, before.split_inboxes.setup);
    assert_eq!(after.split_inboxes.splits, before.split_inboxes.splits);
    assert_eq!(after.split_inboxes.daily_request_limit, 37);
    assert!(edited.contains("# Keep the unrelated comment."));
    assert!(edited.contains("# Selected accounts."));
}
