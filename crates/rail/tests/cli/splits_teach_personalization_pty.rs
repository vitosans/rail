//! An offline, real-terminal correction and future-arrival regression. The daemon gets
//! no OAuth or Jev secret. Every fresh arrival uses the production sync batch transaction.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rail_core::daemon::DaemonClient;
use rail_core::ops::op;
use rail_core::ops::splits::{
    SplitListRequest, SplitListResponse, SplitPutRequest, SplitTeachApplyRequest,
    SplitTeachReadRequest, SplitTeachReadResponse,
};
use rail_core::splits::{ResolutionKind, ResolutionSource, RuleDecision, SplitId};

use super::e01_terminal::Terminal;
#[path = "splits_teach_personalization_pty/bulk.rs"]
mod bulk;
#[path = "splits_teach_personalization_pty/fixture.rs"]
mod fixture;
#[path = "splits_teach_personalization_pty/reward.rs"]
mod reward;
use fixture::{
    ACCOUNTS, DISABLED_ENDPOINT, Daemon, INCIDENT, MIXED_SENDER, NEWS, Profile, REPEATING, SID,
};

const RIVER_TRAIN: &str = "Checkout outage INC-4001";
const LAKE_TRAIN: &str = "Checkout outage INC-4002";

async fn open_teach(profile: &Profile, binary: &Path, subject: &str, up: usize) -> Terminal {
    let mut tui =
        Terminal::start_feature_off(&profile.dir, DISABLED_ENDPOINT, binary, DISABLED_ENDPOINT)
            .await;
    select_teach(&mut tui, subject, up).await;
    tui
}

async fn select_teach(tui: &mut Terminal, subject: &str, up: usize) {
    tui.wait(
        "the requested conversation is visible in the physical Inbox",
        |frame| {
            frame.contains("Inbox")
                && frame.contains(subject)
                && !frame.contains("Only this conversation:")
        },
    )
    .await;
    tui.keys(b"\x1b[F");
    for _ in 0..up {
        tui.keys(b"\x1b[A");
    }
    // Use the public command palette so a key-binding override cannot hide the real entry point.
    tui.keys(b":");
    tui.wait("command palette opened", |frame| {
        frame.contains("Command palette")
    })
    .await;
    tui.keys(b"Teach me");
    tui.wait("the Teach me command is selected", |frame| {
        frame.matches("Teach me").count() >= 2
    })
    .await;
    tui.keys(b"\r");
    tui.wait(
        "the highlighted conversation has editable choices",
        |frame| {
            frame.contains(&format!("Only this conversation: {subject}"))
                && frame.contains("i Include")
                && frame.contains("e Exclude")
                && !frame.contains("Command palette")
        },
    )
    .await;
    println!(
        "physical TUI pid={:?} selected_row_from_oldest={up}",
        tui.rail_pid()
    );
}

async fn consent(tui: &mut Terminal, account: usize, answer: u8) {
    tui.keys(b"t");
    tui.wait(
        "the one-time learning prompt names account and split",
        |frame| {
            frame.contains(ACCOUNTS[account])
                && frame.contains("Operations")
                && frame.to_ascii_lowercase().contains("similar")
        },
    )
    .await;
    tui.keys(&[answer]);
    tui.wait("the example is saved and offers Undo", |frame| {
        frame.contains("u Undo") && frame.contains("Local example saved.")
    })
    .await;
}

async fn check(
    profile: &Profile,
    client: &DaemonClient,
    remote: &str,
    kind: ResolutionKind,
    source: ResolutionSource,
) {
    let (view, sid, reply) = filing_view(profile, client, remote).await;
    let who = &reply.thread;
    let result = &reply.rules.resolutions[&sid];
    let filed = profile.rows(who.account_id, Some(sid));
    let unsorted = profile.rows(who.account_id, None);
    let source_word = serde_json::to_value(result.source).unwrap();
    let kind_word = serde_json::to_value(result.kind).unwrap();
    println!(
        "public filing remote={remote} account={} kind={kind_word} source={source_word} split_rows={filed:?} unsorted_rows={unsorted:?} split_count={:?} unsorted={:?} debits={}",
        who.account_id,
        view.counts.splits[&sid],
        view.counts.unsorted,
        view.service_status.requests_started_today
    );
    assert_eq!(
        (result.kind, result.source),
        (kind, source),
        "public filing for {remote}"
    );
    assert_eq!(
        filed.contains(&who.thread_id),
        kind == ResolutionKind::Included,
        "actual split list membership for {remote}"
    );
    assert_eq!(
        unsorted.contains(&who.thread_id),
        kind != ResolutionKind::Included,
        "actual Unsorted membership for {remote}"
    );
    assert_account_projection(&view, sid, filed.len(), unsorted.len());
}

