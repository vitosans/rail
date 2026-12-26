//! A password that changes restarts the account's engine: the provider is built with the
//! passwords of the moment, and one left running would go on using the old ones.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::daemon::DaemonContext;
use crate::paths::Paths;
use crate::provider::Provider;
use crate::provider::mock::MockProvider;
use crate::test_support::daemon_context;

const IMAP: &str = "[general]\nsecrets = \"file\"\npoll_interval = \"5s\"\n\n[[accounts]]\nname = \"mail\"\nkind = \"imapsmtp\"\naddress = \"me@example.com\"\nimap_host = \"127.0.0.1\"\nimap_port = 9\nsmtp_host = \"127.0.0.1\"\nsmtp_port = 9\n";

/// A daemon context whose provider factory counts how many providers it built.
fn counting_context(tmp: &tempfile::TempDir) -> (Arc<DaemonContext>, Arc<AtomicUsize>) {
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), IMAP).unwrap();
    let built = Arc::new(AtomicUsize::new(0));
    let count = built.clone();
    let factory: crate::sync::ProviderFactory = Arc::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(MockProvider::new()) as Arc<dyn Provider>)
    });
    let (ctx, _) = daemon_context(&paths);
    (Arc::new(ctx.with_provider_factory(factory)), built)
}

async fn until_built(built: &AtomicUsize, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while built.load(Ordering::SeqCst) < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("provider number {count} was never built"));
}

#[tokio::test]
async fn a_changed_password_rebuilds_the_accounts_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, built) = counting_context(&tmp);
    ctx.sync.reconcile(&ctx).await;
    until_built(&built, 1).await;

    ctx.sync.reconcile(&ctx).await;
    assert_eq!(built.load(Ordering::SeqCst), 1, "nothing changed");

    ctx.sync.password_changed(&ctx, "ME@example.com").await;
    until_built(&built, 2).await;

    ctx.sync
        .password_changed(&ctx, "someone-else@example.com")
        .await;
    assert_eq!(
        built.load(Ordering::SeqCst),
        2,
        "another account's password"
    );
    ctx.sync.shutdown(Duration::from_secs(5)).await;
}
