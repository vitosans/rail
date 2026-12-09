//! Built-binary E01 evidence. Every product interaction below is a PTY keystroke.
//! These checkpoints cover disabled/cancel and setup/overlap. Routing, rules,
//! editing and restart remain required parts of the complete E01 journey.

use rail_core::paths::Paths;
use rail_core::provider::Relabel;
use rail_core::store::Store;
use rail_core::sync::batch::Batch;

use super::super::{StopsDaemon, bounded, rail_cmd, write_config};
use super::e01_terminal::{GuardedBinary, Terminal};

#[path = "splits_e01_http.rs"]
mod http;
#[path = "splits_e01_journey.rs"]
mod journey;
#[path = "splits_e01_keypress.rs"]
mod keypress;
#[path = "splits_setup_repair_pty.rs"]
mod repair_pty;
#[path = "splits_e02.rs"]
mod signals;
#[path = "splits_e01_ui.rs"]
mod ui;

use http::Http;

const CONFIG: &str = r#"
[general]
secrets = "file"

[[accounts]]
name = "reader"
kind = "gmail"
address = "reader@example.test"
client_id = "synthetic"

[[accounts]]
name = "other"
kind = "gmail"
address = "other@example.test"
client_id = "synthetic"
"#;

fn seed(dir: &tempfile::TempDir) -> Paths {
    write_config(dir, CONFIG);
    let paths = Paths::all_in(dir.path());
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let mut store = Store::open(&paths.db_file()).unwrap();
    super::g1_fixture::seed(&store);
    // The domain fixture deliberately omits mail-list rollups. Refresh them
    // through the real sync write path before observing the built UI.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_disabled_mail_and_explicit_cancel_use_built_binary() {
    let dir = tempfile::tempdir().unwrap();
    let paths = seed(&dir);
    let _daemon = StopsDaemon(&dir);
    let http = Http::start().await;
    let mut terminal = Terminal::start(&dir, &http.endpoint).await;
    terminal.protect_secret(http::SECRET);
    terminal
        .wait("ordinary seeded Inbox", |frame| {
            frame.contains("All inboxes") && frame.contains("subject-")
        })
        .await;
    terminal.capture("disabled-mail");
    assert_disabled(&paths);
    assert_eq!(http.counts().models + http.counts().evaluations, 0);
    open_initial_setup(&mut terminal).await;
    terminal.capture("explicit-enable-consent");
    terminal.resize(60, 18);
    terminal
        .wait("compact consent controls", |frame| {
            frame.contains("DATA AND ACCOUNTS") && frame.contains("Esc back")
        })
        .await;
    terminal.capture("consent-compact");
    terminal.keys(b"\x1b");
    terminal
        .wait("mail after cancellation", |frame| {
            frame.contains("subject-") && !frame.contains("DATA AND ACCOUNTS")
        })
        .await;
    terminal.assert_secret_absent("e01-synthetic-secret-never-entered");
    assert_disabled(&paths);
    terminal.finish().await;
    let stop = bounded(rail_cmd(&dir).args(["daemon", "stop"]));
    assert!(stop.status.success(), "isolated daemon stopped");
    assert!(
        http.counts().models + http.counts().evaluations == 0,
        "no Jev request before consent and verification"
    );
    assert!(!paths.secrets_file().exists(), "cancel saved no credential");
    let keys = paths.data_dir.join("jev-keys");
    assert!(
        !keys.exists() || std::fs::read_dir(keys).unwrap().next().is_none(),
        "cancel saved no Jev credential"
    );
    http.finish().await;
}

