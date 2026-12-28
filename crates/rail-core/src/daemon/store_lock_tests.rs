//! One daemon per data directory (#343): the lock beside `rail.db`, the refusal a second daemon
//! and its client give, and the hand-over when an older daemon is replaced.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use super::connect::{BUILD, Connector, SpawnFn};
use super::store_lock::store_in_use;
use super::{ServeConfig, Server};
use crate::error::ErrorClass;
use crate::ops::{ErrorCode, OpError};
use crate::paths::Paths;
use crate::test_support::{daemon_context, start_daemon};

/// Long enough for any step here; a test that waits this long has hung.
const LIMIT: Duration = Duration::from_secs(20);

/// `paths` with another runtime directory: the same mail store reached through another socket.
fn other_runtime(paths: &Paths, tmp: &tempfile::TempDir) -> Paths {
    Paths {
        runtime_dir: tmp.path().join("run2"),
        ..paths.clone()
    }
}

fn assert_names_the_holder(error: &OpError, holder: &Paths) {
    assert_eq!(error.code, ErrorCode::Daemon);
    assert_eq!(error.class, ErrorClass::Permanent);
    assert_eq!(
        error.message,
        "another Rail daemon is using this mail store"
    );
    let detail = error.detail.as_ref().expect("the holder is known").get();
    let runtime = holder.runtime_dir.display().to_string();
    assert!(detail.contains(&runtime), "{detail}");
    let hint = error.hint.as_deref().expect("a hint");
    assert!(hint.contains("RAIL_RUNTIME_DIR"), "{hint}");
    assert!(!hint.contains(&runtime), "the path is outside text: {hint}");
}

#[tokio::test]
async fn a_second_daemon_over_the_same_data_directory_refuses_to_start() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let first = Paths::all_in(tmp.path());
    let second = other_runtime(&first, &tmp);
    let (ctx, _) = daemon_context(&first);
    let _running = start_daemon(ctx, ServeConfig::default()).await;

    // Act
    let (ctx, _) = daemon_context(&second);
    let refused = tokio::time::timeout(LIMIT, Server::bind(ctx, ServeConfig::default()))
        .await
        .expect("the refusal is bounded");

    // Assert
    let error = refused.err().expect("the second daemon must refuse");
    assert_names_the_holder(&error, &first);
    assert!(
        !second.socket_file().exists(),
        "a refused daemon binds no socket"
    );

    // Its client says the same at once, and spawns no daemon that would have to refuse.
    let (connector, spawned) = crate::test_support::in_process_connector(&second);
    let outcome = tokio::time::timeout(LIMIT, connector.connect())
        .await
        .expect("bounded");
    assert_names_the_holder(&outcome.err().expect("refused"), &first);
    assert_eq!(spawned.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_lock_is_private_names_the_runtime_directory_and_goes_with_the_daemon() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let first = Paths::all_in(tmp.path());
    let second = other_runtime(&first, &tmp);
    assert!(store_in_use(&second).is_none(), "no lock file yet");
    let (ctx, _) = daemon_context(&first);
    let running = start_daemon(ctx, ServeConfig::default()).await;

    // Act
    let lock = first.store_lock_file();
    let mode = std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777;
    let content = std::fs::read_to_string(&lock).unwrap();
    let seen_by_another = store_in_use(&second);
    let seen_by_its_own_client = store_in_use(&first);

    // Assert
    assert_eq!(lock.parent(), first.db_file().parent(), "beside rail.db");
    assert_eq!(mode, 0o600);
    let expected = format!("{}\n{}\n", first.runtime_dir.display(), std::process::id());
    assert_eq!(content, expected, "the runtime directory, then the pid");
    assert_names_the_holder(&seen_by_another.expect("held"), &first);
    assert!(
        seen_by_its_own_client.is_none(),
        "a client's own daemon is not another daemon"
    );

    // Once the daemon has stopped, the store is free for a daemon on any runtime directory.
    let (connector, _) = crate::test_support::in_process_connector(&first);
    let client = connector.connect_existing().await.unwrap().unwrap();
    connector.stop(client).await.unwrap();
    tokio::time::timeout(LIMIT, running)
        .await
        .expect("stopped")
        .unwrap()
        .unwrap();
    assert!(store_in_use(&second).is_none());
    let (ctx, _) = daemon_context(&second);
    assert!(Server::bind(ctx, ServeConfig::default()).await.is_ok());
}

#[tokio::test]
async fn a_holder_that_left_no_runtime_directory_is_still_refused() {
    // Arrange: the lock held over an empty file, as between taking it and writing into it.
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let held = std::fs::File::create(paths.store_lock_file()).unwrap();
    fs4::FileExt::try_lock(&held).unwrap();

    // Act
    let error = store_in_use(&paths).expect("held");

    // Assert
    assert_eq!(
        error.message,
        "another Rail daemon is using this mail store"
    );
    assert!(error.detail.is_none());
    assert!(error.hint.is_some());
}

/// Two clients that look at a free store in the same instant: neither takes the other's look
/// for a daemon.
#[tokio::test]
async fn a_look_at_a_free_store_does_not_collide_with_another_look() {
    // Arrange: a free store with a line a killed daemon left, and another client's look held.
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    std::fs::write(paths.store_lock_file(), "/gone/run\n").unwrap();
    let other_look = std::fs::File::open(paths.store_lock_file()).unwrap();
    fs4::FileExt::try_lock_shared(&other_look).unwrap();

    // Act
    let seen = store_in_use(&paths);

    // Assert
    assert!(seen.is_none(), "{seen:?}");
}

