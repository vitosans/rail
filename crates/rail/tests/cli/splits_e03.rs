//! Explicit release-artifact E03 qualification; absence selects endpoint-only coverage.
//! Build/source provenance is runner-owned. A matching SHA256 is not a release-profile proof.
//! Each profile is synthetic, File-backed, token-free, and owns a unique retained executable.
//! Provider calls fail at token lookup before HTTP. Plain cached bodies and disabled remote
//! images exclude the separate no-proxy image path. Zero trap traffic is not universal
//! egress proof.
//! UI proof: populated feature-off mail at 150x40 and 90x24, existing glyphs/styles/keys,
//! saved-search visibility in the wide layout, no split sidebar/setup, and only public quit.
//! No new view or control is introduced; existing small-size/icon snapshot gates remain separate.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rail_core::config::{self, SecretsBackend};
use rail_core::daemon::{Connector, DaemonClient, wait_for_daemon_exit};
use rail_core::ops::splits::{SplitFeatureState, SplitListRequest};
use rail_core::ops::{
    DaemonInfoRequest, DaemonStopRequest, OpError, SyncPhase, SyncStatusRequest, op,
};
use rail_core::paths::Paths;
use rail_core::provider::Relabel;
use rail_core::store::Store;
use rail_core::sync::batch::Batch;
use rustix::process::{Pid, getpgid, test_kill_process};
use wiremock::MockServer;

use super::super::process_capture::{KillsChild, finish_within};
use super::e01_terminal::{Terminal, feature_off_env};

const CONFIG: &str = r#"# E03 synthetic profile; retain this comment and literal quotes.
[general]
secrets = 'file'
rich_html = false
images = false
remote_images = false
remote_images_from = []

[keys]
"global.palette" = 'f3'

[[saved_searches]]
name = 'E03-saved-mail'
query = 'subject:subject-0'

[[accounts]]
name = 'reader'
kind = 'gmail'
address = 'reader@example.test'
client_id = 'synthetic'

[[accounts]]
name = 'other'
kind = 'gmail'
address = 'other@example.test'
client_id = 'synthetic'
"#;

pub(crate) struct ReleaseArtifact {
    directory: tempfile::TempDir,
    path: PathBuf,
    sha256: String,
}

impl ReleaseArtifact {
    pub(crate) async fn select() -> Option<Self> {
        if std::env::var_os("RAIL_E03_RELEASE_BINARY").is_none()
            && std::env::var_os("RAIL_E03_RELEASE_SHA256").is_none()
        {
            println!("E03 not selected; endpoint guard only");
            return None;
        }
        if cfg!(panic = "unwind") {
            Some(Self::retain_selected().await)
        } else {
            panic!("E03 requires an unwind-capable debug harness");
        }
    }

