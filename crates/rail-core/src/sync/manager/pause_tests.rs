//! A paused account waits for the user: `sync.now` makes no attempt for it, and what the user
//! changes (the configuration, a login) ends the pause.

use std::time::Duration;

use super::tests::{context, until};
use crate::provider::ProviderError;
use crate::provider::mock::{Call, MockProvider};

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
