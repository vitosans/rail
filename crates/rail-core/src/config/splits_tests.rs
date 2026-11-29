use std::path::Path;

use super::*;
use crate::config::{Config, SecretsBackend, parse};
use crate::ops::splits::SplitPauseReason;
use crate::splits::{ConfigRevision, CredentialRef, SplitDefinition, SplitId, SplitSetupRecord};

const ACCOUNT: &str = "[[accounts]]\nname = 'reader'\nkind = 'gmail'\naddress = 'reader@example.test'\nclient_id = 'synthetic'\n";

fn config_text() -> String {
    format!(
        "{ACCOUNT}\n{}",
        include_str!("../../../../docs/jev-split-inboxes/fixtures/configured.toml")
    )
}

fn definition() -> SplitDefinition {
    parse(&config_text(), Path::new("config.toml"))
        .unwrap()
        .split_inboxes
        .splits
        .remove(0)
}

fn revision(text: &str) -> ConfigRevision {
    ConfigRevision::from_bytes(text.as_bytes())
}

#[test]
fn split_c01_absent_config_is_disabled_without_rewriting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let text = format!("# keep literal quotes\n{ACCOUNT}");
    std::fs::write(&path, &text).unwrap();
    let loaded = crate::config::load(&path).unwrap();
    assert_eq!(loaded.split_inboxes, SplitInboxes::default());
    assert!(!loaded.split_inboxes.enabled);
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
}

#[test]
fn split_c02_strict_schema_and_defaults() {
    let cfg = parse(&config_text(), Path::new("config.toml")).unwrap();
    assert_eq!(cfg.split_inboxes.splits.len(), 2);
    assert!(cfg.split_inboxes.activation().is_ok());
    let unknown = format!("{ACCOUNT}\n[split_inboxes]\napi_key = 'MUST_NOT_BE_ACCEPTED'\n");
    assert!(
        matches!(parse(&unknown, Path::new("config.toml")), Err(crate::config::ConfigError::Parse { line, .. }) if line > 0)
    );
    for (needle, replacement) in [
        ("10000000-0000-4000-8000-000000000001", "not-a-uuid"),
        ("daily_request_limit = 100", "daily_request_limit = 10001"),
        ("Needs reply", "bILLING"),
    ] {
        assert!(
            parse(
                &config_text().replace(needle, replacement),
                Path::new("config.toml")
            )
            .is_err(),
            "{needle}"
        );
    }
}

#[test]
fn split_c02_limits_filters_and_private_diagnostics() {
    let mut cfg = parse(&config_text(), Path::new("config.toml")).unwrap();
    let original = cfg.split_inboxes.clone();
    for question in [String::new(), "é".repeat(1001)] {
        cfg.split_inboxes.splits[0].question = question;
        assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
    }
    cfg.split_inboxes = original.clone();
    cfg.split_inboxes.splits[0].filter = vec!["term"; 33].join(" ");
    assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
    cfg.split_inboxes = original.clone();
    cfg.split_inboxes
        .accounts
        .push("reader@example.test".into());
    assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
    cfg.split_inboxes = original.clone();
    cfg.split_inboxes.accounts = vec!["not-consented@example.test".into()];
    assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
    cfg.split_inboxes = original;
    cfg.split_inboxes.splits[0].name = "N".repeat(41);
    assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
    let debug = format!("{:?}", cfg.split_inboxes);
    assert!(!debug.contains("reader@example.test"));
    assert!(!debug.contains("Does this conversation"));
}

#[test]
fn filter_only_definitions_require_understood_nonempty_local_conditions() {
    let mut split = definition();
    split.question = " ".into();
    for expression in [
        "",
        "* ( )",
        "business",
        "frmo:dana",
        "from:dana has:pdf",
        "before:bad",
        "exact:{bad}",
        &"x".repeat(1025),
    ] {
        split.filter = expression.into();
        assert!(validate_definition(&split).is_err(), "{expression}");
    }
    for expression in [
        "from:<dana@example.test>",
        "account:work is:unread",
        r#"exact:{"sender":"dana@example.test"}"#,
    ] {
        split.filter = expression.into();
        validate_definition(&split).unwrap();
    }
    split.question = "Needs a reply?".into();
    split.filter = "frmo:dana business".into();
    validate_definition(&split).unwrap();
}

#[test]
fn split_c02_public_request_limit_validation() {
    for limit in [0, 1, 100, 10_000] {
        assert!(validate_request_limit(limit).is_ok());
    }
    for limit in [10_001, u32::MAX] {
        assert!(validate_request_limit(limit).is_err());
    }
}

