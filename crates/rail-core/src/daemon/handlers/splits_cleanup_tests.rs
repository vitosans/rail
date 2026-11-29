use super::*;
use crate::auth::jev_key::{JevApiKey, JevKeyStore};
use crate::config::{Config, SecretsBackend};
use crate::paths::Paths;
use crate::splits::CredentialRef;

fn fixture() -> (tempfile::TempDir, Paths, CredentialRef, ConfigRevision) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    let id = CredentialRef::new();
    let text = format!(
        "[general]\nhints = true\n[split_inboxes]\nenabled = false\ndaily_request_limit = 52\n\
         [split_inboxes.setup]\nsetup_version = 1\nconsent_version = 1\n\
         credential_ref = '{id}'\ncredential_backend = 'file'\n"
    );
    std::fs::write(paths.config_file(), &text).unwrap();
    let config = config::load(&paths.config_file()).unwrap();
    keys(&config, &paths)
        .put(&id, &JevApiKey::new("synthetic-key").unwrap())
        .unwrap();
    (dir, paths, id, ConfigRevision::from_bytes(text.as_bytes()))
}

fn keys(config: &Config, paths: &Paths) -> std::sync::Arc<dyn JevKeyStore> {
    open_jev_key_store(SecretsBackend::File, config, paths)
}

#[tokio::test]
async fn socket_cleanup_requires_local_confirmation_and_preserves_pristine_mail_storage() {
    use crate::daemon::splits_tests::TestDaemon;
    use crate::ops::op;
    use crate::test_support::daemon_context;

    let (_dir, paths, id, revision) = fixture();
    let (ctx, _) = daemon_context(&paths);
    let server = TestDaemon::start(ctx).await;
    let client = server.connect().await;
    let request = SplitCleanupRequest {
        expected_revision: revision,
        delete_key: true,
        delete_data: true,
        confirm: true,
    };
    let config = config::load(&paths.config_file()).unwrap();
    let store = keys(&config, &paths);
    assert!(client.call::<op::SplitCleanup>(&request).await.is_err());
    assert!(store.get(&id).unwrap().is_some());
    assert!(!paths.db_file().exists());

    hosted_consent::confirm_cleanup(&paths, &request).unwrap();
    let cleaned = client.call::<op::SplitCleanup>(&request).await.unwrap();
    let text = std::fs::read_to_string(paths.config_file()).unwrap();
    assert_eq!(
        cleaned.revision,
        ConfigRevision::from_bytes(text.as_bytes())
    );
    assert!(!text.contains("[split_inboxes"));
    assert!(text.contains("[general]"));
    assert!(store.get(&id).unwrap().is_none());
    assert!(!paths.db_file().exists());
    server.stop().await;
}

#[test]
fn neither_an_unconfirmed_nor_an_empty_cleanup_is_permitted() {
    let revision = ConfigRevision::from_bytes(b"config");
    for (confirm, delete_key, delete_data) in [(false, true, true), (true, false, false)] {
        let request = SplitCleanupRequest {
            confirm,
            delete_key,
            delete_data,
            expected_revision: revision.clone(),
        };
        assert!(validate_intent(&request).is_err());
    }
}

#[test]
fn stale_or_enabled_configuration_refuses_cleanup() {
    let (_dir, paths, id, revision) = fixture();
    assert!(check_configuration(&paths, &ConfigRevision::from_bytes(b"old")).is_err());
    let text = std::fs::read_to_string(paths.config_file()).unwrap();
    let text = text.replace("enabled = false", "enabled = true");
    std::fs::write(paths.config_file(), &text).unwrap();
    assert!(check_configuration(&paths, &ConfigRevision::from_bytes(text.as_bytes())).is_err());
    assert_ne!(revision, ConfigRevision::from_bytes(text.as_bytes()));
    let config = config::load(&paths.config_file()).unwrap();
    assert!(keys(&config, &paths).get(&id).unwrap().is_some());
}

#[test]
fn deleting_only_the_key_preserves_settings_and_other_credentials() {
    let (_dir, paths, id, revision) = fixture();
    let config = check_configuration(&paths, &revision).unwrap();
    let other = CredentialRef::new();
    let store = keys(&config, &paths);
    store
        .put(&other, &JevApiKey::new("other-test-key").unwrap())
        .unwrap();
    delete_key(&paths, &config).unwrap();
    delete_key(&paths, &config).unwrap();
    let edit = SplitEdit::Cleanup {
        delete_key: true,
        delete_data: false,
    };
    config::splits::commit(&paths.config_file(), &revision, &edit).unwrap();
    let actual = config::load(&paths.config_file()).unwrap();
    assert!(store.get(&id).unwrap().is_none());
    assert!(store.get(&other).unwrap().is_some());
    assert!(actual.split_inboxes.setup.is_none());
    assert_eq!(actual.split_inboxes.daily_request_limit, 52);
}

#[test]
fn removing_data_preserves_the_key_unless_explicitly_selected() {
    let (_dir, paths, id, revision) = fixture();
    let edit = SplitEdit::Cleanup {
        delete_key: false,
        delete_data: true,
    };
    let next = config::splits::commit(&paths.config_file(), &revision, &edit).unwrap();
    let actual = config::load(&paths.config_file()).unwrap();
    assert_eq!(
        actual.split_inboxes.setup.as_ref().unwrap().credential_ref,
        id
    );
    assert!(keys(&actual, &paths).get(&id).unwrap().is_some());
    assert!(
        std::fs::read_to_string(paths.config_file())
            .unwrap()
            .contains("[general]")
    );
    assert_eq!(
        config::splits::commit(&paths.config_file(), &next, &edit).unwrap(),
        next
    );
}