/// A lock file held by something else, with `content` in it: a daemon this test does not run.
fn held_store(paths: &Paths, content: &str) -> std::fs::File {
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    std::fs::write(paths.store_lock_file(), content).unwrap();
    let held = std::fs::File::open(paths.store_lock_file()).unwrap();
    fs4::FileExt::try_lock(&held).unwrap();
    held
}

/// A daemon that outlived its runtime directory (a logout removed `/run/user/UID`, the process
/// stayed): the line names the client's own directory, nothing answers there, and the daemon
/// the client starts must refuse. The client says which process to stop, not only the time.
#[tokio::test]
async fn a_leftover_daemon_in_the_clients_own_runtime_directory_is_named_at_the_timeout() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let _held = held_store(&paths, &format!("{}\n4242\n", paths.runtime_dir.display()));
    let spawn: SpawnFn = Arc::new(|| Ok(()));
    let connector =
        Connector::new(paths.clone(), spawn).with_start_timeout(Duration::from_millis(400));

    // Act
    let before_spawn = store_in_use(&paths);
    let outcome = tokio::time::timeout(LIMIT, connector.connect())
        .await
        .expect("bounded");

    // Assert
    assert!(before_spawn.is_none(), "it may be this client's own daemon");
    let error = outcome.err().expect("refused");
    assert_eq!(error.class, ErrorClass::Permanent);
    assert_eq!(
        error.message,
        "another Rail daemon is using this mail store"
    );
    let detail = error.detail.as_ref().expect("the pid is known").get();
    assert!(detail.contains("process id is 4242"), "{detail}");
    let hint = error.hint.as_deref().expect("a hint");
    assert!(hint.contains("`rail daemon run`"), "{hint}");
    assert!(!hint.contains("4242"), "the pid is outside text: {hint}");
}

#[tokio::test]
async fn a_pid_is_shown_only_when_it_is_a_few_digits() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());

    for (second_line, shown) in [
        ("4242", true),
        ("42 rm -rf", false),
        ("99999999999999999999", false),
        ("", false),
    ] {
        let held = held_store(&paths, &format!("/elsewhere/run\n{second_line}\n"));

        // Act
        let error = store_in_use(&paths).expect("held");
        drop(held);

        // Assert
        let detail = error.detail.as_ref().expect("a holder").get();
        assert!(detail.contains("/elsewhere/run"), "{detail}");
        assert_eq!(detail.contains("process id"), shown, "{detail}");
    }
}

/// A daemon that loses the race for the store after its client looked: the client's start
/// timeout names the store, not only the time.
#[tokio::test]
async fn a_start_that_times_out_over_a_held_store_says_so() {
    // Arrange: the store is taken by the "spawn" itself, after the client's first look.
    let tmp = tempfile::tempdir().unwrap();
    let first = Paths::all_in(tmp.path());
    let second = other_runtime(&first, &tmp);
    let holder = first.clone();
    let spawn: SpawnFn = Arc::new(move || {
        let (ctx, _) = daemon_context(&holder);
        tokio::spawn(async move {
            let server = Server::bind(ctx, ServeConfig::default()).await.unwrap();
            server.run().await
        });
        Ok(())
    });
    let connector = Connector::new(second, spawn).with_start_timeout(Duration::from_millis(400));

    // Act
    let outcome = tokio::time::timeout(LIMIT, connector.connect())
        .await
        .expect("bounded");

    // Assert
    assert_names_the_holder(&outcome.err().expect("refused"), &first);
}

/// Replacing a daemon of an earlier build on the same runtime directory: the old one lets go
/// of the store lock and `daemon.lock` before its successor takes them.
#[tokio::test]
async fn an_older_daemon_releases_the_store_before_its_successor_takes_it() {
    // Arrange: a real daemon of this build, and a client one build later.
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (ctx, _) = daemon_context(&paths);
    let old = start_daemon(ctx, ServeConfig::default()).await;
    let newer = BUILD + 1;
    let for_spawn = paths.clone();
    let (bound_tx, mut bound) = tokio::sync::mpsc::unbounded_channel();
    let spawn: SpawnFn = Arc::new(move || {
        let (ctx, _) = daemon_context(&for_spawn);
        let config = ServeConfig {
            build: newer,
            ..ServeConfig::default()
        };
        let bound_tx = bound_tx.clone();
        tokio::spawn(async move {
            match Server::bind(ctx, config).await {
                Ok(server) => {
                    let _ = bound_tx.send(None);
                    let _ = server.run().await;
                }
                Err(error) => {
                    let _ = bound_tx.send(Some(error));
                }
            }
        });
        Ok(())
    });
    let connector = Connector::new(paths.clone(), spawn).with_build(newer);

    // Act
    let client = tokio::time::timeout(LIMIT, connector.connect())
        .await
        .expect("bounded")
        .expect("the successor starts");

    // Assert
    assert_eq!(client.daemon().build, Some(newer));
    assert!(
        bound.recv().await.unwrap().is_none(),
        "both locks were free"
    );
    tokio::time::timeout(LIMIT, old)
        .await
        .expect("the old daemon stopped")
        .unwrap()
        .unwrap();
    let content = std::fs::read_to_string(paths.store_lock_file()).unwrap();
    assert_eq!(content.lines().next(), paths.runtime_dir.to_str());
}
