//! Complete E01 continuation over the same qualified binary and isolated daemon.

use super::http::{Evaluation, SECRET};
use super::{
    GuardedBinary, Http, Paths, StopsDaemon, Terminal, bounded, members, rail_cmd,
    setup_and_overlap, ui,
};

#[path = "splits_e01_actions.rs"]
mod actions;
#[path = "splits_domain_pty.rs"]
mod domain;
#[path = "splits_e01_mixed.rs"]
mod mixed;

const BILLING: &str = "Does this conversation concern billing?";
const NEEDS: &str = "Does this conversation need a reply?";
const PERSONAL: &str = "Does this conversation need a personal reply?";
const INVOICE: &str = "Does this conversation concern an invoice?";
const DELAYED: &str = "Does this conversation concern a delayed invoice?";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_full_journey_use_built_binary() {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let mut http = Http::start().await;
    let (paths, mut terminal) = setup_and_overlap(&binary, &dir, &mut http).await;
    manual_move(&mut terminal, &paths, &mut http).await;
    manual_precedence(&mut terminal, &paths).await;
    edit_and_reorder(&mut terminal, &paths, &mut http).await;
    delayed_delete(&mut terminal, &paths, &mut http).await;
    terminal = restart(terminal, &binary, &dir, &paths, &http).await;
    reuse_cache(&mut terminal, &paths, &http).await;
    ui::inbox(&mut terminal).await;
    terminal.capture("full-journey-final-inbox");
    terminal.assert_secret_absent(SECRET);
    terminal.finish().await;
    stop_daemon(&dir);
    assert_eq!(http.counts().models, 1, "restart reuses verified setup");
    assert_eq!(
        http.counts().evaluations,
        10,
        "only five criterion versions were evaluated"
    );
    http.finish().await;
}

async fn held_pair(http: &mut Http) -> [Evaluation; 2] {
    let first = http.next_held().await;
    let second = http.next_held().await;
    let mut subjects = [first.subject().to_owned(), second.subject().to_owned()];
    subjects.sort();
    assert_eq!(subjects, ["subject-0", "subject-2"]);
    [first, second]
}

fn release(http: &Http, held: [Evaluation; 2]) {
    http.automatic();
    for response in held {
        assert!(response.high(), "release the original real HTTP response");
    }
}

async fn manual_move(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    http.hold();
    actions::edit(terminal, "Needs reply", "Needs reply", NEEDS, PERSONAL).await;
    let held = held_pair(http).await;
    actions::counts(terminal, "1", &[("Billing", "2"), ("Needs reply", "0")]).await;
    actions::move_oldest(terminal, false).await;
    actions::counts(terminal, "1", &[("Billing", "1"), ("Needs reply", "1")]).await;
    assert_eq!(members(paths, "Billing"), [3]);
    assert_eq!(members(paths, "Needs reply"), [1]);
    terminal.capture("manual-move-before-held-answer");
    release(http, held);
    actions::counts(terminal, "1", &[("Billing", "1"), ("Needs reply", "2")]).await;
    assert_eq!(members(paths, "Billing"), [3]);
    assert_eq!(members(paths, "Needs reply"), [1, 3]);
    actions::scope(terminal, "Billing").await;
    terminal
        .wait("manual exclusion survives late answer", |frame| {
            actions::rows(frame, &[2])
        })
        .await;
    actions::scope(terminal, "Needs reply").await;
    terminal
        .wait("other overlap survives manual move", |frame| {
            actions::rows(frame, &[0, 2])
        })
        .await;
    terminal.capture("manual-precedence-after-held-answer");
}