    async fn retain_selected() -> Self {
        let source = PathBuf::from(
            std::env::var_os("RAIL_E03_RELEASE_BINARY").expect("explicit E03 artifact"),
        );
        let guard = PathBuf::from(
            std::env::var_os("RAIL_ENDPOINT_TEST_BINARY").expect("explicit endpoint artifact"),
        );
        assert!(
            source.is_absolute() && guard.is_absolute(),
            "absolute artifact paths"
        );
        assert_eq!(
            source.canonicalize().unwrap(),
            guard.canonicalize().unwrap()
        );
        assert_eq!(
            std::env::var("RAIL_ENDPOINT_EXPECT_OVERRIDE").unwrap(),
            "disabled"
        );
        let expected =
            std::env::var("RAIL_E03_RELEASE_SHA256").expect("runner-bound release SHA256");
        assert!(expected.len() == 64 && expected.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let sha256 = expected.to_ascii_lowercase();
        let directory = private_dir();
        assert_eq!(Terminal::fingerprint(&directory, &source).await, sha256);
        let path = directory.path().canonicalize().unwrap().join("rail");
        std::fs::copy(&source, &path).expect("retain the explicitly qualified release artifact");
        assert_eq!(Terminal::fingerprint(&directory, &path).await, sha256);
        assert!(!path.to_str().unwrap().chars().any(char::is_whitespace));
        Self {
            directory,
            path,
            sha256,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) async fn run(&self, target: &MockServer, proxy: &MockServer) {
        assert_eq!(
            Terminal::fingerprint(&self.directory, &self.path).await,
            self.sha256
        );
        replacement_cleanup_probe(&self.path, &target.uri(), &proxy.uri()).await;
        assert_no_requests(target, proxy).await;
        feature_off(&self.path, &target.uri(), &proxy.uri()).await;
        assert_no_requests(target, proxy).await;
        assert_eq!(
            Terminal::fingerprint(&self.directory, &self.path).await,
            self.sha256
        );
        println!(
            "E03 release feature-off complete sha256={} endpoint_requests=0 proxy_requests=0",
            self.sha256
        );
    }
}

fn private_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("rail-e03-")
        .tempdir_in("/tmp")
        .unwrap()
}

async fn feature_off(binary: &Path, endpoint: &str, proxy: &str) {
    let dir = private_dir();
    let paths = seed(&dir);
    let cleanup = StopsReleaseDaemon::new(binary, &dir, endpoint, proxy);
    assert_profile(&paths);
    let before = mail(&paths);
    let mut daemon = start_daemon(&dir, binary, endpoint, proxy);
    let client = connect(&paths).await;
    let pid = owned_foreground(&client, &mut daemon, binary, &paths).await;
    wait_needs_auth(&client).await;
    assert_disabled(&client).await;
    smoke(&dir, binary, endpoint, proxy).await;
    assert_eq!(daemon.0.as_mut().unwrap().try_wait().unwrap(), None);
    let current = within(client.call::<op::DaemonInfoOp>(&DaemonInfoRequest {}))
        .await
        .unwrap();
    assert_eq!(current.pid, pid);
    assert_disabled(&client).await;
    stop_daemon(client, &mut daemon).await;
    assert_clean(binary, &paths);
    assert_profile(&paths);
    assert_eq!(
        mail(&paths),
        before,
        "stable cached mail, identities, flags and folder links"
    );
    cleanup.finish();
}

async fn replacement_cleanup_probe(binary: &Path, endpoint: &str, proxy: &str) {
    let dir = private_dir();
    let paths = seed(&dir);
    let cleanup = StopsReleaseDaemon::new(binary, &dir, endpoint, proxy);
    let cleanup_completed = Arc::clone(&cleanup.completed);
    assert_profile(&paths);
    let before = mail(&paths);
    let mut daemon = start_daemon(&dir, binary, endpoint, proxy);
    let client = connect(&paths).await;
    let original = owned_foreground(&client, &mut daemon, binary, &paths).await;
    wait_needs_auth(&client).await;
    stop_daemon(client, &mut daemon).await;
    assert_clean(binary, &paths);
    // The real UI now has no daemon; its normal connector must spawn the replacement.
    let mut terminal = Terminal::start_feature_off(&dir, endpoint, binary, proxy).await;
    observe_mail(&mut terminal).await;
    let (replacement_pid, pid) = replacement_identity(binary, &paths, original).await;
    // Exercise actual unwinding, without invoking the panic hook or an explicit daemon.stop.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _cleanup = cleanup;
        let _terminal = terminal; // Drop the active UI before its detached daemon guard.
        std::panic::resume_unwind(Box::new("E03 private daemon cleanup probe"));
    }));
    assert!(unwound.is_err());
    assert!(
        cleanup_completed.load(Ordering::SeqCst),
        "unwind cleanup completed its own checks"
    );
    wait_pid_gone(pid);
    assert_clean(binary, &paths);
    assert_profile(&paths);
    assert_eq!(
        mail(&paths),
        before,
        "cleanup preserves the synthetic mail fixture"
    );
    println!("E03 replacement cleanup qualified pid={}", replacement_pid);
}

async fn replacement_identity(binary: &Path, paths: &Paths, original: u32) -> (u32, Pid) {
    let replacement = connect(paths).await;
    let info = within(replacement.call::<op::DaemonInfoOp>(&DaemonInfoRequest {}))
        .await
        .unwrap();
    assert_ne!(
        info.pid, original,
        "the real UI started a replacement daemon"
    );
    assert_eq!(info.socket, paths.socket_file());
    let pid = Pid::from_raw(i32::try_from(info.pid).unwrap()).unwrap();
    assert_eq!(
        getpgid(Some(pid)).unwrap(),
        pid,
        "replacement owns its detached process group"
    );
    assert!(
        retained_candidates(binary, operation_deadline()).contains(&pid),
        "inventory sees the known replacement command"
    );
    wait_needs_auth(&replacement).await;
    assert_disabled(&replacement).await;
    drop(replacement);
    (info.pid, pid)
}

