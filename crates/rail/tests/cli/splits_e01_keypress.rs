//! Opt-in steady-state local list navigation through the real Rail PTY.
use std::fmt::Write as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use rail_core::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use rail_core::paths::Paths;
use rail_core::store::{Store, splits::view::counts};
use serde_json::json;

use super::super::super::{KillsChild, bounded, rail_cmd};
use super::super::e01_terminal::observer::{Color, Frame, NavigationKey, PaintScope};
use super::{GuardedBinary, Http, Terminal, http, ui, write_config};

const WARMUP: usize = 10;
const MEASURED: usize = 100;
const TOP: &str = "Bench-10000";
const SECOND: &str = "Bench-09999";

fn configure(dir: &tempfile::TempDir, enabled: bool) -> Paths {
    let mut text = format!(
        "[general]\nsecrets='file'\n[[accounts]]\nname='reader'\nkind='gmail'\naddress='reader@example.test'\nclient_id='synthetic'\n\
         [split_inboxes]\nenabled={enabled}\naccounts=['reader@example.test']\ndaily_request_limit=1\n\
         [split_inboxes.setup]\nsetup_version=1\nconsent_version=1\ncredential_backend='file'\ncredential_ref='00000000-0000-4000-8000-000000000001'\n"
    );
    for n in 1..=20 {
        writeln!(text, "[[split_inboxes.splits]]\nid='10000000-0000-4000-8000-{n:012}'\nname='Group {n:02}'\nquestion='Does this belong in group {n:02}?'\nfilter=''\nenabled=true\nhide_empty=false\nremove_from_unsorted=false").unwrap();
    }
    write_config(dir, &text);
    let paths = Paths::all_in(dir.path());
    rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
    let config = rail_core::config::load(&paths.config_file()).unwrap();
    if enabled {
        rail_core::splits::hosted_consent::record_fixture_consent(&paths, &config.split_inboxes)
            .unwrap();
        let setup = config.split_inboxes.setup.as_ref().unwrap();
        FileJevKeyStore::new(&paths.data_dir)
            .put(
                &setup.credential_ref,
                &JevApiKey::new(http::SECRET).unwrap(),
            )
            .unwrap();
    }
    // The real daemon first publishes this configuration on the empty fixture. The
    // synthetic stable snapshot is then populated in one transaction before the UI opens.
    drop(Store::open(&paths.db_file()).unwrap());
    paths
}

async fn published(paths: &Paths, enabled: bool, daemon: &mut KillsChild) {
    let reader = Store::open_reader(&paths.db_file()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            daemon.0.as_mut().unwrap().try_wait().unwrap().is_none(),
            "fixture daemon exited"
        );
        let account_ready: bool = reader
            .conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE address='reader@example.test')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if account_ready && (!enabled || split_groups_ready(&reader)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "daemon failed to publish fixture configuration"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn split_groups_ready(reader: &Store) -> bool {
    let installed: bool = reader.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='split_runtime')",
        [], |r| r.get(0),
    ).unwrap();
    installed
        && reader
            .conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE enabled=1 AND ready=1)
         AND (SELECT count(*) FROM split_definitions WHERE enabled=1)=20",
                [],
                |r| r.get(0),
            )
            .unwrap()
}

