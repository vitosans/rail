use std::sync::Arc;
use std::time::Duration;

use crate::config::lock::lock_config;
use crate::paths::Paths;
use crate::test_support::daemon_context;

/// Long enough for an unguarded write to finish many times over.
const SETTLE: Duration = Duration::from_millis(200);

#[tokio::test]
async fn a_config_write_waits_while_another_process_holds_the_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let ctx = Arc::new(daemon_context(&paths).0);
    let held = lock_config(&paths.config_file()).unwrap();
    let write = tokio::spawn({
        let ctx = ctx.clone();
        async move { ctx.write_locked(|_| Ok(())).await }
    });
    tokio::time::sleep(SETTLE).await;
    assert!(!write.is_finished(), "the write waits for the lock");
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), write)
        .await
        .expect("the write goes ahead once the lock is free")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn read_store_pools_readers_and_invalidates_when_db_is_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let store = crate::store::Store::open(&paths.db_file()).unwrap();
    drop(store);
    let ctx = daemon_context(&paths).0;
    assert_eq!(ctx.pooled_readers(), 0);

    let first = ctx.read_store(|s| Ok(s.schema_version()?)).await.unwrap();
    assert_eq!(first, crate::store::migrations::LATEST_VERSION);
    assert_eq!(ctx.pooled_readers(), 1);

    // Second sequential read reuses the single idle handle instead of growing the pool.
    let second = ctx.read_store(|s| Ok(s.schema_version()?)).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(ctx.pooled_readers(), 1);

    // Replacing the database file on disk invalidates the cached handle and reads the new DB.
    let replacement = tmp.path().join("fresh.db");
    let fresh = crate::store::Store::open(&replacement).unwrap();
    fresh
        .conn()
        .execute(
            "INSERT INTO accounts (name, kind, address) VALUES ('new', 'gmail', 'new@example.com')",
            [],
        )
        .unwrap();
    drop(fresh);
    std::fs::rename(&replacement, paths.db_file()).unwrap();

    let accounts = ctx.read_store(|s| Ok(s.list_accounts()?)).await.unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].address, "new@example.com");
}

/// Another daemon over the same data directory (a second runtime directory) can migrate the
/// store under this one; a pooled reader must not go on reading a schema this build does not
/// know.
#[tokio::test]
async fn read_store_refuses_a_pooled_reader_once_the_schema_version_changed() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let store = crate::store::Store::open(&paths.db_file()).unwrap();
    let ctx = daemon_context(&paths).0;
    ctx.read_store(|s| Ok(s.list_accounts()?)).await.unwrap();
    assert_eq!(ctx.pooled_readers(), 1);
    let newer = crate::store::migrations::LATEST_VERSION + 1;
    store
        .conn()
        .pragma_update(None, "user_version", newer)
        .unwrap();

    // Act
    let error = ctx
        .read_store(|s| Ok(s.list_accounts()?))
        .await
        .expect_err("the pooled reader is for another schema");

    // Assert
    assert_eq!(error.code, crate::ops::ErrorCode::Store);
    assert_eq!(ctx.pooled_readers(), 0, "the stale reader is not kept");
}
