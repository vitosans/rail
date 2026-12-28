//! A paused account waits for the user: `sync.now` makes no attempt for it, and what the user
//! changes (the configuration, a login) ends the pause.

use std::sync::Arc;
use std::time::Duration;

use super::tests::{context, until};
use crate::daemon::DaemonContext;
use crate::ops::Action;
use crate::provider::ProviderError;
use crate::provider::mock::{Call, MockProvider, envelope};
use crate::store::Store;
use crate::store::outbox::{NewAction, OutboxWrite};

/// Issue #294: an account whose configuration cannot work is not tried again by a poll or by
/// an explicit sync, which reports the pause at once; a changed `config.toml` tries it again.
#[tokio::test]
async fn a_configuration_pause_ignores_sync_now_and_ends_when_the_config_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new();
    mock.fail_next(Call::Folders, ProviderError::needs_config("fix the config"));
    let ctx = context(&tmp, &mock);
    ctx.sync.reconcile(&ctx).await;
    let paused = until(&ctx, |s| s.passes_completed == 1).await;
    assert!(paused.paused() && !paused.needs_auth, "{paused:?}");
    let calls = mock.calls().len();

    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(targets[0].pass, 1, "the pass a client waits for is over");
    assert_eq!(mock.calls().len(), calls, "no new attempt");

    let path = ctx.paths.config_file();
    let edited = std::fs::read_to_string(&path).unwrap().replace("5s", "6s");
    std::fs::write(&path, edited).unwrap();
    ctx.sync.reconcile(&ctx).await;
    let synced = until(&ctx, |s| s.last_success_at.is_some()).await;
    assert!(!synced.paused(), "{synced:?}");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// Issue #294: `rail sync <name>` straight after the user mended `config.toml` must not answer
/// from the paused engine of the old configuration. The daemon reads the file before it
/// answers, and the pass a client waits for is the first one of the engine that replaced it:
/// one attempt, whether or not the new configuration works.
#[tokio::test]
async fn sync_now_after_a_config_change_waits_for_the_new_engine() {
    for mended in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let mock = MockProvider::new();
        mock.fail_next(Call::Folders, ProviderError::needs_config("fix the config"));
        let ctx = context(&tmp, &mock);
        ctx.sync.reconcile(&ctx).await;
        until(&ctx, |s| s.passes_completed == 1).await;
        let calls = mock.calls().len();
        if !mended {
            mock.fail_next(Call::Folders, ProviderError::needs_config("still wrong"));
        }

        let path = ctx.paths.config_file();
        let edited = std::fs::read_to_string(&path).unwrap().replace("5s", "6s");
        std::fs::write(&path, edited).unwrap();
        let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();

        assert_eq!(targets[0].pass, 1, "the new engine's first pass");
        let old = ctx.sync.board().get("me@example.com").unwrap();
        assert_eq!(
            old.passes_completed, 0,
            "the old engine's pass is not the answer"
        );
        let done = until(&ctx, |s| s.passes_completed == 1).await;
        assert_eq!(done.last_pass_failed, !mended, "{done:?}");
        if !mended {
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(mock.calls().len(), calls + 1, "one attempt and no second");
            let again = ctx.sync.board().get("me@example.com").unwrap();
            assert_eq!(again.passes_completed, 1, "{again:?}");
        }
        ctx.sync.shutdown(Duration::from_secs(5)).await;
    }
}

/// Issue #294: an explicit sync of an account that needs a login says so and does not try the
/// stored password or token once more; a login does.
#[tokio::test]
async fn sync_now_makes_no_attempt_for_an_account_that_needs_a_login() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new();
    mock.fail_next(Call::Folders, ProviderError::NeedsAuth { detail: None });
    let ctx = context(&tmp, &mock);
    ctx.sync.reconcile(&ctx).await;
    until(&ctx, |s| s.needs_auth && s.passes_completed == 1).await;
    let calls = mock.calls().len();

    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(targets[0].pass, 1, "the pass a client waits for is over");
    assert_eq!(mock.calls().len(), calls, "no new attempt");

    ctx.sync.logged_in(&ctx, "me@example.com").await;
    until(&ctx, |s| s.last_success_at.is_some() && !s.needs_auth).await;
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// Issue #294: the hint for an IMAP/SMTP account names the password command as well.
#[test]
fn the_needs_a_login_hint_names_the_password_command_for_imap() {
    use crate::config::AccountKind::{Gmail, ImapSmtp};
    let hint = |kind| super::parts::needs_login(kind, "mail").hint.unwrap();
    assert_eq!(hint(Gmail), "log in again with `rail account login mail`");
    assert_eq!(
        hint(ImapSmtp),
        "log in again with `rail secrets password mail` or `rail account login mail`"
    );
}

/// An account that needs a login after one good pass (so the store has a thread), its
/// refused pass over, and the next `folders` call slowed so a new engine's first pass is
/// still in flight when the test looks.
async fn needing_a_login(tmp: &tempfile::TempDir, mock: &MockProvider) -> Arc<DaemonContext> {
    mock.seed(envelope("m1", "t1", crate::auth::unix_now() * 1000 - 1_000));
    let ctx = context(tmp, mock);
    ctx.sync.reconcile(&ctx).await;
    until(&ctx, |s| s.passes_completed == 1).await;
    mock.fail_next(Call::Folders, ProviderError::NeedsAuth { detail: None });
    ctx.sync.wake(&ctx, Some("work")).await.unwrap();
    until(&ctx, |s| s.needs_auth && s.passes_completed == 2).await;
    mock.with(|m| m.folders_delay = Duration::from_millis(300));
    ctx
}