fn populate(paths: &Paths, enabled: bool) {
    let store = Store::open(&paths.db_file()).unwrap();
    let tx = store.conn().unchecked_transaction().unwrap();
    tx.execute_batch(
        "INSERT INTO folders(id,account_id,remote_id,name,kind) SELECT 1,id,'inbox','Inbox','inbox' FROM accounts;
         WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<10000)
         INSERT INTO threads(id,account_id,remote_id,subject,participants,last_date,message_count,unread_count)
         SELECT n,a.id,printf('thread-%05d',n),printf('Bench-%05d',n),
            '[{\"address\":\"sender@example.test\",\"name\":\"Sender\"}]',1700000000+n,1,1
         FROM ids JOIN accounts a;
         INSERT INTO messages(id,account_id,thread_id,remote_id,subject,from_json,to_json,date,internal_date,snippet,body_text,body_fetched_at)
         SELECT id,account_id,id,printf('message-%05d',id),subject,participants,'[{\"address\":\"reader@example.test\"}]',
                last_date,last_date*1000,'synthetic','synthetic',1 FROM threads;
         INSERT INTO message_folders SELECT id,1 FROM messages;"
    ).unwrap();
    if enabled {
        tx.execute_batch(
            "INSERT INTO split_thread_state(thread_id,incarnation,dirty_revision,prepared_revision,input_hash,completeness)
         SELECT id,printf('20000000-0000-4000-8000-%012d',id),1,1,'fixture-input','complete' FROM threads;
         INSERT INTO split_rules(id,account_id,split_id,scope,subject,thread_id,decision,revision,updated_at)
         SELECT printf('30000000-0000-4000-8000-%012d',t.id),t.account_id,d.id,'conversation',t.remote_id,t.id,'include',1,1700000000
         FROM threads t JOIN split_definitions d ON d.position=(t.id-1)%20;
         INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,removal_safe)
         SELECT r.thread_id,r.split_id,d.definition_hash,'fixture-input','included','conversation',0
         FROM split_rules r JOIN split_definitions d ON r.split_id=d.id;"
        ).unwrap();
    }
    tx.commit().unwrap();
    assert_fixture(paths, enabled);
}

