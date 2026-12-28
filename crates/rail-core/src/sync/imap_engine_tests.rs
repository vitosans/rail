//! Tests for ImapSmtpProvider integration with the Sync Engine.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

use super::engine::{Engine, EngineParts};
use super::status::StatusBoard;
use super::writer::{WriterHandle, WriterTask, spawn_writer};
use crate::config::{AccountConfig, AccountKind, DAY_SECS, SyncSettings};
use crate::ops::{AccountSyncStatus, Secret};
use crate::provider::imap_smtp::ImapSmtpProvider;
use crate::store::Store;
use crate::test_support::sample_account;

const ADDRESS: &str = "test@example.com";
const NOW: i64 = 20_000 * DAY_SECS;

struct Harness {
    _tmp: tempfile::TempDir,
    db: PathBuf,
    writer: WriterHandle,
    _task: WriterTask,
    board: StatusBoard,
}

fn harness() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("rail.db");
    let store = Store::open(&db).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO accounts (name, kind, address) VALUES ('test', 'imapsmtp', ?1)",
            [ADDRESS],
        )
        .unwrap();
    let (writer, task) = spawn_writer(&db).unwrap();
    Harness {
        _tmp: tmp,
        db,
        writer,
        _task: task,
        board: StatusBoard::default(),
    }
}

fn imap_account() -> AccountConfig {
    AccountConfig {
        name: "test".to_string(),
        address: ADDRESS.to_string(),
        kind: AccountKind::ImapSmtp,
        ..sample_account()
    }
}

fn settings() -> SyncSettings {
    SyncSettings {
        history_days: 30,
        body_cache_days: 30,
        poll_interval: Duration::from_secs(5),
    }
}

#[tokio::test]
async fn test_imap_provider_initializes_with_sync_engine() {
    let h = harness();
    let account = imap_account();
    let id = Store::open_reader(&h.db)
        .unwrap()
        .account_id(ADDRESS)
        .unwrap()
        .unwrap();

    h.board
        .insert(AccountSyncStatus::new(&account.name, ADDRESS, account.kind));

    let provider = ImapSmtpProvider::new(
        "imap.example.com".into(),
        993,
        crate::config::model::TlsMode::Required,
        ADDRESS.into(),
        Secret::new("pass".to_string()),
        "smtp.example.com".into(),
        Some(465),
        crate::config::model::TlsMode::Required,
        Some(ADDRESS.into()),
        Some(Secret::new("pass".to_string())),
        Some("Sent".into()),
    );

    let engine = Engine::new(EngineParts {
        account,
        account_id: id,
        settings: settings(),
        provider: Arc::new(provider),
        writer: h.writer.clone(),
        reader: Store::open_reader(&h.db).unwrap(),
        board: h.board.clone(),
        wake: Arc::new(Notify::new()),
        outbox: Arc::new(Notify::new()),
        clock: Arc::new(|| NOW),
    });

    assert!(Arc::strong_count(&engine.wake_handle()) >= 1);
}

/// An IMAP server on this machine that greets every connection with `greeting`, refuses each
/// command with `refusal`, and keeps every command it was sent (without its tag).
async fn refusing_server(
    greeting: &'static str,
    refusal: &'static str,
) -> (u16, Arc<std::sync::Mutex<Vec<String>>>, Arc<AtomicUsize>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let connections = Arc::new(AtomicUsize::new(0));
    let (seen, counted) = (commands.clone(), connections.clone());
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let (read, mut write) = socket.into_split();
            if write.write_all(greeting.as_bytes()).await.is_err() {
                continue;
            }
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let (tag, command) = line.split_once(' ').unwrap_or((line.as_str(), ""));
                seen.lock().unwrap().push(command.to_string());
                let answer = format!("{tag} {refusal}\r\n");
                if write.write_all(answer.as_bytes()).await.is_err() {
                    break;
                }
            }
        }
    });
    (port, commands, connections)
}

/// An engine for a TLS-off account on `port`, polling again almost at once.
fn clear_text_engine(h: &Harness, port: u16) -> Engine {
    let account = imap_account();
    let id = (Store::open_reader(&h.db).unwrap().account_id(ADDRESS))
        .unwrap()
        .unwrap();
    h.board
        .insert(AccountSyncStatus::new(&account.name, ADDRESS, account.kind));
    let off = crate::config::model::TlsMode::Off;
    let password = || Secret::new("s3cr3t".to_string());
    let provider = ImapSmtpProvider::new(
        "127.0.0.1".into(),
        port,
        off,
        ADDRESS.into(),
        password(),
        "127.0.0.1".into(),
        Some(9),
        off,
        Some(ADDRESS.into()),
        Some(password()),
        Some("Sent".into()),
    );
    Engine::new(EngineParts {
        account,
        account_id: id,
        settings: SyncSettings {
            poll_interval: Duration::from_millis(10),
            ..settings()
        },
        provider: Arc::new(provider),
        writer: h.writer.clone(),
        reader: Store::open_reader(&h.db).unwrap(),
        board: h.board.clone(),
        wake: Arc::new(Notify::new()),
        outbox: Arc::new(Notify::new()),
        clock: Arc::new(|| NOW),
    })
}

