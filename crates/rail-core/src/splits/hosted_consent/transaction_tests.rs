use std::fs;
use std::io;

use super::*;
use crate::paths::write_private_atomic;
use crate::splits::{ConfigRevision, SplitSetupRecord};

struct Profile {
    text: String,
    settings: SplitInboxes,
}

impl Profile {
    fn new(paths: &Paths, address: &str) -> Self {
        let key = CredentialRef::new();
        let text = format!(
            "[general]\nsecrets='file'\n[[accounts]]\nname='inbox'\nkind='gmail'\n\
             address='{address}'\nclient_id='local'\n[split_inboxes]\n\
             enabled=true\naccounts=['{address}']\n[split_inboxes.setup]\n\
             setup_version=1\nconsent_version={PAYLOAD_VERSION}\ncredential_backend='file'\n\
             credential_ref='{key}'\n"
        );
        let settings = crate::config::parse(&text, &paths.config_file())
            .unwrap()
            .split_inboxes;
        Self { text, settings }
    }

    fn setup(&self) -> &SplitSetupRecord {
        self.settings.setup.as_ref().unwrap()
    }

    fn revision(&self) -> ConfigRevision {
        ConfigRevision::from_bytes(self.text.as_bytes())
    }

    fn install(&self, paths: &Paths) {
        write_private_atomic(&paths.config_file(), self.text.as_bytes()).unwrap();
    }

    fn approve(&self, paths: &Paths) -> Approval {
        let session = SetupSessionId::new();
        confirm(paths, session, &self.settings.accounts).unwrap();
        take(paths, session).unwrap().unwrap()
    }
}

fn prepare_rotation(paths: &Paths) -> (Profile, Profile) {
    let old = Profile::new(paths, "old@example.test");
    let next = Profile::new(paths, "next@example.test");
    old.install(paths);
    record(paths, &old.approve(paths), old.setup().credential_ref).unwrap();
    let stable = fs::read(grant_path(paths)).unwrap();
    settle(paths, |_| panic!("stable receipt cannot retire a key")).unwrap();
    assert_eq!(fs::read(grant_path(paths)).unwrap(), stable);
    prepare(
        paths,
        Some(&next.approve(paths)),
        Some(old.setup()),
        next.setup(),
        &old.revision(),
        &next.revision(),
    )
    .unwrap();
    (old, next)
}

#[test]
fn restart_selects_the_matching_grant_and_retires_only_the_unused_key() {
    for config_installed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(directory.path());
        let (old, next) = prepare_rotation(&paths);
        let (keep, retire) = if config_installed {
            next.install(&paths);
            (&next, &old)
        } else {
            (&old, &next)
        };
        let restarted = Paths::all_in(directory.path());
        assert!(has_pending(&restarted).unwrap());
        let pending = fs::read(grant_path(&restarted)).unwrap();
        assert!(covers(&restarted, &keep.settings).unwrap());
        assert!(!covers(&restarted, &retire.settings).unwrap());
        assert_eq!(fs::read(grant_path(&restarted)).unwrap(), pending);
        let mut retired = None;
        settle(&restarted, |key| {
            retired = Some(key.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(retired.as_ref(), Some(retire.setup()));
        assert!(!has_pending(&restarted).unwrap());
        assert!(covers(&restarted, &keep.settings).unwrap());
        assert!(!covers(&restarted, &retire.settings).unwrap());
        settle(&restarted, |_| {
            panic!("settled transaction retired a second key")
        })
        .unwrap();
    }
}

#[test]
fn unrelated_config_revision_preserves_pending_receipt_and_authorizes_neither_scope() {
    let directory = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(directory.path());
    let (old, next) = prepare_rotation(&paths);
    write_private_atomic(&paths.config_file(), b"[general]\nsecrets='file'\n").unwrap();
    let original = fs::read(grant_path(&paths)).unwrap();
    assert!(!covers(&paths, &old.settings).unwrap());
    assert!(!covers(&paths, &next.settings).unwrap());
    assert!(settle(&paths, |_| panic!("unknown revision retired a key")).is_err());
    assert_eq!(fs::read(grant_path(&paths)).unwrap(), original);
}

#[test]
fn failed_credential_cleanup_can_resume_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(directory.path());
    let (old, next) = prepare_rotation(&paths);
    next.install(&paths);
    let original = fs::read(grant_path(&paths)).unwrap();
    assert!(
        settle(&paths, |key| {
            assert_eq!(key, old.setup());
            Err(io::Error::other("key store temporarily unavailable"))
        })
        .is_err()
    );
    assert_eq!(fs::read(grant_path(&paths)).unwrap(), original);
    let restarted = Paths::all_in(directory.path());
    let mut retired = None;
    settle(&restarted, |key| {
        retired = Some(key.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(retired.as_ref(), Some(old.setup()));
    assert!(covers(&restarted, &next.settings).unwrap());
    assert!(!has_pending(&restarted).unwrap());
}

#[test]
fn first_setup_refuses_stale_revision_and_unwritable_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(directory.path());
    let next = Profile::new(&paths, "new@example.test");
    let approval = next.approve(&paths);
    let start = |expected: &ConfigRevision| {
        prepare(
            &paths,
            Some(&approval),
            None,
            next.setup(),
            expected,
            &next.revision(),
        )
    };
    assert!(start(&next.revision()).is_err());
    let path = grant_path(&paths);
    assert!(!path.exists());
    create_private_dir(&path).unwrap();
    let empty = ConfigRevision::from_bytes(&[]);
    assert!(start(&empty).is_err());
    assert!(path.is_dir());
    fs::remove_dir(path).unwrap();
    start(&empty).unwrap();
    assert!(!covers(&paths, &next.settings).unwrap());
    next.install(&paths);
    settle(&paths, |_| panic!("first setup has no old key")).unwrap();
    assert!(covers(&paths, &next.settings).unwrap());
}

#[test]
fn renewed_consent_for_identical_settings_keeps_the_existing_key() {
    let directory = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(directory.path());
    let profile = Profile::new(&paths, "same@example.test");
    profile.install(&paths);
    assert!(!covers(&paths, &profile.settings).unwrap());
    prepare(
        &paths,
        Some(&profile.approve(&paths)),
        Some(profile.setup()),
        profile.setup(),
        &profile.revision(),
        &profile.revision(),
    )
    .unwrap();
    assert!(covers(&paths, &profile.settings).unwrap());
    settle(&paths, |_| panic!("reauthorization retired the live key")).unwrap();
    assert!(covers(&paths, &profile.settings).unwrap());
}
