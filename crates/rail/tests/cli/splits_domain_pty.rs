//! Exact domain routing through the guarded binary, public PTY, IPC and writer.

use super::super::http::SECRET;
use super::{GuardedBinary, Http, Paths, StopsDaemon, Terminal, actions, ui};
use rail_core::provider::Relabel;
use rail_core::store::Store;
use rail_core::sync::batch::Batch;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_domain_routing_precedence_undo_use_built_binary() {
    let binary = GuardedBinary::qualify().await;
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let paths = seed(&dir);
    let mut http = Http::start().await;
    let mut terminal = binary.start(&dir, &http.endpoint).await;
    terminal.protect_secret(SECRET);
    setup(&mut terminal, &paths, &mut http).await;
    stronger_choices(&mut terminal, &paths).await;
    let before = rules(&paths);
    open_domain_move(&mut terminal).await;
    let before_preview = preview_state(&paths);
    preview(&mut terminal, true, 2).await;
    domain_move(
        &mut terminal,
        &paths,
        2,
        &[1, 3, 4, 5],
        &[1, 3, 4, 5],
        before_preview,
    )
    .await;
    let committed = domain_rows(&paths);
    assert_winners(&mut terminal, &paths).await;
    ui::palette(&mut terminal, "Undo split move").await;
    state(&mut terminal, &paths, &[1, 3, 4, 6], &[1, 3, 4, 5]).await;
    assert_undo(&paths, &before, &committed);
    terminal.capture("domain-undo-restores-stronger-choices");
    late_answer(&mut terminal, &paths, &mut http).await;
    ui::inbox(&mut terminal).await;
    terminal
        .wait("all original mail survives", |frame| {
            rows(frame, &[0, 1, 2, 3, 4, 5])
        })
        .await;
    terminal.capture("domain-final-inbox");
    terminal.assert_secret_absent(SECRET);
    terminal.finish().await;
    super::stop_daemon(&dir);
    assert_eq!(http.counts().models, 1);
    assert_eq!(http.counts().evaluations, 13);
    http.finish().await;
}

fn seed(dir: &tempfile::TempDir) -> Paths {
    let paths = super::super::seed(dir);
    let mut store = Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute_batch(
            r#"
        UPDATE messages SET from_json='[{"address":"Alpha.Tag+X@EXAMPLE.TEST"}]' WHERE id=1;
        UPDATE messages SET from_json='[{"address":"beta@example.test"}]' WHERE id=3;
        INSERT INTO threads(id,account_id,remote_id) VALUES
          (4,1,'domain-sub'),(5,1,'domain-sender'),(6,1,'domain-conversation');
        INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
          subject,date,internal_date,snippet,body_text,body_fetched_at)
        SELECT id,1,id,'qa-remote-message-'||(id-1),
          CASE WHEN id=4 THEN '[{"address":"sub@sub.example.test"}]'
            ELSE '[{"address":"protected@example.test"}]' END,
          '[{"address":"reader@example.test"}]','subject-'||(id-1),
          1700000000+id-1,(1700000000+id-1)*1000,'synthetic snippet',
          'domain synthetic body '||(id-1),1 FROM threads WHERE id>=4;
        INSERT INTO message_folders(message_id,folder_id) VALUES (4,1),(5,1),(6,1);
    "#,
        )
        .unwrap();
    let batch = Batch {
        relabels: (0..6)
            .filter(|id| *id != 1)
            .map(|id| Relabel {
                remote_id: format!("qa-remote-message-{id}"),
                read: Some(false),
                ..Relabel::default()
            })
            .collect(),
        ..Batch::new(1)
    };
    store.apply(&batch, 1_700_000_007).unwrap();
    paths
}

async fn setup(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    terminal
        .wait("six synthetic Inbox conversations", |frame| {
            ui::active_scope(frame, "All inboxes") && rows(frame, &[0, 1, 2, 3, 4, 5])
        })
        .await;
    assert_eq!(http.counts().models + http.counts().evaluations, 0);
    ui::complete_setup(terminal, http).await;
    super::super::mark_reader_fixture_bodies(&Store::open(&paths.db_file()).unwrap());
    for (name, question) in [("Billing", super::BILLING), ("Needs reply", super::NEEDS)] {
        ui::create(terminal, name, question).await;
        terminal
            .wait("five eligible persisted memberships", |_| {
                super::members(paths, name) == [1, 3, 4, 5, 6]
            })
            .await;
    }
    state(terminal, paths, &[1, 3, 4, 5, 6], &[1, 3, 4, 5, 6]).await;
    assert_eq!(http.counts().evaluations, 10);
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let anchor: (String, String) = store
        .conn()
        .query_row(
            "SELECT anchor_sender,anchor_domain FROM split_thread_state WHERE thread_id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        anchor,
        ("alpha.tag+x@example.test".into(), "example.test".into())
    );
    terminal.capture("domain-normalized-fixture-ready");
}