async fn wait_for(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the condition held in time");
}

fn logins(commands: &std::sync::Mutex<Vec<String>>) -> usize {
    let commands = commands.lock().unwrap();
    commands.iter().filter(|c| c.starts_with("LOGIN")).count()
}

/// Issue #293: a server that refuses the login is sent the password once. The account then
/// needs a login and waits for one, as a Gmail or Microsoft 365 account does, whatever words
/// the server refused with; later polls do not connect at all.
#[tokio::test]
async fn a_refused_login_is_not_tried_again_on_later_polls() {
    for refusal in [
        "NO [AUTHENTICATIONFAILED] Authentication failed.",
        "NO [PRIVACYREQUIRED] Cleartext authentication disallowed.",
        "NO nope",
    ] {
        let h = harness();
        let (port, commands, connections) =
            refusing_server("* OK [CAPABILITY IMAP4rev1] ready\r\n", refusal).await;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let run = tokio::spawn(clear_text_engine(&h, port).run(stopped));

        let board = h.board.clone();
        wait_for(|| board.get(ADDRESS).is_some_and(|s| s.needs_auth)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;

        let status = board.get(ADDRESS).unwrap();
        assert_eq!(status.phase, crate::ops::SyncPhase::NeedsAuth, "{refusal}");
        assert_eq!(status.passes_completed, 1, "{refusal}");
        assert_eq!(logins(&commands), 1, "{refusal}");
        assert_eq!(connections.load(Ordering::SeqCst), 1, "{refusal}");
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .unwrap()
            .unwrap();
    }
}

/// Issues #293 and #294: `LOGINDISABLED` with TLS off fails for good with the advice to turn
/// TLS on, and the password is never sent. The account does not ask for a login, as a new
/// password would change nothing: it waits for its configuration to change, and later polls
/// do not connect at all.
#[tokio::test]
async fn logindisabled_pauses_the_account_after_one_connection_without_the_password() {
    let h = harness();
    let (port, commands, connections) = refusing_server(
        "* OK [CAPABILITY IMAP4rev1 STARTTLS LOGINDISABLED] ready\r\n",
        "NO nope",
    )
    .await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let run = tokio::spawn(clear_text_engine(&h, port).run(stopped));

    let board = h.board.clone();
    wait_for(|| board.get(ADDRESS).is_some_and(|s| s.passes_completed >= 1)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let status = board.get(ADDRESS).unwrap();
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .unwrap()
        .unwrap();

    assert!(status.paused() && !status.needs_auth, "{status:?}");
    assert_eq!(status.phase, crate::ops::SyncPhase::Idle);
    assert_eq!((status.passes_completed, status.next_attempt_at), (1, None));
    let error = status.last_error.expect("the pass failed");
    assert_eq!(
        error.message,
        crate::provider::imap_smtp::client::LOGIN_DISABLED
    );
    assert_eq!(error.code, crate::ops::NEEDS_CONFIG);
    assert_eq!(error.class, Some(crate::error::ErrorClass::Permanent));
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert_eq!(*commands.lock().unwrap(), Vec::<String>::new());
}

/// Review of #293: a server that cannot take the login just now (RFC 5530 `UNAVAILABLE`,
/// `INUSE`, `LIMIT`, `SERVERBUG`) has not refused the password. The account does not ask for
/// a login; the next poll tries again without anyone waking it.
#[tokio::test]
async fn a_temporary_refusal_of_login_is_tried_again_on_the_next_poll() {
    for refusal in [
        "NO [UNAVAILABLE] Temporary authentication failure.",
        "NO [INUSE] Mailbox is locked.",
        "NO [LIMIT] Too many connections.",
        "NO [SERVERBUG] Internal error.",
    ] {
        let h = harness();
        let (port, commands, _) =
            refusing_server("* OK [CAPABILITY IMAP4rev1] ready\r\n", refusal).await;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let run = tokio::spawn(clear_text_engine(&h, port).run(stopped));

        let board = h.board.clone();
        wait_for(|| {
            let status = board.get(ADDRESS);
            status.is_some_and(|s| s.passes_completed >= 2 || s.needs_auth)
        })
        .await;
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .unwrap()
            .unwrap();

        let status = board.get(ADDRESS).unwrap();
        assert!(!status.needs_auth, "{refusal}");
        let error = status.last_error.expect("the pass failed");
        assert_eq!(
            error.class,
            Some(crate::error::ErrorClass::Transient),
            "{refusal}"
        );
        assert!(logins(&commands) >= 2, "{refusal}");
    }
}
