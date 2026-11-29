//! Public split configuration and routing contracts.

use std::path::Path;

use rail_core::config::{ConfigError, parse, remove_account};
use rail_core::splits::{
    InputCompleteness, ResolutionKind, ResolutionSource, ResolveInput, resolve_with_filter_mode,
};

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
            lower: split.lower,
            upper: split.upper,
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
            !format!("{error:?} {error}").contains(marker),
            "split parse diagnostics must omit private field values"
        );
    }
}

#[test]
fn split_config_account_removal_clears_only_that_accounts_consent() {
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
accounts = ["first@example.test", "second@example.test"] # Explicit consent.
model = "jev-1.14.0"
daily_request_limit = 37

[split_inboxes.setup]
setup_version = 2
consent_version = 2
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
    assert!(edited.contains("# Explicit consent."));
}