async fn filing_view(
    profile: &Profile,
    client: &DaemonClient,
    remote: &str,
) -> (SplitListResponse, SplitId, SplitTeachReadResponse) {
    let who = profile.thread(remote);
    let view = client
        .call::<op::SplitList>(&SplitListRequest {
            accounts: Some(vec![who.account_id]),
        })
        .await
        .unwrap();
    let sid = view
        .definitions
        .iter()
        .find(|d| d.id.to_string() == SID)
        .unwrap()
        .id;
    let reply = client
        .call::<op::SplitTeachRead>(&SplitTeachReadRequest {
            thread: who.clone(),
            expected_revision: view.revision.clone(),
        })
        .await
        .unwrap();
    assert_eq!(reply.thread, who);
    (view, sid, reply)
}

fn assert_account_projection(
    view: &SplitListResponse,
    sid: SplitId,
    filed: usize,
    unsorted: usize,
) {
    assert_eq!(
        view.counts.splits[&sid],
        Some(filed.try_into().unwrap()),
        "account projection and public count agree"
    );
    assert_eq!(view.counts.unsorted, Some(unsorted.try_into().unwrap()));
    assert_eq!(
        view.service_status.requests_started_today, 0,
        "offline fixture has no hosted request debits"
    );
}

async fn check_unlearned(profile: &Profile, client: &DaemonClient, remote: &str) {
    let thread = profile.thread(remote);
    let view = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let reply = client
        .call::<op::SplitTeachRead>(&SplitTeachReadRequest {
            thread: thread.clone(),
            expected_revision: view.revision,
        })
        .await
        .unwrap();
    let result = &reply.rules.resolutions[&view.definitions[0].id];
    assert_eq!(
        result.source,
        ResolutionSource::None,
        "unlearned offline arrival {remote}"
    );
    assert_ne!(
        result.kind,
        ResolutionKind::Included,
        "an abstention cannot put {remote} in the split"
    );
    assert!(
        !profile
            .rows(thread.account_id, Some(view.definitions[0].id))
            .contains(&thread.thread_id)
    );
    assert!(
        profile
            .rows(thread.account_id, None)
            .contains(&thread.thread_id)
    );
    assert_eq!(view.service_status.requests_started_today, 0);
    println!(
        "offline fallback remote={remote} kind={:?} source={:?} debits=0",
        result.kind, result.source
    );
}

