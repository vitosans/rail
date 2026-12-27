//! Adding an IMAP/SMTP account against a test daemon: the happy path, and the rollback when
//! the password cannot be stored (second review, must fix 2 and 9).

use std::sync::Arc;

use super::*;
use crate::auth::{FileSecretStore, SecretStore, password_key};
use crate::config::AccountKind;
use crate::daemon::{DaemonContext, ServeConfig};
use crate::test_support::{daemon_context, start_daemon};

const FILE_BACKEND: &str = "[general]\nsecrets = \"file\"\n";

/// A daemon on `tmp` whose providers need a stored IMAP password, as the real ones do. With
/// the offline factory an account that never got its password would be synced all the same,
/// against an empty mailbox (issue #299).
async fn daemon(tmp: &tempfile::TempDir) -> (Paths, Connector) {
    let paths = Paths::all_in(tmp.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), FILE_BACKEND).unwrap();
    let (ctx, _) = daemon_context(&paths);
    let factory = factory_reading_passwords(Built::default());
    let _daemon = start_daemon(ctx.with_provider_factory(factory), ServeConfig::default()).await;
    (paths.clone(), Connector::new(paths, Arc::new(|| Ok(()))))
}

fn account(name: &str, address: &str) -> AccountConfig {
    AccountConfig {
        name: name.into(),
        kind: AccountKind::ImapSmtp,
        address: address.into(),
        imap_host: Some("imap.example.com".into()),
        smtp_host: Some("smtp.example.com".into()),
        ..Default::default()
    }
}

fn config_text(paths: &Paths) -> String {
    std::fs::read_to_string(paths.config_file()).unwrap()
}

fn count(paths: &Paths, sql: &str) -> i64 {
    let store = Store::open(&paths.db_file()).unwrap();
    store.conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

/// A row for an account that was removed from config (its rows stay), with a thread and a
/// message.
fn removed_account_with_mail(paths: &Paths, name: &str, address: &str) {
    let store = Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO accounts (id, name, kind, address) VALUES (7, ?1, 'gmail', ?2)",
            [name, address],
        )
        .unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO threads (id, account_id, remote_id) VALUES (1, 7, 't1');
             INSERT INTO messages (account_id, thread_id, remote_id) VALUES (7, 1, 'm1');",
        )
        .unwrap();
}

/// The secrets file cannot be read or written while a directory sits where it goes.
fn break_the_secret_store(paths: &Paths) {
    let _ = std::fs::remove_file(paths.secrets_file());
    std::fs::create_dir_all(paths.secrets_file()).unwrap();
}

/// An add whose account is written and whose password then cannot be stored: the secret
/// store breaks between the two halves.
async fn add_with_a_password_that_cannot_be_stored(
    paths: &Paths,
    daemon: &Connector,
    new: AccountConfig,
) -> OpError {
    let saved = save(paths, &new).unwrap();
    assert!(config_text(paths).contains("kind = \"imapsmtp\""));
    break_the_secret_store(paths);
    store_or_take_back(daemon, saved, Secret::new("pw"), None)
        .await
        .unwrap_err()
}

#[tokio::test]
async fn an_add_writes_the_account_then_both_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon) = daemon(&tmp).await;

    let added = add_imap_account(
        &daemon,
        account("work", "me@example.com"),
        Secret::new("shared-pw"),
        Some(Secret::new("smtp-pw")),
    )
    .await
    .unwrap();

    assert_eq!(added.backend, "file");
    assert_eq!(added.saved.config_path, paths.config_file());
    assert!(config_text(&paths).contains("kind = \"imapsmtp\""));
    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 1);
    let secrets = FileSecretStore::new(paths.secrets_file());
    let stored = |service| {
        let found = secrets
            .get_password(&password_key("me@example.com", service))
            .unwrap();
        found.map(|p| p.expose().to_string())
    };
    assert_eq!(stored(None).as_deref(), Some("shared-pw"));
    assert_eq!(stored(Some("smtp")).as_deref(), Some("smtp-pw"));
}