#[test]
fn legacy_routing_controls_use_the_built_in_policy() {
    let path = Path::new("config.toml");
    let old = format!(
        "{ACCOUNT}\n[split_inboxes]\nmodel='jev-9.9.9'\n[[split_inboxes.splits]]\n\
        id='10000000-0000-4000-8000-000000000001'\nname='Billing'\nquestion='Billing?'\n\
        lower=0.02\nupper=0.98\n"
    );
    let section = parse(&old, path).unwrap().split_inboxes;
    let model_omitted = old.replace("model='jev-9.9.9'\n", "");
    assert_eq!(section, parse(&model_omitted, path).unwrap().split_inboxes);
    let d = &section.splits[0];
    assert_eq!((d.lower, d.upper), (0.3, 0.7));
    assert!(!d.remove_from_unsorted);
    let mut explicit = d.clone();
    explicit.remove_from_unsorted = true;
    let edited = apply(
        &old,
        SplitEdit::Put {
            create: false,
            definition: explicit,
        },
    );
    let part = &parse(&edited, path).unwrap().split_inboxes.splits[0];
    assert!(part.remove_from_unsorted);
    assert!(
        !edited
            .lines()
            .any(|line| line.starts_with("lower") || line.starts_with("upper"))
    );
}

#[test]
fn split_c02_duplicate_ids_and_disabled_split_limit_are_rejected() {
    let mut cfg = parse(&config_text(), Path::new("config.toml")).unwrap();
    cfg.split_inboxes.splits[1].id = cfg.split_inboxes.splits[0].id;
    assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
    cfg.split_inboxes.splits = (0..21)
        .map(|index| {
            let mut item = definition();
            item.id = SplitId::new();
            item.name = format!("Split {index}");
            item.enabled = false;
            item
        })
        .collect();
    assert!(cfg.split_inboxes.validate(&cfg.accounts).is_err());
}

#[test]
fn split_c04_future_setup_is_preserved_and_paused() {
    let text = config_text().replace("setup_version = 1", "setup_version = 99");
    let cfg = parse(&text, Path::new("config.toml")).unwrap();
    assert_eq!(cfg.split_inboxes.setup.as_ref().unwrap().setup_version, 99);
    assert_eq!(
        cfg.split_inboxes.activation(),
        Err(SplitPauseReason::UnsupportedSetup)
    );
    assert!(
        edit(
            &text,
            Path::new("config.toml"),
            &revision(&text),
            &SplitEdit::SetEnabled(true)
        )
        .is_err()
    );
    assert_eq!(
        SplitInboxes::default().activation(),
        Err(SplitPauseReason::SetupRequired)
    );
}

#[test]
fn stale_consent_requires_review_and_can_be_replaced() {
    let old = config_text().replace("consent_version = 1", "consent_version = 0");
    let stale = parse(&old, Path::new("config.toml")).unwrap().split_inboxes;
    assert_eq!(stale.activation(), Err(SplitPauseReason::UnsupportedSetup));
    let mut record = stale.setup.unwrap();
    record.consent_version = PAYLOAD_VERSION;
    let settings = SetupSettings {
        accounts: stale.accounts,
        daily_request_limit: 100,
        enable: true,
    };
    let renewed = apply(&old, SplitEdit::Setup { record, settings });
    assert!(
        parse(&renewed, Path::new("config.toml"))
            .unwrap()
            .split_inboxes
            .activation()
            .is_ok()
    );
}

#[test]
fn split_c06_revision_covers_comments_and_keeps_hand_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let old = config_text();
    let newer = format!("# concurrent edit\n{old}");
    std::fs::write(&path, &newer).unwrap();
    assert!(matches!(
        commit(&path, &revision(&old), &SplitEdit::SetEnabled(false)),
        Err(SplitConfigError::Conflict)
    ));
    assert_eq!(std::fs::read_to_string(path).unwrap(), newer);
}