async fn historical_filing(profile: &Profile, client: &DaemonClient, remote: &str) {
    // Beyond the fixture's sync boundary: only the running daemon can change this
    // already-present thread after consent. Observe terminal-route permission and the list.
    let thread = profile.thread(remote);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let view = client
                .call::<op::SplitList>(&SplitListRequest::default())
                .await
                .unwrap();
            let split = view.definitions[0].id;
            let reply = client
                .call::<op::SplitTeachRead>(&SplitTeachReadRequest {
                    thread: thread.clone(),
                    expected_revision: view.revision,
                })
                .await
                .unwrap();
            if reply.rules.resolutions[&split].source == ResolutionSource::Personal
                && profile
                    .rows(thread.account_id, Some(split))
                    .contains(&thread.thread_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("daemon did not locally file the pre-existing Inbox conversation");
    check(
        profile,
        client,
        remote,
        ResolutionKind::Included,
        ResolutionSource::Personal,
    )
    .await;
}

async fn close(mut tui: Terminal) {
    tui.keys(b"\x1b");
    tui.wait(
        "physical Escape returned from Teach me to the Inbox before Quit",
        |frame| {
            !frame.contains("Teach me") && frame.contains(RIVER_TRAIN) && frame.contains(LAKE_TRAIN)
        },
    )
    .await;
    tui.finish().await;
}

async fn edit_criterion(client: &DaemonClient) {
    let before = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let mut definition = before.definitions[0].clone();
    definition.question = "Does this cover an upcoming social event?".to_owned();
    let changed = client
        .call::<op::SplitPut>(&SplitPutRequest {
            create: false,
            definition,
            expected_revision: before.revision,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let view = client
                .call::<op::SplitList>(&SplitListRequest::default())
                .await
                .unwrap();
            if view.revision == changed.revision && view.counts.unsorted.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the new criterion published");
}

async fn exclude_just_this_arrival(profile: &Profile, client: &DaemonClient, remote: &str) {
    let view = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let current = client
        .call::<op::SplitTeachRead>(&SplitTeachReadRequest {
            thread: profile.thread(remote),
            expected_revision: view.revision,
        })
        .await
        .unwrap();
    client
        .call::<op::SplitTeachApply>(&SplitTeachApplyRequest {
            thread: current.thread,
            split_id: view.definitions[0].id,
            decision: RuleDecision::Exclude,
            learn_similar: false,
            forget_example: false,
            expected_revision: current.rules.revision,
            expected_rules_revision: current.rules.rules_revision,
            expected_epoch: current.epoch,
        })
        .await
        .unwrap();
    check(
        profile,
        client,
        remote,
        ResolutionKind::Excluded,
        ResolutionSource::Conversation,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_teach_personalization_offline_pty_arrivals_undo_and_restart() {
    let mut profile = Profile::new();
    let binary = qualified_binary(&profile).await;
    let river = profile.arrive(0, RIVER_TRAIN, REPEATING, MIXED_SENDER);
    let lake = profile.arrive(1, LAKE_TRAIN, REPEATING, MIXED_SENDER);
    let daemon = Daemon::start(&profile, &binary).await;
    let mut tui = open_teach(&profile, &binary, RIVER_TRAIN, 0).await;
    teach_river_with_consent(&mut profile, &daemon.client, &mut tui, &river).await;
    let changed = check_river_arrivals(&mut profile, &daemon.client).await;
    undo_and_relearn(&mut profile, &daemon.client, &mut tui, &changed).await;
    close(tui).await;
    daemon.stop().await;
    let daemon = Daemon::start(&profile, &binary).await;
    let restarted = check_restarted_arrivals(&mut profile, &daemon.client).await;
    let mut tui = open_teach(&profile, &binary, LAKE_TRAIN, 1).await;
    consent(&mut tui, 1, b'e').await;
    check(
        &profile,
        &daemon.client,
        &lake,
        ResolutionKind::Excluded,
        ResolutionSource::Conversation,
    )
    .await;
    let (negative, positive) = check_opposite_accounts(&mut profile, &daemon.client).await;
    check_varied_arrivals(&mut profile, &daemon.client).await;
    forget_lake_example(&mut profile, &daemon.client, &mut tui, &lake, &negative).await;
    close(tui).await;
    exclude_just_this_arrival(&profile, &daemon.client, &positive).await;
    edit_criterion(&daemon.client).await;
    let revised = profile.arrive(0, "Checkout outage INC-9909", REPEATING, MIXED_SENDER);
    check_unlearned(&profile, &daemon.client, &revised).await;
    check_unlearned(&profile, &daemon.client, &restarted).await;
    daemon.stop().await;
}

async fn qualified_binary(profile: &Profile) -> PathBuf {
    let binary = std::env::var_os("RAIL_PERSONAL_QA_BIN")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_rail")), PathBuf::from);
    let digest = Terminal::fingerprint(&profile.dir, &binary).await;
    if let Ok(wanted) = std::env::var("RAIL_PERSONAL_QA_SHA256") {
        assert_eq!(digest, wanted, "external candidate fingerprint");
    }
    println!(
        "real terminal/daemon executable={} sha256={digest}",
        binary.display()
    );
    binary
}

async fn teach_river_with_consent(
    profile: &mut Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    river: &str,
) {
    tui.keys(b"i");
    tui.wait("this-conversation include committed", |frame| {
        frame.contains("Included in Operations.")
    })
    .await;
    check(
        profile,
        client,
        river,
        ResolutionKind::Included,
        ResolutionSource::Conversation,
    )
    .await;
    let ordinary = profile.arrive(0, "Checkout outage INC-4598", REPEATING, MIXED_SENDER);
    check_unlearned(profile, client, &ordinary).await;
    tui.keys(b"t");
    tui.wait(
        "consent is visibly scoped before it can be granted",
        |frame| frame.contains(ACCOUNTS[0]) && frame.to_ascii_lowercase().contains("similar"),
    )
    .await;
    tui.keys(b"\x1b");
    tui.wait("cancel returns to the choices", |frame| {
        frame.contains("i Include") && frame.contains("e Exclude")
    })
    .await;
    let cancelled = profile.arrive(0, "Checkout outage INC-4699", REPEATING, MIXED_SENDER);
    check_unlearned(profile, client, &cancelled).await;
    consent(tui, 0, b'i').await;
    historical_filing(profile, client, &ordinary).await;
    historical_filing(profile, client, &cancelled).await;
}

async fn check_river_arrivals(profile: &mut Profile, client: &DaemonClient) -> String {
    let changed = profile.arrive(0, "Checkout outage INC-9756", REPEATING, MIXED_SENDER);
    check(
        profile,
        client,
        &changed,
        ResolutionKind::Included,
        ResolutionSource::Personal,
    )
    .await;
    let decoy = profile.arrive(0, "Relay monthly newsletter", NEWS, MIXED_SENDER);
    check_unlearned(profile, client, &decoy).await;
    let filtered = profile.arrive_with_read_state(
        0,
        "Checkout outage INC-7208",
        REPEATING,
        MIXED_SENDER,
        true,
    );
    check(
        profile,
        client,
        &filtered,
        ResolutionKind::Excluded,
        ResolutionSource::Filter,
    )
    .await;
    let other = profile.arrive(1, "Checkout outage INC-9756", REPEATING, MIXED_SENDER);
    check_unlearned(profile, client, &other).await;
    changed
}

async fn undo_and_relearn(
    profile: &mut Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    changed: &str,
) {
    tui.keys(b"u");
    tui.wait("undo committed", |frame| {
        frame.contains("Split choices restored.")
    })
    .await;
    let undone = profile.arrive(0, "Checkout outage INC-7643", REPEATING, MIXED_SENDER);
    check_unlearned(profile, client, &undone).await;
    check_unlearned(profile, client, changed).await;
    consent(tui, 0, b'i').await;
}

async fn check_restarted_arrivals(profile: &mut Profile, client: &DaemonClient) -> String {
    let restarted = profile.arrive(0, "Checkout outage INC-7800", REPEATING, MIXED_SENDER);
    check(
        profile,
        client,
        &restarted,
        ResolutionKind::Included,
        ResolutionSource::Personal,
    )
    .await;
    let paraphrase = profile.arrive(
        0,
        "Purchases unavailable",
        INCIDENT,
        "duty@other.example.test",
    );
    check(
        profile,
        client,
        &paraphrase,
        ResolutionKind::Included,
        ResolutionSource::Personal,
    )
    .await;
    restarted
}

async fn check_opposite_accounts(profile: &mut Profile, client: &DaemonClient) -> (String, String) {
    let negative = profile.arrive(1, "Checkout outage INC-5140", REPEATING, MIXED_SENDER);
    let positive = profile.arrive(0, "Checkout outage INC-5140", REPEATING, MIXED_SENDER);
    check(
        profile,
        client,
        &negative,
        ResolutionKind::Excluded,
        ResolutionSource::Personal,
    )
    .await;
    check(
        profile,
        client,
        &positive,
        ResolutionKind::Included,
        ResolutionSource::Personal,
    )
    .await;
    let lake_paraphrase = profile.arrive(
        1,
        "Purchases unavailable",
        INCIDENT,
        "duty@other.example.test",
    );
    check(
        profile,
        client,
        &lake_paraphrase,
        ResolutionKind::Excluded,
        ResolutionSource::Personal,
    )
    .await;
    (negative, positive)
}

async fn check_varied_arrivals(profile: &mut Profile, client: &DaemonClient) {
    for (account, expected) in [(0, ResolutionKind::Included), (1, ResolutionKind::Excluded)] {
        let telegraphic = profile.arrive(
            account,
            "Orders failing across regions",
            "Live checkout requests timing out. Customers blocked. Responders needed urgently.",
            "pager@other.example.test",
        );
        check(
            profile,
            client,
            &telegraphic,
            expected,
            ResolutionSource::Personal,
        )
        .await;
    }
    let lake_decoy = profile.arrive(1, "Relay monthly newsletter", NEWS, MIXED_SENDER);
    check_unlearned(profile, client, &lake_decoy).await;
    let truncated = profile.arrive(
        0,
        "Checkout outage INC-0924",
        &REPEATING.repeat(30),
        MIXED_SENDER,
    );
    check_unlearned(profile, client, &truncated).await;
}

async fn forget_lake_example(
    profile: &mut Profile,
    client: &DaemonClient,
    tui: &mut Terminal,
    lake: &str,
    negative: &str,
) {
    tui.keys(b"t");
    tui.wait("the retained negative example can be forgotten", |frame| {
        frame.contains(ACCOUNTS[1]) && frame.contains("f Forget example")
    })
    .await;
    tui.keys(b"f");
    tui.wait("forget preserves the explicit choice", |frame| {
        frame.contains("Local example forgotten.")
    })
    .await;
    check(
        profile,
        client,
        lake,
        ResolutionKind::Excluded,
        ResolutionSource::Conversation,
    )
    .await;
    let forgotten = profile.arrive(1, "Checkout outage INC-5581", REPEATING, MIXED_SENDER);
    check_unlearned(profile, client, &forgotten).await;
    check_unlearned(profile, client, negative).await;
}
