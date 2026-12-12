//! C04/U02/U07: actual terminal repair of an isolated missing file credential.
//! E02 signal/terminal cleanup is a separate acceptance gate.

use rail_core::auth::jev_key::{FileJevKeyStore, JevKeyStore};
use rail_core::config::splits::SplitInboxes;

use super::http::{Http, SECRET};
use super::ui::activate_setup as activate;
use super::{GuardedBinary, Paths, StopsDaemon, Terminal, bounded, rail_cmd, ui};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_c04_u02_u07_missing_key_repair_uses_built_binary() {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let mut http = Http::start().await;
    let (paths, original, text) = missing_key(&binary, &dir, &mut http).await;
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    paused_mail(&mut terminal).await;
    terminal.capture("repair-missing-key-mail");
    unchanged(&paths, &text, &http, 1);
    cancel_repair(&mut terminal, &paths, &text, &http).await;
    open_repair(&mut terminal, &http).await;
    verify_replacement(&mut terminal, &http).await;
    review_repair(&mut terminal, &original).await;
    unchanged(&paths, &text, &http, 2);
    commit_repair(&mut terminal).await;
    let repaired = repaired_config(&paths, &original);
    ready_mail(&mut terminal).await;
    terminal.capture("repair-ready-mail");
    finish(terminal, &dir).await;
    retained_restart(&binary, &dir, &paths, &http, &repaired).await;
    assert_eq!(http.counts().models, 2);
    assert_eq!(http.counts().evaluations, 0);
    http.finish().await;
}

async fn missing_key(
    binary: &GuardedBinary,
    dir: &tempfile::TempDir,
    http: &mut Http,
) -> (Paths, SplitInboxes, String) {
    let paths = super::seed(dir);
    let mut terminal = binary.start(dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    super::setup_and_enable(&mut terminal, &paths, http).await;
    assert_reader_consent(&paths);
    let original = config(&paths);
    let text = std::fs::read_to_string(paths.config_file()).unwrap();
    finish(terminal, dir).await;
    // Fault injection touches only this synthetic TempDir, with its daemon stopped.
    let keys = FileJevKeyStore::new(&paths.data_dir);
    let reference = &original.setup.as_ref().unwrap().credential_ref;
    assert!(keys.get(reference).unwrap().is_some());
    keys.delete(reference).unwrap();
    assert!(keys.get(reference).unwrap().is_none());
    unchanged(&paths, &text, http, 1);
    (paths, original, text)
}

fn config(paths: &Paths) -> SplitInboxes {
    rail_core::config::load(&paths.config_file())
        .unwrap()
        .split_inboxes
}

fn unchanged(paths: &Paths, text: &str, http: &Http, models: usize) {
    assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), text);
    assert_eq!(http.counts().models, models);
    assert_eq!(
        http.counts().evaluations,
        0,
        "no model evaluation during repair"
    );
}

fn ordinary_rows(frame: &str) -> bool {
    ui::active_scope(frame, "All inboxes")
        && ["subject-0", "subject-1", "subject-2"]
            .iter()
            .all(|subject| frame.contains(subject))
        && !frame.contains("CONNECT JEV")
        && !frame.contains("DATA AND ACCOUNTS")
        && !frame.contains("SETUP SAVED")
}

async fn paused_mail(terminal: &mut Terminal) {
    terminal
        .wait(
            "missing key leaves ordinary mail mounted without onboarding",
            |frame| ordinary_rows(frame) && frame.contains("SPLITS · paused"),
        )
        .await;
}

async fn ready_mail(terminal: &mut Terminal) {
    terminal
        .wait(
            "repair restores ready sidebar and ordinary Inbox",
            |frame| {
                ordinary_rows(frame)
                    && ui::sidebar_ready(frame)
                    && ui::sidebar_count(frame, "Unsorted", "3")
            },
        )
        .await;
}

async fn open_repair(terminal: &mut Terminal, http: &Http) {
    ui::palette(terminal, "Repair Jev setup").await;
    ui::approve_reader(terminal, http).await;
    let frame = terminal
        .wait(
            "explicit repair opens current missing-key Connect step",
            |frame| {
                frame.contains("Repair Jev setup")
                    && frame.contains("2  CONNECT JEV")
                    && frame.contains("Private file")
                    && frame.contains("Verify connection")
            },
        )
        .await;
    assert!(!frame.contains("Use saved credential"));
    assert!(!frame.contains("DATA AND ACCOUNTS"));
    terminal.capture("repair-explicit-connect");
}

async fn cancel_repair(terminal: &mut Terminal, paths: &Paths, text: &str, http: &Http) {
    ui::palette(terminal, "Repair Jev setup").await;
    terminal
        .wait("repair awaits fresh consent before a key check", |frame| {
            frame.contains("1  DATA AND ACCOUNTS") && frame.contains("[ ] reader@example.test")
        })
        .await;
    activate(terminal, "Cancel").await;
    paused_mail(terminal).await;
    unchanged(paths, text, http, 1);
    let reference = config(paths).setup.unwrap().credential_ref;
    assert!(
        FileJevKeyStore::new(&paths.data_dir)
            .get(&reference)
            .unwrap()
            .is_none()
    );
    terminal.capture("repair-cancel-preserves-mail");
}

