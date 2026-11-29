//! Same-daemon public keyboard checks with independently held fictional provider replies.
use super::super::http::{Evaluation, IncomingMail};
use super::{
    BILLING, GuardedBinary, Http, Paths, SECRET, StopsDaemon, Terminal, actions, held_pair,
    members, stop_daemon, ui,
};
use crate::splits::e01_terminal::observer::{Color, Frame, NavigationKey, PaintScope};
use rail_core::daemon::DaemonClient;
use rail_core::ops::splits::SplitListResponse;
use rail_core::splits::{ConfigRevision, SplitId, ThreadRef};
use rail_core::store::{Store, splits};
use std::time::Instant;

const SPLIT_NAME: &str = "Sort Mixed";
const CRITERION: &str = "Does this synthetic item need sorting?";
const UNSORTED: &str = "2";

fn mixed_seed(dir: &tempfile::TempDir) -> Paths {
    use rail_core::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
    let paths = super::super::seed(dir);
    let config = format!(
        "{}
[[accounts]]
name='arrival'
kind='gmail'
address='me@example.com'
client_id='synthetic'
client_secret='synthetic'
[split_inboxes]
enabled=true
accounts=['reader@example.test']
daily_request_limit=8
[split_inboxes.setup]
setup_version=1
consent_version=1
credential_backend='file'
credential_ref='00000000-0000-4000-8000-000000000001'
[[split_inboxes.splits]]
id='10000000-0000-4000-8000-000000000001'
name='Billing'
question='{BILLING}'
filter=''
remove_from_unsorted=true
",
        super::super::CONFIG
    );
    crate::write_config(dir, &config);
    let cfg = rail_core::config::load(&paths.config_file()).unwrap();
    rail_core::splits::hosted_consent::record_fixture_consent(&paths, &cfg.split_inboxes).unwrap();
    let mut store = Store::open(&paths.db_file()).unwrap();
    store.install_split_schema_for_test().unwrap();
    super::super::mark_reader_fixture_bodies(&store);
    FileJevKeyStore::new(&paths.data_dir)
        .put(
            &cfg.split_inboxes.setup.unwrap().credential_ref,
            &JevApiKey::new(SECRET).unwrap(),
        )
        .unwrap();
    crate::sync::store_tokens(dir);
    paths
}