fn rows(frame: &str, subjects: &[u8]) -> bool {
    (0..6).all(|id| frame.contains(&format!("subject-{id}")) == subjects.contains(&id))
}

async fn state(terminal: &mut Terminal, paths: &Paths, billing: &[i64], needs: &[i64]) {
    let billing_count = billing.len().to_string();
    let needs_count = needs.len().to_string();
    let covered: std::collections::BTreeSet<_> = billing.iter().chain(needs).collect();
    let unsorted = (6 - covered.len()).to_string();
    actions::counts(
        terminal,
        &unsorted,
        &[("Billing", &billing_count), ("Needs reply", &needs_count)],
    )
    .await;
    assert_eq!(super::members(paths, "Billing"), billing);
    assert_eq!(super::members(paths, "Needs reply"), needs);
}

async fn select(terminal: &mut Terminal, scope: &str, subjects: &[u8], from_oldest: usize) {
    actions::scope(terminal, scope).await;
    // The scope title changes before the asynchronous conversation list arrives.
    terminal
        .wait(
            "selected split displays its expected conversations",
            |frame| ui::active_scope(frame, scope) && rows(frame, subjects),
        )
        .await;
    terminal.keys(b"\x1b[F");
    for _ in 0..from_oldest {
        terminal.keys(b"\x1b[A");
    }
}

async fn destination(terminal: &mut Terminal, source: &str, destination: &str) {
    ui::palette(terminal, "Move to split").await;
    terminal
        .wait(
            "public conversation route starts from selected split",
            |frame| {
                frame.contains(&format!("From: {source}"))
                    && frame.contains("Apply to: This conversation")
            },
        )
        .await;
    terminal.keys(destination.as_bytes());
    terminal
        .wait("complete destination query", |frame| {
            frame
                .lines()
                .any(|line| line.contains(&format!("> {destination}")))
        })
        .await;
    terminal.keys(b"\x1b[B");
    terminal
        .wait("explicit selected destination", |frame| {
            frame.contains(&format!("[selected] {destination}"))
        })
        .await;
}

async fn preview(terminal: &mut Terminal, domain: bool, count: usize) {
    actions::focus(terminal, "Apply to: This conversation").await;
    terminal.keys(if domain { b"\x1b[D" } else { b"\x1b[C" });
    let label = if domain {
        "Always for example.test"
    } else {
        "Always for protected@example.test"
    };
    current_preview(terminal, label, count).await;
}

async fn current_preview(terminal: &mut Terminal, label: &str, count: usize) {
    let ready = |frame: &str| {
        frame.contains(label)
            && !frame.contains("Saving or loading")
            && !frame.contains("Refreshing split choices")
            && !frame.contains("(unavailable)")
    };
    let frame = terminal
        .wait("broad scope has a preview or offers one", |frame| {
            ready(frame)
                && (frame.contains("Preview: ")
                    || frame.contains("Preview required before applying this rule."))
        })
        .await;
    let frame = if frame.contains("Preview required before applying this rule.") {
        actions::activate(terminal, "Preview").await;
        terminal
            .wait("explicit Preview shows the affected count", |frame| {
                ready(frame) && frame.contains("Preview: ")
            })
            .await
    } else {
        frame
    };
    assert!(
        frame.contains(&format!("Preview: {count} conversations affected.")),
        "wrong affected count before confirmation for {label}:\n{frame}"
    );
}

async fn stronger_choices(terminal: &mut Terminal, paths: &Paths) {
    select(terminal, "Billing", &[0, 2, 3, 4, 5], 3).await; // thread 5.
    ui::palette(terminal, "Remove from this split").await;
    terminal
        .wait("public remove from Billing", |frame| {
            frame.contains("From: Billing") && frame.contains("Apply to: This conversation")
        })
        .await;
    preview(terminal, false, 2).await;
    actions::activate(terminal, "Remove").await;
    actions::close_manager(terminal).await;
    state(terminal, paths, &[1, 3, 4], &[1, 3, 4, 5, 6]).await;
    select(terminal, "Needs reply", &[0, 2, 3, 4, 5], 4).await; // thread 6.
    destination(terminal, "Needs reply", "Billing").await;
    actions::activate(terminal, "Move").await;
    actions::close_manager(terminal).await;
    state(terminal, paths, &[1, 3, 4, 6], &[1, 3, 4, 5]).await;
    terminal.capture("domain-stronger-sender-and-conversation-choices");
}