async fn verify_replacement(terminal: &mut Terminal, http: &Http) {
    terminal.keys(SECRET.as_bytes());
    let dots = "•".repeat(SECRET.chars().count());
    let stars = "*".repeat(SECRET.chars().count());
    terminal
        .wait("replacement key is masked", |frame| {
            frame.contains(&dots) || frame.contains(&stars)
        })
        .await;
    terminal.capture("repair-key-masked");
    terminal.assert_secret_absent(SECRET);
    terminal.keys(b"\r");
    terminal
        .wait(
            "replacement credential verified by actual authentication request",
            |frame| {
                frame.contains("Credential ready for this session")
                    && frame.contains("authentication only")
            },
        )
        .await;
    assert_eq!(
        http.counts().models,
        2,
        "one fresh repair authentication probe"
    );
    assert_eq!(http.counts().evaluations, 0);
    terminal.capture("repair-authentication-only");
}

async fn review_repair(terminal: &mut Terminal, original: &SplitInboxes) {
    activate(terminal, "Continue").await;
    let frame = terminal
        .wait_for_draw(
            "repair retains explicit account consent and request-limit review",
            |frame| {
                frame.contains("3  REVIEW")
                    && frame.contains("reader@example.test")
                    && frame.contains("REQUEST LIMIT PER UTC DAY")
                    && frame.contains(&original.daily_request_limit.to_string())
                    && ui::focused_setup_control(frame) == Some("[Enable split inboxes]")
            },
        )
        .await;
    assert!(!frame.contains("other@example.test"));
    terminal.capture("repair-review");
}

async fn commit_repair(terminal: &mut Terminal) {
    // Review focuses Enable. Tab would move to the limit field, where Enter only refocuses Enable.
    terminal.keys(b"\r");
    terminal
        .wait(
            "explicit repair commit reports authoritative completion",
            |frame| frame.contains("SETUP SAVED") && frame.contains("Start reading"),
        )
        .await;
    terminal.capture("repair-saved");
    activate(terminal, "Start reading").await;
}

fn repaired_config(paths: &Paths, original: &SplitInboxes) -> SplitInboxes {
    let repaired = config(paths);
    let before = original.setup.as_ref().unwrap();
    let after = repaired.setup.as_ref().unwrap();
    assert_ne!(after.credential_ref, before.credential_ref);
    assert_eq!(after.setup_version, before.setup_version);
    assert_reader_consent(paths);
    assert_eq!(after.credential_backend, before.credential_backend);
    let keys = FileJevKeyStore::new(&paths.data_dir);
    assert!(keys.get(&before.credential_ref).unwrap().is_none());
    assert!(keys.get(&after.credential_ref).unwrap().is_some());
    let mut expected = original.clone();
    expected.setup = repaired.setup.clone();
    assert_eq!(
        repaired, expected,
        "repair preserves all other split settings"
    );
    repaired
}

fn assert_reader_consent(paths: &Paths) {
    let store = rail_core::store::Store::open_reader(&paths.db_file()).unwrap();
    let mut statement = store
        .conn()
        .prepare(
            "SELECT address, consent_version, approved_at, payload_version
             FROM split_accounts s JOIN accounts a ON a.id=s.account_id",
        )
        .unwrap();
    let rows: Vec<(String, i64, i64, i64)> = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(matches!(&rows[..], [(address, 1, timestamp, 1)]
        if address == "reader@example.test" && *timestamp > 0));
}

async fn retained_restart(
    binary: &GuardedBinary,
    dir: &tempfile::TempDir,
    paths: &Paths,
    http: &Http,
    repaired: &SplitInboxes,
) {
    let mut terminal = binary.start(dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    ready_mail(&mut terminal).await;
    assert_eq!(&config(paths), repaired);
    assert_reader_consent(paths);
    assert_eq!(
        http.counts().models,
        2,
        "restart does not verify without a request"
    );
    assert_eq!(http.counts().evaluations, 0);
    terminal.capture("repair-restart-retains-completion");
    delete_saved_items(&mut terminal, paths, repaired).await;
    finish(terminal, dir).await;
}

async fn delete_saved_items(terminal: &mut Terminal, paths: &Paths, repaired: &SplitInboxes) {
    let reference = &repaired.setup.as_ref().unwrap().credential_ref;
    let keys = FileJevKeyStore::new(&paths.data_dir);
    ui::palette(terminal, "Disable split inboxes").await;
    terminal
        .wait("disabling offers optional local deletion", |frame| {
            frame.contains("Clean up split inboxes")
                && frame.contains("[ ] Delete saved Jev key")
                && frame.contains("[ ] Delete local split data")
        })
        .await;
    terminal.keys(b"kd");
    terminal
        .wait(
            "both local deletions selected and awaiting confirmation",
            |frame| {
                frame.contains("[x] Delete saved Jev key")
                    && frame.contains("[x] Delete local split data")
            },
        )
        .await;
    assert!(keys.get(reference).unwrap().is_some());
    terminal.keys(b"y");
    terminal
        .wait(
            "daemon confirms deletion and ordinary mail survives",
            |frame| ordinary_rows(frame) && frame.contains("Selected split items deleted."),
        )
        .await;
    assert!(keys.get(reference).unwrap().is_none());
    assert!(config(paths).setup.is_none());
    let store = rail_core::store::Store::open_reader(&paths.db_file()).unwrap();
    let remaining: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name IN
         ('split_rules','split_predictions','split_accounts','split_invalidate_body')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        remaining, 0,
        "split state removed from ordinary mail storage"
    );
}

async fn finish(terminal: Terminal, dir: &tempfile::TempDir) {
    terminal.assert_secret_absent(SECRET);
    terminal.finish().await;
    assert!(
        bounded(rail_cmd(dir).args(["daemon", "stop"]))
            .status
            .success()
    );
}
