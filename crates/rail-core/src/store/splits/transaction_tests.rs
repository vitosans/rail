use super::test_support::*;
use super::*;
use crate::ops::splits::{SplitRouteRequest, SplitRulesResetRequest};
use crate::splits::*;
use crate::store::Store;
use rusqlite::Connection;

#[test]
fn split_s01_migration_preserves_existing_mail_and_reopens_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let old = Store::open_at_version(&path, 12).unwrap();
    seed(old.conn(), 1, 1);
    drop(old);
    let mut current = Store::open(&path).unwrap();
    assert_eq!(
        current.schema_version().unwrap(),
        crate::store::migrations::LATEST_VERSION
    );
    assert_eq!(
        current
            .conn()
            .query_row("SELECT body_text FROM messages WHERE id=1", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "body"
    );
    assert!(!crate::store::migrations::splits_installed(current.conn()).unwrap());
    let mut config = snapshot();
    config.active_accounts.truncate(1);
    config.consented_accounts.truncate(1);
    current
        .split_write(
            &SplitWrite::Reconcile {
                snapshot: Box::new(config),
            },
            0,
        )
        .unwrap();
    assert_eq!(current.schema_version().unwrap(), 12);
    for table in [
        "split_runtime",
        "split_accounts",
        "split_definitions",
        "split_thread_state",
        "split_predictions",
        "split_memberships",
        "split_rules",
        "split_jobs",
        "split_undo",
        "split_budget",
        "split_reconcile_state",
        "split_reconcile_dirty",
    ] {
        assert!(
            current
                .conn()
                .prepare(&format!("SELECT * FROM {table}"))
                .is_ok(),
            "S01 {table}"
        );
    }
    let before = dump(current.conn());
    drop(current);
    assert_eq!(dump(Store::open(&path).unwrap().conn()), before);
}

#[test]
fn failed_first_activation_rolls_back_schema_even_if_the_caller_commits() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    seed(&conn, 1, 1);
    seed(&conn, 2, 2);
    conn.execute_batch(
        "CREATE TABLE split_memberships(custom TEXT);
         INSERT INTO split_memberships VALUES ('keep')",
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        begin_reconcile(&tx, &snapshot()),
        Err(SplitStoreError::Storage(_))
    ));
    tx.commit().unwrap();
    let retained: (String, i64, i64) = conn
        .query_row(
            "SELECT custom, (SELECT count(*) FROM messages),
                (SELECT count(*) FROM sqlite_schema WHERE name IN ('rail_split_schema','split_runtime'))
             FROM split_memberships",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(retained, (String::from("keep"), 2, 0));
    assert!(!crate::store::migrations::splits_installed(&conn).unwrap());
}

fn legacy_truncated_mail(path: &std::path::Path) -> (Store, SplitSnapshot) {
    use crate::provider::gmail::TRUNCATED_MARKER;

    let mut conn = Store::open_at_version(path, 14).unwrap().into_connection();
    let mut snapshot = snapshot();
    snapshot.daily_request_limit = 3;
    for (id, account, body) in [
        (1, 1, format!("short\0fragment{TRUNCATED_MARKER}")),
        (2, 2, format!("control{TRUNCATED_MARKER}\nauthored ending")),
        (3, 1, format!("manual{TRUNCATED_MARKER}")),
    ] {
        seed(&conn, account, id);
        conn.execute(
            "UPDATE messages SET body_text=?1 WHERE id=?2",
            rusqlite::params![body, id],
        )
        .unwrap();
    }
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    record_v14_predictions(&mut conn, &snapshot);
    let manual = request(&conn, &snapshot, &[3]);
    write(&mut conn, |tx| route(tx, &manual, 12));
    conn.execute("DELETE FROM split_jobs WHERE suspended=1", [])
        .unwrap();
    let mut old = Store::attached(conn);
    while old.count_projection_step().unwrap() {}
    (old, snapshot)
}