/// Second review, must fix 9: a failed password leaves no account behind, in config or in
/// the store, so the same command can simply be run again.
#[tokio::test]
async fn a_password_that_cannot_be_stored_leaves_no_account_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon) = daemon(&tmp).await;

    let new = account("work", "me@example.com");
    let error = add_with_a_password_that_cannot_be_stored(&paths, &daemon, new).await;

    assert_eq!(
        config_text(&paths),
        FILE_BACKEND,
        "the entry was taken back"
    );
    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 0);
    assert!(
        !error
            .hint
            .as_deref()
            .unwrap_or("")
            .contains("account remove"),
        "nothing is left to remove: {error:?}"
    );
}

/// Second review, must fix 2: names are not unique in the store. Taking back a new "work"
/// leaves an older, removed "work" and its mail alone, and so does re-adding its address.
#[tokio::test]
async fn taking_an_account_back_never_touches_rows_that_were_there_before() {
    for new_address in ["new@example.com", "old@example.com"] {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, daemon) = daemon(&tmp).await;
        removed_account_with_mail(&paths, "work", "old@example.com");

        let new = account("work", new_address);
        add_with_a_password_that_cannot_be_stored(&paths, &daemon, new).await;

        assert_eq!(
            count(&paths, "SELECT count(*) FROM messages"),
            1,
            "{new_address}"
        );
        assert_eq!(
            count(&paths, "SELECT count(*) FROM accounts"),
            1,
            "only the old row is left: {new_address}"
        );
    }
}

#[tokio::test]
async fn a_duplicate_name_is_refused_before_anything_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon) = daemon(&tmp).await;
    let first = account("work", "me@example.com");
    add_imap_account(&daemon, first, Secret::new("pw"), None)
        .await
        .unwrap();
    let before = config_text(&paths);

    let second = account("work", "other@example.com");
    let refused = add_imap_account(&daemon, second, Secret::new("pw"), None).await;

    assert!(refused.is_err());
    assert_eq!(config_text(&paths), before);
    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 1);
}

/// When the half-added account cannot be removed either, the person is told the exact command.
#[test]
fn a_rollback_that_fails_names_the_command_to_run() {
    let stopped = OpError::internal("the password could not be stored");
    let cleanup = Err(OpError::internal("config.toml could not be written"));
    let shown = not_added(stopped.clone(), cleanup, "work");
    let hint = shown.hint.as_deref().unwrap();
    assert!(hint.contains("`rail account remove work`"), "{hint}");
    assert!(hint.contains("config.toml could not be written"), "{hint}");
    assert_eq!(shown.message, stopped.message);
    assert_eq!(not_added(stopped.clone(), Ok(()), "work"), stopped);
}

#[test]
fn take_back_is_fine_when_the_entry_is_already_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), FILE_BACKEND).unwrap();
    let saved = save(&paths, &account("work", "me@example.com")).unwrap();
    take_back(&saved).unwrap();
    take_back(&saved).unwrap();
    assert_eq!(config_text(&paths), FILE_BACKEND);
    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 0);
}

/// An address can still have passwords from an earlier account: one that was removed while
/// the secret store could not be reached, say. A new add must not leave them in charge. The
/// old `imap` entry would win over the password just typed, and the old `smtp` entry would
/// be sent to whatever SMTP server the new account names.
#[tokio::test]
async fn an_add_replaces_passwords_left_over_for_the_address() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon) = daemon(&tmp).await;
    let secrets = FileSecretStore::new(paths.secrets_file());
    for service in ["imap", "smtp"] {
        let key = password_key("me@example.com", Some(service));
        secrets.set_password(&key, &Secret::new("stale")).unwrap();
    }
    let stored = |service| {
        let found = secrets
            .get_password(&password_key("me@example.com", service))
            .unwrap();
        found.map(|p| p.expose().to_string())
    };

    let shared_only = account("work", "me@example.com");
    add_imap_account(&daemon, shared_only, Secret::new("typed"), None)
        .await
        .unwrap();

    assert_eq!(stored(None).as_deref(), Some("typed"));
    assert_eq!(
        stored(Some("imap")),
        None,
        "the stale IMAP password is gone"
    );
    assert_eq!(
        stored(Some("smtp")),
        None,
        "the stale SMTP password is gone"
    );
}