async fn owned_foreground(
    client: &DaemonClient,
    daemon: &mut KillsChild,
    binary: &Path,
    paths: &Paths,
) -> u32 {
    let info = within(client.call::<op::DaemonInfoOp>(&DaemonInfoRequest {}))
        .await
        .unwrap();
    assert_eq!(info.pid, daemon.0.as_ref().unwrap().id());
    assert_eq!(info.socket, paths.socket_file());
    assert!(daemon.0.as_mut().unwrap().try_wait().unwrap().is_none());
    let pid = Pid::from_raw(i32::try_from(info.pid).unwrap()).unwrap();
    assert!(
        retained_candidates(binary, operation_deadline()).contains(&pid),
        "inventory sees the directly owned foreground command"
    );
    info.pid
}

async fn smoke(dir: &tempfile::TempDir, binary: &Path, endpoint: &str, proxy: &str) {
    let mut terminal = Terminal::start_feature_off(dir, endpoint, binary, proxy).await;
    observe_mail(&mut terminal).await;
    // Only quit is sent: no reader, image, link, login, setup or mail mutation.
    terminal.finish().await;
}

async fn observe_mail(terminal: &mut Terminal) {
    for (width, height) in [(150, 40), (90, 24)] {
        terminal.resize(width, height);
        let frame = terminal
            .wait("E03 populated feature-off mail", |frame| {
                frame.contains("All inboxes")
                    && frame.contains("subject-")
                    && (width < 100 || frame.contains("E03-saved-mail"))
            })
            .await;
        assert!(!frame.contains("SPLITS") && !frame.contains("Unsorted"));
        assert!(!frame.contains("DATA AND ACCOUNTS"), "no automatic setup");
        terminal.capture(&format!("E03-release-feature-off-{width}x{height}"));
    }
}

async fn stop_daemon(client: DaemonClient, daemon: &mut KillsChild) {
    let stopped = within(client.call::<op::DaemonStop>(&DaemonStopRequest {})).await;
    assert!(
        stopped.is_ok()
            || stopped.is_err_and(|error| error.code == rail_core::ops::ErrorCode::Daemon)
    );
    drop(client);
    let child = daemon.0.take().unwrap();
    let output = tokio::task::spawn_blocking(move || finish_within(child, Duration::from_secs(10)))
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "owned foreground daemon exited normally"
    );
}

async fn assert_no_requests(target: &MockServer, proxy: &MockServer) {
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "no fixture endpoint requests"
    );
    assert!(
        proxy.received_requests().await.unwrap().is_empty(),
        "no proxy requests"
    );
}

// Installed before the UI; Terminal drops first on unwind. Public daemon.stop uses a
// canonical private-profile handshake and never auto-spawns. Process inventory is only
// residual evidence: it never authorizes a signal. Only an owned stop/ps Child can be killed.
// The active operation budget is 10s; an owned helper may need the existing additional 2s
// kill/reap bound after failure. No result after the active deadline counts as success.
struct StopsReleaseDaemon<'a> {
    binary: &'a Path,
    directory: &'a tempfile::TempDir,
    paths: Paths,
    endpoint: &'a str,
    proxy: &'a str,
    armed: bool,
    completed: Arc<AtomicBool>,
}

