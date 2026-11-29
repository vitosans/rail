//! The expected assignments and message text were fixed before the model was changed.
//! No provider credentials or external services participate in this test.
use std::path::{Path, PathBuf};
use std::time::Duration;

use rail_core::daemon::DaemonClient;
use rail_core::ops::drafts::DraftSaveRequest;
use rail_core::ops::op;
use rail_core::ops::splits::{
    SplitListRequest, SplitTeachApplyRequest, SplitTeachFeedback, SplitTeachFeedbackRequest,
    SplitTeachReadRequest, SplitTeachReadResponse,
};
use rail_core::splits::{ResolutionKind, ResolutionSource, RuleDecision};
use rail_core::store::Store;
use rail_core::store::drafts::DraftKind;
use serde::Deserialize;

use super::fixture::{ACCOUNTS, Daemon, Profile};
use super::{Terminal, open_teach, select_teach};

#[derive(Deserialize)]
struct Cases {
    sender: String,
    teach: Vec<[String; 3]>,
    held_out: Vec<[String; 3]>,
    expectations: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

fn cases() -> Cases {
    serde_json::from_str(include_str!("reward_cases.json")).unwrap()
}

fn binary() -> PathBuf {
    std::env::var_os("RAIL_PERSONAL_QA_BIN")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_rail")), PathBuf::from)
}

async fn fingerprint(profile: &Profile, bin: &Path) {
    let digest = Terminal::fingerprint(&profile.dir, bin).await;
    if let Ok(wanted) = std::env::var("RAIL_PERSONAL_QA_SHA256") {
        assert_eq!(digest, wanted);
    }
    println!(
        "frozen reward QA executable={} sha256={digest}",
        bin.display()
    );
}

fn arrivals(profile: &mut Profile, cases: &Cases, dataset: &[[String; 3]]) -> Vec<[String; 2]> {
    dataset
        .iter()
        .map(|[_, subject, body]| {
            [0, 1].map(|account| profile.arrive(account, subject, body, &cases.sender))
        })
        .collect()
}

async fn read(profile: &Profile, client: &DaemonClient, remote: &str) -> SplitTeachReadResponse {
    let thread = profile.thread(remote);
    let view = client
        .call::<op::SplitList>(&SplitListRequest {
            accounts: Some(vec![thread.account_id]),
        })
        .await
        .unwrap();
    assert_eq!(
        view.service_status.requests_started_today, 0,
        "offline fixture"
    );
    client
        .call::<op::SplitTeachRead>(&SplitTeachReadRequest {
            thread,
            expected_revision: view.revision,
        })
        .await
        .unwrap()
}

fn classification(response: &SplitTeachReadResponse) -> &'static str {
    let value = response.rules.resolutions.values().next().unwrap();
    match (value.kind, value.source) {
        (ResolutionKind::Included, ResolutionSource::Personal) => "included/personal",
        (ResolutionKind::Excluded, ResolutionSource::Personal) => "excluded/personal",
        (
            ResolutionKind::Pending | ResolutionKind::Uncertain | ResolutionKind::Error,
            ResolutionSource::None,
        ) => "abstain",
        _ => "unexpected source or resolution",
    }
}

async fn expect_case(
    profile: &Profile,
    client: &DaemonClient,
    remote: &str,
    expected: &str,
    stage: &str,
) -> SplitTeachReadResponse {
    let mut observed = String::new();
    let result = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let current = read(profile, client, remote).await;
            observed = classification(&current).into();
            let split = *current.rules.resolutions.keys().next().unwrap();
            let thread = &current.thread;
            let filed = profile.rows(thread.account_id, Some(split)).contains(&thread.thread_id);
            let unsorted = profile.rows(thread.account_id, None).contains(&thread.thread_id);
            let version: Option<i64> = Store::open_reader(&profile.paths.db_file()).unwrap().conn()
                .query_row("SELECT max(reward_version) FROM split_memberships WHERE thread_id=?1 AND split_id=?2",
                    (thread.thread_id, split.to_string()), |row| row.get(0)).unwrap();
            let must_be_learned = expected != "abstain" && !stage.starts_with("unsigned anchor");
            if observed == expected && filed == (expected == "included/personal") && unsorted != filed
                && (!must_be_learned || version.is_some_and(|value| value > 0)) {
                println!("stage={stage} remote={remote} account={} expected={expected} observed={observed} filed={filed} unsorted={unsorted} reward_version={version:?}", thread.account_address);
                return current;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }).await;
    result.unwrap_or_else(|_| {
        panic!("stage={stage} thread={remote} expected {expected}, last observed {observed}")
    })
}