fn record_v14_predictions(conn: &mut Connection, snapshot: &SplitSnapshot) {
    // Seed the published v14 state using just the fields present in that schema.
    conn.execute("INSERT INTO split_budget VALUES('1970-01-01',3)", [])
        .unwrap();
    for id in 1..=3 {
        let old = lease(conn, snapshot, id, 10);
        let tx = conn.transaction().unwrap();
        let recorded = tx.execute(
            "INSERT INTO split_predictions(thread_id,split_id,input_hash,question_hash,requested_model,returned_model,probability,computed_at)
             SELECT ?1,id,?2,question_hash,?3,?3,0.9,11 FROM split_definitions WHERE enabled=1",
            rusqlite::params![id, old.lease.input_hash.as_str(), &snapshot.model],
        ).unwrap();
        assert_eq!(recorded, 2);
        tx.execute("DELETE FROM split_jobs WHERE thread_id=?1", [id])
            .unwrap();
        view::reproject(&tx, &[id]).unwrap();
        tx.commit().unwrap();
    }
}

#[test]
fn split_upgrade_withdraws_truncated_removal_without_new_requests() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite");
    let (old, snapshot) = legacy_truncated_mail(&path);
    assert_eq!(view::counts(old.conn(), &[1, 2]).unwrap().unsorted, Some(0));
    let prior_revision = runtime(old.conn()).unwrap().view_revision;
    let prior_input = prepared(old.conn(), 1).canonical.hash;
    drop(old);

    let mut current = Store::open(&path).unwrap();
    let conn = current.conn();
    assert_eq!(view::counts(conn, &[1, 2]).unwrap().unsorted, Some(1));
    for (id, source, removal_safe) in [
        (1, ResolutionSource::Jev, false),
        (2, ResolutionSource::Jev, true),
        (3, ResolutionSource::Conversation, true),
    ] {
        let explanation = rules_list(conn, &thread_ref(conn, id).unwrap().unwrap()).unwrap();
        let result = &explanation.resolutions[&snapshot.definitions[1].id];
        assert_eq!((result.source, result.removal_safe), (source, removal_safe));
        assert_eq!(result.kind, ResolutionKind::Included);
    }
    assert!(runtime(conn).unwrap().view_revision > prior_revision);
    assert_truncated_migration_ledger(conn, &prior_input);
    let expected = dump(conn);
    while current.count_projection_step().unwrap() {}
    assert_eq!(
        view::counts(current.conn(), &[1, 2]).unwrap().unsorted,
        Some(1)
    );
    drop(current);
    assert_eq!(dump(Store::open(&path).unwrap().conn()), expected);
}