async fn mixed_daemon(
    binary: &GuardedBinary,
    dir: &tempfile::TempDir,
    paths: &Paths,
    http: &Http,
    gmail: &IncomingMail,
) -> (crate::KillsChild, rail_core::daemon::DaemonClient) {
    use rail_core::daemon::{Connector, DaemonClient};
    use std::process::Stdio;
    let mut command = binary.fixture_daemon(dir, &http.endpoint);
    let child = crate::KillsChild(Some(
        command
            .env("RAIL_TEST_GMAIL_URL", gmail.url())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    let connector = Connector::new(
        paths.clone(),
        std::sync::Arc::new(|| {
            Err(rail_core::ops::OpError::internal(
                "observer cannot spawn a daemon",
            ))
        }),
    );
    let client: DaemonClient = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Ok(Some(peer)) = connector.connect_existing().await {
                break peer;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("private daemon hello");
    assert_eq!(client.daemon().pid, child.0.as_ref().unwrap().id());
    assert_eq!(
        std::fs::canonicalize(&client.daemon().data_dir).unwrap(),
        std::fs::canonicalize(&paths.data_dir).unwrap()
    );
    (child, client)
}

fn stop_mixed(dir: &tempfile::TempDir, paths: &Paths, mut daemon: crate::KillsChild) {
    stop_daemon(dir);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let child = daemon.0.as_mut().unwrap();
    loop {
        if let Some(exit) = child.try_wait().unwrap() {
            assert!(exit.success());
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "private daemon did not exit"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    daemon.0.take();
    assert!(!paths.socket_file().exists());
}

fn mixed_scalar(paths: &Paths, sql: &str) -> i64 {
    rail_core::store::Store::open_reader(&paths.db_file())
        .unwrap()
        .conn()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

async fn mixed_list(
    client: &rail_core::daemon::DaemonClient,
    stage: &str,
    accounts: Option<Vec<i64>>,
) -> rail_core::ops::splits::SplitListResponse {
    use rail_core::ops::{op, splits::SplitListRequest};
    let result = client
        .call::<op::SplitList>(&SplitListRequest { accounts })
        .await
        .unwrap();
    println!(
        "mixed public {stage} pid={} revision={} view={} counts={} pending={} requests={}",
        client.daemon().pid,
        result.revision.as_str(),
        result.view_revision.0,
        serde_json::to_string(&result.counts).unwrap(),
        result.service_status.pending_count,
        result.service_status.requests_started_today
    );
    result
}

fn selected(frame: &Frame, subject: &str) -> bool {
    frame.alternate
        && frame.cells.chunks_exact(frame.cols).any(|row| {
            row.windows(subject.len()).any(|span| {
                span.iter().zip(subject.bytes()).all(|(c, b)| {
                    !c.continuation
                        && c.text.as_bytes() == [b]
                        && c.style.bg == Color::Indexed(6)
                        && c.style.fg == Color::Indexed(0)
                })
            })
        })
}

async fn mixed_navigation(terminal: &mut Terminal) {
    terminal
        .calibration_frame(|f| selected(f, "subject-2"))
        .await
        .expect("initial selected A thread");
    terminal.keys(NavigationKey::Down.bytes());
    let middle = terminal
        .calibration_frame(|f| selected(f, "subject-1"))
        .await
        .expect("selected B thread");
    terminal.keys(NavigationKey::Up.bytes());
    let top = terminal
        .calibration_frame(|f| selected(f, "subject-2"))
        .await
        .expect("return to selected A thread");
    terminal
        .initialize_observer(PaintScope::InboxList)
        .expect("qualified terminal observer");
    terminal
        .observe_key(1, top.clone(), middle.clone(), NavigationKey::Down)
        .await
        .expect("physical Down repaints the inbox list with B selected");
    terminal
        .observe_key(2, middle, top, NavigationKey::Up)
        .await
        .expect("physical Up repaints the inbox list with A selected");
    println!(
        "mixed ordinary_keys_ns={:?} selected_sequence=subject-2/subject-1/subject-2 paint=inbox_list",
        terminal.matched_latencies()
    );
}

async fn open_mixed_editor(terminal: &mut Terminal) -> u128 {
    let nav = Instant::now();
    terminal.keys(b":");
    terminal
        .wait("palette painted during background work", |f| {
            f.contains("Command palette")
        })
        .await;
    let nav_us = nav.elapsed().as_micros();
    terminal.keys(b"New split inbox");
    terminal
        .wait("new split palette result", |f| {
            f.matches("New split inbox").count() >= 2
        })
        .await;
    terminal.keys(b"\r");
    terminal
        .wait("create choices", |f| f.contains("From scratch"))
        .await;
    terminal.keys(b"\x1b[F");
    terminal
        .wait("scratch choice selected", |f| f.contains("> From scratch"))
        .await;
    terminal.keys(b"\r");
    terminal
        .wait("create editor open", |f| {
            f.contains("Create split") && f.contains("What belongs here?")
        })
        .await;
    nav_us
}

async fn fill_mixed_editor(terminal: &mut Terminal, name: &str) -> (u128, u128) {
    let name_start = Instant::now();
    terminal.keys(name.as_bytes());
    terminal
        .wait("complete entered name", |f| {
            f.contains(&format!("> {name}"))
        })
        .await;
    let name_us = name_start.elapsed().as_micros();
    terminal.keys(b"\t");
    let question_start = Instant::now();
    terminal.keys(CRITERION.as_bytes());
    terminal
        .wait("complete entered criterion", |f| {
            f.contains(name) && f.contains(CRITERION)
        })
        .await;
    let criterion_us = question_start.elapsed().as_micros();
    ui::focus_removing_save(terminal).await;
    (name_us, criterion_us)
}

async fn pending_before_save(
    paths: &Paths,
    client: &DaemonClient,
    before: &ConfigRevision,
) -> (i64, i64, i64) {
    let old_generation = mixed_scalar(paths, "SELECT generation FROM split_runtime");
    let active = mixed_scalar(
        paths,
        "SELECT count(*) FROM split_jobs WHERE state='leased' AND request_reserved=1 AND generation=(SELECT generation FROM split_runtime)",
    );
    let incoming = mixed_scalar(
        paths,
        "SELECT count(*) FROM messages WHERE account_id=3 AND remote_id='m1'",
    );
    let ready = mixed_list(client, "before-enter", None).await;
    assert_eq!(&ready.revision, before);
    assert_eq!(active, 2);
    assert_eq!(incoming, 0);
    assert_eq!(ready.service_status.pending_count, 2);
    (old_generation, active, incoming)
}

async fn visible_save(terminal: &mut Terminal, name: &str, save: Instant) -> (u128, bool, u128) {
    let first = terminal
        .wait("first visible save progress or success", |f| {
            f.contains("Saving or loading") || f.contains("Manage splits") && f.contains(name)
        })
        .await;
    let feedback_us = save.elapsed().as_micros();
    let initial_pending = first.contains("Saving or loading");
    let accepted_us = if first.contains("Manage splits") && first.contains(name) && !initial_pending
    {
        feedback_us
    } else {
        terminal
            .wait("authoritative saved split manager", |f| {
                f.contains("Manage splits") && f.contains(name) && !f.contains("Saving or loading")
            })
            .await;
        save.elapsed().as_micros()
    };
    (feedback_us, initial_pending, accepted_us)
}

async fn saved_revision(
    paths: &Paths,
    before: &ConfigRevision,
    save: Instant,
) -> (ConfigRevision, u128) {
    let revision = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let bytes = std::fs::read(paths.config_file()).unwrap();
            let revision = ConfigRevision::from_bytes(&bytes);
            if &revision != before {
                break revision;
            }
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        }
    })
    .await
    .expect("single physical Save reaches the private configuration");
    (revision, save.elapsed().as_micros())
}

async fn mixed_create(
    terminal: &mut Terminal,
    paths: &Paths,
    client: &DaemonClient,
    name: &str,
) -> SplitId {
    let before = ConfigRevision::from_bytes(&std::fs::read(paths.config_file()).unwrap());
    let nav_us = open_mixed_editor(terminal).await;
    let (name_us, criterion_us) = fill_mixed_editor(terminal, name).await;
    let (old_generation, active, incoming) = pending_before_save(paths, client, &before).await;
    let save = Instant::now();
    terminal.keys(b"\r");
    let ((feedback_us, initial_pending, accepted_us), (revision, config_observed_us)) = tokio::join!(
        visible_save(terminal, name, save),
        saved_revision(paths, &before, save),
    );
    let result = mixed_list(client, "accepted", None).await;
    let public_us = save.elapsed().as_micros();
    let new_generation = mixed_scalar(paths, "SELECT generation FROM split_runtime");
    assert!(
        new_generation > old_generation,
        "a changed set of split questions retires the original generation"
    );
    let created: Vec<_> = result
        .definitions
        .iter()
        .filter(|d| d.name == name)
        .collect();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].question, CRITERION);
    assert_eq!(result.definitions.len(), 2);
    assert_eq!(result.revision, revision);
    println!(
        "mixed key name={name:?} evaluator=true sync=true generation_before={old_generation} generation_after={new_generation} active_before_enter={active} incoming_before_enter={incoming} nav_us={nav_us} name_us={name_us} criterion_us={criterion_us} save_first_feedback_us={feedback_us} first_feedback_pending={initial_pending} config_observed_us={config_observed_us} manager_accepted_us={accepted_us} public_verified_us={public_us} saved_id={}",
        created[0].id
    );
    actions::close_manager(terminal).await;
    created[0].id
}

struct PinnedThread {
    store: Store,
    identity: ThreadRef,
}

impl PinnedThread {
    fn read(paths: &Paths) -> Self {
        let store = Store::open_reader(&paths.db_file()).unwrap();
        let identity = splits::thread_ref(store.conn(), 1).unwrap().unwrap();
        assert_eq!(
            (identity.account_id, identity.remote_thread_id.as_str()),
            (1, "qa-remote-thread")
        );
        Self { store, identity }
    }

    fn assert_unchanged(&self) {
        assert!(splits::thread_ref(self.store.conn(), 1).unwrap().unwrap() == self.identity);
    }
}

struct RestartState {
    listing: SplitListResponse,
    evaluations: usize,
    config: Vec<u8>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn split_e01_keyboard_create_with_simultaneous_sorting_and_mail_sync() {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _stop = StopsDaemon(&dir);
    let paths = mixed_seed(&dir);
    let mut http = Http::start().await;
    let gmail = IncomingMail::start().await;
    http.hold();
    let (daemon, client) = mixed_daemon(&binary, &dir, &paths, &http, &gmail).await;
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    wait_initial_inbox(&mut terminal).await;
    let clock = Instant::now();
    let held = held_pair(&mut http).await;
    http.automatic();
    gmail.first_poll().await;
    let pinned = PinnedThread::read(&paths);
    let tui = terminal.rail_pid().unwrap();
    mixed_navigation(&mut terminal).await;
    println!(
        "mixed admission Mixed daemon={} tui={tui} evaluator=true first_polls={} gmail_get_started=true eligible_thread={} incarnation={} elapsed_us={}",
        client.daemon().pid,
        http.counts().evaluations,
        pinned.identity.thread_id,
        pinned.identity.incarnation,
        clock.elapsed().as_micros()
    );
    let id = mixed_create(&mut terminal, &paths, &client, SPLIT_NAME).await;

    // Gmail is released first. The old HTTP responses remain owned by the fixture
    // across the configuration generation change and the manual correction.
    select_oldest_thread(&mut terminal).await;
    release_incoming_mail(&mut terminal, &paths, &gmail, &pinned, clock).await;
    exclude_oldest_from_billing(&mut terminal, &paths).await;
    release_late_evaluations(held, clock);
    let before = state_before_restart(&client, &pinned, &http, &paths, id).await;
    terminal.assert_secret_absent(SECRET);
    terminal.finish().await;
    drop(client);
    stop_mixed(&dir, &paths, daemon);
    verify_restart(&binary, &dir, &paths, &http, &gmail, before).await;
    http.finish().await;
}

async fn wait_initial_inbox(terminal: &mut Terminal) {
    terminal
        .wait(
            "Inbox and first projection on the same physical daemon",
            |f| {
                ui::active_scope(f, "All inboxes")
                    && f.contains("subject-0")
                    && ui::sidebar_count(f, "Unsorted", "3")
                    && ui::sidebar_count(f, "Billing", "0")
            },
        )
        .await;
}

async fn select_oldest_thread(terminal: &mut Terminal) {
    terminal
        .wait(
            "saved editor returns to the original unobscured Inbox",
            |frame| {
                ui::active_scope(frame, "All inboxes")
                    && !frame.contains("Command palette")
                    && !frame.contains("Manage splits")
                    && frame.contains("subject-0")
                    && frame.contains("subject-1")
                    && frame.contains("subject-2")
            },
        )
        .await;
    terminal
        .calibration_frame(|f| selected(f, "subject-2"))
        .await
        .expect("restored Inbox keeps the original selected conversation after the editor");
    terminal.keys(b"\x1b[F");
    terminal
        .calibration_frame(|f| selected(f, "subject-0"))
        .await
        .expect("physical Inbox selection pins A thread 1 before the incoming row");
}

async fn release_incoming_mail(
    terminal: &mut Terminal,
    paths: &Paths,
    gmail: &IncomingMail,
    pinned: &PinnedThread,
    clock: Instant,
) {
    pinned.assert_unchanged();
    let release_at = clock.elapsed().as_micros();
    gmail.release();
    terminal
        .wait(
            "incoming mail committed above the retained original row identities",
            |frame| {
                let subjects = [
                    "Incoming mixed witness",
                    "subject-2",
                    "subject-1",
                    "subject-0",
                ];
                let positions: Option<Vec<_>> =
                    subjects.iter().map(|title| frame.find(title)).collect();
                positions.is_some_and(|ordered| ordered.is_sorted())
            },
        )
        .await;
    assert_eq!(
        mixed_scalar(
            paths,
            "SELECT count(*) FROM messages WHERE account_id=3 AND remote_id='m1'"
        ),
        1
    );
    terminal
        .calibration_frame(|f| selected(f, "subject-0"))
        .await
        .expect("incoming Inbox reorder preserves the same focused A conversation without a navigation key");
    pinned.assert_unchanged();
    println!(
        "mixed focus Mixed pinned_thread={} incarnation={} focused_before_and_after=subject-0",
        pinned.identity.thread_id, pinned.identity.incarnation
    );
    println!(
        "mixed gates Mixed gmail_release_us={release_at} gmail_visible_or_control_us={} held_old_jev_responses=2",
        clock.elapsed().as_micros()
    );
}

async fn exclude_oldest_from_billing(terminal: &mut Terminal, paths: &Paths) {
    actions::counts(terminal, UNSORTED, &[("Billing", "2"), (SPLIT_NAME, "2")]).await;
    assert_eq!(members(paths, "Billing"), [1, 3]);
    assert_eq!(members(paths, SPLIT_NAME), [1, 3]);
    actions::scope(terminal, "Billing").await;
    terminal.keys(b"\x1b[F");
    ui::palette(terminal, "Teach me").await;
    terminal
        .wait("correction is for the pinned oldest reader thread", |f| {
            f.contains("Teach me")
                && f.contains("subject-0")
                && f.contains("e Exclude")
                && !f.contains("Command palette")
        })
        .await;
    terminal.keys(b"e");
    terminal
        .wait(
            "one durable manual exclusion with the other overlap intact",
            |f| {
                f.contains("Excluded from Billing.")
                    && members(paths, "Billing") == [3]
                    && members(paths, SPLIT_NAME) == [1, 3]
            },
        )
        .await;
    terminal.keys(b"\x1b");
}

fn release_late_evaluations(held: [Evaluation; 2], clock: Instant) {
    let mut old_server_replies_accepted = 0;
    for reply in held {
        old_server_replies_accepted += usize::from(reply.high());
    }
    println!(
        "mixed gates Mixed old_evaluation_release_us={} old_server_reply_receivers={old_server_replies_accepted}",
        clock.elapsed().as_micros()
    );
}

async fn state_before_restart(
    client: &DaemonClient,
    pinned: &PinnedThread,
    http: &Http,
    paths: &Paths,
    id: SplitId,
) -> RestartState {
    let after = mixed_list(client, "post-correction-and-late-reply", None).await;
    assert_eq!(after.counts.unsorted, Some(2));
    assert_eq!(after.counts.splits[&id], Some(2));
    assert_eq!(after.service_status.pending_count, 0);
    let other = mixed_list(client, "excluded-accounts", Some(vec![2, 3])).await;
    assert_eq!(other.counts.unsorted, after.counts.unsorted);
    assert!(other.counts.splits.values().all(|v| *v == Some(0)));
    pinned.assert_unchanged();
    let before_restart = http.counts().evaluations;
    assert!((2..=6).contains(&before_restart));
    assert_eq!(http.counts().models, 0);
    assert_eq!(
        u32::try_from(before_restart).unwrap(),
        after.service_status.requests_started_today
    );
    RestartState {
        listing: after,
        evaluations: before_restart,
        config: std::fs::read(paths.config_file()).unwrap(),
    }
}

async fn verify_restart(
    binary: &GuardedBinary,
    dir: &tempfile::TempDir,
    paths: &Paths,
    http: &Http,
    gmail: &IncomingMail,
    before: RestartState,
) {
    let (daemon, restarted) = mixed_daemon(binary, dir, paths, http, gmail).await;
    let mut fresh = binary.start(dir, &http.endpoint).await;
    fresh.protect_secret(SECRET);
    actions::counts(&mut fresh, UNSORTED, &[("Billing", "1"), (SPLIT_NAME, "2")]).await;
    println!(
        "mixed restart Mixed daemon={} tui={}",
        restarted.daemon().pid,
        fresh.rail_pid().unwrap()
    );
    let post = mixed_list(&restarted, "restarted", None).await;
    assert_eq!(post.revision, before.listing.revision);
    assert_eq!(post.counts, before.listing.counts);
    assert_eq!(post.definitions, before.listing.definitions);
    assert_eq!(std::fs::read(paths.config_file()).unwrap(), before.config);
    assert_eq!(members(paths, "Billing"), [3]);
    assert_eq!(members(paths, SPLIT_NAME), [1, 3]);
    assert_eq!(http.counts().evaluations, before.evaluations);
    fresh.assert_secret_absent(SECRET);
    fresh.finish().await;
    drop(restarted);
    stop_mixed(dir, paths, daemon);
    let (requests, fetches) = gmail.requests().await;
    assert!((1..=4).contains(&fetches));
    assert!((1..=24).contains(&requests));
    println!(
        "mixed complete Mixed late_answers=2 jev_calls={} gmail_calls={requests} gmail_m1_fetches={fetches} final_unsorted={UNSORTED} billing=[3] created=[1,3] unconsented_members=0 private_socket_removed={}",
        http.counts().evaluations,
        !paths.socket_file().exists()
    );
}