fn assert_fixture(paths: &Paths, enabled: bool) {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let links: i64 = store.conn().query_row("SELECT count(DISTINCT m.thread_id) FROM messages m JOIN message_folders mf ON mf.message_id=m.id JOIN folders f ON f.id=mf.folder_id WHERE f.kind='inbox'", [], |r| r.get(0)).unwrap();
    assert_eq!(links, 10_000);
    if !enabled {
        let split_tables: i64 = store
            .conn()
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'split_*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(split_tables, 0);
        return;
    }
    let account: i64 = store
        .conn()
        .query_row(
            "SELECT id FROM accounts WHERE address='reader@example.test'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let actual = counts(store.conn(), &[account]).unwrap();
    assert_eq!(actual.unsorted, Some(10_000));
    assert_eq!(actual.splits.len(), 20);
    assert!(actual.splits.values().all(|v| *v == Some(500)));
}

// The unconfigured default theme paints the selected subject black on cyan. Check
// every cell in both unique known subjects before allowing an observed grid as an oracle.
fn selection(frame: &Frame, top: bool) -> bool {
    if (frame.cols, frame.rows) != (120, 40) || !frame.alternate {
        return false;
    }
    [(TOP, top), (SECOND, !top)]
        .iter()
        .all(|(subject, selected)| {
            let mut found = 0;
            for row in frame.cells.chunks_exact(frame.cols) {
                for span in row.windows(subject.len()) {
                    if span
                        .iter()
                        .zip(subject.bytes())
                        .all(|(c, b)| !c.continuation && c.text.as_bytes() == [b])
                    {
                        if !span.iter().all(|c| {
                            (c.style.bg == Color::Indexed(6) && c.style.fg == Color::Indexed(0))
                                == *selected
                        }) {
                            return false;
                        }
                        found += 1;
                    }
                }
            }
            found == 1
        })
}

async fn measure(
    terminal: &mut Terminal,
    block: usize,
    enabled: bool,
) -> Result<Vec<u64>, super::super::e01_terminal::observer::Fault> {
    terminal.calibration_frame(|f| selection(f, true)).await?;
    terminal.keys(NavigationKey::Down.bytes());
    let bottom = terminal.calibration_frame(|f| selection(f, false)).await?;
    terminal.keys(NavigationKey::Up.bytes());
    let top = terminal.calibration_frame(|f| selection(f, true)).await?;
    terminal.capture(&format!("keypress-block-{block}-enabled-{enabled}-top"));
    terminal.initialize_observer(PaintScope::FullFrame)?;
    for i in 0..WARMUP + MEASURED {
        let (pre, target, key) = if i % 2 == 0 {
            (&top, &bottom, NavigationKey::Down)
        } else {
            (&bottom, &top, NavigationKey::Up)
        };
        terminal
            .observe_key((i + 1) as u64, pre.clone(), target.clone(), key)
            .await?;
    }
    Ok(terminal.matched_latencies())
}

async fn block(binary: &GuardedBinary, block: usize, enabled: bool) -> Vec<u64> {
    let dir = tempfile::tempdir().unwrap();
    let paths = configure(&dir, enabled);
    let http = Http::start().await;
    let child = binary
        .fixture_daemon(&dir, &http.endpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut daemon = KillsChild(Some(child));
    published(&paths, enabled, &mut daemon).await;
    populate(&paths, enabled);
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(http::SECRET);
    terminal
        .wait("settled ordinary Inbox and split mode", |s| {
            ui::active_scope(s, "All inboxes")
                && s.contains(TOP)
                && s.contains(SECOND)
                && if enabled {
                    ui::sidebar_ready(s) && ui::sidebar_count(s, "Group 01", "500")
                } else {
                    !ui::sidebar_ready(s)
                }
        })
        .await;
    let samples = measure(&mut terminal, block, enabled).await;
    terminal.finish().await;
    assert_fixture(&paths, enabled);
    assert_eq!(
        http.counts().evaluations,
        0,
        "local cached navigation performs no evaluation"
    );
    stop_fixture_daemon(&dir, &mut daemon).await;
    http.finish().await;
    let samples = samples.expect("every planned key matched its complete prequalified target");
    assert_eq!(samples.len(), WARMUP + MEASURED);
    println!(
        "keypress_block {}",
        json!({"block":block,"enabled":enabled,"warmup":WARMUP,"samples":MEASURED,"geometry":[120,40],"keys":["1b5b42","1b5b41"],"elapsed_ns":samples})
    );
    samples[WARMUP..].to_vec()
}

async fn stop_fixture_daemon(dir: &tempfile::TempDir, daemon: &mut KillsChild) {
    assert!(
        bounded(rail_cmd(dir).args(["daemon", "stop"]))
            .status
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = daemon.0.as_mut().unwrap().try_wait().unwrap() {
            assert!(status.success());
            daemon.0.take();
            break;
        }
        assert!(Instant::now() < deadline, "owned daemon failed to exit");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
#[ignore = "offline replay of a retained stock Inbox PTY stream"]
fn split_keypress_replay_stock_calibration() {
    use super::super::e01_terminal::observer::Parser;
    use std::io::Read;
    let path = std::env::var_os("RAIL_KEYPRESS_REPLAY").expect("path to retained PTY bytes");
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() <= 8 * 1024 * 1024);
    let leave = b"\x1b[?1049l";
    let cut = bytes
        .windows(leave.len())
        .rposition(|s| s == leave)
        .expect("alternate screen restored");
    let mut parser = Parser::new(120, 40).unwrap();
    for chunk in bytes[..cut].chunks(17) {
        parser.feed(chunk).unwrap();
    }
    assert!(parser.complete());
    parser.frame.validate().unwrap();
    assert!(
        selection(&parser.frame, true),
        "actual captured top row has default highlight"
    );
    for chunk in bytes[cut..].chunks(13) {
        parser.feed(chunk).unwrap();
    }
    assert!(parser.complete() && !parser.frame.alternate);
    parser.frame.validate().unwrap();
    assert_eq!(parser.offset(), bytes.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "serialized built-binary PTY latency measurement; use --exact --ignored --nocapture"]
async fn split_keypress_to_render_10000_threads_20_splits() {
    let binary = GuardedBinary::qualify().await;
    let mut arms = [Vec::new(), Vec::new()];
    for (i, enabled) in [false, true, true, false].into_iter().enumerate() {
        arms[usize::from(enabled)].extend(block(&binary, i, enabled).await);
    }
    for (enabled, mut values) in [false, true].into_iter().zip(arms) {
        values.sort_unstable();
        assert_eq!(values.len(), 2 * MEASURED);
        let p95 = values[(values.len() * 95).div_ceil(100) - 1];
        println!(
            "keypress_summary {}",
            json!({"enabled":enabled,"threads":10000,"splits":20,"samples":values.len(),"warmups":2*WARMUP,"machine_arch":std::env::consts::ARCH,"os":std::env::consts::OS,"logical_cpu":std::thread::available_parallelism().unwrap().get(),"debug_assertions":cfg!(debug_assertions),"endpoint":"before write to first observed complete expected terminal state","poll_ms":10,"percentile":"nearest-rank","p50_ns":values[values.len().div_ceil(2)-1],"p95_ns":p95,"target_ns":50_000_000,"within_target":p95<50_000_000})
        );
    }
}
