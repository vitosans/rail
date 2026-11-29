use std::fs;
use std::sync::Barrier;

use super::*;
use crate::config::SecretsBackend;
use crate::config::splits::SplitInboxes;
use crate::splits::SplitSetupRecord;

fn scope() -> Vec<String> {
    vec!["work@example.test".into(), "home@example.test".into()]
}

fn configured_accounts(paths: &Paths) {
    let config = scope()
        .iter()
        .enumerate()
        .map(|(index, address)| {
            format!(
                "[[accounts]]\nname='inbox{index}'\nkind='gmail'\naddress='{address}'\nclient_id='local'\n"
            )
        })
        .collect::<String>();
    crate::paths::write_private_atomic(&paths.config_file(), config.as_bytes()).unwrap();
}

fn enabled(credential_ref: CredentialRef) -> SplitInboxes {
    SplitInboxes {
        enabled: true,
        accounts: scope(),
        setup: Some(SplitSetupRecord {
            setup_version: 1,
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
    configured_accounts(&paths);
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
    configured_accounts(&paths);
    let key = CredentialRef::new();
    let settings = enabled(key);
    let id = SetupSessionId::new();
    confirm(&paths, id, &scope()).unwrap();
    let approval = take(&paths, id).unwrap().unwrap();
    record(&paths, &approval, key).unwrap();
    let path = grant_path(&paths);
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(saved.get("approved_at").is_some_and(|v| !v.is_null()));
    for field in ["consent_version", "payload_version"] {
        let mut stale = saved.clone();
        stale[field] = 0.into();
        fs::write(&path, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(!covers(&paths, &settings).unwrap());
    }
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
        ("consent_version", serde_json::json!(0)),
        ("payload_version", serde_json::json!(0)),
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

#[test]
fn a_private_receipt_requires_current_database_consent_for_every_account() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    configured_accounts(&paths);
    let key = CredentialRef::new();
    let settings = enabled(key);
    let id = SetupSessionId::new();
    confirm(&paths, id, &scope()).unwrap();
    let approval = take(&paths, id).unwrap().unwrap();
    record(&paths, &approval, key).unwrap();
    let store = crate::store::Store::open(&paths.db_file()).unwrap();
    let conn = store.conn();
    for statement in [
        "UPDATE split_accounts SET consent_version=consent_version+1",
        "UPDATE split_accounts SET payload_version=payload_version+1",
        "UPDATE split_accounts SET approved_at=approved_at+1",
        "DELETE FROM split_accounts WHERE account_id=(SELECT min(account_id) FROM split_accounts)",
    ] {
        assert!(covers(&paths, &settings).unwrap());
        conn.execute_batch(statement).unwrap();
        assert!(!covers(&paths, &settings).unwrap());
        record(&paths, &approval, key).unwrap();
    }
    drop(store);
    fs::remove_file(paths.db_file()).unwrap();
    assert!(!covers(&paths, &settings).unwrap());
    assert!(!paths.db_file().exists());
}

#[test]
fn changing_the_credential_locator_requires_new_consent() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir_in("/tmp").unwrap();
    let paths = Paths::all_in(root.path());
    configured_accounts(&paths);
    let path = paths.config_file();
    let accounts = fs::read_to_string(&path).unwrap();
    let key = CredentialRef::new();
    let programs = ["approved-op", "other-op"].map(|name| {
        let program = root.path().join(name);
        fs::write(&program, []).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        program
    });
    let text = format!(
        "{accounts}\n[onepassword]\nvault='approved'\naccount='work'\nop_path='{}'\n\
         [split_inboxes]\nenabled=true\naccounts=['home@example.test','work@example.test']\n\
         [split_inboxes.setup]\nsetup_version=1\ncredential_backend='1password'\ncredential_ref='{key}'\n",
        programs[0].display()
    );
    crate::paths::replace_private_atomic(&path, text.as_bytes()).unwrap();
    let approved = crate::config::load(&path).unwrap();
    record_fixture_consent(&paths, &approved.split_inboxes).unwrap();
    assert!(covers_in_config(&paths, &approved).unwrap());

    for (from, to) in [
        ("'1password'", "'file'"),
        ("'approved'", "'other'"),
        ("'work'", "'personal'"),
        (programs[0].to_str().unwrap(), programs[1].to_str().unwrap()),
    ] {
        let changed = text.replace(from, to);
        crate::paths::replace_private_atomic(&path, changed.as_bytes()).unwrap();
        let changed = crate::config::load(&path).unwrap();
        assert!(
            !covers_in_config(&paths, &changed).unwrap(),
            "locator replacement {from} with {to}"
        );
    }
}
