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
