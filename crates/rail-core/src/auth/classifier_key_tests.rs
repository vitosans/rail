use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::*;
use crate::config::splits::SetupSettings;
use crate::splits::ConfigRevision;
use crate::test_support::FakeOp;

const KEY: &str = "Synthetic-Key-Do-Not-Print";
const ACCOUNT: &str = "[[accounts]]\nname='reader'\nkind='gmail'\naddress='reader@example.test'\nclient_id='synthetic'\n";

#[derive(Default)]
struct MemoryKeys {
    keys: Mutex<HashMap<CredentialRef, ClassifierApiKey>>,
    fail_put_after_write: bool,
    fail_delete: bool,
}

impl ClassifierKeyStore for MemoryKeys {
    fn get(&self, reference: &CredentialRef) -> Result<Option<ClassifierApiKey>, SecretError> {
        Ok(self.keys.lock().unwrap().get(reference).cloned())
    }
    fn put(&self, reference: &CredentialRef, key: &ClassifierApiKey) -> Result<(), SecretError> {
        self.keys.lock().unwrap().insert(*reference, key.clone());
        if self.fail_put_after_write {
            return Err(SecretError::Keyring("synthetic partial write".into()));
        }
        Ok(())
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), SecretError> {
        if self.fail_delete {
            return Err(SecretError::Keyring("synthetic failure".into()));
        }
        self.keys.lock().unwrap().remove(reference);
        Ok(())
    }
    fn backend_name(&self) -> &'static str {
        "file"
    }
}

fn settings() -> SetupSettings {
    SetupSettings {
        accounts: vec!["reader@example.test".into()],
        daily_request_limit: 20,
        enable: true,
    }
}

#[test]
fn split_c05_key_validation_is_bounded_and_redacted() {
    let key = ClassifierApiKey::new(format!("  {KEY}\n")).unwrap();
    assert_eq!(key.expose(), KEY);
    assert!(!format!("{key:?}").contains(KEY));
    for invalid in [
        String::new(),
        " ".into(),
        format!("{KEY}\nembedded"),
        "x".repeat(4097),
    ] {
        let err = ClassifierApiKey::new(invalid).unwrap_err();
        assert!(!format!("{err:?} {err}").contains(KEY));
    }
    assert!(ClassifierApiKey::new("x".repeat(4096)).is_ok());
    assert!(key.authorization_header().is_sensitive());
}

#[derive(Default)]
struct FakeKeyring {
    values: Mutex<HashMap<String, String>>,
    fail: bool,
}

impl KeyringAccess for FakeKeyring {
    fn get(&self, service: &str, reference: &str) -> Result<Option<String>, keyring::Error> {
        assert_eq!(service, "rail.classifier");
        if self.fail {
            return Err(keyring::Error::Invalid(KEY.into(), KEY.into()));
        }
        Ok(self.values.lock().unwrap().get(reference).cloned())
    }
    fn put(&self, service: &str, reference: &str, key: &str) -> Result<(), keyring::Error> {
        assert_eq!(service, "rail.classifier");
        if self.fail {
            return Err(keyring::Error::Invalid(KEY.into(), KEY.into()));
        }
        self.values
            .lock()
            .unwrap()
            .insert(reference.into(), key.into());
        Ok(())
    }
    fn delete(&self, service: &str, reference: &str) -> Result<(), keyring::Error> {
        assert_eq!(service, "rail.classifier");
        self.values.lock().unwrap().remove(reference);
        Ok(())
    }
}

#[test]
fn split_c05_keyring_isolated_namespace_and_sanitized_failure() {
    let store = KeyringClassifierKeyStore {
        access: Arc::new(FakeKeyring::default()),
    };
    let reference = CredentialRef::new();
    let key = ClassifierApiKey::new(KEY).unwrap();
    store.put(&reference, &key).unwrap();
    assert_eq!(store.get(&reference).unwrap(), Some(key));
    store.delete(&reference).unwrap();
    assert_eq!(store.get(&reference).unwrap(), None);
    let failing = KeyringClassifierKeyStore {
        access: Arc::new(FakeKeyring {
            fail: true,
            ..FakeKeyring::default()
        }),
    };
    let error = failing.get(&reference).unwrap_err();
    assert!(!format!("{error:?} {error}").contains(KEY));
}

#[test]
fn split_c05_file_keys_are_private_separate_and_versioned() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let oauth = dir.path().join("secrets.json");
    std::fs::write(&oauth, "existing oauth bytes").unwrap();
    let store = FileClassifierKeyStore::new(dir.path());
    let reference = CredentialRef::new();
    let key = ClassifierApiKey::new(KEY).unwrap();
    assert_eq!(store.get(&reference).unwrap(), None);
    store.put(&reference, &key).unwrap();
    assert_eq!(store.get(&reference).unwrap(), Some(key));
    let path = dir
        .path()
        .join("classifier-keys")
        .join(format!("{reference}.json"));
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        std::fs::read_to_string(oauth).unwrap(),
        "existing oauth bytes"
    );
    std::fs::write(&path, format!("{{\"version\":2,\"api_key\":\"{KEY}\"}}")).unwrap();
    let err = store.get(&reference).unwrap_err();
    assert!(!format!("{err:?} {err}").contains(KEY));
    store.delete(&reference).unwrap();
    store.delete(&reference).unwrap();
    assert!(!path.exists());
}