#[tokio::test]
async fn an_add_with_an_smtp_password_replaces_a_left_over_one() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon) = daemon(&tmp).await;
    let secrets = FileSecretStore::new(paths.secrets_file());
    let smtp = password_key("me@example.com", Some("smtp"));
    secrets.set_password(&smtp, &Secret::new("stale")).unwrap();

    let both = account("work", "me@example.com");
    add_imap_account(
        &daemon,
        both,
        Secret::new("typed"),
        Some(Secret::new("typed-smtp")),
    )
    .await
    .unwrap();

    let found = secrets.get_password(&smtp).unwrap();
    assert_eq!(found.as_ref().map(|p| p.expose()), Some("typed-smtp"));
}

/// The passwords each provider was built with, IMAP's then SMTP's, in the order the daemon
/// built them.
type Built = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

/// A provider factory that does what the real one does with passwords: read them when the
/// provider is built, and refuse to build one without an IMAP password. `built` gets the
/// passwords of each provider built.
fn factory_reading_passwords(built: Built) -> crate::sync::ProviderFactory {
    Arc::new(move |request| {
        let store = crate::auth::open_secret_store(&request.config, &request.paths, &request.ids);
        let passwords =
            crate::auth::AccountPasswords::read(store.as_ref(), &request.account.address)?;
        let exposed = |p: Option<&Secret<String>>| p.map(|p| p.expose().to_string());
        let Some(imap) = exposed(passwords.for_imap()) else {
            return Err(OpError::internal("no IMAP password"));
        };
        built
            .lock()
            .unwrap()
            .push((imap, exposed(passwords.for_smtp())));
        let mock = crate::provider::mock::MockProvider::new();
        Ok(Arc::new(mock) as Arc<dyn crate::provider::Provider>)
    })
}

/// `daemon`, also handing back the passwords each provider was built with.
async fn daemon_recording_passwords(tmp: &tempfile::TempDir) -> (Paths, Connector, Built) {
    let paths = Paths::all_in(tmp.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), FILE_BACKEND).unwrap();
    let built = Built::default();
    let factory = factory_reading_passwords(built.clone());
    let (ctx, _) = daemon_context(&paths);
    let _daemon = start_daemon(ctx.with_provider_factory(factory), ServeConfig::default()).await;
    let connector = Connector::new(paths.clone(), Arc::new(|| Ok(())));
    (paths, connector, built)
}

async fn until_a_provider_is_built(built: &Built) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while built.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the account's provider was built");
}

/// No provider is ever built for the new account with anything but the passwords typed: not
/// with the shared password standing in for the SMTP one that is about to be stored (it
/// would go to the SMTP server, which may be another company's relay), and not with entries
/// left over for the address.
#[tokio::test]
async fn every_provider_built_for_a_new_account_holds_the_passwords_typed() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon, built) = daemon_recording_passwords(&tmp).await;
    let secrets = FileSecretStore::new(paths.secrets_file());
    for service in [None, Some("imap"), Some("smtp")] {
        let key = password_key("me@example.com", service);
        secrets.set_password(&key, &Secret::new("stale")).unwrap();
    }

    let new = account("work", "me@example.com");
    add_imap_account(
        &daemon,
        new,
        Secret::new("typed"),
        Some(Secret::new("typed-smtp")),
    )
    .await
    .unwrap();
    until_a_provider_is_built(&built).await;

    let expected = ("typed".to_string(), Some("typed-smtp".to_string()));
    let built = built.lock().unwrap().clone();
    assert!(built.iter().all(|b| *b == expected), "{built:?}");
}