fn assert_truncated_migration_ledger(conn: &Connection, prior_input: &InputHash) {
    let legacy: (String, String, String) = conn
        .query_row("SELECT input_hash,completeness,partial_reasons_json FROM split_thread_state WHERE thread_id=1", [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!(
        legacy,
        (
            prior_input.as_str().into(),
            "partial".into(),
            r#"["body_truncated"]"#.into()
        )
    );
    for (sql, expected) in [
        ("SELECT count(*) FROM split_jobs", 0),
        ("SELECT requests_started FROM split_budget", 3),
        ("SELECT count(*) FROM split_predictions", 6),
        (
            "SELECT count(*) FROM split_memberships WHERE thread_id=1 AND removal_safe=1",
            0,
        ),
    ] {
        assert_eq!(
            conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(),
            expected
        );
    }
}

#[test]
fn split_s02_mid_move_sql_failure_rolls_back_even_if_outer_transaction_commits() {
    let (mut conn, snapshot) = fixture();
    let req = request(&conn, &snapshot, &[1]);
    let before = dump(&conn);
    conn.execute_batch(&format!(
        "CREATE TRIGGER fail_destination BEFORE INSERT ON split_rules
        WHEN NEW.split_id='{}' BEGIN SELECT RAISE(ABORT,'synthetic fault'); END;",
        snapshot.definitions[1].id
    ))
    .unwrap();
    let tx = conn.transaction().unwrap();
    assert!(apply(&tx, &SplitWrite::Route { request: req }, 10).is_err());
    tx.commit().unwrap();
    assert_eq!(
        dump(&conn),
        before,
        "S02 must rollback both halves, undo, counters and projection"
    );
}

#[test]
fn split_s03_later_edit_prevents_earlier_undo_atomically() {
    let (mut conn, snapshot) = fixture();
    let first = request(&conn, &snapshot, &[1]);
    let moved = write(&mut conn, |tx| route(tx, &first, 10));
    let mut second = request(&conn, &snapshot, &[1]);
    std::mem::swap(
        &mut second.source_split_id,
        &mut second.destination_split_id,
    );
    write(&mut conn, |tx| route(tx, &second, 11));
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        undo(&tx, moved.undo_token, 12),
        Err(SplitStoreError::UndoConflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

#[test]
fn split_s04_restart_undo_restores_exact_previous_rules_with_fresh_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut conn = Store::open(&path).unwrap().into_connection();
    seed(&conn, 1, 1);
    seed(&conn, 2, 2);
    let snapshot = snapshot();
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let req = request(&conn, &snapshot, &[1]);
    let moved = write(&mut conn, |tx| route(tx, &req, 10));
    drop(conn);
    let mut conn = Store::open(&path).unwrap().into_connection();
    let undone = write(&mut conn, |tx| undo(tx, moved.undo_token, 20));
    assert!(undone.rules_revision.0 > moved.rules_revision.0);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM split_rules WHERE decision<>'cleared'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert!(kinds(&conn, 1).values().all(|v| v == "pending"));
}

#[test]
fn split_s05_expired_undo_and_recreated_split_are_refused() {
    let (mut conn, mut snapshot) = fixture();
    let req = request(&conn, &snapshot, &[1]);
    let moved = write(&mut conn, |tx| route(tx, &req, 10));
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        undo(&tx, moved.undo_token, 610),
        Err(SplitStoreError::UndoExpired)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
    snapshot.definitions[1].id = SplitId::new();
    snapshot.revision = ConfigRevision::from_bytes(b"replace");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let tx = conn.transaction().unwrap();
    assert!(undo(&tx, moved.undo_token, 20).is_err());
    tx.commit().unwrap();
}

fn revoke_classified_account(conn: &mut Connection, snapshot: &mut SplitSnapshot) {
    let classified = lease(conn, snapshot, 1, 1);
    reserved(write(conn, |tx| {
        reserve_request(tx, &classified.lease, "2026-11-13", 1)
    }));
    assert!(write(conn, |tx| complete(
        tx,
        &classified.lease,
        &answers(snapshot),
        2
    )));
    let req = request(conn, snapshot, &[1]);
    write(conn, |tx| route(tx, &req, 10));
    snapshot.consented_accounts = vec![2];
    snapshot.revision = ConfigRevision::from_bytes(b"unconsented");
    write(conn, |tx| reconcile(tx, snapshot));
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn split_s07_retained_account_removal_cleans_identity_but_revoked_consent_keeps_rules() {
    let (mut conn, mut snapshot) = fixture();
    let old = thread_ref(&conn, 1).unwrap().unwrap();
    let rules = "SELECT count(*) FROM split_rules WHERE account_id=1";
    revoke_classified_account(&mut conn, &mut snapshot);
    assert_eq!(count(&conn, rules), 2);
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM split_predictions WHERE thread_id=1"
        ),
        2
    );
    snapshot.consented_accounts.push(1);
    snapshot.revision = ConfigRevision::from_bytes(b"consented-again");
    seed(&conn, 1, 3);
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let pending = lease(&mut conn, &snapshot, 3, 20);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &pending.lease, "2026-11-13", 20)
    }));
    snapshot.active_accounts.retain(|a| a.account_id != 1);
    snapshot.consented_accounts.retain(|a| *a != 1);
    snapshot.revision = ConfigRevision::from_bytes(b"removed");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert_removed_account_state(&conn);
    assert_eq!(count(&conn, rules), 0);
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &pending.lease,
        &answers(&snapshot),
        21
    )));
    snapshot.active_accounts.push(SplitAccount {
        account_id: 1,
        address: old.account_address.clone(),
    });
    snapshot.consented_accounts.push(1);
    snapshot.revision = ConfigRevision::from_bytes(b"readded");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert_lease_rejected_after_readd(&mut conn, &snapshot, &pending.lease);
    assert_ne!(
        thread_ref(&conn, 1).unwrap().unwrap().incarnation,
        old.incarnation
    );
    assert_eq!(count(&conn, rules), 0);
}

fn assert_removed_account_state(conn: &Connection) {
    assert!(thread_ref(conn, 1).unwrap().is_none());
    assert_eq!(count(conn, "SELECT count(*) FROM accounts WHERE id=1"), 1);
    for table in ["split_predictions", "split_jobs", "split_memberships"] {
        let sql = format!("SELECT count(*) FROM {table} WHERE thread_id IN(1,3)");
        assert_eq!(count(conn, &sql), 0);
    }
}

