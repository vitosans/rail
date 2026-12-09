//! E02: actual OS signals during setup and held classification in an isolated PTY.

use rail_core::auth::jev_key::{FileJevKeyStore, JevKeyStore};
use rustix::process::Signal;

use super::http::{Http, PRIVATE_BODY, PRIVATE_QUESTION, PRIVATE_SENDER, SECRET};
use super::{GuardedBinary, Paths, StopsDaemon, Store, Terminal, bounded, rail_cmd, ui};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e02_sigint_during_setup_uses_built_binary() {
    interrupt_setup(Signal::INT).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e02_sigterm_during_setup_uses_built_binary() {
    interrupt_setup(Signal::TERM).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e02_sigint_during_classification_uses_built_binary() {
    interrupt_classification(Signal::INT).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e02_sigterm_during_classification_uses_built_binary() {
    interrupt_classification(Signal::TERM).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e02_sigint_after_editor_interrupts_uses_built_binary() {
    interrupt_after_editor(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e02_sigint_after_finish_run_uses_built_binary() {
    interrupt_after_editor(true).await;
}

async fn interrupt_after_editor(after_run: bool) {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let paths = super::seed(&dir);
    let config = install_interrupt_editor(&dir, &paths);
    let http = Http::start().await;
    let mut terminal = if after_run {
        binary.start_lingering(&dir, &http.endpoint).await
    } else {
        binary.start(&dir, &http.endpoint).await
    };
    open_interrupt_editor(&mut terminal).await;
    interrupt_editor_and_resume(&mut terminal).await;
    terminal.capture("e02-editor-interrupts-resumed-mail");
    if after_run {
        terminal.finish_after_run_signal().await;
    } else {
        terminal.finish_signal(Signal::INT).await;
    }
    stop_daemon(&dir, &paths);
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        config
    );
    assert_eq!(key_count(&paths), 0);
    intact_mail(&paths).await;
    assert_local_draft_only(&paths);
    assert_eq!(http.counts().models, 0);
    assert_eq!(http.counts().evaluations, 0);
    http.finish().await;
}

const INTERRUPT_EDITOR: &str = r#"int_seen=no
quit_seen=no
interrupts=0
trap 'int_seen=yes; interrupts=$((interrupts + 1)); printf "\nQA_EDITOR_INT\n"' INT
trap 'quit_seen=yes; interrupts=$((interrupts + 1)); printf "\nQA_EDITOR_QUIT\n"' QUIT
printf '\nQA_EDITOR_PARENT=%s\nQA_EDITOR_PID=%s\nQA_EDITOR_READY\n' "$PPID" "$$"
while :; do
    before=$interrupts
    IFS= read -r release
    result=$?
    if [ "$result" -ne 0 ]; then
        [ "$interrupts" -ne "$before" ] && continue
        exit 91
    fi
    [ "$release" = qa-editor-release ] || continue
    [ "$int_seen:$quit_seen" = yes:yes ] || exit 92
    printf '\nQA_EDITOR_RELEASED\n'
    exit 130
done
"#;

fn install_interrupt_editor(dir: &tempfile::TempDir, paths: &Paths) -> String {
    let script = dir.path().join("interrupt-editor.sh");
    std::fs::write(&script, INTERRUPT_EDITOR).unwrap();
    let command = format!("/bin/sh {}", shell_words::quote(script.to_str().unwrap()));
    let mut config: toml_edit::DocumentMut = std::fs::read_to_string(paths.config_file())
        .unwrap()
        .parse()
        .unwrap();
    config["general"]["editor"] = toml_edit::value(command);
    let config = config.to_string();
    std::fs::write(paths.config_file(), &config).unwrap();
    config
}

async fn open_interrupt_editor(terminal: &mut Terminal) {
    terminal
        .wait("ordinary mail before editor handover", |frame| {
            ui::active_scope(frame, "All inboxes") && frame.contains("subject-0")
        })
        .await;
    terminal.keys(b"1");
    terminal
        .wait("configured reader Inbox selected", |frame| {
            ui::active_scope(frame, "reader · Inbox") && frame.contains("subject-0")
        })
        .await;
    terminal.keys(b"c");
    enter_compose_prompt(terminal, "To", "recipient@example.test").await;
    enter_compose_prompt(terminal, "Subject", "E02 editor interruption").await;
    terminal.wait_editor_checkpoint("QA_EDITOR_READY").await;
}

async fn enter_compose_prompt(terminal: &mut Terminal, label: &str, value: &str) {
    let empty = format!("{label}:");
    terminal
        .wait(
            &format!("public composer {label} prompt focused"),
            |frame| {
                frame.contains("New message")
                    && frame.lines().rev().nth(1).map(str::trim) == Some(empty.as_str())
            },
        )
        .await;
    terminal.keys(value.as_bytes());
    let entered = format!("{label}: {value}");
    terminal
        .wait(&format!("complete {label} text before Enter"), |frame| {
            frame.lines().rev().nth(1).map(str::trim) == Some(entered.as_str())
        })
        .await;
    terminal.capture(&format!("e02-composer-{label}-typed"));
    terminal.keys(b"\r");
}

async fn interrupt_editor_and_resume(terminal: &mut Terminal) {
    // The cooked PTY turns these keys into foreground-group signals, as a real editor does.
    terminal.keys(b"\x03");
    terminal.wait_editor_checkpoint("QA_EDITOR_INT").await;
    terminal.keys(b"\x1c");
    terminal.wait_editor_checkpoint("QA_EDITOR_QUIT").await;
    terminal.keys(b"qa-editor-release\r");
    terminal.wait_editor_checkpoint("QA_EDITOR_RELEASED").await;
    terminal
        .wait("editor returned through the public confirmation", |frame| {
            frame.contains("Keep what you wrote?")
                && frame.contains("The editor exited with status 130.")
        })
        .await;
    terminal.capture("e02-editor-interrupts-returned");
    terminal.keys(b"n");
    terminal
        .wait("fresh key handled after editor return", |frame| {
            frame.contains("New message") && !frame.contains("Keep what you wrote?")
        })
        .await;
    terminal.keys(b"\x1b");
    terminal
        .wait("fresh close key returns to ordinary mail", |frame| {
            frame.contains("subject-0") && !frame.contains("New message")
        })
        .await;
}

fn assert_local_draft_only(paths: &Paths) {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let (drafts, outbox): (i64, i64) = store
        .conn()
        .query_row(
            "SELECT (SELECT count(*) FROM drafts), (SELECT count(*) FROM outbox)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        drafts, 1,
        "public compose saved one local draft before editing"
    );
    assert_eq!(outbox, 0, "no send or remote draft push was queued");
}

async fn interrupt_setup(signal: Signal) {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let paths = super::seed(&dir);
    let http = Http::start().await;
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    verified_setup(&mut terminal, &http).await;
    super::assert_disabled(&paths);
    assert_eq!(
        key_count(&paths),
        1,
        "one uncommitted staged credential exists"
    );
    terminal.capture(&format!("e02-{signal:?}-verified-uncommitted"));
    terminal.finish_signal(signal).await;
    wait_for_key_cleanup(&paths).await;
    super::assert_disabled(&paths);
    stop_daemon(&dir, &paths);
    super::assert_disabled(&paths);
    assert_eq!(
        key_count(&paths),
        0,
        "disconnected setup removes staged key"
    );
    intact_mail(&paths).await;
    assert_eq!(http.counts().models, 1);
    assert_eq!(http.counts().evaluations, 0);
    http.finish().await;
}

async fn verified_setup(terminal: &mut Terminal, http: &Http) {
    terminal
        .wait("ordinary mail before signal setup", |frame| {
            ui::active_scope(frame, "All inboxes") && frame.contains("subject-0")
        })
        .await;
    super::open_initial_setup(terminal).await;
    ui::approve_reader(terminal, http).await;
    terminal.keys(SECRET.as_bytes());
    let dots = "•".repeat(SECRET.chars().count());
    let stars = "*".repeat(SECRET.chars().count());
    terminal
        .wait("signal fixture key masked", |frame| {
            frame.contains(&dots) || frame.contains(&stars)
        })
        .await;
    terminal.assert_secret_absent(SECRET);
    terminal.keys(b"\r");
    terminal
        .wait("verified but uncommitted setup", |frame| {
            frame.contains("Credential ready for this session")
                && frame.contains("authentication only")
        })
        .await;
    assert_eq!(http.counts().models, 1);
    assert_eq!(http.counts().evaluations, 0);
}

async fn interrupt_classification(signal: Signal) {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let paths = super::seed(&dir);
    seed_private_markers(&paths);
    let mut http = Http::start().await;
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    super::setup_and_enable(&mut terminal, &paths, &mut http).await;
    let held = pending_classification(&mut terminal, &paths, &mut http).await;
    let committed = std::fs::read_to_string(paths.config_file()).unwrap();
    committed_key_present(&paths);
    terminal.capture(&format!("e02-{signal:?}-classification-held"));
    terminal.finish_signal(signal).await;
    // UI exit must restore its terminal; the persistent isolated daemon is stopped separately.
    stop_daemon(&dir, &paths);
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        committed
    );
    committed_key_present(&paths);
    assert!(super::members(&paths, "Billing").is_empty());
    intact_mail(&paths).await;
    assert_eq!(http.counts().models, 1);
    assert_eq!(http.counts().evaluations, 2);
    http.finish().await;
    drop(held);
}

async fn pending_classification(
    terminal: &mut Terminal,
    paths: &Paths,
    http: &mut Http,
) -> [super::http::Evaluation; 2] {
    let client = privacy_observer(paths).await;
    let mut notices = client.notifications();
    let request = rail_core::ops::splits::SplitListRequest { accounts: None };
    let before = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        client.call::<rail_core::ops::op::SplitList>(&request),
    )
    .await
    .expect("baseline split list deadline")
    .unwrap_or_else(|_| panic!("baseline split list failed"))
    .view_revision;
    http.hold();
    ui::create(terminal, "Billing", PRIVATE_QUESTION).await;
    let first = http.next_held().await;
    let second = http.next_held().await;
    first.assert_private_stimulus();
    second.assert_private_stimulus();
    let mut subjects = [first.subject().to_owned(), second.subject().to_owned()];
    subjects.sort();
    assert_eq!(subjects, ["subject-0", "subject-2"]);
    ui::next_scope(terminal, "Unsorted").await;
    super::pending_billing(terminal, paths).await;
    private_notices(&mut notices, before).await;
    drop(client);
    [first, second]
}

fn seed_private_markers(paths: &Paths) {
    let store = Store::open(&paths.db_file()).unwrap();
    let sender = serde_json::json!([{"address":PRIVATE_SENDER,"name":"Synthetic sender"}]);
    let updated = store
        .conn()
        .execute(
            "UPDATE messages SET body_text=?1,from_json=?2 WHERE account_id=1",
            [PRIVATE_BODY, &sender.to_string()],
        )
        .unwrap();
    assert_eq!(
        updated, 2,
        "only the two consented synthetic messages carry markers"
    );
}

async fn privacy_observer(paths: &Paths) -> rail_core::daemon::DaemonClient {
    let connector = rail_core::daemon::Connector::new(
        paths.clone(),
        std::sync::Arc::new(|| Err(rail_core::ops::OpError::internal("observer must not spawn"))),
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        connector.connect_existing(),
    )
    .await
    .unwrap()
    .unwrap()
    .expect("existing private daemon")
}

async fn private_notices(
    notices: &mut tokio::sync::broadcast::Receiver<rail_core::daemon::wire::Notification>,
    before: rail_core::splits::SplitViewRevision,
) {
    use rail_core::ops::splits::{SplitChangedNotice, SplitStatusNotice};
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let (mut changed, mut pending) = (false, false);
        while !changed || !pending {
            let notice = notices
                .recv()
                .await
                .expect("no dropped private-profile notices");
            if notice.method == "split.changed" {
                let value: SplitChangedNotice = serde_json::from_value(notice.params.clone())
                    .unwrap_or_else(|_| panic!("invalid split.changed shape"));
                changed |= value.view_revision.0 > before.0;
            } else if notice.method == "split.status" {
                let value: SplitStatusNotice = serde_json::from_value(notice.params.clone())
                    .unwrap_or_else(|_| panic!("invalid split.status shape"));
                pending |= value.pending_count > 0;
            } else {
                continue;
            }
            assert_private_absent(&notice.params.to_string());
        }
    })
    .await
    .expect("changed revision and pending classification notices observed");
}

fn assert_private_absent(text: &str) {
    for marker in [SECRET, PRIVATE_BODY, PRIVATE_SENDER, PRIVATE_QUESTION] {
        assert!(
            !text.contains(marker),
            "private marker appeared in diagnostics or internal notice"
        );
    }
}

fn key_count(paths: &Paths) -> usize {
    let directory = paths.data_dir.join("jev-keys");
    if !directory.exists() {
        return 0;
    }
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            assert!(entry.unwrap().file_type().unwrap().is_file());
            1
        })
        .sum()
}