async fn open_initial_setup(terminal: &mut Terminal) {
    ui::palette(terminal, "Enable split inboxes").await;
    terminal
        .wait("normal IPC setup response", |frame| {
            frame.contains("DATA AND ACCOUNTS")
                && frame.contains("TypeSafe")
                && frame.contains("[ ] reader@example.test")
                && frame.contains("[ ] other@example.test")
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_setup_and_overlap_use_built_binary() {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let mut http = Http::start().await;
    let (_, terminal) = setup_and_overlap(&binary, &dir, &mut http).await;
    terminal.finish().await;
    assert!(
        bounded(rail_cmd(&dir).args(["daemon", "stop"]))
            .status
            .success()
    );
    http.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_create_split_while_two_sorting_requests_are_in_flight() {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let paths = seed(&dir);
    let _daemon = StopsDaemon(&dir);
    let mut http = Http::start().await;
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(http::SECRET);
    setup_and_enable(&mut terminal, &paths, &mut http).await;

    http.hold();
    ui::create(&mut terminal, "Billing", "Is this about billing?").await;
    let first = http.next_held().await;
    let second = http.next_held().await;
    // Later requests can finish. These two responses stay in our hands throughout
    // the second Save and the return to the Inbox.
    http.automatic();
    ui::create(&mut terminal, "Needs reply", "Does this need a reply?").await;
    ui::inbox(&mut terminal).await;
    let saved = rail_core::config::load(&paths.config_file()).unwrap();
    assert_eq!(saved.split_inboxes.splits.len(), 2);

    first.high();
    second.high();
    terminal
        .wait(
            "both splits settle after pending responses arrive",
            |frame| {
                ui::sidebar_count(frame, "Billing", "2")
                    && ui::sidebar_count(frame, "Needs reply", "2")
            },
        )
        .await;
    assert_eq!(members(&paths, "Billing"), [1, 3]);
    assert_eq!(members(&paths, "Needs reply"), [1, 3]);
    terminal.finish().await;
    assert!(
        bounded(rail_cmd(&dir).args(["daemon", "stop"]))
            .status
            .success()
    );
    http.finish().await;
}

async fn setup_and_overlap(
    binary: &GuardedBinary,
    dir: &tempfile::TempDir,
    http: &mut Http,
) -> (Paths, Terminal) {
    let paths = seed(dir);
    let mut terminal = binary.start(dir, &http.endpoint).await;
    terminal.protect_secret(http::SECRET);
    setup_and_enable(&mut terminal, &paths, http).await;
    initial_billing(&mut terminal, &paths, http).await;
    second_split(&mut terminal, &paths, http).await;
    ui::inbox(&mut terminal).await;
    terminal
        .wait("ready sidebar with exact settled split counts", |frame| {
            ui::sidebar_ready(frame)
                && ui::sidebar_count(frame, "Unsorted", "1")
                && ui::sidebar_count(frame, "Billing", "2")
                && ui::sidebar_count(frame, "Needs reply", "2")
        })
        .await;
    terminal.capture("ordinary-inbox-after-overlap");
    terminal.assert_secret_absent(http::SECRET);
    (paths, terminal)
}

async fn setup_and_enable(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    terminal
        .wait("ordinary disabled mail", |frame| {
            ui::active_scope(frame, "All inboxes") && frame.contains("subject-0")
        })
        .await;
    assert_disabled(paths);
    assert_eq!(http.counts().models + http.counts().evaluations, 0);
    open_initial_setup(terminal).await;
    terminal.keys(b"\x1b");
    terminal
        .wait("cancel before any credential", |frame| {
            !frame.contains("DATA AND ACCOUNTS") && frame.contains("subject-0")
        })
        .await;
    assert_disabled(paths);
    ui::complete_setup(terminal, http).await;
    mark_reader_fixture_bodies(&Store::open(&paths.db_file()).unwrap());
    let config = rail_core::config::load(&paths.config_file()).unwrap();
    assert!(config.split_inboxes.enabled && config.split_inboxes.setup.is_some());
    assert_eq!(config.split_inboxes.accounts, ["reader@example.test"]);
    assert_consent(paths, &["reader@example.test"]);
    assert!(config.split_inboxes.splits.is_empty());
    assert_eq!(http.counts().evaluations, 0);
}

fn mark_reader_fixture_bodies(store: &Store) {
    // The scripted setup consents only the reader. Model its freshly fetched fixture bodies.
    store.conn().execute(
        "INSERT OR IGNORE INTO split_verified_bodies(message_id)
         SELECT id FROM messages WHERE account_id=1 AND body_fetched_at IS NOT NULL AND body_text IS NOT NULL",
        [],
    ).unwrap();
}

async fn initial_billing(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    http.hold();
    ui::create(
        terminal,
        "Billing",
        "Does this conversation concern billing?",
    )
    .await;
    let first = http.next_held().await;
    let second = http.next_held().await;
    let mut subjects = [first.subject().to_owned(), second.subject().to_owned()];
    subjects.sort();
    assert_eq!(subjects, ["subject-0", "subject-2"]);
    ui::next_scope(terminal, "Unsorted").await;
    pending_billing(terminal, paths).await;
    http.automatic();
    assert!(
        first.high() && second.high(),
        "both real responses released"
    );
    terminal
        .wait("complete results leave Unsorted", |frame| {
            frame.contains("subject-1")
                && !frame.contains("subject-0")
                && !frame.contains("subject-2")
        })
        .await;
    assert_eq!(members(paths, "Billing"), [1, 3]);
    ui::next_scope(terminal, "Billing").await;
    visible_consented(terminal).await;
    terminal.capture("billing-members");
}

async fn pending_billing(terminal: &mut Terminal, paths: &Paths) {
    terminal
        .wait("pending input remains in Unsorted", |frame| {
            ui::sidebar_ready(frame)
                && frame.contains("subject-0")
                && frame.contains("subject-1")
                && frame.contains("subject-2")
                && ui::sidebar_count(frame, "Unsorted", "3")
                && ui::sidebar_count(frame, "Billing", "0")
        })
        .await;
    terminal.capture("pending-unsorted");
    assert!(
        members(paths, "Billing").is_empty(),
        "published zero agrees with no included Billing memberships while answers are held"
    );
}

async fn second_split(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    ui::create(
        terminal,
        "Needs reply",
        "Does this conversation need a reply?",
    )
    .await;
    http.wait(|count| count.evaluations >= 4).await;
    terminal
        .wait("second split projection committed", |frame| {
            frame.contains("Needs reply") && members(paths, "Needs reply") == [1, 3]
        })
        .await;
    ui::next_scope(terminal, "Needs reply").await;
    visible_consented(terminal).await;
    terminal.capture("overlapping-needs-reply");
    assert_eq!(members(paths, "Billing"), [1, 3]);
    assert_eq!(members(paths, "Needs reply"), [1, 3]);
    assert_eq!(
        http.counts().evaluations,
        4,
        "existing question cache is reused"
    );
    ui::next_scope(terminal, "Unsorted").await;
    terminal
        .wait("only unconsented account remains Unsorted", |frame| {
            frame.contains("subject-1")
                && !frame.contains("subject-0")
                && !frame.contains("subject-2")
        })
        .await;
}

async fn visible_consented(terminal: &mut Terminal) {
    terminal
        .wait("actual split reader rows", |frame| {
            frame.contains("subject-0")
                && frame.contains("subject-2")
                && !frame.contains("subject-1")
        })
        .await;
}

fn members(paths: &Paths, name: &str) -> Vec<i64> {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    store.conn().prepare(
        "SELECT m.thread_id FROM split_memberships m JOIN split_definitions d ON d.id=m.split_id
         WHERE d.name=?1 AND m.kind='included' ORDER BY m.thread_id"
    ).unwrap().query_map([name], |row| row.get(0)).unwrap()
        .collect::<Result<Vec<_>, _>>().unwrap()
}

fn assert_disabled(paths: &Paths) {
    assert_eq!(
        std::fs::read_to_string(paths.config_file()).unwrap(),
        CONFIG,
        "no enabled flag or setup completion written"
    );
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let messages: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(messages, 3, "ordinary seeded mail preserved");
    let split_tables: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'split_*'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        split_tables, 0,
        "opening or cancelling setup installs no split tables"
    );
}

fn assert_consent(paths: &Paths, expected_accounts: &[&str]) {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let mut rows = store
        .conn()
        .prepare(
            "SELECT a.address, s.consent_version, s.approved_at, s.payload_version
         FROM split_accounts s JOIN accounts a ON a.id=s.account_id ORDER BY a.address",
        )
        .unwrap();
    let actual = rows
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, u32>(3)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let accounts: Vec<_> = actual
        .iter()
        .map(|(account, _, _, _)| account.as_str())
        .collect();
    assert_eq!(accounts, expected_accounts);
    for (_, version, approved_at, payload) in actual {
        assert_eq!(version, rail_core::splits::hosted_consent::CONSENT_VERSION);
        assert!(approved_at > 0);
        assert_eq!(payload, rail_core::splits::hosted_consent::PAYLOAD_VERSION);
    }
}