fn assert_lease_rejected_after_readd(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    lease: &LeaseToken,
) {
    assert!(!write(conn, |tx| complete(
        tx,
        lease,
        &answers(snapshot),
        22
    )));
    let before = dump(conn);
    let tx = conn.transaction().unwrap();
    assert_eq!(
        reserve_request(&tx, lease, "2026-11-13", 22),
        Err(SplitStoreError::StaleLease)
    );
    tx.commit().unwrap();
    assert_eq!(dump(conn), before);
}

#[test]
fn split_s10_one_stale_bulk_thread_ref_refuses_all_rules() {
    let (mut conn, snapshot) = fixture();
    for id in 3..=100 {
        seed(&conn, 1, id);
    }
    let ids: Vec<i64> = (1..=100).collect();
    write(&mut conn, |tx| mark_dirty(tx, &ids, DirtyReason::Semantic));
    let mut req = request(&conn, &snapshot, &ids);
    req.threads[99].incarnation = uuid::Uuid::new_v4();
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        route(&tx, &req, 10),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

#[test]
fn split_s11_clear_recreate_clear_tombstone_prevents_aba_undo() {
    let (mut conn, snapshot) = fixture();
    let req = request(&conn, &snapshot, &[1]);
    write(&mut conn, |tx| route(tx, &req, 10));
    let reset = |conn: &rusqlite::Connection| SplitRulesResetRequest {
        thread: thread_ref(conn, 1).unwrap().unwrap(),
        split_id: Some(snapshot.definitions[1].id),
        scope: SplitScope::Conversation,
        expected_revision: snapshot.revision.clone(),
        expected_rules_revision: runtime(conn).unwrap().rules_revision,
    };
    let first = reset(&conn);
    let cleared = write(&mut conn, |tx| reset_rules(tx, &first, 11));
    let req = request(&conn, &snapshot, &[1]);
    write(&mut conn, |tx| route(tx, &req, 12));
    let again = reset(&conn);
    write(&mut conn, |tx| reset_rules(tx, &again, 13));
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        undo(&tx, cleared.undo_token, 14),
        Err(SplitStoreError::UndoConflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

#[test]
fn split_s12_preview_changes_nothing_and_matches_distinct_commit_outcomes() {
    let (mut conn, snapshot) = fixture();
    let input = prepared(&conn, 1);
    write(&mut conn, |tx| prepare(tx, &input));
    let req = request(&conn, &snapshot, &[1]);
    let before = dump(&conn);
    conn.pragma_update(None, "query_only", true).unwrap();
    let preview = preview_route(&conn, &req).unwrap();
    conn.pragma_update(None, "query_only", false).unwrap();
    assert_eq!(dump(&conn), before, "S12 read-only preview changed state");
    let result = write(&mut conn, |tx| route(tx, &req, 10));
    assert_eq!(
        preview.affected_conversations,
        result.affected_conversations
    );
    assert_eq!(preview.selected_outcomes, result.selected_outcomes);
    assert_eq!(
        result.affected_conversations, 1,
        "S12 changed split rows count once per conversation"
    );
    assert_eq!(
        kinds(&conn, 2)
            .get(&snapshot.definitions[1].id.to_string())
            .unwrap(),
        "pending",
        "same remote id across accounts must not leak"
    );
}

fn prepared_peer_threads() -> (Connection, SplitSnapshot) {
    let (mut conn, snapshot) = fixture();
    seed(&conn, 1, 3);
    write(&mut conn, |tx| mark_dirty(tx, &[3], DirtyReason::Semantic));
    for id in [1, 3] {
        let input = prepared(&conn, id);
        write(&mut conn, |tx| prepare(tx, &input));
    }
    (conn, snapshot)
}

#[test]
fn split_s12_broad_preview_respects_specific_choices_and_stale_cas() {
    let (mut conn, snapshot) = prepared_peer_threads();
    // Both conversation exclusions on the selected thread beat the broader move.
    for definition in &snapshot.definitions {
        let mut remove = request(&conn, &snapshot, &[1]);
        remove.source_split_id = Some(definition.id);
        remove.destination_split_id = None;
        write(&mut conn, |tx| route(tx, &remove, 10));
    }
    let mut broad = request(&conn, &snapshot, &[1]);
    broad.scope = SplitScope::Sender;
    assert_broad_preview_preserves_conversation_choice(&conn, &broad);
    let unrelated = request(&conn, &snapshot, &[2]);
    write(&mut conn, |tx| route(tx, &unrelated, 11));
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        route(&tx, &broad, 12),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
    broad.expected_rules_revision = runtime(&conn).unwrap().rules_revision;
    let preview = preview_route(&conn, &broad).unwrap();
    let result = write(&mut conn, |tx| route(tx, &broad, 13));
    assert_eq!(
        preview.affected_conversations,
        result.affected_conversations
    );
    assert_eq!(preview.selected_outcomes, result.selected_outcomes);
    assert_eq!(result.affected_conversations, 1);
    assert_eq!(
        kinds(&conn, 3)[&snapshot.definitions[1].id.to_string()],
        "included"
    );
    assert_eq!(
        kinds(&conn, 1)[&snapshot.definitions[1].id.to_string()],
        "excluded"
    );
}

fn assert_broad_preview_preserves_conversation_choice(
    conn: &Connection,
    broad: &SplitRouteRequest,
) {
    let before = dump(conn);
    let changes = conn.total_changes();
    conn.pragma_update(None, "query_only", true).unwrap();
    let preview = preview_route(conn, broad).unwrap();
    conn.pragma_update(None, "query_only", false).unwrap();
    assert_eq!(conn.total_changes(), changes);
    assert_eq!(dump(conn), before);
    assert_eq!(preview.affected_conversations, 1);
    let outcome = &preview.selected_outcomes[0];
    assert!(!outcome.requested_effect_applied);
    assert_eq!(
        outcome.destination_resolution.as_ref().unwrap().source,
        ResolutionSource::Conversation
    );
}

fn correct_conversation(
    conn: &mut Connection,
    selected: &ThreadRef,
    target: SplitId,
    decision: RuleDecision,
) -> UndoToken {
    let explanation = rules_list(conn, selected).unwrap();
    let request = SplitRouteRequest {
        threads: vec![selected.clone()],
        source_split_id: (decision == RuleDecision::Exclude).then_some(target),
        destination_split_id: (decision == RuleDecision::Include).then_some(target),
        scope: SplitScope::Conversation,
        expected_rules_revision: explanation.rules_revision,
        expected_revision: explanation.revision,
    };
    let committed = write(conn, |tx| route(tx, &request, 11));
    assert_eq!(committed.affected_conversations, 1);
    assert_eq!(committed.selected_outcomes.len(), 1);
    let outcome = &committed.selected_outcomes[0];
    assert_eq!(&outcome.thread, selected);
    assert!(outcome.requested_effect_applied);
    committed.undo_token
}

#[test]
fn split_conversation_correction_preserves_overlaps_and_broader_rules() {
    let (mut conn, snapshot) = prepared_peer_threads();
    for scope in [SplitScope::Domain, SplitScope::Sender] {
        let mut broad = request(&conn, &snapshot, &[1]);
        broad.scope = scope;
        write(&mut conn, |tx| route(tx, &broad, 10));
    }
    let selected = thread_ref(&conn, 1).unwrap().unwrap();
    let target = snapshot.definitions[0].id;
    let other = snapshot.definitions[1].id;
    let baseline = rules_list(&conn, &selected).unwrap();
    let peers = [kinds(&conn, 2), kinds(&conn, 3)];
    assert_eq!(baseline.resolutions[&target].kind, ResolutionKind::Excluded);
    assert_eq!(baseline.resolutions[&other].kind, ResolutionKind::Included);

    let correct = |conn: &mut Connection, decision| {
        let undo = correct_conversation(conn, &selected, target, decision);
        let after = rules_list(conn, &selected).unwrap();
        let (kind, projection) = match decision {
            RuleDecision::Include => (ResolutionKind::Included, "included"),
            RuleDecision::Exclude => (ResolutionKind::Excluded, "excluded"),
        };
        assert_eq!(kinds(conn, 1)[&target.to_string()], projection);
        assert_eq!(after.resolutions[&target].kind, kind);
        assert_eq!(
            after.resolutions[&target].source,
            ResolutionSource::Conversation
        );
        assert_eq!(after.resolutions[&other], baseline.resolutions[&other]);
        assert_eq!([kinds(conn, 2), kinds(conn, 3)], peers);
        let broader: Vec<_> = after
            .applicable_rules
            .into_iter()
            .filter(|rule| rule.scope != SplitScope::Conversation)
            .collect();
        assert_eq!(broader, baseline.applicable_rules);
        undo
    };
    correct(&mut conn, RuleDecision::Include);
    let exclude = correct(&mut conn, RuleDecision::Exclude);
    write(&mut conn, |tx| undo(tx, exclude, 12));
    let restored = rules_list(&conn, &selected).unwrap();
    assert_eq!(restored.resolutions[&target].kind, ResolutionKind::Included);
    assert_eq!(
        restored.resolutions[&target].source,
        ResolutionSource::Conversation
    );
    assert_eq!(restored.resolutions[&other], baseline.resolutions[&other]);
}

#[test]
fn split_conversation_correction_rejects_stale_identity_revision_and_replay() {
    let (mut conn, snapshot) = fixture();
    let mut correction = request(&conn, &snapshot, &[1]);
    correction.source_split_id = None;
    let mut other_account = correction.clone();
    other_account.threads[0].thread_id = 2; // Same provider thread ID in a different account.
    let mut recreated = correction.clone();
    recreated.threads[0].incarnation = uuid::Uuid::new_v4();
    let mut duplicate = correction.clone();
    duplicate.threads.push(correction.threads[0].clone());
    let mut stale_config = correction.clone();
    stale_config.expected_revision = ConfigRevision::from_bytes(b"obsolete");

    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    for invalid in [other_account, recreated, duplicate, stale_config] {
        assert!(matches!(
            route(&tx, &invalid, 10),
            Err(SplitStoreError::Conflict)
        ));
    }
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);

    // Background work on another conversation changes the view, while this explicit choice
    // retains its original identity, configuration and rules revisions.
    let displayed = runtime(&conn).unwrap().view_revision;
    write(&mut conn, |tx| {
        mark_dirty(tx, &[2], DirtyReason::Eligibility)
    });
    assert!(runtime(&conn).unwrap().view_revision > displayed);
    write(&mut conn, |tx| route(tx, &correction, 10));
    let committed = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        route(&tx, &correction, 11),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), committed);
}

