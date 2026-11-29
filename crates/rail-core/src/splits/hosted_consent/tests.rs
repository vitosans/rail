use std::fs;
use std::sync::Barrier;

use super::*;
use crate::config::SecretsBackend;
use crate::config::splits::SplitInboxes;
use crate::splits::SplitSetupRecord;

fn scope() -> Vec<String> {
    vec!["work@example.test".into(), "home@example.test".into()]
}

fn enabled(credential_ref: CredentialRef) -> SplitInboxes {
    SplitInboxes {
        enabled: true,
        accounts: scope(),
        setup: Some(SplitSetupRecord {
            setup_version: 1,
            consent_version: PAYLOAD_VERSION,
            credential_backend: SecretsBackend::File,
            credential_ref,
        }),
        ..SplitInboxes::default()
    }
}

#[test]
fn approval_is_scoped_to_one_session_and_one_consumer() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    let id = SetupSessionId::new();
    assert!(confirm(&paths, id, &[]).is_err());
    assert!(take(&paths, id).unwrap().is_none());
    confirm(&paths, id, &scope()).unwrap();
    assert!(take(&paths, SetupSessionId::new()).unwrap().is_none());

    let barrier = Barrier::new(2);
    let consume = || {
        barrier.wait();
        take(&paths, id).unwrap().is_some()
    };
    std::thread::scope(|threads| {
        let first = threads.spawn(consume);
        let second = threads.spawn(consume);
        assert_ne!(first.join().unwrap(), second.join().unwrap());
    });
    assert!(take(&paths, id).unwrap().is_none());
    confirm(&paths, id, &scope()).unwrap();
    discard(&paths, id).unwrap();
    discard(&paths, id).unwrap();
    assert!(take(&paths, id).unwrap().is_none());
}

#[test]
fn edited_config_cannot_grant_expand_or_restore_consent() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    let id = SetupSessionId::new();
    let key = CredentialRef::new();
    let mut settings = enabled(key);
    assert!(!covers(&paths, &settings).unwrap());

    confirm(&paths, id, &scope()).unwrap();
    let approval = take(&paths, id).unwrap().unwrap();
    settings.accounts.reverse();
    assert!(approval.matches_accounts(&settings.accounts));
    record(&paths, &approval, key).unwrap();
    assert!(covers(&paths, &settings).unwrap());
    settings.accounts.push("other@example.test".into());
    assert!(!covers(&paths, &settings).unwrap());
    settings.accounts = vec!["home@example.test".into()];
    assert!(!covers(&paths, &settings).unwrap());
    assert!(!covers(&paths, &enabled(CredentialRef::new())).unwrap());
    revoke(&paths).unwrap();
    revoke(&paths).unwrap();
    assert!(!covers(&paths, &enabled(key)).unwrap());
}

#[test]
fn old_disclosure_version_and_malformed_records_fail_closed() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    let key = CredentialRef::new();
    let settings = enabled(key);
    let id = SetupSessionId::new();
    confirm(&paths, id, &scope()).unwrap();
    let approval = take(&paths, id).unwrap().unwrap();
    record(&paths, &approval, key).unwrap();
    let path = grant_path(&paths);
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(saved.get("approved_at").is_some_and(|v| !v.is_null()));
    saved["version"] = 0.into();
    fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(!matches!(covers(&paths, &settings), Ok(true)));
    fs::write(&path, b"{").unwrap();
    assert!(covers(&paths, &settings).is_err());

    confirm(&paths, id, &scope()).unwrap();
    fs::write(approval_path(&paths, id), b"{").unwrap();
    assert!(take(&paths, id).is_err());
}

#[test]
fn stale_or_substituted_approval_is_consumed_without_a_grant() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    let id = SetupSessionId::new();
    for (field, value) in [
        ("version", serde_json::json!(0)),
        ("session_id", serde_json::json!(SetupSessionId::new())),
    ] {
        confirm(&paths, id, &scope()).unwrap();
        let path = approval_path(&paths, id);
        let mut approval: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        approval[field] = value;
        fs::write(&path, serde_json::to_vec(&approval).unwrap()).unwrap();
        assert!(take(&paths, id).unwrap().is_none());
        assert!(!path.exists());
    }
}

#[cfg(unix)]
#[test]
fn public_or_linked_approval_cannot_authorize_setup() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    let id = SetupSessionId::new();
    let path = approval_path(&paths, id);
    let alias = root.path().join("alias");
    confirm(&paths, id, &scope()).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(take(&paths, id).is_err());
    fs::remove_file(&path).unwrap();

    confirm(&paths, id, &scope()).unwrap();
    fs::hard_link(&path, &alias).unwrap();
    assert!(take(&paths, id).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&alias, &path).unwrap();
    assert!(take(&paths, id).is_err());
    assert!(alias.exists());
}