fn stop_daemon(dir: &tempfile::TempDir, paths: &Paths) {
    assert!(
        bounded(rail_cmd(dir).args(["daemon", "stop"]))
            .status
            .success()
    );
    assert!(
        !paths.socket_file().exists(),
        "isolated daemon socket removed"
    );
    rail_core::daemon::wait_for_daemon_exit(
        &paths.daemon_lock_file(),
        std::time::Duration::from_millis(500),
    )
    .expect("isolated daemon released its process-lifetime lock");
    assert_eq!(
        bounded(rail_cmd(dir).args(["daemon", "status"]))
            .status
            .code(),
        Some(1)
    );
}

async fn intact_mail(paths: &Paths) {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let integrity: String = store
        .conn()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let messages: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(messages, 3, "ordinary mail survives interruption");
    // The stop command's lock check can precede the nonblocking logger's final write.
    let log = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut poll = tokio::time::interval(std::time::Duration::from_millis(10));
        loop {
            let log = std::fs::read_to_string(paths.log_dir().join("rail.log")).unwrap();
            if log.contains("daemon stopped") {
                break log;
            }
            poll.tick().await;
        }
    })
    .await
    .expect("daemon stop record flushed to the real file sink");
    assert!(log.contains("daemon listening"), "positive log stimulus");
    assert_private_absent(&log);
}

async fn wait_for_key_cleanup(paths: &Paths) {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut poll = tokio::time::interval(std::time::Duration::from_millis(10));
        while key_count(paths) != 0 {
            poll.tick().await;
        }
    })
    .await
    .expect("TUI disconnect removes staged key before fixture stops daemon");
}

fn committed_key_present(paths: &Paths) {
    let reference = rail_core::config::load(&paths.config_file())
        .unwrap()
        .split_inboxes
        .setup
        .unwrap()
        .credential_ref;
    assert!(
        FileJevKeyStore::new(&paths.data_dir)
            .get(&reference)
            .unwrap()
            .is_some()
    );
}