#[test]
fn split_c05_file_store_rejects_symlink_directory() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("classifier-keys")).unwrap();
    let store = FileClassifierKeyStore::new(dir.path());
    assert!(
        store
            .put(&CredentialRef::new(), &ClassifierApiKey::new(KEY).unwrap())
            .is_err()
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn split_c05_1password_uses_dedicated_identity_and_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeOp::install(dir.path());
    let store = OnePasswordClassifierKeyStore::new(fake.cli(), "Rail".into());
    let reference = CredentialRef::new();
    let key = ClassifierApiKey::new(KEY).unwrap();
    assert_eq!(store.get(&reference).unwrap(), None);
    store.put(&reference, &key).unwrap();
    assert_eq!(store.get(&reference).unwrap(), Some(key));
    let item = &fake.items()[0];
    assert!(item.contains("rail-classifier"));
    assert!(item.contains(&format!("Rail classifier {reference}")));
    assert!(item.contains("CONCEALED"));
    assert!(!item.contains("access_token"));
    assert!(!fake.argv().contains(KEY));
    store.delete(&reference).unwrap();
    assert!(fake.items().is_empty());
}

#[test]
fn split_c05_1password_lists_items_by_the_classifier_tag() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeOp::install(dir.path());
    let store = OnePasswordClassifierKeyStore::new(fake.cli(), "Rail".into());
    assert_eq!(store.get(&CredentialRef::new()).unwrap(), None);
    assert!(
        fake.argv()
            .contains("item list --vault Rail --tags rail-classifier --format json"),
        "{}",
        fake.argv()
    );
}

#[test]
fn split_c05_1password_failure_never_falls_back_or_echoes_key() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeOp::install(dir.path());
    fake.fail_on(KEY);
    let store = OnePasswordClassifierKeyStore::new(fake.cli(), "Rail".into());
    let err = store
        .put(&CredentialRef::new(), &ClassifierApiKey::new(KEY).unwrap())
        .unwrap_err();
    assert!(!format!("{err:?} {err}").contains(KEY));
    assert!(!dir.path().join("classifier-keys").exists());
    assert!(fake.items().is_empty());
}

#[test]
fn split_c05_1password_update_is_verified() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeOp::install(dir.path());
    let store = OnePasswordClassifierKeyStore::new(fake.cli(), "Rail".into());
    let reference = CredentialRef::new();
    store
        .put(&reference, &ClassifierApiKey::new(KEY).unwrap())
        .unwrap();
    fake.edit_ignores_stdin();
    assert!(
        store
            .put(
                &reference,
                &ClassifierApiKey::new("new-synthetic-key").unwrap()
            )
            .is_err()
    );
    assert_eq!(store.get(&reference).unwrap().unwrap().expose(), KEY);
}

#[test]
fn split_c05_1password_rejects_same_title_without_exact_uuid_tags() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeOp::install(dir.path());
    let store = OnePasswordClassifierKeyStore::new(fake.cli(), "Rail".into());
    let reference = CredentialRef::new();
    let key = ClassifierApiKey::new(KEY).unwrap();
    store.put(&reference, &key).unwrap();
    let item_path = fake.state.join("items/main/rail/item1.json");
    let original = std::fs::read(&item_path).unwrap();
    for tags in [
        serde_json::json!(["rail-classifier"]),
        serde_json::json!([reference.to_string()]),
        serde_json::json!(["rail-classifier", CredentialRef::new().to_string()]),
    ] {
        let mut item: serde_json::Value = serde_json::from_slice(&original).unwrap();
        item["tags"] = tags;
        let spoof = serde_json::to_vec(&item).unwrap();
        std::fs::write(&item_path, &spoof).unwrap();
        assert!(store.get(&reference).unwrap().is_none());
        store.delete(&reference).unwrap();
        assert_eq!(std::fs::read(&item_path).unwrap(), spoof);
    }
}

#[test]
fn split_c03_staging_and_commit_errors_keep_error_class() {
    for (source, expected) in [
        (SecretError::OnePasswordTimeout, ErrorClass::Transient),
        (
            SecretError::Encoding("invalid key record".into()),
            ErrorClass::Permanent,
        ),
    ] {
        let error = StageKeyError {
            source,
            cleanup_warning: None,
        };
        assert_eq!(error.class(), expected);
    }
    for (source, expected) in [
        (SplitConfigError::Conflict, ErrorClass::Permanent),
        (
            SplitConfigError::Io(std::io::Error::other("synthetic failure")),
            ErrorClass::Transient,
        ),
    ] {
        let error = SetupCommitError {
            source,
            cleanup_warning: None,
        };
        assert_eq!(error.class(), expected);
    }
}