async fn open_domain_move(terminal: &mut Terminal) {
    select(terminal, "Billing", &[0, 2, 3, 5], 0).await;
    destination(terminal, "Billing", "Needs reply").await;
}

async fn domain_move(
    terminal: &mut Terminal,
    paths: &Paths,
    affected: usize,
    needs_before: &[i64],
    needs_after: &[i64],
    before: Vec<(String, Vec<String>)>,
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut unchanged = || {
        assert_eq!(
            preview_state(paths),
            before,
            "Preview leaves all routing state unchanged"
        );
        assert_eq!(super::members(paths, "Billing"), [1, 3, 4, 6]);
        assert_eq!(super::members(paths, "Needs reply"), needs_before);
    };
    unchanged();
    terminal.capture(&format!(
        "domain-preview-exact-{affected}-selected-needs-reply"
    ));
    tokio::time::timeout_at(deadline, async {
        actions::confirm_domain_move(terminal, affected, deadline, &mut unchanged).await;
        actions::close_manager(terminal).await;
    })
    .await
    .expect("one absolute deadline includes confirmation and authoritative manager return");
    assert!(
        tokio::time::Instant::now() < deadline,
        "confirmation exceeded its deadline"
    );
    state(terminal, paths, &[4, 6], needs_after).await;
    assert_domain_rules(paths);
    terminal.capture("domain-move-authoritative-memberships");
}