/// A secret store that cannot be reached stops the add before anything is written: the old
/// entries could not be cleared, and the new account must not start with them.
#[tokio::test]
async fn an_unreachable_secret_store_stops_the_add_before_the_account_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, daemon) = daemon(&tmp).await;
    break_the_secret_store(&paths);

    let new = account("work", "me@example.com");
    let refused = add_imap_account(&daemon, new, Secret::new("pw"), None).await;

    assert_eq!(refused.unwrap_err().code, crate::ops::ErrorCode::Secrets);
    assert_eq!(config_text(&paths), FILE_BACKEND);
    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 0);
}

/// Brief 2, F8: the config entry is written before the store row. If the row cannot be
/// written (a full or busy database), the entry must not stay behind without a password,
/// where nothing would ever take it back.
#[test]
fn a_store_row_that_cannot_be_written_takes_the_config_entry_back() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    let before = format!("# mine\n{FILE_BACKEND}");
    std::fs::write(paths.config_file(), &before).unwrap();
    Store::open(&paths.db_file())
        .unwrap()
        .conn()
        .execute_batch(
            "CREATE TRIGGER no_room BEFORE INSERT ON accounts
             BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;",
        )
        .unwrap();

    let refused = save(&paths, &account("work", "me@example.com"));

    assert_eq!(refused.unwrap_err().code, crate::ops::ErrorCode::Store);
    assert_eq!(config_text(&paths), before);
}

/// A daemon context with no server around it, for a test that runs the reconcile itself.
fn context(paths: &Paths, factory: crate::sync::ProviderFactory) -> Arc<DaemonContext> {
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), FILE_BACKEND).unwrap();
    Arc::new(daemon_context(paths).0.with_provider_factory(factory))
}

/// Issue #299, first shape. A reconcile reads `config.toml` while the new account is in it,
/// is held up on an earlier account, and gets to the new one after it was taken back: it
/// must not write the account's store row again.
#[tokio::test]
async fn a_reconcile_that_read_config_before_the_take_back_leaves_no_row_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (factory, mut first_provider_asked, go_on) = factory_held_on_the_first_account();
    let ctx = context(&paths, factory);
    save(&paths, &account("first", "first@example.com")).unwrap();
    let saved = save(&paths, &account("work", "new@example.com")).unwrap();

    let body = async {
        let reconciling = ctx.clone();
        let reconcile = tokio::spawn(async move { reconciling.sync.reconcile(&reconciling).await });
        first_provider_asked.recv().await.unwrap();
        take_back(&saved).unwrap();
        go_on.send(()).unwrap();
        reconcile.await.unwrap();
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), body)
        .await
        .expect("the reconcile finished");

    assert_eq!(
        count(&paths, "SELECT count(*) FROM accounts"),
        1,
        "only the first account's row is left"
    );
    ctx.sync.shutdown(std::time::Duration::from_secs(5)).await;
}

/// Issue #299, second shape. Re-adding the address of a removed account reuses its row,
/// mail and all. While the new account has no password no provider can be built for it, so
/// no engine syncs that mail against the new server, and taking the account back leaves it.
#[tokio::test]
async fn a_reused_row_keeps_its_mail_while_the_new_account_has_no_password() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let built = Built::default();
    let ctx = context(&paths, factory_reading_passwords(built.clone()));
    removed_account_with_mail(&paths, "work", "old@example.com");
    let saved = save(&paths, &account("work", "old@example.com")).unwrap();
    break_the_secret_store(&paths);

    ctx.sync.reconcile(&ctx).await;
    let status = ctx.sync.status(Some("work")).await.unwrap();
    take_back(&saved).unwrap();
    ctx.sync.reconcile(&ctx).await;

    assert!(built.lock().unwrap().is_empty(), "no provider was built");
    assert_eq!(
        status[0].phase,
        crate::ops::SyncPhase::Stopped,
        "{status:?}"
    );
    assert_eq!(count(&paths, "SELECT count(*) FROM messages"), 1);
    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 1);
    ctx.sync.shutdown(std::time::Duration::from_secs(5)).await;
}

/// A reconcile held on the account named "first" until `go_on` is sent to: `reached` hears
/// when it got there. No provider is ever built.
type Held = (
    crate::sync::ProviderFactory,
    tokio::sync::mpsc::UnboundedReceiver<()>,
    std::sync::mpsc::Sender<()>,
);