impl<'a> StopsReleaseDaemon<'a> {
    fn new(
        binary: &'a Path,
        directory: &'a tempfile::TempDir,
        endpoint: &'a str,
        proxy: &'a str,
    ) -> Self {
        let paths = Paths::all_in(directory.path());
        assert_clean(binary, &paths);
        Self {
            binary,
            directory,
            paths,
            endpoint,
            proxy,
            armed: true,
            completed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn finish(mut self) {
        assert_clean(self.binary, &self.paths);
        self.completed.store(true, Ordering::SeqCst);
        self.armed = false;
    }

    fn cleanup(&self) {
        let deadline = operation_deadline();
        loop {
            self.stop_private_daemon(deadline);
            let candidates = retained_candidates(self.binary, deadline);
            if candidates.is_empty() && !self.paths.socket_file().exists() {
                assert_clean_until(self.binary, &self.paths, deadline);
                return;
            }
            // A child may be starting before its private socket answers. Retry only the
            // same public stop command; never turn a discovered candidate into a kill target.
            std::thread::sleep(remaining(deadline).min(Duration::from_millis(20)));
        }
    }

    fn stop_private_daemon(&self, deadline: Instant) {
        remaining(deadline);
        let mut command = Command::new(self.binary);
        super::super::isolated_env(&mut command, self.directory);
        feature_off_env(&mut command, self.directory, self.endpoint, self.proxy);
        let mut running = KillsChild(Some(
            command
                .args(["daemon", "stop"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn the retained private-profile stop command"),
        ));
        let budget = remaining(deadline);
        let output = finish_within(running.0.take().unwrap(), budget);
        remaining(deadline);
        assert!(output.status.success(), "private daemon.stop succeeds");
    }
}

impl Drop for StopsReleaseDaemon<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let was_panicking = std::thread::panicking();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.cleanup()));
        if result.is_ok() {
            self.completed.store(true, Ordering::SeqCst);
        } else {
            eprintln!(
                "E03 cleanup failed for retained binary {} and private socket {}",
                self.binary.display(),
                self.paths.socket_file().display()
            );
            if !was_panicking {
                panic!("E03 cleanup did not complete");
            }
        }
    }
}

fn operation_deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn remaining(deadline: Instant) -> Duration {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .expect("E03 active cleanup deadline")
}

fn retained_candidates(binary: &Path, deadline: Instant) -> Vec<Pid> {
    remaining(deadline);
    let mut command = Command::new("/bin/ps");
    command.args(["-ww", "-x", "-o", "pid=,command="]);
    let mut running = KillsChild(Some(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("required local ps capability"),
    ));
    let budget = remaining(deadline);
    let output = finish_within(running.0.take().unwrap(), budget);
    remaining(deadline);
    assert!(output.status.success(), "local process inventory succeeds");
    let binary = binary.to_str().unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim_start().split_once(char::is_whitespace)?;
            let command = command.trim_start();
            let tail = command.strip_prefix(binary)?;
            if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                return None;
            }
            Pid::from_raw(pid.parse::<i32>().expect("candidate process PID"))
        })
        .collect()
}