fn preview_state(paths: &Paths) -> Vec<(String, Vec<String>)> {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let tx = store.conn().unchecked_transaction().unwrap();
    [
        "split_runtime",
        "split_thread_state",
        "split_rules",
        "split_memberships",
        "split_predictions",
        "split_jobs",
        "split_undo",
        "split_budget",
        "outbox",
    ]
    .into_iter()
    .map(|table| {
        let mut stmt = tx.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let mut rows: Vec<String> = stmt
            .query_map([], |row| {
                (0..row.as_ref().column_count())
                    .map(|i| row.get_ref(i).map(|value| format!("{value:?}")))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|values| values.join("|"))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows.sort();
        (table.into(), rows)
    })
    .collect()
}

fn rules(paths: &Paths) -> Vec<String> {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    store.conn().prepare(
        "SELECT json_array(id,account_id,split_id,scope,subject,thread_id,decision,revision,updated_at)
         FROM split_rules WHERE decision != 'cleared' ORDER BY id"
    ).unwrap().query_map([], |row| row.get(0)).unwrap()
        .collect::<Result<Vec<_>, _>>().unwrap()
}

fn domain_rows(paths: &Paths) -> Vec<(String, String, String, i64)> {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    store
        .conn()
        .prepare(
            "SELECT r.id,d.name,r.decision,r.revision FROM split_rules r
         JOIN split_definitions d ON d.id=r.split_id WHERE r.scope='domain'
           AND r.account_id=1 AND r.subject='example.test' AND r.thread_id IS NULL
         ORDER BY d.name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn assert_domain_rules(paths: &Paths) {
    let found: Vec<_> = domain_rows(paths)
        .into_iter()
        .map(|(_, name, decision, _)| (name, decision))
        .collect();
    assert_eq!(
        found,
        [
            ("Billing".into(), "exclude".into()),
            ("Needs reply".into(), "include".into())
        ]
    );
}

fn assert_undo(paths: &Paths, before: &[String], committed: &[(String, String, String, i64)]) {
    assert_eq!(
        rules(paths),
        before,
        "Undo preserves every earlier active rule row"
    );
    let cleared = domain_rows(paths);
    assert_eq!(
        cleared.len(),
        2,
        "Undo retains both ABA-protection tombstones"
    );
    for (current, prior) in cleared.iter().zip(committed) {
        assert_eq!((&current.0, &current.1), (&prior.0, &prior.1));
        assert_eq!(current.2, "cleared");
        assert!(current.3 > prior.3, "Undo advances per-rule revision");
    }
}

async fn explain(
    terminal: &mut Terminal,
    scope: &str,
    subjects: &[u8],
    from_oldest: usize,
    reasons: &[&str],
) {
    select(terminal, scope, subjects, from_oldest).await;
    ui::palette(terminal, "Teach me").await;
    terminal
        .wait("Teach me opens on the selected conversation", |frame| {
            frame.contains("Teach me")
                && frame.contains("r Rules")
                && !frame.contains("Command palette")
        })
        .await;
    terminal.keys(b"r");
    terminal
        .wait("authoritative public winning sources", |frame| {
            frame.contains("Reset conversation choices")
                && !frame.contains("Saving or loading")
                && reasons.iter().all(|reason| frame.contains(reason))
        })
        .await;
    terminal.capture("domain-public-winning-source");
    terminal.keys(b"\x1b");
    terminal
        .wait(
            "rules return to this conversation's Teach me dialog",
            |frame| frame.contains("Teach me") && !frame.contains("Reset conversation choices"),
        )
        .await;
    terminal.keys(b"\x1b");
    terminal
        .wait("closing Teach me restores this split", |frame| {
            !frame.contains("Teach me") && ui::active_scope(frame, scope)
        })
        .await;
}

async fn assert_winners(terminal: &mut Terminal, paths: &Paths) {
    explain(
        terminal,
        "Needs reply",
        &[0, 2, 3, 4],
        0,
        &[
            "Your rule for example.test excludes it.",
            "Your rule for example.test includes it.",
        ],
    )
    .await;
    explain(
        terminal,
        "Needs reply",
        &[0, 2, 3, 4],
        3,
        &[
            "Your rule for protected@example.test excludes it.",
            "Your rule for example.test includes it.",
        ],
    )
    .await;
    explain(
        terminal,
        "Billing",
        &[3, 5],
        1,
        &["You chose this for this conversation."],
    )
    .await;
    assert_stored_winners(paths);
}

fn assert_stored_winners(paths: &Paths) {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    let sources: Vec<(i64, String, String)> = store
        .conn()
        .prepare(
            "SELECT m.thread_id,d.name,m.source FROM split_memberships m
         JOIN split_definitions d ON d.id=m.split_id ORDER BY m.thread_id,d.name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for (thread, split, source) in [
        (1, "Billing", "domain"),
        (3, "Needs reply", "domain"),
        (4, "Billing", "model"),
        (4, "Needs reply", "model"),
        (5, "Billing", "sender"),
        (5, "Needs reply", "domain"),
        (6, "Billing", "conversation"),
        (6, "Needs reply", "conversation"),
    ] {
        assert!(sources.contains(&(thread, split.into(), source.into())));
    }
}

async fn late_answer(terminal: &mut Terminal, paths: &Paths, http: &mut Http) {
    // Open the actual Move form before the classifier's HTTP deadline starts. A peer edit
    // must invalidate this preview and leave the selected conversation and domain intact.
    open_domain_move(terminal).await;
    preview(terminal, true, 2).await;
    actions::focus(terminal, "Move").await;
    http.hold();
    edit_criterion(paths).await;
    let held = super::held_pair(http).await;
    terminal
        .wait(
            "peer edit invalidates the previous domain preview",
            |frame| {
                frame.contains("> Preview ")
                    && !frame.contains("(unavailable)")
                    && frame.contains("Apply to: Always for example.test")
                    && frame.contains("Preview required before applying this rule.")
            },
        )
        .await;
    let before_preview = preview_state(paths);
    current_preview(terminal, "Always for example.test", 3).await;
    domain_move(terminal, paths, 3, &[], &[1, 3, 5], before_preview).await;
    let manual = rules(paths);
    terminal.capture("domain-manual-winners-while-answer-held");
    super::release(http, held);
    state(terminal, paths, &[4, 6], &[1, 3, 4, 5]).await;
    assert_eq!(
        rules(paths),
        manual,
        "late answers cannot replace manual rules"
    );
    assert_winners(terminal, paths).await;
    terminal.capture("domain-late-answer-preserves-precedence");
}

async fn edit_criterion(paths: &Paths) {
    use rail_core::daemon::Connector;
    use rail_core::ops::{
        OpError, op,
        splits::{SplitListRequest, SplitPutRequest},
    };

    let client = Connector::new(
        paths.clone(),
        std::sync::Arc::new(|| Err(OpError::internal("unexpected daemon spawn"))),
    )
    .connect_existing()
    .await
    .unwrap()
    .expect("the open Rail terminal owns the private test daemon");
    let list = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let mut definition = list
        .definitions
        .into_iter()
        .find(|d| d.name == "Needs reply")
        .unwrap();
    assert_eq!(definition.question, super::NEEDS);
    definition.question = super::PERSONAL.to_owned();
    let result = client
        .call::<op::SplitPut>(&SplitPutRequest {
            create: false,
            definition,
            expected_revision: list.revision,
        })
        .await
        .unwrap();
    assert_eq!(result.definition.question, super::PERSONAL);
}