#[test]
fn split_c03_partial_stage_failure_cleans_only_new_key_or_reports_reference() {
    for fail_delete in [false, true] {
        let store = Arc::new(MemoryKeys {
            fail_put_after_write: true,
            fail_delete,
            ..MemoryKeys::default()
        });
        let existing = CredentialRef::new();
        store
            .keys
            .lock()
            .unwrap()
            .insert(existing, ClassifierApiKey::new(KEY).unwrap());
        let error =
            PendingClassifierKey::stage(store.clone(), &ClassifierApiKey::new("new-key").unwrap())
                .unwrap_err();
        assert!(!format!("{error:?} {error}").contains(KEY));
        let keys = store.keys.lock().unwrap();
        assert!(keys.contains_key(&existing));
        assert_eq!(keys.len(), if fail_delete { 2 } else { 1 });
        assert_eq!(error.cleanup_warning.is_some(), fail_delete);
        if let Some(warning) = error.cleanup_warning {
            assert_ne!(warning.credential_ref, existing);
            assert!(keys.contains_key(&warning.credential_ref));
        }
    }
}

#[test]
fn split_c03_c06_staged_key_cancel_and_conflict_preserve_configured_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, ACCOUNT).unwrap();
    let store = Arc::new(MemoryKeys::default());
    let first =
        PendingClassifierKey::stage(store.clone(), &ClassifierApiKey::new(KEY).unwrap()).unwrap();
    let initial = first
        .commit_config(
            &path,
            &ConfigRevision::from_bytes(ACCOUNT.as_bytes()),
            settings(),
        )
        .unwrap();
    let old_ref = first.reference();
    let replacement = PendingClassifierKey::stage(
        store.clone(),
        &ClassifierApiKey::new("replacement-key").unwrap(),
    )
    .unwrap();
    replacement.cancel(&path).unwrap();
    assert!(store.get(&old_ref).unwrap().is_some());
    assert!(store.get(&replacement.reference()).unwrap().is_none());
    let replacement = PendingClassifierKey::stage(
        store.clone(),
        &ClassifierApiKey::new("replacement-key").unwrap(),
    )
    .unwrap();
    let changed = format!("# edited\n{}", std::fs::read_to_string(&path).unwrap());
    std::fs::write(&path, &changed).unwrap();
    assert!(
        replacement
            .commit_config(&path, &initial.revision, settings())
            .is_err()
    );
    assert!(store.get(&old_ref).unwrap().is_some());
    assert!(store.get(&replacement.reference()).unwrap().is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    first.cancel(&path).unwrap();
    assert!(
        store.get(&old_ref).unwrap().is_some(),
        "cancel must preserve a committed reference"
    );
}

#[test]
fn split_c07_committed_key_survives_until_reconciliation_and_cleanup_is_safe() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, ACCOUNT).unwrap();
    let store = Arc::new(MemoryKeys::default());
    let old =
        PendingClassifierKey::stage(store.clone(), &ClassifierApiKey::new(KEY).unwrap()).unwrap();
    let first = old
        .commit_config(
            &path,
            &ConfigRevision::from_bytes(ACCOUNT.as_bytes()),
            settings(),
        )
        .unwrap();
    let new = PendingClassifierKey::stage(
        store.clone(),
        &ClassifierApiKey::new("replacement-key").unwrap(),
    )
    .unwrap();
    let committed = new
        .commit_config(&path, &first.revision, settings())
        .unwrap();
    assert_eq!(
        committed.superseded.unwrap().credential_ref,
        old.reference()
    );
    assert!(store.get(&old.reference()).unwrap().is_some());
    old.cancel(&path).unwrap();
    assert!(store.get(&old.reference()).unwrap().is_none());
    new.cancel(&path).unwrap();
    assert!(store.get(&new.reference()).unwrap().is_some());
    assert!(crate::config::load(&path).unwrap().split_inboxes.enabled);
}

#[test]
fn split_c03_cleanup_failure_is_explicit_and_bad_config_retains_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, ACCOUNT).unwrap();
    let store = Arc::new(MemoryKeys {
        fail_delete: true,
        ..MemoryKeys::default()
    });
    let pending =
        PendingClassifierKey::stage(store.clone(), &ClassifierApiKey::new(KEY).unwrap()).unwrap();
    let warning = pending.cancel(&path).unwrap_err();
    assert_eq!(warning.credential_ref, pending.reference());
    assert!(!format!("{warning:?}").contains(KEY));
    std::fs::write(&path, "[malformed").unwrap();
    assert!(pending.cancel(&path).is_err());
    assert!(store.get(&pending.reference()).unwrap().is_some());
}
