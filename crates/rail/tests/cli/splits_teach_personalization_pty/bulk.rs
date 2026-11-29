//! Physical bulk review, signed practice, and grouped Undo in a disconnected profile.
use std::path::{Path, PathBuf};
use std::time::Duration;

use rail_core::ops::op;
use rail_core::splits::RuleDecision;
use rail_core::splits::personalization::{BanditFeedback, BanditModel, Features, HumanReward};
use rail_core::store::Store;

use super::fixture::{DISABLED_ENDPOINT, Daemon, Profile, SID};
use super::{Terminal, select_teach};

fn examples(profile: &Profile) -> Vec<(i64, i64, i64, Option<i64>)> {
    let store = Store::open_reader(&profile.paths.db_file()).unwrap();
    store
        .conn()
        .prepare("SELECT account_id, thread_id, decision, shown FROM split_personal_examples ORDER BY thread_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

async fn binary(profile: &Profile) -> PathBuf {
    let binary = std::env::var_os("RAIL_PERSONAL_QA_BIN")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_rail")), PathBuf::from);
    let digest = Terminal::fingerprint(&profile.dir, &binary).await;
    if let Ok(expected) = std::env::var("RAIL_PERSONAL_QA_SHA256") {
        assert_eq!(digest, expected);
    }
    binary
}

async fn mark_oldest_two(profile: &Profile, binary: &Path, visible: &str) -> Terminal {
    let mut tui =
        Terminal::start_feature_off(&profile.dir, DISABLED_ENDPOINT, binary, DISABLED_ENDPOINT)
            .await;
    tui.resize(150, 40);
    tui.wait("known fixture row presented", |page| {
        page.to_ascii_lowercase().contains("inbox") && page.contains(visible)
    })
    .await;
    tui.keys(b"\x1b[F\x1b[A ");
    tui.wait("first physical selection", |page| {
        page.contains("1 selected")
    })
    .await;
    tui.keys(b" ");
    tui.wait("second physical selection", |page| {
        page.contains("2 selected")
    })
    .await;
    tui.keys(b":");
    tui.wait("palette open", |page| page.contains("Command palette"))
        .await;
    tui.keys(b"Teach me");
    tui.wait("matched bulk action", |page| {
        page.matches("Teach me").count() >= 2
    })
    .await;
    tui.keys(b"\r");
    tui.wait("Operations selected and ready for review", |page| {
        page.contains("Enter Review") && page.contains("> Operations")
    })
    .await;
    tui.keys(b"\r");
    tui
}

async fn close_dialog(mut tui: Terminal) {
    tui.keys(b"\x1b");
    let inbox = tui
        .wait("modal closed", |p| {
            !p.contains("Teach selected conversations") && p.to_ascii_lowercase().contains("inbox")
        })
        .await;
    assert!(
        !inbox.contains("1 selected") && !inbox.contains("2 selected"),
        "filing the group must release its marks before the next command\n{inbox}"
    );
    tui.keys(b"d");
    tui.wait(
        "the next action names only the cursor conversation",
        |page| page.contains("Trash \""),
    )
    .await;
    tui.keys(b"\x1b");
    tui.wait("trash canceled", |page| !page.contains("Trash?"))
        .await;
    tui.finish().await;
}

async fn assert_published_practice(profile: &Profile, daemon: &Daemon, account: i64) {
    let job = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let info = daemon
                .client
                .call::<op::DaemonInfoOp>(&Default::default())
                .await
                .unwrap();
            if let Some(job) = info.last_split_training {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the physically reversed practice suggestion publishes its training result");
    assert_eq!(job.signed_examples, 1);
    assert_eq!(job.backend, "cpu");
    assert!(job.device_name.is_none());
    assert!(job.fallback_reason.is_none());
    let reader = Store::open_reader(&profile.paths.db_file()).unwrap();
    let (features, weights): (Vec<u8>, Vec<u8>) = reader
        .conn()
        .query_row(
            "SELECT e.features,m.weights FROM split_personal_examples e \
             JOIN split_reward_models m USING(account_id,split_id) \
             WHERE e.account_id=?1 AND e.split_id=?2 AND e.shown=-1 AND e.decision=1 \
             AND m.wanted=m.active AND m.active>0",
            (account, SID),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let mut reference = BanditModel::default();
    reference.update(&BanditFeedback {
        features: Features::decode(&features).expect("captured practice features"),
        shown: RuleDecision::Exclude,
        reward: HumanReward::Reverse,
    });
    assert_eq!(reference.encode(), weights);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_bulk_teach_marks_real_rows_and_restores_unsigned_group() {
    let mut profile = Profile::new();
    let sender = "briefs@bridge.example.test";
    let body = "The office received the requested lunch choices and table numbers.";
    let first = profile.arrive(0, "Cafeteria planning", body, sender);
    let second = profile.arrive(0, "Kitchen meeting", body, sender);
    let twin = profile.arrive(1, "Cafeteria planning", body, sender);
    let binary = binary(&profile).await;
    let daemon = Daemon::start(&profile, &binary).await;
    let mut tui = mark_oldest_two(&profile, &binary, "Kitchen").await;
    tui.wait("both unsigned rows actually painted", |page| {
        page.contains("Cafeteria planning")
            && page.contains("Kitchen meeting")
            && page.contains("Reviewed 2/2")
            && page.matches("Unsigned example").count() == 2
    })
    .await;
    assert!(examples(&profile).is_empty());
    tui.keys(b"e");
    tui.wait("one group saved", |page| {
        page.contains("Saved 2 conversations") && page.contains("Undo group")
    })
    .await;
    let selected = [profile.thread(&first), profile.thread(&second)];
    assert_eq!(
        examples(&profile),
        selected
            .iter()
            .map(|t| (t.account_id, t.thread_id, -1, None))
            .collect::<Vec<_>>()
    );
    assert_ne!(profile.thread(&twin).account_id, selected[0].account_id);
    tui.keys(b"u");
    tui.wait("group undone", |page| {
        page.contains("restored") || page.to_ascii_lowercase().contains("undone")
    })
    .await;
    assert!(examples(&profile).is_empty());
    close_dialog(tui).await;
    check_single_row_after_undo(&profile, &binary).await;
    daemon.stop().await;
}

async fn check_single_row_after_undo(profile: &Profile, binary: &Path) {
    let mut fresh =
        Terminal::start_feature_off(&profile.dir, DISABLED_ENDPOINT, binary, DISABLED_ENDPOINT)
            .await;
    select_teach(&mut fresh, "Kitchen meeting", 1).await;
    fresh.keys(b"\x1b");
    fresh
        .wait("single conversation modal closed", |p| {
            !p.contains("Only this conversation:") && p.to_ascii_lowercase().contains("inbox")
        })
        .await;
    fresh.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_bulk_teach_offers_practice_and_files_unlearnable_row() {
    let mut profile = Profile::new();
    let sender = "briefs@bridge.example.test";
    let rich = profile.arrive(
        0,
        "Cafeteria planning",
        "Please choose a sandwich filling for the quarterly team lunch.",
        sender,
    );
    let brief = profile.arrive(0, "OK", "OK", sender);
    let binary = binary(&profile).await;
    let daemon = Daemon::start(&profile, &binary).await;
    let mut tui = mark_oldest_two(&profile, &binary, "Cafeteria").await;
    tui.wait("cold suggestion withheld; minimal row files only", |p| {
        p.contains("Reviewed 2/2")
            && p.contains("Unsigned example")
            && p.contains("File only")
            && !p.contains("Practice suggestion:")
    })
    .await;
    tui.keys(b"p");
    tui.wait("opted-in physical practice direction shown", |p| {
        p.contains("Reviewed 2/2")
            && p.contains("Practice suggestion: Exclude")
            && p.contains("File only")
            && p.contains("Include all")
    })
    .await;
    assert!(examples(&profile).is_empty());
    tui.keys(b"i");
    tui.wait("group saved with one practice and one filing", |p| {
        p.contains("Saved 2 conversations") && p.contains("Undo group")
    })
    .await;
    assert_practice_filing(&profile, &daemon, &rich, &brief).await;
    tui.keys(b"u");
    tui.wait("one undo covers both kinds of row", |p| {
        p.to_ascii_lowercase().contains("undone")
    })
    .await;
    assert!(examples(&profile).is_empty());
    close_dialog(tui).await;
    daemon.stop().await;
}

async fn assert_practice_filing(profile: &Profile, daemon: &Daemon, rich: &str, brief: &str) {
    let rich = profile.thread(rich);
    let brief = profile.thread(brief);
    assert_eq!(
        examples(profile),
        vec![(rich.account_id, rich.thread_id, 1, Some(-1))]
    );
    let store = Store::open_reader(&profile.paths.db_file()).unwrap();
    let choice: String = store
        .conn()
        .query_row(
            "SELECT decision FROM split_rules WHERE scope='conversation' AND thread_id=?1",
            [brief.thread_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(choice, "include");
    drop(store);
    assert_published_practice(profile, daemon, rich.account_id).await;
}
