//! Issue #287: entries the new store already holds and the current one does not. A move is
//! refused while there are any, or deletes them when asked, and never retires the current
//! store while the new one holds more than it.
use super::tests::{IMAP_ACCOUNT, OneNamespace, exposed, setup, switch, to_onepassword, tokens};
use super::*;
use crate::auth::passwords::AccountPasswords;
use crate::auth::secrets::SecretError;
use crate::auth::{FileSecretStore, OnePasswordSecretStore, TokenSet, password_key};
use crate::config::load;
use crate::ops::Secret;
use crate::test_support::FakeOp;

fn key(service: Option<&str>) -> String {
    password_key("i@x.com", service)
}

/// The file backend in charge with an IMAP account, as after `--no-migrate` away from
/// 1Password, which still holds what it held.
fn switched_away(
    tmp: &tempfile::TempDir,
) -> (
    Paths,
    FakeOp,
    FileSecretStore,
    OnePasswordSecretStore,
    ItemIdCache,
) {
    let (paths, fake, file, text) = setup(tmp);
    std::fs::write(paths.config_file(), format!("{text}{IMAP_ACCOUNT}")).unwrap();
    let ids = ItemIdCache::default();
    let onepassword = OnePasswordSecretStore::new(fake.cli(), "Rail".into(), ids.clone());
    (paths, fake, file, onepassword, ids)
}

fn replacing() -> SecretsConfigureRequest {
    SecretsConfigureRequest {
        replace_destination: true,
        ..to_onepassword()
    }
}

fn stale(address: &str, kind: EntryKind) -> StaleEntry {
    StaleEntry {
        address: address.into(),
        kind,
    }
}

/// The issue's steps: a new shared password set after switching away, then a move back to a
/// store that still holds the old IMAP-only one, which sync would prefer.
#[test]
fn a_move_into_a_store_with_an_old_imap_password_is_refused_before_anything_is_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, _fake, file, onepassword, ids) = switched_away(&tmp);
    let before = std::fs::read_to_string(paths.config_file()).unwrap();
    file.set_password(&key(None), &Secret::new("new-shared"))
        .unwrap();
    for (service, old) in [(None, "old-shared"), (Some("imap"), "old-imap")] {
        onepassword
            .set_password(&key(service), &Secret::new(old))
            .unwrap();
    }

    let err = switch(&paths, &ids, &to_onepassword()).unwrap_err();

    assert_eq!(err.code, ErrorCode::Secrets);
    assert!(
        err.message.contains("\"i@x.com\" (IMAP password)"),
        "{}",
        err.message
    );
    assert!(
        err.hint
            .as_deref()
            .unwrap()
            .contains("--replace-destination")
    );
    let said = format!("{err:?}");
    assert!(
        !said.contains("old-") && !said.contains("new-shared"),
        "{said}"
    );
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        before
    );
    assert_eq!(
        exposed(&onepassword, &key(None)).as_deref(),
        Some("old-shared")
    );
    assert_eq!(
        onepassword.get_tokens("a@x.com").unwrap(),
        None,
        "nothing copied"
    );
    assert_eq!(exposed(&file, &key(None)).as_deref(), Some("new-shared"));
}

#[test]
fn replace_destination_deletes_the_old_imap_password_and_the_plan_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, _fake, file, onepassword, ids) = switched_away(&tmp);
    file.set_password(&key(None), &Secret::new("new-shared"))
        .unwrap();
    for (service, old) in [(None, "old-shared"), (Some("imap"), "old-imap")] {
        onepassword
            .set_password(&key(service), &Secret::new(old))
            .unwrap();
    }

    let asked = describe_switch(&paths, &ids, &replacing()).unwrap();
    assert_eq!(asked.stale, [stale("i@x.com", EntryKind::ImapPassword)]);
    let text = asked.text();
    assert!(
        text.contains("1 entry the new store already holds and the current one does not will be deleted from the new store: \"i@x.com\" (IMAP password)."),
        "{text}"
    );
    assert!(
        !text.contains("old-") && !text.contains("new-shared"),
        "{text}"
    );
    let refusing = describe_switch(&paths, &ids, &to_onepassword()).unwrap();
    assert_ne!(
        asked.plan(),
        refusing.plan(),
        "the flag is part of the plan"
    );

    let done = switch(&paths, &ids, &replacing()).unwrap();

    assert_eq!(done.moved, ["a@x.com", "b@x.com", "i@x.com"]);
    let passwords = AccountPasswords::read(&onepassword, "i@x.com").unwrap();
    assert_eq!(passwords.for_imap().map(|p| p.expose()), Some("new-shared"));
    assert!(passwords.imap.is_none());
    assert_eq!(exposed(&file, &key(None)), None, "the old store is retired");
    let config = load(&paths.config_file()).unwrap();
    assert_eq!(config.general.secrets, SecretsBackend::OnePassword);
}

/// A plan made before the new store gained an entry is not the plan that deletes it.
#[test]
fn an_entry_that_appears_after_the_question_changes_the_plan() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, _fake, _file, onepassword, ids) = switched_away(&tmp);
    let asked = describe_switch(&paths, &ids, &replacing()).unwrap();
    assert!(asked.stale.is_empty());
    onepassword
        .set_password(&key(Some("smtp")), &Secret::new("old-smtp"))
        .unwrap();
    let confirmed = SecretsConfigureRequest {
        plan: Some(asked.plan()),
        ..replacing()
    };

    let err = switch_backend(&paths, &ids, &confirmed).unwrap_err();

    assert_eq!(err.code, ErrorCode::NotConfirmed);
    assert!(err.confirmation.unwrap().text.contains("(SMTP password)"));
    assert_eq!(
        exposed(&onepassword, &key(Some("smtp"))).as_deref(),
        Some("old-smtp")
    );
}