async fn manual_precedence(terminal: &mut Terminal, paths: &Paths) {
    ui::palette(terminal, "Undo split move").await;
    actions::counts(terminal, "1", &[("Billing", "2"), ("Needs reply", "2")]).await;
    assert_eq!(members(paths, "Billing"), [1, 3]);
    assert_eq!(members(paths, "Needs reply"), [1, 3]);
    terminal.capture("global-undo-restores-overlap");
    teach_one_membership(terminal, paths).await;
    actions::move_oldest(terminal, true).await;
    actions::counts(terminal, "1", &[("Billing", "0"), ("Needs reply", "2")]).await;
    actions::remove_oldest(terminal).await;
    actions::counts(terminal, "2", &[("Billing", "0"), ("Needs reply", "1")]).await;
    assert!(members(paths, "Billing").is_empty());
    assert_eq!(members(paths, "Needs reply"), [3]);
    actions::rules_for_oldest(terminal, "Unsorted").await;
    terminal
        .wait("actual manual winning sources", |frame| {
            frame.contains("Your rule for sender@example.test excludes it.")
                && frame.contains("You chose this for this conversation.")
                && frame.contains("Clear sender choice: Billing / sender@example.test")
                && frame.contains("Clear conversation choice: Needs reply /")
        })
        .await;
    terminal.capture("sender-and-conversation-winners");
    // Keep the Needs reply overrides, while Billing can exercise future criteria.
    actions::activate(
        terminal,
        "Clear sender choice: Billing / sender@example.test",
    )
    .await;
    actions::close_manager(terminal).await;
    actions::counts(terminal, "1", &[("Billing", "2"), ("Needs reply", "1")]).await;
}

async fn teach_one_membership(terminal: &mut Terminal, paths: &Paths) {
    actions::scope(terminal, "Billing").await;
    terminal.keys(b"\x1b[F");
    ui::palette(terminal, "Teach me").await;
    terminal
        .wait("Teach me opens for the selected conversation", |frame| {
            frame.contains("Teach me")
                && frame.contains("subject-0")
                && frame.contains("e Exclude")
                && !frame.contains("Command palette")
        })
        .await;
    terminal.keys(b"e");
    terminal
        .wait(
            "excluding Billing preserves the other membership",
            |frame| {
                frame.contains("Excluded from Billing.")
                    && members(paths, "Billing") == [3]
                    && members(paths, "Needs reply") == [1, 3]
            },
        )
        .await;
    terminal.capture("teach-exclude-one-overlap");
    terminal.keys(b"u");
    terminal
        .wait("in-place Undo restores both memberships", |frame| {
            frame.contains("Teach me")
                && members(paths, "Billing") == [1, 3]
                && members(paths, "Needs reply") == [1, 3]
        })
        .await;
    terminal.keys(b"\x1b");
    terminal
        .wait("Teach me returns directly to Billing", |frame| {
            !frame.contains("Teach me") && ui::active_scope(frame, "Billing")
        })
        .await;
}

async fn edit_and_reorder(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    let evaluations = http.counts().evaluations;
    actions::edit(terminal, "Billing", "Bills", BILLING, BILLING).await;
    actions::manager_select(terminal, "Needs reply").await;
    actions::activate(terminal, "Move up").await;
    terminal
        .wait("move up persists the requested split order", |frame| {
            frame.contains("Manage splits") && definition_names(paths) == ["Needs reply", "Bills"]
        })
        .await;
    actions::close_manager(terminal).await;
    actions::counts(terminal, "1", &[("Bills", "2"), ("Needs reply", "1")]).await;
    assert_eq!(definition_names(paths), ["Needs reply", "Bills"]);
    let frame = terminal
        .wait("reordered sidebar uses stable split identities", |frame| {
            matches!(
                (sidebar_position(frame, "Needs reply"), sidebar_position(frame, "Bills")),
                (Some(needs), Some(bills)) if needs < bills
            )
        })
        .await;
    assert!(
        ui::active_scope(&frame, "Bills"),
        "rename preserves selected split"
    );
    assert_eq!(
        http.counts().evaluations,
        evaluations,
        "presentation edits reuse cache"
    );
    terminal.capture("renamed-reordered-without-evaluation");
    http.hold();
    actions::edit(terminal, "Bills", "Bills", BILLING, INVOICE).await;
    let held = held_pair(http).await;
    actions::scope(terminal, "Unsorted").await;
    terminal
        .wait("criterion edit has safe pending fallback", |frame| {
            actions::rows(frame, &[0, 1])
        })
        .await;
    actions::counts(terminal, "2", &[("Bills", "0"), ("Needs reply", "1")]).await;
    terminal.capture("criterion-edit-pending-unsorted");
    release(http, held);
    actions::counts(terminal, "1", &[("Bills", "2"), ("Needs reply", "1")]).await;
    assert_eq!(members(paths, "Bills"), [1, 3]);
    assert_eq!(members(paths, "Needs reply"), [3]);
}