async fn leave(tui: &mut Terminal, subject: &str) {
    tui.keys(b"\x1b");
    tui.wait("Escape restores the physical Inbox", |frame| {
        frame.contains("Inbox")
            && frame.contains(subject)
            && !frame.contains("Only this conversation:")
    })
    .await;
}

async fn train(
    profile: &Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    remote: &str,
    subject: &str,
    account: usize,
    answer: u8,
) {
    let shown = read(profile, client, remote).await;
    let before = signed_count(profile);
    let include = reveal_suggestion(tui, account).await;
    let accepted = include == (answer == b'i');
    let heading = format!("Only this conversation: {subject}");
    let owner = format!("Account: {}", ACCOUNTS[account]);
    let saved = if answer == b'i' {
        "Saved example: Include"
    } else {
        "Saved example: Exclude"
    };
    tui.keys(if accepted { b"\r" } else { b"r" });
    // Undo is offered while the write is pending. The saved example comes from the readback.
    tui.wait_for_draw(
        "the selected conversation shows its saved decision",
        |frame| {
            frame.contains(&heading)
                && frame.contains(&owner)
                && frame.contains(saved)
                && frame.contains("Feedback saved. Local learning queued.")
                && frame.contains("u Undo")
        },
    )
    .await;
    let current = read(profile, client, remote).await;
    let (stored_shown, stored_decision): (i64, i64) = Store::open_reader(&profile.paths.db_file())
        .unwrap()
        .conn()
        .query_row(
            "SELECT shown,decision FROM split_personal_examples WHERE thread_id=?1",
            [current.thread.thread_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored_shown, if include { 1 } else { -1 });
    assert_eq!(stored_decision, if answer == b'i' { 1 } else { -1 });
    assert_eq!(signed_count(profile), before + 1);
    assert_feedback_replay_rejected(profile, client, &shown, accepted, before).await;
    println!(
        "signed thread={remote} account={} proposal={:?} shown={stored_shown} decision={stored_decision} key={}",
        current.thread.account_address,
        shown.proposals,
        if accepted { "Enter" } else { "r" }
    );
    assert_eq!(current.thread.account_address, ACCOUNTS[account]);
    assert_eq!(
        current.lessons.len(),
        1,
        "one explicitly saved example for this conversation"
    );
}

async fn reveal_suggestion(tui: &mut Terminal, account: usize) -> bool {
    tui.keys(b"t");
    let frame = tui
        .wait("the action and account are rendered", |frame| {
            frame.contains(ACCOUNTS[account])
                && frame.contains("Operations")
                && (frame.contains("Local suggestion:")
                    || frame.contains("Try a practice suggestion"))
        })
        .await;
    let frame = if frame.contains("Try a practice suggestion") {
        tui.keys(b"p");
        tui.wait("a practice action has been physically revealed", |frame| {
            frame.contains("Practice suggestion:") && frame.contains("Enter Accept")
        })
        .await
    } else {
        frame
    };
    let include = frame.contains("suggestion: Include");
    assert!(include || frame.contains("suggestion: Exclude"));
    include
}

async fn assert_feedback_replay_rejected(
    profile: &Profile,
    client: &DaemonClient,
    shown: &SplitTeachReadResponse,
    accepted: bool,
    before: i64,
) {
    let split = *shown.rules.resolutions.keys().next().unwrap();
    let replay = client
        .call::<op::SplitTeachFeedback>(&SplitTeachFeedbackRequest {
            thread: shown.thread.clone(),
            split_id: split,
            proposal: shown.proposals[&split].clone(),
            feedback: if accepted {
                SplitTeachFeedback::Accept
            } else {
                SplitTeachFeedback::Reject
            },
            expected_revision: shown.rules.revision.clone(),
            expected_rules_revision: shown.rules.rules_revision,
            expected_epoch: shown.epoch,
        })
        .await
        .expect_err("a second use of the displayed proposal must be refused");
    assert_eq!(
        replay.detail.as_ref().map(|detail| detail.get().as_str()),
        Some("conflict")
    );
    assert_eq!(
        signed_count(profile),
        before + 1,
        "a repeated key cannot add a reward"
    );
}

fn signed_count(profile: &Profile) -> i64 {
    Store::open_reader(&profile.paths.db_file())
        .unwrap()
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM split_personal_examples WHERE shown IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

async fn commit_local_draft(profile: &Profile, client: &DaemonClient, token: &str) {
    let request = DraftSaveRequest {
        account: "Lake".into(),
        draft: None,
        kind: DraftKind::New,
        reply_to: None,
        to: vec![],
        cc: vec![],
        bcc: vec![],
        subject: "Fixture writer notification".into(),
        body: "Disposable local draft.".into(),
        attachments: vec![],
        client_token: token.into(),
    };
    let answer = client.call::<op::DraftSave>(&request).await.unwrap();
    let reader = Store::open_reader(&profile.paths.db_file()).unwrap();
    let saved = reader.draft(answer.draft).unwrap().unwrap();
    assert_eq!(saved.subject, request.subject);
    assert_eq!(saved.account_id, profile.accounts[1]);
}

async fn legacy_outage_anchor(
    profile: &Profile,
    client: &DaemonClient,
    remote: &str,
    decision: RuleDecision,
) {
    let old = read(profile, client, remote).await;
    let split = *old.rules.resolutions.keys().next().unwrap();
    let before = signed_count(profile);
    client
        .call::<op::SplitTeachApply>(&SplitTeachApplyRequest {
            thread: old.thread,
            split_id: split,
            decision,
            learn_similar: true,
            forget_example: false,
            expected_revision: old.rules.revision,
            expected_rules_revision: old.rules.rules_revision,
            expected_epoch: old.epoch,
        })
        .await
        .unwrap();
    assert_eq!(
        signed_count(profile),
        before,
        "a legacy demonstration is unsigned"
    );
}

const ONE_OFF_SUBJECT: &str = "Individual action control";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_reward_frozen_accounts_pty() {
    let cases = cases();
    let mut profile = Profile::new();
    let binary = binary();
    fingerprint(&profile, &binary).await;
    let learned = arrivals(&mut profile, &cases, &cases.teach);
    let historical = arrivals(&mut profile, &cases, &cases.held_out);
    let one_off = profile.arrive(0, ONE_OFF_SUBJECT, &cases.teach[0][2], &cases.sender);
    let daemon = Daemon::start(&profile, &binary).await;
    assert_abstentions(&profile, &daemon.client, &historical, "silence").await;
    give_signed_rewards(
        &mut profile,
        &daemon.client,
        &binary,
        &cases,
        &learned,
        &one_off,
    )
    .await;

    let fresh = arrivals(&mut profile, &cases, &cases.held_out);
    // These fixture batches are committed from this test process. Real provider batches
    // increment the daemon writer's watch after commit. An ordinary local draft commit
    // increments that same watch without changing a filing, lesson, or model version.
    commit_local_draft(&profile, &daemon.client, "after-fixture-arrivals").await;
    for (stage, runs) in [("historical", &historical), ("arrival", &fresh)] {
        assert_frozen_filings(&profile, &daemon.client, &cases, runs, stage).await;
    }
    daemon.stop().await;
    let daemon = Daemon::start(&profile, &binary).await;
    let restarted = arrivals(&mut profile, &cases, &cases.held_out);
    commit_local_draft(&profile, &daemon.client, "after-fixture-restart-arrivals").await;
    assert_frozen_filings(&profile, &daemon.client, &cases, &restarted, "restart").await;
    forget_drill_example(
        &mut profile,
        &daemon.client,
        &binary,
        &cases,
        &learned[0][0],
        &restarted[0][1],
    )
    .await;
    daemon.stop().await;
}

async fn give_signed_rewards(
    profile: &mut Profile,
    client: &DaemonClient,
    binary: &Path,
    cases: &Cases,
    learned: &[[String; 2]],
    one_off: &str,
) {
    let mut tui = open_teach(profile, binary, ONE_OFF_SUBJECT, 10).await;
    let controls =
        one_off_controls(profile, client, cases, &mut tui, one_off, ONE_OFF_SUBJECT).await;
    teach_drill_after_undo(
        profile,
        client,
        &mut tui,
        &cases.teach[0][1],
        &learned[0][0],
        &controls[0][0],
    )
    .await;
    teach_other_rewards(profile, client, &mut tui, cases, learned).await;
    tui.finish().await;
}

async fn assert_abstentions(
    profile: &Profile,
    client: &DaemonClient,
    pairs: &[[String; 2]],
    stage: &str,
) {
    for pair in pairs {
        for remote in pair {
            expect_case(profile, client, remote, "abstain", stage).await;
        }
    }
}

async fn one_off_controls(
    profile: &mut Profile,
    client: &DaemonClient,
    cases: &Cases,
    tui: &mut Terminal,
    one_off: &str,
    one_off_subject: &str,
) -> Vec<[String; 2]> {
    tui.keys(b"e");
    tui.wait("one-off Exclude commits", |frame| {
        frame.contains("Excluded from Operations.")
    })
    .await;
    assert!(read(profile, client, one_off).await.lessons.is_empty());
    tui.keys(b"t");
    tui.wait("consent was offered", |frame| {
        frame.contains(ACCOUNTS[0]) && frame.to_lowercase().contains("similar")
    })
    .await;
    tui.keys(b"\x1b");
    tui.wait("canceled consent restores choices", |frame| {
        frame.contains("i Include") && frame.contains("e Exclude")
    })
    .await;
    assert!(read(profile, client, one_off).await.lessons.is_empty());
    let controls = arrivals(profile, cases, &cases.held_out);
    assert_abstentions(profile, client, &controls, "canceled/one-off").await;
    assert_eq!(
        signed_count(profile),
        0,
        "silence, one-off and canceled consent"
    );
    leave(tui, one_off_subject).await;
    controls
}

async fn teach_drill_after_undo(
    profile: &Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    drill: &str,
    learned: &str,
    control: &str,
) {
    select_teach(tui, drill, 0).await;
    train(profile, client, tui, learned, drill, 0, b'e').await;
    tui.keys(b"u");
    tui.wait("real Undo restores the prior choice", |frame| {
        frame.contains("Split choices restored.")
    })
    .await;
    let undone = read(profile, client, learned).await;
    assert!(undone.lessons.is_empty());
    assert_eq!(signed_count(profile), 0);
    expect_case(profile, client, control, "abstain", "undo").await;
    train(profile, client, tui, learned, drill, 0, b'e').await;
    leave(tui, drill).await;
}

async fn teach_other_rewards(
    profile: &mut Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    cases: &Cases,
    learned: &[[String; 2]],
) {
    let drill = &cases.teach[0][1];
    let outage = &cases.teach[1][1];
    let anchors = arrivals(profile, cases, &cases.teach[1..]);
    for (slot, account, subject, up, answer) in [
        (0, 1, drill, 1, b'i'),
        (1, 0, outage, 2, b'i'),
        (1, 1, outage, 3, b'e'),
    ] {
        let remote = &learned[slot][account];
        if slot == 1 {
            // An older explicit demonstration gives this new context a binary filing.
            // The fresh, separate training row can now receive a signed Enter/r click.
            let decision = if account == 0 {
                RuleDecision::Include
            } else {
                RuleDecision::Exclude
            };
            legacy_outage_anchor(profile, client, &anchors[0][account], decision).await;
            expect_case(
                profile,
                client,
                remote,
                if account == 0 {
                    "included/personal"
                } else {
                    "excluded/personal"
                },
                "unsigned anchor before physical reward",
            )
            .await;
        }
        select_teach(tui, subject, up).await;
        train(profile, client, tui, remote, subject, account, answer).await;
        leave(tui, subject).await;
    }
}

async fn assert_frozen_filings(
    profile: &Profile,
    client: &DaemonClient,
    cases: &Cases,
    runs: &[[String; 2]],
    stage: &str,
) {
    for (idx, [key, _, _]) in cases.held_out.iter().enumerate() {
        for (account, name) in ["river", "lake"].iter().enumerate() {
            expect_case(
                profile,
                client,
                &runs[idx][account],
                &cases.expectations[*name][key],
                stage,
            )
            .await;
        }
    }
}

async fn forget_drill_example(
    profile: &mut Profile,
    client: &DaemonClient,
    binary: &Path,
    cases: &Cases,
    learned: &str,
    other: &str,
) {
    let drill = &cases.teach[0][1];
    let mut tui = open_teach(profile, binary, drill, 0).await;
    tui.keys(b"t");
    tui.wait("Forget is offered for this example", |frame| {
        frame.contains("f Forget") && frame.contains(ACCOUNTS[0])
    })
    .await;
    tui.keys(b"f");
    tui.wait("the specific example was forgotten", |frame| {
        frame.contains("Local example forgotten.")
    })
    .await;
    let forgotten = read(profile, client, learned).await;
    assert!(forgotten.lessons.is_empty());
    assert_eq!(signed_count(profile), 3);
    assert_eq!(
        forgotten.rules.resolutions.values().next().unwrap().source,
        ResolutionSource::Conversation
    );
    let probe = profile.arrive(0, drill, &cases.teach[0][2], &cases.sender);
    expect_case(profile, client, &probe, "abstain", "forget").await;
    expect_case(
        profile,
        client,
        other,
        "included/personal",
        "other account after forget",
    )
    .await;
    leave(&mut tui, drill).await;
    tui.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_reward_held_learner_serves_terminal_and_writer() {
    let cases = cases();
    let mut profile = Profile::new();
    let [_, subject, text] = &cases.teach[1];
    let lesson = profile.arrive(0, subject, text, &cases.sender);
    let other_subject = "Independent navigation row";
    profile.arrive(
        1,
        other_subject,
        "Fiction book discussion at noon.",
        &cases.sender,
    );
    let repeat = profile.arrive(0, "Replacement service bulletin", text, &cases.sender);
    let (binary, gate) = gated_binary(&profile).await;
    let daemon = Daemon::start_with_latch(&profile, &binary, Some(&gate)).await;
    let mut tui = open_teach(&profile, &binary, subject, 0).await;
    std::fs::write(gate.join("arm"), []).unwrap();
    train(
        &profile,
        &daemon.client,
        &mut tui,
        &lesson,
        subject,
        0,
        b'i',
    )
    .await;
    exercise_held_learner(
        &profile,
        &daemon.client,
        &mut tui,
        subject,
        other_subject,
        &repeat,
        &gate,
    )
    .await;
    std::fs::write(gate.join("release"), []).unwrap();
    expect_case(
        &profile,
        &daemon.client,
        &repeat,
        "included/personal",
        "released learner",
    )
    .await;
    tui.wait("the training label clears after publication", |page| {
        page.contains("Operations") && !page.contains("Training locally")
    })
    .await;
    leave(&mut tui, other_subject).await;
    tui.finish().await;
    daemon.stop().await;
}

async fn gated_binary(profile: &Profile) -> (PathBuf, PathBuf) {
    // Only the explicitly instrumented child gets a path to this fresh private directory.
    let binary = std::env::var_os("RAIL_REWARD_QA_GATED_BIN")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_rail")), PathBuf::from);
    let digest = Terminal::fingerprint(&profile.dir, &binary).await;
    println!(
        "learner latch executable={} sha256={digest}",
        binary.display()
    );
    let gate = profile.dir.path().join("learner-latch");
    std::fs::create_dir(&gate).unwrap();
    (binary, gate)
}

async fn exercise_held_learner(
    profile: &Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    subject: &str,
    other_subject: &str,
    repeat: &str,
    gate: &Path,
) {
    tokio::time::timeout(Duration::from_secs(12), async {
        while !gate.join("entered").exists() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the real background learner must acknowledge the hold before any concurrency probe");

    tui.wait(
        "the slow local fit is visible without dismissing Teach",
        |page| page.contains("Training locally"),
    )
    .await;
    let start = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(4), async {
        leave(tui, subject).await;
        // End returns to the selected source. Up must visibly navigate to a different
        // account's neighboring conversation, confirmed in the new Teach overlay.
        select_teach(tui, other_subject, 1).await;
        commit_local_draft(profile, client, "held-learner-writer-check").await;
        let while_held = read(profile, client, repeat).await;
        assert_eq!(classification(&while_held), "abstain", "held work must not have published");
    }).await.expect("physical navigation, a writer commit and an interactive selected-thread read must finish before release");
    assert!(!gate.join("release").exists());
    println!(
        "learner held while physical navigation, draft.save and split.teach.read succeeded in {} ms",
        start.elapsed().as_millis()
    );
}