/// A shared password left in the new store would turn SMTP on for an IMAP-only account.
#[test]
fn a_stale_shared_password_for_an_imap_only_account_is_refused_then_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, _fake, file, onepassword, ids) = switched_away(&tmp);
    file.set_password(&key(Some("imap")), &Secret::new("imap-only"))
        .unwrap();
    onepassword
        .set_password(&key(None), &Secret::new("old-shared"))
        .unwrap();

    let err = switch(&paths, &ids, &to_onepassword()).unwrap_err();
    assert!(
        err.message.contains("\"i@x.com\" (shared password)"),
        "{}",
        err.message
    );

    switch(&paths, &ids, &replacing()).unwrap();
    let passwords = AccountPasswords::read(&onepassword, "i@x.com").unwrap();
    assert!(passwords.for_smtp().is_none(), "SMTP stays off");
    assert_eq!(passwords.for_imap().map(|p| p.expose()), Some("imap-only"));
}

/// OAuth tokens follow the same rule, and an account that is not in the config is left alone.
#[test]
fn stale_tokens_are_refused_then_replaced_and_other_accounts_entries_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, _fake, file, onepassword, ids) = switched_away(&tmp);
    file.delete_tokens("b@x.com").unwrap();
    onepassword.set_tokens("b@x.com", &tokens(9)).unwrap();
    onepassword.set_tokens("gone@x.com", &tokens(8)).unwrap();

    let err = switch(&paths, &ids, &to_onepassword()).unwrap_err();
    assert!(
        err.message.contains("\"b@x.com\" (tokens)"),
        "{}",
        err.message
    );
    assert!(!err.message.contains("gone@x.com"), "{}", err.message);

    switch(&paths, &ids, &replacing()).unwrap();
    assert_eq!(onepassword.get_tokens("b@x.com").unwrap(), None);
    assert_eq!(onepassword.get_tokens("a@x.com").unwrap(), Some(tokens(1)));
    assert_eq!(
        onepassword.get_tokens("gone@x.com").unwrap(),
        Some(tokens(8))
    );
}

#[test]
fn replace_destination_without_migrate_is_invalid_input() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, _fake, _file, _onepassword, ids) = switched_away(&tmp);
    let request = SecretsConfigureRequest {
        migrate: false,
        ..replacing()
    };
    let err = describe_switch(&paths, &ids, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

/// A store whose password deletes report success and delete nothing.
#[derive(Default)]
struct DeletesNothing(OneNamespace);

impl SecretStore for DeletesNothing {
    fn get_tokens(&self, address: &str) -> Result<Option<TokenSet>, SecretError> {
        self.0.get_tokens(address)
    }
    fn set_tokens(&self, address: &str, tokens: &TokenSet) -> Result<(), SecretError> {
        self.0.set_tokens(address, tokens)
    }
    fn delete_tokens(&self, address: &str) -> Result<(), SecretError> {
        self.0.delete_tokens(address)
    }
    fn get_password(&self, key: &str) -> Result<Option<Secret<String>>, SecretError> {
        self.0.get_password(key)
    }
    fn set_password(&self, key: &str, password: &Secret<String>) -> Result<(), SecretError> {
        self.0.set_password(key, password)
    }
    fn delete_password(&self, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
    fn backend_name(&self) -> &'static str {
        "keyring"
    }
}

/// Requirement 3: the new store is checked after the deletes, so one that still holds more
/// than the current store stops the switch before anything is retired.
#[test]
fn an_entry_that_survives_its_delete_stops_the_switch() {
    let config = crate::config::parse(IMAP_ACCOUNT, std::path::Path::new("c.toml")).unwrap();
    let (old, new) = (OneNamespace::default(), DeletesNothing::default());
    old.set_password(&key(None), &Secret::new("new-shared"))
        .unwrap();
    new.set_password(&key(Some("imap")), &Secret::new("old-imap"))
        .unwrap();
    let found = stale::stale_entries(&config, &old, &new).unwrap();
    copy_tokens(&config, &old, &new).unwrap();

    let err = stale::match_source(&config, &old, &new, &found).unwrap_err();

    assert!(err.message.contains("still holds"), "{}", err.message);
    assert!(
        err.message.contains("\"i@x.com\" (IMAP password)"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("nothing was switched"),
        "{}",
        err.message
    );
    assert!(!format!("{err:?}").contains("old-imap"));
}

/// The current store gains an entry after the plan called it stale: the copy puts it in the
/// new store, and deleting it there as planned would lose it from both once the old copies
/// are retired.
#[test]
fn an_entry_the_current_store_gained_after_the_plan_is_not_deleted() {
    let config = crate::config::parse(IMAP_ACCOUNT, std::path::Path::new("c.toml")).unwrap();
    let (old, new) = (OneNamespace::default(), OneNamespace::default());
    old.set_password(&key(None), &Secret::new("new-shared"))
        .unwrap();
    new.set_password(&key(Some("imap")), &Secret::new("old-imap"))
        .unwrap();
    let planned = stale::stale_entries(&config, &old, &new).unwrap();
    assert_eq!(planned, [stale("i@x.com", EntryKind::ImapPassword)]);
    old.set_password(&key(Some("imap")), &Secret::new("fresh-imap"))
        .unwrap();
    copy_tokens(&config, &old, &new).unwrap();

    let err = stale::match_source(&config, &old, &new, &planned).unwrap_err();

    assert!(
        err.message.contains("\"i@x.com\" (IMAP password)"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("nothing was switched"),
        "{}",
        err.message
    );
    assert!(!format!("{err:?}").contains("-imap"));
    for store in [&old, &new] {
        assert_eq!(
            exposed(store, &key(Some("imap"))).as_deref(),
            Some("fresh-imap")
        );
    }
}