fn sidebar_position(frame: &str, name: &str) -> Option<usize> {
    frame.lines().position(|line| {
        line.split_once('│')
            .is_some_and(|(sidebar, _)| sidebar.contains(name))
    })
}

async fn delayed_delete(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    http.hold();
    actions::edit(terminal, "Bills", "Bills", INVOICE, DELAYED).await;
    let held = held_pair(http).await;
    terminal.resize(80, 24);
    terminal
        .wait(
            "compact Bills view painted after terminal resize",
            |frame| {
                ui::active_scope(frame, "Bills")
                    && frame.contains("No threads here.")
                    && frame.contains("Enter open")
                    && !ui::sidebar_ready(frame)
            },
        )
        .await;
    ui::inbox(terminal).await;
    terminal.capture("mail-navigation-while-evaluation-is-delayed");
    terminal.resize(120, 40);
    terminal
        .wait("expanded Inbox painted after terminal resize", |frame| {
            ui::active_scope(frame, "All inboxes") && ui::sidebar_ready(frame)
        })
        .await;
    actions::scope(terminal, "Bills").await;
    terminal
        .wait("delayed custom view remains responsive", |frame| {
            actions::rows(frame, &[])
        })
        .await;
    actions::delete_bills(terminal).await;
    terminal
        .wait("deleted selected split falls back to Unsorted", |frame| {
            ui::active_scope(frame, "Unsorted") && actions::rows(frame, &[0, 1])
        })
        .await;
    assert_eq!(definition_names(paths), ["Needs reply"]);
    release(http, held);
    actions::counts(terminal, "2", &[("Needs reply", "1")]).await;
    assert!(
        members(paths, "Bills").is_empty(),
        "late response cannot restore deleted split"
    );
    assert_eq!(members(paths, "Needs reply"), [3]);
    terminal.capture("deleted-split-late-response-fallback");
}

fn definition_names(paths: &Paths) -> Vec<String> {
    rail_core::config::load(&paths.config_file())
        .unwrap()
        .split_inboxes
        .splits
        .into_iter()
        .map(|split| split.name)
        .collect()
}

fn stop_daemon(dir: &tempfile::TempDir) {
    assert!(
        bounded(rail_cmd(dir).args(["daemon", "stop"]))
            .status
            .success()
    );
}