#[test]
fn split_c08_symlink_atomic_commit_keeps_comments_and_parent_mode() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    let target = shared.join("rail.toml");
    let link = dir.path().join("config.toml");
    let old = config_text().replace("enabled = true", "enabled = true # trailing comment");
    std::fs::write(&target, &old).unwrap();
    symlink(&target, &link).unwrap();
    let next = commit(&link, &revision(&old), &SplitEdit::SetEnabled(false)).unwrap();
    let actual = std::fs::read_to_string(&target).unwrap();
    assert_eq!(next, revision(&actual));
    assert!(actual.contains("enabled = false # trailing comment"));
    assert!(actual.contains("name = 'reader'"));
    assert!(
        std::fs::symlink_metadata(link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::metadata(shared).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        std::fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn split_c02_edit_identity_and_comment_preservation() {
    let path = Path::new("config.toml");
    let old = config_text().replace("name = \"Billing\"", "name = 'Billing' # name comment");
    let mut updated = definition();
    updated.name = "Receipts".into();
    let out = edit(
        &old,
        path,
        &revision(&old),
        &SplitEdit::Put {
            create: false,
            definition: updated.clone(),
        },
    )
    .unwrap();
    assert!(out.contains("name = \"Receipts\" # name comment"));
    assert!(
        edit(
            &old,
            path,
            &revision(&old),
            &SplitEdit::Put {
                create: true,
                definition: updated
            }
        )
        .is_err()
    );
}

#[test]
fn split_c02_reorder_and_delete_preserve_identity_and_comments() {
    let path = Path::new("config.toml");
    let old = config_text().replace("name = \"Billing\"", "name = 'Billing' # name comment");
    let ids: Vec<_> = parse(&old, path)
        .unwrap()
        .split_inboxes
        .splits
        .iter()
        .map(|d| d.id)
        .collect();
    assert!(
        edit(
            &old,
            path,
            &revision(&old),
            &SplitEdit::Reorder(vec![ids[0], ids[0]])
        )
        .is_err()
    );
    let out = edit(
        &old,
        path,
        &revision(&old),
        &SplitEdit::Reorder(vec![ids[1], ids[0]]),
    )
    .unwrap();
    assert!(out.contains("name = 'Billing' # name comment"));
    assert_eq!(
        parse(&out, path).unwrap().split_inboxes.splits[0].id,
        ids[1]
    );
    assert!(
        edit(
            &old,
            path,
            &revision(&old),
            &SplitEdit::Delete(SplitId::new())
        )
        .is_err()
    );
}

#[test]
fn split_c03_setup_commits_completion_and_enable_together() {
    let setup = SplitSetupRecord {
        setup_version: 1,
        consent_version: 1,
        credential_backend: SecretsBackend::File,
        credential_ref: CredentialRef::new(),
    };
    let settings = SetupSettings {
        accounts: vec!["reader@example.test".into()],
        daily_request_limit: 20,
        enable: true,
    };
    let out = edit(
        ACCOUNT,
        Path::new("config.toml"),
        &revision(ACCOUNT),
        &SplitEdit::Setup {
            record: setup.clone(),
            settings,
        },
    )
    .unwrap();
    let actual: Config = parse(&out, Path::new("config.toml")).unwrap();
    assert!(actual.split_inboxes.enabled);
    assert_eq!(actual.split_inboxes.setup, Some(setup));
    assert_eq!(actual.split_inboxes.daily_request_limit, 20);
}

fn apply(text: &str, change: SplitEdit) -> String {
    edit(text, Path::new("config.toml"), &revision(text), &change).unwrap()
}

#[test]
fn split_c02_inline_arrays_support_create_reorder_edit_and_delete() {
    let mut text = format!("split_inboxes = {{ splits = [] }} # keep inline\n{ACCOUNT}");
    let first = definition();
    let mut second = first.clone();
    second.id = SplitId::new();
    second.name = "Second".into();
    for definition in [first.clone(), second.clone()] {
        text = apply(
            &text,
            SplitEdit::Put {
                create: true,
                definition,
            },
        );
    }
    text = apply(&text, SplitEdit::Reorder(vec![second.id, first.id]));
    second.name = "Changed".into();
    text = apply(
        &text,
        SplitEdit::Put {
            create: false,
            definition: second.clone(),
        },
    );
    let actual = parse(&text, Path::new("config.toml")).unwrap();
    assert_eq!(
        actual.split_inboxes.splits,
        vec![second.clone(), first.clone()]
    );
    text = apply(&text, SplitEdit::Delete(first.id));
    text = apply(&text, SplitEdit::Delete(second.id));
    assert!(
        parse(&text, Path::new("config.toml"))
            .unwrap()
            .split_inboxes
            .splits
            .is_empty()
    );
    assert!(text.contains("# keep inline"));
    assert!(text.contains("name = 'reader'"));
}

#[test]
fn split_c03_inline_setup_repair_preserves_comments() {
    let text = format!("split_inboxes = {{ enabled = false }} # keep section\n{ACCOUNT}");
    let setup = SplitSetupRecord {
        setup_version: 1,
        consent_version: 1,
        credential_backend: SecretsBackend::File,
        credential_ref: CredentialRef::new(),
    };
    let settings = SetupSettings {
        accounts: vec!["reader@example.test".into()],
        daily_request_limit: 20,
        enable: true,
    };
    let out = apply(
        &text,
        SplitEdit::Setup {
            record: setup.clone(),
            settings: settings.clone(),
        },
    );
    assert!(out.contains("# keep section"));
    let replacement = SplitSetupRecord {
        credential_ref: CredentialRef::new(),
        ..setup
    };
    let repaired = apply(
        &out,
        SplitEdit::Setup {
            record: replacement.clone(),
            settings,
        },
    );
    let actual = parse(&repaired, Path::new("config.toml")).unwrap();
    assert_eq!(actual.split_inboxes.setup, Some(replacement));
    assert!(actual.split_inboxes.enabled);
    assert!(repaired.contains("# keep section"));
}