fn wait_pid_gone(pid: Pid) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while test_kill_process(pid) != Err(rustix::io::Errno::SRCH) {
        assert!(
            Instant::now() < deadline,
            "replacement daemon PID is reaped"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_clean(binary: &Path, paths: &Paths) {
    assert_clean_until(binary, paths, operation_deadline());
}

fn assert_clean_until(binary: &Path, paths: &Paths, deadline: Instant) {
    wait_for_daemon_exit(&paths.daemon_lock_file(), remaining(deadline))
        .expect("private daemon lifetime lock is unheld");
    remaining(deadline);
    assert!(
        retained_candidates(binary, deadline).is_empty(),
        "no retained-command candidates remain"
    );
    assert!(
        !paths.socket_file().exists(),
        "private daemon socket is absent"
    );
    remaining(deadline);
}

fn seed(dir: &tempfile::TempDir) -> Paths {
    super::super::write_config(dir, CONFIG);
    let paths = Paths::all_in(dir.path());
    rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
    let mut store = Store::open(&paths.db_file()).unwrap();
    super::g1_fixture::seed(&store);
    for (account, messages) in [(1, vec![0, 2]), (2, vec![1])] {
        let batch = Batch {
            relabels: messages
                .into_iter()
                .map(|id| Relabel {
                    remote_id: format!("qa-remote-message-{id}"),
                    read: Some(false),
                    ..Relabel::default()
                })
                .collect(),
            ..Batch::new(account)
        };
        store.apply(&batch, 1_700_000_003).unwrap();
    }
    paths
}

fn assert_profile(paths: &Paths) {
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        CONFIG
    );
    let config = config::load(&paths.config_file()).unwrap();
    assert_eq!(config.general.secrets, SecretsBackend::File);
    assert!(!config.general.images && !config.general.remote_images);
    assert!(config.general.remote_images_from.is_empty() && !config.general.rich_html);
    assert!(config.onepassword.is_none());
    assert_eq!(config.split_inboxes, Default::default());
    assert_eq!(config.accounts.len(), 2);
    assert!(
        config
            .accounts
            .iter()
            .all(|account| account.client_secret.is_none()
                && account.client_id == "synthetic"
                && account.address.ends_with("@example.test"))
    );
    assert!(!paths.secrets_file().exists(), "no OAuth tokens created");
    assert!(
        !paths.data_dir.join("jev-keys").exists(),
        "no Jev credential work"
    );
    let store = Store::open_reader(&paths.db_file()).unwrap();
    for sql in [
        "SELECT COUNT(*) FROM drafts",
        "SELECT COUNT(*) FROM outbox",
        "SELECT COUNT(*) FROM attachments",
        concat!(
            "SELECT COUNT(*) FROM messages WHERE is_draft<>0 OR body_html IS NOT NULL ",
            "OR body_fetched_at IS NULL OR body_text LIKE '%http%'"
        ),
        concat!(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name GLOB 'split_*' ",
            "OR name GLOB 'rail_count_*' OR name='rail_split_schema'"
        ),
    ] {
        let count: i64 = store.conn().query_row(sql, [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0, "E03 credential-free, plain-text fixture: {sql}");
    }
}

fn mail(paths: &Paths) -> Vec<(String, Vec<Vec<String>>)> {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let transaction = store.conn().unchecked_transaction().unwrap();
    // Only sync_phase, needs_auth, last_error_code and last_error_at may change.
    [
        ("accounts", concat!(
            "SELECT id,name,kind,address,display_name,color,sync_cursor,last_sync_at,created_at,",
            "backfill_page_token,backfill_list_after_ms,backfill_list_before_ms,backfill_token_at,",
            "backfill_before,backfill_cursor,backfill_window,backfill_started_at FROM accounts"
        )),
        ("messages", "SELECT * FROM messages"),
        ("threads", "SELECT * FROM threads"),
        ("folders", "SELECT * FROM folders"),
        ("message_folders", "SELECT * FROM message_folders"),
        ("attachments", "SELECT * FROM attachments"),
    ].into_iter().map(|(table, sql)| {
        let mut statement = transaction.prepare(sql).unwrap();
        let mut rows = statement.query_map([], |row| {
            (0..row.as_ref().column_count())
                .map(|index| row.get_ref(index).map(|value| format!("{value:?}")))
                .collect::<Result<Vec<_>, _>>()
        }).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        rows.sort();
        (table.into(), rows)
    }).collect()
}

fn start_daemon(dir: &tempfile::TempDir, binary: &Path, endpoint: &str, proxy: &str) -> KillsChild {
    let mut command = Command::new(binary);
    super::super::rail_env(&mut command, dir);
    feature_off_env(&mut command, dir, endpoint, proxy);
    KillsChild(Some(
        command
            .args(["daemon", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ))
}

async fn connect(paths: &Paths) -> DaemonClient {
    let connector = Connector::new(
        paths.clone(),
        Arc::new(|| Err(OpError::internal("E03 harness never spawns a daemon"))),
    );
    within(async {
        loop {
            if let Ok(Some(client)) = connector.connect_existing().await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

async fn wait_needs_auth(client: &DaemonClient) {
    within(async {
        loop {
            let status = client
                .call::<op::SyncStatus>(&SyncStatusRequest { account: None })
                .await
                .unwrap();
            if status.accounts.len() == 2
                && status.accounts.iter().all(|account| {
                    account.phase == SyncPhase::NeedsAuth
                        && account.needs_auth
                        && !account.pass_running
                })
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

async fn assert_disabled(client: &DaemonClient) {
    let snapshot = within(client.call::<op::SplitList>(&SplitListRequest::default()))
        .await
        .unwrap();
    assert_eq!(snapshot.feature_state, SplitFeatureState::Disabled);
    assert!(snapshot.definitions.is_empty());
    assert_eq!(snapshot.service_status.requests_started_today, 0);
}

async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("E03 local operation completes within bound")
}