fn retained_state(paths: &Paths) -> (Vec<String>, Vec<String>) {
    let store = rail_core::store::Store::open_reader(&paths.db_file()).unwrap();
    let read = |sql| {
        store
            .conn()
            .prepare(sql)
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<String>, _>>()
            .unwrap()
    };
    let rules = read("SELECT json_array(id,account_id,split_id,scope,subject,thread_id,decision,revision,updated_at)
        FROM split_rules ORDER BY id");
    let cache = read(
        "SELECT json_array(thread_id,split_id,input_hash,question_hash,probability,computed_at)
        FROM split_predictions WHERE thread_id=3 ORDER BY split_id",
    );
    assert!(!rules.is_empty());
    assert_eq!(
        cache.len(),
        1,
        "retained prediction for the conversation used after restart"
    );
    (rules, cache)
}

async fn restart(
    terminal: Terminal,
    binary: &GuardedBinary,
    dir: &tempfile::TempDir,
    paths: &Paths,
    http: &Http,
) -> Terminal {
    let retained = retained_state(paths);
    let saved = rail_core::config::load(&paths.config_file())
        .unwrap()
        .split_inboxes;
    disable(terminal, dir).await;
    let mut restarted = binary.start(dir, &http.endpoint).await;
    restarted.protect_secret(SECRET);
    restarted
        .wait("restart remains ordinary disabled mail", |frame| {
            ui::active_scope(frame, "All inboxes")
                && actions::rows(frame, &[0, 1, 2])
                && !frame.contains("SPLITS")
                && !frame.contains("DATA AND ACCOUNTS")
        })
        .await;
    assert_eq!(retained_state(paths), retained);
    super::assert_consent(paths, &[]);
    reauthorize_saved(&mut restarted, http).await;
    actions::counts(&mut restarted, "2", &[("Needs reply", "1")]).await;
    assert!(!restarted.frame().contains("DATA AND ACCOUNTS"));
    super::assert_consent(paths, &["reader@example.test"]);
    assert_eq!(
        rail_core::config::load(&paths.config_file())
            .unwrap()
            .split_inboxes,
        saved
    );
    assert_eq!(
        retained_state(paths),
        retained,
        "rules and cache survive disable/restart/re-enable"
    );
    assert_eq!(http.counts().models, 1);
    restarted.capture("restart-reenable-retains-setup-rules-and-cache");
    restarted
}

async fn reauthorize_saved(terminal: &mut Terminal, http: &Http) {
    ui::palette(terminal, "Enable split inboxes").await;
    ui::approve_reader(terminal, http).await;
    ui::activate_setup(terminal, "Use saved credential").await;
    terminal
        .wait("saved key is ready after explicit reuse", |frame| {
            frame.contains("Credential ready for this session")
        })
        .await;
    ui::activate_setup(terminal, "Continue").await;
    terminal
        .wait("review the newly approved account", |frame| {
            frame.contains("3  REVIEW") && frame.contains("reader@example.test")
        })
        .await;
    ui::activate_setup(terminal, "Enable split inboxes").await;
    terminal
        .wait("re-enabled sorting was saved", |frame| {
            frame.contains("SETUP SAVED") && frame.contains("Start reading")
        })
        .await;
    ui::activate_setup(terminal, "Start reading").await;
}

async fn disable(mut terminal: Terminal, dir: &tempfile::TempDir) {
    ui::palette(&mut terminal, "Disable split inboxes").await;
    terminal
        .wait("cleanup after disabling is optional", |frame| {
            frame.contains("Clean up split inboxes")
                && frame.contains("[ ] Delete saved Jev key")
                && frame.contains("[ ] Delete local split data")
        })
        .await;
    terminal.keys(b"\x1b");
    terminal
        .wait("disabled mail remains usable", |frame| {
            !frame.contains("SPLITS")
                && !frame.contains("Clean up split inboxes")
                && frame.contains("Rail")
        })
        .await;
    ui::inbox(&mut terminal).await;
    terminal.assert_secret_absent(SECRET);
    terminal.finish().await;
    stop_daemon(dir);
}

async fn reuse_cache(terminal: &mut Terminal, paths: &Paths, http: &Http) {
    let retained = retained_state(paths);
    let evaluations = http.counts().evaluations;
    actions::rules_for_oldest(terminal, "Needs reply").await;
    terminal
        .wait("retained sender rule explains current result", |frame| {
            frame.contains("Your rule for sender@example.test includes it.")
        })
        .await;
    actions::activate(
        terminal,
        "Clear sender choice: Needs reply / sender@example.test",
    )
    .await;
    actions::close_manager(terminal).await;
    actions::counts(terminal, "2", &[("Needs reply", "1")]).await;
    actions::scope(terminal, "Needs reply").await;
    terminal
        .wait(
            "cached match remains after manual override reset",
            |frame| actions::rows(frame, &[2]),
        )
        .await;
    actions::rules_for_oldest(terminal, "Needs reply").await;
    terminal
        .wait("retained prediction supplies the actual winner", |frame| {
            frame.contains("Jev matched your criterion.")
        })
        .await;
    terminal.capture("restart-cache-reuse-without-new-evaluation");
    terminal.keys(b"\x1b");
    actions::close_manager(terminal).await;
    assert_eq!(retained_state(paths).1, retained.1);
    assert_eq!(http.counts().evaluations, evaluations);
    assert_eq!(members(paths, "Needs reply"), [3]);
}