fn factory_held_on_the_first_account() -> Held {
    let (reached, first_provider_asked) = tokio::sync::mpsc::unbounded_channel();
    let (go_on, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let factory: crate::sync::ProviderFactory = Arc::new(move |request| {
        if request.account.name == "first" {
            let _ = reached.send(());
            let _ = held.lock().unwrap().recv();
        }
        Err(OpError::internal("no provider in this test"))
    });
    (factory, first_provider_asked, go_on)
}

/// Review round 1, F2. The reconcile's second look at `config.toml` fails (the file is being
/// edited and does not parse) after the account's row went: not knowing whether the account
/// is still wanted is no reason to bring the row back.
#[tokio::test]
async fn a_config_that_cannot_be_read_again_brings_no_deleted_row_back() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (factory, mut first_provider_asked, go_on) = factory_held_on_the_first_account();
    let ctx = context(&paths, factory);
    save(&paths, &account("first", "first@example.com")).unwrap();
    let saved = save(&paths, &account("work", "new@example.com")).unwrap();

    let body = async {
        let reconciling = ctx.clone();
        let reconcile = tokio::spawn(async move { reconciling.sync.reconcile(&reconciling).await });
        first_provider_asked.recv().await.unwrap();
        let row = saved.created_row.expect("the add inserted the row");
        assert!(
            Store::open(&paths.db_file())
                .unwrap()
                .remove_new_account(row)
                .unwrap()
        );
        std::fs::write(paths.config_file(), "[general\nhalf an edit").unwrap();
        go_on.send(()).unwrap();
        reconcile.await.unwrap();
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), body)
        .await
        .expect("the reconcile finished");

    assert_eq!(
        count(&paths, "SELECT count(*) FROM accounts"),
        1,
        "only the first account's row is left"
    );
    ctx.sync.shutdown(std::time::Duration::from_secs(5)).await;
}

/// Puts a directory's permissions back when the test ends, so the temp dir can be removed.
#[cfg(unix)]
struct ReadOnlyDir(std::path::PathBuf);

#[cfg(unix)]
impl ReadOnlyDir {
    /// Make `dir` read-only. `None` when this process can write to it anyway (root).
    fn new(dir: &std::path::Path) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let guard = Self(dir.to_path_buf());
        let probe = dir.join("probe");
        if std::fs::write(&probe, "").is_ok() {
            std::fs::remove_file(probe).unwrap();
            return None;
        }
        Some(guard)
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

/// Review round 1, F1. A `config.toml` kept by Nix or a dotfile manager sits in a directory
/// the daemon cannot write. Sync only ever read the config: the account still gets its store
/// row and its provider.
#[cfg(unix)]
#[tokio::test]
async fn a_config_directory_that_cannot_be_written_still_syncs_its_account() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory: crate::sync::ProviderFactory = Arc::new({
        let asked = asked.clone();
        move |_| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mock = crate::provider::mock::MockProvider::new();
            Ok(Arc::new(mock) as Arc<dyn crate::provider::Provider>)
        }
    });
    let ctx = context(&paths, factory);
    let path = paths.config_file();
    let text =
        config::append_account(FILE_BACKEND, &path, &account("work", "me@example.com")).unwrap();
    std::fs::write(&path, text).unwrap();
    let Some(_read_only) = ReadOnlyDir::new(&paths.config_dir) else {
        return;
    };

    tokio::time::timeout(std::time::Duration::from_secs(30), ctx.sync.reconcile(&ctx))
        .await
        .expect("the reconcile finished");
    let status = ctx.sync.status(Some("work")).await.unwrap();
    ctx.sync.shutdown(std::time::Duration::from_secs(5)).await;

    assert_eq!(count(&paths, "SELECT count(*) FROM accounts"), 1);
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_ne!(
        status[0].phase,
        crate::ops::SyncPhase::Stopped,
        "{status:?}"
    );
}