/// Queue an action for the account's one thread, as a client does while it needs a login.
async fn queue_a_star(ctx: &DaemonContext) {
    let store = Store::open_reader(&ctx.paths.db_file()).unwrap();
    let thread = store
        .conn()
        .query_row("SELECT id FROM threads LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let new = NewAction {
        account_id: 1,
        action: Action::Star { on: true },
        threads: vec![thread],
        not_before: 0,
        client_token: "t".into(),
    };
    let writer = ctx.sync.writer(ctx).await.unwrap();
    writer.outbox(OutboxWrite::Enqueue(new)).await.unwrap();
}

fn stored_needs_auth(ctx: &DaemonContext) -> bool {
    let store = Store::open_reader(&ctx.paths.db_file()).unwrap();
    store.sync_state(1).unwrap().needs_auth
}

/// Issue #339: `rail secrets password <name> && rail sync <name>` must wait for the login the
/// new password makes, not report the pause the old one left. The flag is cleared (status and
/// store) before the new engine's first pass, and that pass is the one a client waits for.
#[tokio::test]
async fn a_changed_password_clears_needs_auth_before_the_new_login() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new();
    let ctx = needing_a_login(&tmp, &mock).await;

    ctx.sync.password_changed(&ctx, "me@example.com").await;

    let status = ctx.sync.board().get("me@example.com").unwrap();
    assert!(!status.needs_auth && !status.paused(), "{status:?}");
    assert_ne!(status.phase, crate::ops::SyncPhase::NeedsAuth);
    assert_eq!(status.passes_completed, 0, "the new login is in flight");
    assert!(!stored_needs_auth(&ctx), "the store forgot the pause too");
    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();
    assert_eq!(targets[0].pass, 1, "the new engine's first pass");
    let synced = until(&ctx, |s| s.last_success_at.is_some()).await;
    assert!(!synced.needs_auth, "{synced:?}");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// Issue #339: the same after a changed `config.toml`, which restarts the engine as well.
#[tokio::test]
async fn a_changed_config_clears_needs_auth_before_the_new_login() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new();
    let ctx = needing_a_login(&tmp, &mock).await;

    let path = ctx.paths.config_file();
    let edited = std::fs::read_to_string(&path).unwrap().replace("5s", "6s");
    std::fs::write(&path, edited).unwrap();
    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();

    let status = ctx.sync.board().get("me@example.com").unwrap();
    assert!(!status.needs_auth, "{status:?}");
    assert_eq!(status.passes_completed, 0, "the new login is in flight");
    assert_eq!(targets[0].pass, 1, "the new engine's first pass");
    assert!(!stored_needs_auth(&ctx), "the store forgot the pause too");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// Issue #339 with #294: a new password the server refuses as well is tried once. The sync
/// that follows the password waits for that one login and wakes no second attempt, and an
/// action queued while the account needed a login is not sent with it either.
#[tokio::test]
async fn a_new_password_that_is_refused_is_tried_once() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new();
    let ctx = needing_a_login(&tmp, &mock).await;
    queue_a_star(&ctx).await;
    let calls = mock.calls().len();
    mock.fail_next(Call::Folders, ProviderError::NeedsAuth { detail: None });

    ctx.sync.password_changed(&ctx, "me@example.com").await;
    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();

    assert_eq!(targets[0].pass, 1, "the new engine's first pass");
    let refused = until(&ctx, |s| s.passes_completed == 1).await;
    assert!(refused.needs_auth, "{refused:?}");
    assert!(stored_needs_auth(&ctx), "the pause is remembered again");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(mock.calls()[calls..], [Call::Folders], "one login only");
    let store = Store::open_reader(&ctx.paths.db_file()).unwrap();
    assert_eq!(store.outbox_depth(1).unwrap().pending, 1, "still queued");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}

/// Issue #339: a second restart before the new login's first pass has ended (the SMTP password
/// set right after the IMAP one) still makes one login: the sync that follows waits for the
/// newest engine's first pass and wakes no second attempt.
#[tokio::test]
async fn a_second_restart_before_the_first_pass_ends_makes_one_login() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = MockProvider::new();
    let ctx = needing_a_login(&tmp, &mock).await;
    let calls = mock.calls().len();
    mock.fail_next(Call::Folders, ProviderError::NeedsAuth { detail: None });

    ctx.sync.password_changed(&ctx, "me@example.com").await;
    ctx.sync.password_changed(&ctx, "me@example.com").await;
    let targets = ctx.sync.wake(&ctx, Some("work")).await.unwrap();

    assert_eq!(targets[0].pass, 1, "the newest engine's first pass");
    until(&ctx, |s| s.needs_auth && s.passes_completed == 1).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(mock.calls()[calls..], [Call::Folders], "one login only");
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}