#[test]
fn split_conversation_correction_explanation_uses_indexed_rule_lookups() {
    let (conn, _) = fixture();
    let mut statement = conn
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            rules::APPLICABLE_RULES_SQL
        ))
        .unwrap();
    let plan = statement
        .query_map(
            rusqlite::params![1, 1, "sender@example.test", "example.test"],
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("split_rules_by_thread (thread_id=?)"),
        "{plan}"
    );
    assert!(
        plan.contains("(account_id=? AND split_id=? AND scope=? AND subject=?)"),
        "{plan}"
    );
}

#[tokio::test]
async fn split_conversation_correction_and_undo_notify_the_observer_after_commit() {
    let (dir, conn, snapshot) = persisted_fixture();
    let mut correction = request(&conn, &snapshot, &[1]);
    correction.source_split_id = None;
    let (writer, task) = crate::sync::writer::spawn_writer(&dir.path().join("db")).unwrap();
    let mut notices = writer.subscribe_changes();
    let command = SplitWrite::Route {
        request: correction,
    };
    let SplitWriteOutcome::Routed(routed) = writer.split_at(command.clone(), 10).await.unwrap()
    else {
        panic!("expected committed correction");
    };
    assert_eq!(*notices.borrow_and_update(), 1);
    assert_eq!(runtime(&conn).unwrap().view_revision, routed.view_revision);

    assert!(writer.split_at(command, 11).await.is_err());
    assert!(!notices.has_changed().unwrap());
    let undo = SplitWrite::Undo {
        token: routed.undo_token,
    };
    let SplitWriteOutcome::Undone(undone) = writer.split_at(undo, 12).await.unwrap() else {
        panic!("expected committed undo");
    };
    assert_eq!(*notices.borrow_and_update(), 2);
    assert_eq!(runtime(&conn).unwrap().view_revision, undone.view_revision);
    drop(writer);
    assert!(task.finish(std::time::Duration::from_secs(5)).await);
}
