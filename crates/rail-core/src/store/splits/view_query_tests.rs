//! Query regressions share the G1 synthetic projection fixture and the real mail reader.

use super::*;
use crate::store::splits::{DirtyReason, mark_dirty, reconcile};
use crate::store::view::{AccountFilter, ListQuery, PAGE, PageAt, Scope, ThreadKey};

#[path = "filter_only_tests.rs"]
mod filter_only;

#[path = "view_performance_tests.rs"]
mod performance;

#[path = "view_reconcile_tests.rs"]
mod reconciliation;

fn include(conn: &Connection, thread: i64, split: SplitId) {
    save_choice(
        conn,
        &choice(
            conn,
            thread,
            split,
            SplitScope::Conversation,
            Some(RuleDecision::Include),
        ),
    );
}

fn reconcile_config(conn: &mut Connection, config: &SplitSnapshot) {
    let tx = conn.transaction().unwrap();
    reconcile(&tx, config).unwrap();
    tx.commit().unwrap();
}

fn project(conn: &mut Connection, ids: &[i64]) {
    let tx = conn.transaction().unwrap();
    reproject(&tx, ids).unwrap();
    tx.commit().unwrap();
}

fn list_ids(conn: &Connection, accounts: &[i64], split: Option<SplitId>) -> Vec<i64> {
    let (predicate, values) = scope_predicate(accounts, split);
    conn.prepare(&format!(
        "SELECT t.id FROM threads t WHERE {predicate} ORDER BY t.id"
    ))
    .unwrap()
    .query_map(params_from_iter(values), |row| row.get(0))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn assert_view(conn: &Connection, accounts: &[i64], split: Option<SplitId>, ids: &[i64]) {
    assert_eq!(list_ids(conn, accounts, split), ids);
    let actual = counts(conn, accounts).unwrap();
    let total = split.map_or(actual.unsorted, |id| actual.splits[&id]);
    assert_eq!(total, Some(ids.len() as u64), "list/count set equivalence");
}

fn add_thread(conn: &Connection, account: i64, id: i64) {
    seed(conn, account, id);
    conn.execute(
        "INSERT INTO split_thread_state(thread_id,incarnation,anchor_sender,anchor_domain,
         dirty_revision,prepared_revision,input_hash,completeness)
         VALUES(?1,?2,'sender@example.test','example.test',1,1,'input-current','complete')",
        params![id, uuid::Uuid::new_v4().to_string()],
    )
    .unwrap();
}

fn query(split: Option<SplitId>, accounts: &[i64]) -> ListQuery {
    ListQuery {
        scope: match split {
            Some(split_id) => Scope::Split {
                accounts: accounts.to_vec(),
                split_id,
            },
            None => Scope::Unsorted {
                accounts: accounts.to_vec(),
            },
        },
        filter: filter::parse(""),
        saved: None,
        account: AccountFilter::Any,
        utc_offset: 0,
    }
}

#[test]
fn split_query_distinct_totals_preserve_account_scope_and_ignore_unread_counts() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    prediction(&conn, 2, split);
    conn.execute_batch(
        "UPDATE threads SET unread_count=0;
         INSERT INTO folders(id,account_id,remote_id,name,kind)
         VALUES(4,1,'inbox-duplicate','Inbox duplicate','inbox');
         INSERT INTO message_folders(message_id,folder_id) VALUES(1,4)",
    )
    .unwrap();
    project(&mut conn, &[1, 2, 3]);
    for accounts in [&[1, 2][..], &[1, 1, 2][..]] {
        assert_view(&conn, accounts, Some(split), &[1, 2]);
        assert_view(&conn, accounts, None, &[3]);
    }
    assert_view(&conn, &[1], Some(split), &[1]);
    assert_view(&conn, &[1], None, &[3]);
    assert_view(&conn, &[2], Some(split), &[2]);
    assert_view(&conn, &[], Some(split), &[]);
    assert_view(&conn, &[], None, &[]);
}

#[test]
fn split_query_snooze_and_consent_are_account_qualified_with_duplicate_remote_ids() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    for id in 1..=3 {
        prediction(&conn, id, split);
    }
    project(&mut conn, &[1, 2, 3]);
    conn.execute_batch(
        "INSERT INTO outbox(id,account_id,kind,payload,client_token)
         VALUES(1,1,'move','{}','query-snooze');
         INSERT INTO snoozes(account_id,thread_remote,until,archive_row,created_at)
         VALUES(1,'same-remote',100,1,1)",
    )
    .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[2, 3]);
    assert_view(&conn, &[1, 2], None, &[]);
    conn.execute("DELETE FROM snoozes", []).unwrap();
    conn.execute("DELETE FROM split_accounts WHERE account_id=1", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[2]);
    assert_view(&conn, &[1, 2], None, &[1, 3]);
}

#[test]
fn split_views_require_current_daemon_consent_for_each_account() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    for thread in 1..=3 {
        prediction(&conn, thread, split);
    }
    project(&mut conn, &[1, 2, 3]);
    let mut store = Store::attached(conn);
    assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
    for assignment in ["consent_version=99", "payload_version=99", "approved_at=0"] {
        let db = store.conn();
        let sql = format!("UPDATE split_accounts SET {assignment} WHERE account_id=1");
        db.execute(&sql, []).unwrap();
        assert!(!eligible_thread(db, 1).unwrap());
        assert!(eligible_thread(db, 2).unwrap());
        assert_view(db, &[1, 2], Some(split), &[2]);
        assert_view(db, &[1, 2], None, &[1, 3]);
        db.execute("UPDATE split_accounts SET consent_version=1,approved_at=1,payload_version=1 WHERE account_id=1", []).unwrap();
        assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
        assert_view(store.conn(), &[1, 2], Some(split), &[1, 2, 3]);
    }
}

fn resolution_matrix() -> (Connection, SplitSnapshot) {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    for id in 4..=6 {
        add_thread(&conn, 1, id);
    }
    for id in [1, 2, 5, 6] {
        prediction(&conn, id, split);
    }
    conn.execute_batch(
        "UPDATE split_thread_state SET completeness='partial' WHERE thread_id=2;
         UPDATE split_predictions SET probability=0.5 WHERE thread_id=5;
         UPDATE split_predictions SET probability=0.1 WHERE thread_id=6;
         INSERT INTO split_jobs(thread_id,state,generation,input_hash,error_code)
         VALUES(4,'error',0,'input-current','upstream_unavailable')",
    )
    .unwrap();
    save_choice(
        &conn,
        &choice(
            &conn,
            3,
            config.definitions[1].id,
            SplitScope::Conversation,
            Some(RuleDecision::Include),
        ),
    );
    project(&mut conn, &[1, 2, 3, 4, 5, 6]);
    (conn, config)
}

#[test]
fn split_query_unsorted_respects_partial_pending_error_uncertain_and_overlapping_removers() {
    let (conn, config) = resolution_matrix();
    let first = config.definitions[0].id;
    let second = config.definitions[1].id;
    assert_view(&conn, &[1, 2], Some(first), &[1, 2]);
    assert_view(&conn, &[1, 2], Some(second), &[3]);
    assert_view(&conn, &[1, 2], None, &[2, 4, 5, 6]);
    conn.execute(
        "UPDATE split_definitions SET enabled=0 WHERE id=?1",
        [first.to_string()],
    )
    .unwrap();
    assert_view(&conn, &[1, 2], Some(first), &[]);
    assert_view(&conn, &[1, 2], None, &[1, 2, 4, 5, 6]);
    conn.execute(
        "DELETE FROM split_definitions WHERE id=?1",
        [second.to_string()],
    )
    .unwrap();
    assert!(list_ids(&conn, &[1, 2], Some(second)).is_empty());
    assert!(!counts(&conn, &[1, 2]).unwrap().splits.contains_key(&second));
    assert_view(&conn, &[1, 2], None, &[1, 2, 3, 4, 5, 6]);
}

#[test]
fn split_query_automatic_projection_requires_current_state_definition_and_prediction() {
    for sql in [
        "UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=1",
        "UPDATE split_thread_state SET input_hash='new-input' WHERE thread_id=1",
        "UPDATE split_definitions SET definition_hash='changed-definition'",
        "UPDATE split_predictions SET input_hash='old-input'",
        "UPDATE split_predictions SET question_hash='old-question'",
        "UPDATE split_predictions SET probability=0.2",
    ] {
        let (mut conn, config) = fixture();
        let split = config.definitions[0].id;
        prediction(&conn, 1, split);
        project(&mut conn, &[1, 2, 3]);
        assert_view(&conn, &[1, 2], Some(split), &[1]);
        conn.execute(sql, []).unwrap();
        assert_view(&conn, &[1, 2], Some(split), &[]);
        assert_view(&conn, &[1, 2], None, &[1, 2, 3]);
    }
}

#[test]
fn split_query_current_manual_winner_survives_dirty_automatic_input() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    save_choice(
        &conn,
        &choice(
            &conn,
            1,
            split,
            SplitScope::Conversation,
            Some(RuleDecision::Include),
        ),
    );
    prediction(&conn, 2, split);
    project(&mut conn, &[1, 2, 3]);
    conn.execute("UPDATE split_thread_state SET dirty_revision=2", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[1]);
    assert_view(&conn, &[1, 2], None, &[2, 3]);
}

#[test]
fn split_query_unready_falls_back_to_inbox_without_exposing_staged_membership() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    project(&mut conn, &[1, 2, 3]);
    for sql in [
        "UPDATE split_runtime SET ready=0",
        "DELETE FROM split_runtime",
    ] {
        conn.execute(sql, []).unwrap();
        assert!(list_ids(&conn, &[1, 2], Some(split)).is_empty());
        assert_eq!(list_ids(&conn, &[1, 2], None), [1, 2, 3]);
        let actual = counts(&conn, &[1, 2]).unwrap();
        assert_eq!(actual.unsorted, Some(3));
        assert!(actual.splits.values().all(Option::is_none));
    }
}

fn instrument_sparse_inbox(conn: &Connection) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    conn.execute_batch(
        "INSERT INTO folders(id,account_id,remote_id,name,kind)
             VALUES(4,1,'archive','Archive','archive'),(5,1,'inbox-2','Also inbox','inbox');
         INSERT INTO message_folders VALUES(1,5);
         WITH RECURSIVE ids(n) AS (VALUES(10) UNION ALL SELECT n+1 FROM ids WHERE n<2010)
         INSERT INTO threads(id,account_id,remote_id) SELECT n,1,printf('archive-%d',n) FROM ids;
         INSERT INTO messages(id,account_id,thread_id,remote_id,internal_date)
             SELECT id,1,id,remote_id,1 FROM threads WHERE id>=10;
         INSERT INTO message_folders SELECT id,4 FROM messages WHERE id>=10;",
    )
    .unwrap();
    let probes = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&probes);
    conn.create_scalar_function(
        "observe_kind",
        1,
        rusqlite::functions::FunctionFlags::default(),
        move |ctx| {
            seen.fetch_add(1, Ordering::Relaxed);
            ctx.get::<String>(0)
        },
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TEMP VIEW folders AS SELECT id,account_id,remote_id,name,observe_kind(kind) AS kind
         FROM main.folders",
    )
    .unwrap();
    probes
}

#[test]
fn split_query_ready_sparse_counts_do_not_probe_archived_threads() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    project(&mut conn, &[1, 2, 3]);
    let probes = instrument_sparse_inbox(&conn);
    let active = counts(&conn, &[1, 2]).unwrap();
    assert_eq!(active.unsorted, Some(2));
    assert_eq!(active.splits[&split], Some(1));
    let calls = probes.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        calls < 20,
        "published sparse counts caused {calls} folder-kind probes"
    );
    conn.execute_batch(
        "INSERT INTO message_folders SELECT id,1 FROM messages WHERE id BETWEEN 10 AND 517",
    )
    .unwrap();
    assert!(sparse_inbox(&conn).unwrap(), "512 Inbox links");
    conn.execute("INSERT INTO message_folders VALUES(518,1)", [])
        .unwrap();
    assert!(
        !sparse_inbox(&conn).unwrap(),
        "513 links retain the dense plan"
    );
    let dense = counts(&conn, &[1, 2]).unwrap();
    assert_eq!(dense.unsorted, Some(511));
    assert_eq!(dense.splits[&split], Some(1));
}

#[test]
fn split_query_unready_counts_probe_folders_independently_of_archive_size() {
    use std::sync::atomic::Ordering;

    let (conn, _) = fixture();
    conn.execute("UPDATE split_runtime SET ready=0", [])
        .unwrap();
    let probes = instrument_sparse_inbox(&conn);
    let all = counts(&conn, &[1, 2]).unwrap();
    assert_eq!(all.unsorted, Some(3));
    assert!(all.splits.values().all(Option::is_none));
    let calls = probes.load(Ordering::Relaxed);
    assert!(
        calls < 20,
        "archive threads caused {calls} folder-kind probes"
    );
    conn.execute_batch(
        "INSERT INTO split_jobs(thread_id,state,generation) VALUES(1,'queued',1),(2,'error',1)",
    )
    .unwrap();
    probes.store(0, Ordering::Relaxed);
    let status = crate::store::splits::dispatch_status(&conn, 10).unwrap();
    assert_eq!((status.pending, status.errors), (1, 1));
    assert_eq!((status.inflight, status.next_wake_at), (0, None));
    let calls = probes.load(Ordering::Relaxed);
    assert!(calls < 20, "job status caused {calls} folder-kind probes");
}

#[test]
fn split_query_local_filters_keep_same_message_semantics_and_sidebar_counts_unfiltered() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    for id in [1, 2] {
        prediction(&conn, id, split);
    }
    project(&mut conn, &[1, 2, 3]);
    conn.execute_batch(
        "UPDATE messages SET is_read=1 WHERE id=1;
         INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,is_read,internal_date)
         VALUES(4,1,1,'extra','[{\"address\":\"other@example.test\"}]',0,1700000000000)",
    )
    .unwrap();
    let store = Store::attached(conn);
    let mut q = query(Some(split), &[1, 2]);
    q.filter = filter::parse("from:<sender@example.test> is:unread");
    assert_eq!(page_ids(&store, &q, PageAt::First), [2]);
    assert_eq!(
        counts(&store.conn, &[1, 2]).unwrap().splits[&split],
        Some(2)
    );
    q.account = AccountFilter::Only(1);
    assert!(page_ids(&store, &q, PageAt::First).is_empty());
    q.account = AccountFilter::Nobody;
    q.filter = filter::parse("");
    assert!(page_ids(&store, &q, PageAt::First).is_empty());
    q.account = AccountFilter::Any;
    q.saved = Some(filter::parse("from:<other@example.test>"));
    assert_eq!(page_ids(&store, &q, PageAt::First), [1]);
}

fn page_ids(store: &Store, query: &ListQuery, at: PageAt) -> Vec<i64> {
    store
        .thread_page(query, at)
        .unwrap()
        .rows
        .iter()
        .map(|row| row.key.thread_id)
        .collect()
}

#[test]
fn split_query_pagination_is_stable_for_equal_dates_and_matches_total_count() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    for id in 4..=217 {
        add_thread(&conn, 1 + id % 2, id);
    }
    for id in 1..=217 {
        prediction(&conn, id, split);
    }
    conn.execute("UPDATE threads SET last_date=id%5", [])
        .unwrap();
    project(&mut conn, &(1..=217).collect::<Vec<_>>());
    let store = Store::attached(conn);
    let q = query(Some(split), &[1, 2]);
    let mut ids = Vec::new();
    let mut at = PageAt::First;
    loop {
        let page = store.thread_page(&q, at).unwrap();
        assert!(page.rows.len() <= PAGE);
        ids.extend(page.rows.iter().map(|row| row.key.thread_id));
        if !page.older {
            break;
        }
        at = PageAt::Older(page.rows.last().unwrap().key);
    }
    let mut expected: Vec<i64> = (1..=217).collect();
    expected.sort_by_key(|id| std::cmp::Reverse((id % 5, *id)));
    assert_eq!(ids, expected);
    assert_eq!(
        counts(&store.conn, &[1, 2]).unwrap().splits[&split],
        Some(217)
    );
    assert_eq!(page_ids(&store, &q, PageAt::Last), expected[117..]);
    let key = ThreadKey {
        thread_id: expected[100],
        last_date: expected[100] % 5,
    };
    assert_eq!(page_ids(&store, &q, PageAt::Newer(key)), expected[..100]);
    assert_eq!(page_ids(&store, &q, PageAt::From(key)), expected[100..200]);
}

#[test]
fn split_query_folder_eligibility_changes_immediately_and_cached_probability_is_reused() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    project(&mut conn, &[1, 2, 3]);
    conn.execute("UPDATE folders SET kind='archive' WHERE account_id=1", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[]);
    assert_view(&conn, &[1, 2], None, &[2]);
    conn.execute("UPDATE folders SET kind='inbox' WHERE account_id=1", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[1]);
    conn.execute("DELETE FROM message_folders WHERE message_id=1", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[]);
    assert_view(&conn, &[1, 2], None, &[2, 3]);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM split_predictions", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn split_query_disable_reenable_reuses_only_unchanged_inputs_and_ordinary_inbox_is_unchanged() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    for id in [1, 2] {
        prediction(&conn, id, split);
    }
    project(&mut conn, &[1, 2, 3]);
    conn.execute("UPDATE split_runtime SET enabled=0", [])
        .unwrap();
    assert!(list_ids(&conn, &[1, 2], Some(split)).is_empty());
    assert_eq!(list_ids(&conn, &[1, 2], None), [1, 2, 3]);
    let tx = conn.transaction().unwrap();
    mark_dirty(&tx, &[2], DirtyReason::Semantic).unwrap();
    tx.commit().unwrap();
    conn.execute("UPDATE split_runtime SET enabled=1", [])
        .unwrap();
    project(&mut conn, &[1, 2, 3]);
    assert_view(&conn, &[1, 2], Some(split), &[1]);
    assert_view(&conn, &[1, 2], None, &[2, 3]);
    let store = Store::attached(conn);
    let mut inbox = query(None, &[1, 2]);
    inbox.scope = Scope::Unified {
        accounts: vec![1, 2],
    };
    assert_eq!(page_ids(&store, &inbox, PageAt::First), [3, 2, 1]);
}

#[test]
fn split_query_actual_account_removal_and_readd_do_not_resurrect_cached_rules() {
    let (mut conn, mut config) = crate::store::splits::test_support::fixture();
    let split = config.definitions[0].id;
    include(&conn, 1, split);
    project(&mut conn, &[1, 2]);
    let old = thread_ref(&conn, 1).unwrap().unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[1]);
    config.active_accounts.retain(|a| a.account_id != 1);
    config.consented_accounts.retain(|id| *id != 1);
    crate::store::splits::test_support::grant(&conn, &[2]);
    config.revision = ConfigRevision::from_bytes(b"query-account-removed");
    reconcile_config(&mut conn, &config);
    assert!(thread_ref(&conn, 1).unwrap().is_none());
    assert_view(&conn, &[2], Some(split), &[]);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM accounts WHERE id=1", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    config.active_accounts.push(SplitAccount {
        account_id: 1,
        address: old.account_address,
    });
    config.consented_accounts.push(1);
    crate::store::splits::test_support::grant(&conn, &[1, 2]);
    config.revision = ConfigRevision::from_bytes(b"query-account-readded");
    reconcile_config(&mut conn, &config);
    assert_ne!(
        thread_ref(&conn, 1).unwrap().unwrap().incarnation,
        old.incarnation
    );
    assert_view(&conn, &[1, 2], Some(split), &[]);
    assert_view(&conn, &[1, 2], None, &[1, 2]);
}

#[test]
fn split_query_split_rule_dates_use_utc_and_live_filter_keeps_its_requested_offset() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    conn.execute("UPDATE split_definitions SET filter='after:2023-11-15'", [])
        .unwrap();
    for (id, millis) in [
        (1, 1_700_006_399_999i64),
        (2, 1_700_006_400_000),
        (3, 1_700_092_799_999),
    ] {
        conn.execute(
            "UPDATE messages SET internal_date=?1 WHERE id=?2",
            params![millis, id],
        )
        .unwrap();
        prediction(&conn, id, split);
    }
    project(&mut conn, &[1, 2, 3]);
    assert_view(&conn, &[1, 2], Some(split), &[2, 3]);
    let store = Store::attached(conn);
    let mut q = query(Some(split), &[1, 2]);
    q.filter = filter::parse("after:2023-11-15 before:2023-11-16");
    assert_eq!(page_ids(&store, &q, PageAt::First), [3, 2]);
    q.utc_offset = -3600;
    assert_eq!(page_ids(&store, &q, PageAt::First), [3]);
    q.utc_offset = 3600;
    assert_eq!(page_ids(&store, &q, PageAt::First), [2]);
    assert_eq!(
        counts(&store.conn, &[1, 2]).unwrap().splits[&split],
        Some(2)
    );
}

#[test]
fn split_query_reconnect_reads_fresh_revision_and_membership_after_missed_notice() {
    let (dir, mut conn, config) = crate::store::splits::test_support::persisted_fixture();
    let split = config.definitions[0].id;
    conn.execute_batch(
        "UPDATE split_thread_state SET prepared_revision=dirty_revision,
        input_hash='input-current',completeness='complete'",
    )
    .unwrap();
    prediction(&conn, 1, split);
    project(&mut conn, &[1, 2]);
    let reader = Store::open_reader(&dir.path().join("db")).unwrap();
    let old_revision = runtime(&reader.conn).unwrap().view_revision;
    assert_eq!(
        counts(&reader.conn, &[1, 2]).unwrap().splits[&split],
        Some(1)
    );
    let tx = conn.transaction().unwrap();
    mark_dirty(&tx, &[1], DirtyReason::Semantic).unwrap();
    tx.commit().unwrap();
    drop(reader);
    let reader = Store::open_reader(&dir.path().join("db")).unwrap();
    assert!(runtime(&reader.conn).unwrap().view_revision > old_revision);
    assert!(page_ids(&reader, &query(Some(split), &[1, 2]), PageAt::First).is_empty());
    assert_view(&reader.conn, &[1, 2], Some(split), &[]);
    assert_view(&reader.conn, &[1, 2], None, &[1, 2]);
}

#[test]
fn split_query_rebuilding_helpers_stage_rows_without_publishing_them() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    include(&conn, 3, split);
    conn.execute("UPDATE split_runtime SET ready=0", [])
        .unwrap();
    assert!(!eligible_thread(&conn, 1).unwrap());
    let tx = conn.transaction().unwrap();
    let (eligible, _) =
        reproject_rebuilding(&tx, &[1, 2, 3], RuntimeGeneration(0), &config.revision).unwrap();
    assert!(eligible.contains(&1));
    tx.commit().unwrap();
    assert!(list_ids(&conn, &[1, 2], Some(split)).is_empty());
    assert_eq!(counts(&conn, &[1, 2]).unwrap().splits[&split], None);
    assert_view(&conn, &[1, 2], None, &[1, 2, 3]);
    // Simulate a dirty-page revisit after an interleaved semantic change; publication itself
    // is owned by the repository's token/queue-checked FinishReconcile, not this helper test.
    conn.execute(
        "UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=1",
        [],
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    reproject_rebuilding(&tx, &[1], RuntimeGeneration(0), &config.revision).unwrap();
    tx.commit().unwrap();
    assert!(!runtime(&conn).unwrap().ready);
    assert_eq!(runtime(&conn).unwrap().view_revision, SplitViewRevision(0));
    conn.execute("UPDATE split_runtime SET ready=1", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[3]);
    assert_view(&conn, &[1, 2], None, &[1, 2]);
}

#[test]
fn split_query_rebuilding_rejects_stale_context_and_disabled_snapshots_stay_empty() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    for sql in [
        "UPDATE split_runtime SET ready=0,generation=1",
        "UPDATE split_runtime SET generation=0,ready=1",
    ] {
        conn.execute(sql, []).unwrap();
        let before = dump(&conn);
        let tx = conn.transaction().unwrap();
        assert_eq!(
            reproject_rebuilding(&tx, &[1], RuntimeGeneration(0), &config.revision),
            Err(SplitStoreError::Conflict)
        );
        tx.commit().unwrap();
        assert_eq!(dump(&conn), before);
    }
    conn.execute("UPDATE split_runtime SET ready=0,enabled=0", [])
        .unwrap();
    let tx = conn.transaction().unwrap();
    assert_eq!(
        reproject_rebuilding(
            &tx,
            &[1],
            RuntimeGeneration(0),
            &ConfigRevision::from_bytes(b"stale-rebuild")
        ),
        Err(SplitStoreError::Conflict)
    );
    assert_eq!(
        reproject_rebuilding(&tx, &[1], RuntimeGeneration(0), &config.revision).unwrap(),
        (vec![], vec![1])
    );
    tx.commit().unwrap();
    conn.execute("UPDATE split_runtime SET ready=1", [])
        .unwrap();
    assert_view(&conn, &[1, 2], Some(split), &[]);
    assert_view(&conn, &[1, 2], None, &[1, 2, 3]);
}

#[test]
fn split_query_counts_preserve_the_callers_read_snapshot_across_writer_changes() {
    let (dir, mut conn, config) = crate::store::splits::test_support::persisted_fixture();
    let split = config.definitions[0].id;
    include(&conn, 1, split);
    project(&mut conn, &[1, 2]);
    let reader = Store::open_reader(&dir.path().join("db")).unwrap();
    reader.conn.execute_batch("BEGIN").unwrap();
    assert_view(&reader.conn, &[1, 2], Some(split), &[1]);
    conn.execute("UPDATE split_runtime SET ready=0", [])
        .unwrap();
    assert_view(&reader.conn, &[1, 2], Some(split), &[1]);
    assert!(
        !reader.conn.is_autocommit(),
        "count reads must not commit an outer snapshot"
    );
    reader.conn.execute_batch("COMMIT").unwrap();
    assert!(list_ids(&reader.conn, &[1, 2], Some(split)).is_empty());
    assert_eq!(counts(&reader.conn, &[1, 2]).unwrap().splits[&split], None);
    assert_view(&reader.conn, &[1, 2], None, &[1, 2]);
}

fn folder_batch(kind: crate::provider::FolderKind) -> crate::sync::batch::Batch {
    let mut batch = crate::sync::batch::Batch::new(1);
    batch.folders = Some(vec![crate::provider::RemoteFolder {
        remote_id: "inbox".into(),
        name: "Inbox".into(),
        kind,
        parent: None,
    }]);
    batch
}

#[test]
fn split_query_folder_only_sync_batch_restores_cached_membership_atomically() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    conn.execute("UPDATE folders SET kind='archive' WHERE account_id=1", [])
        .unwrap();
    project(&mut conn, &[1, 2, 3]);
    assert_view(&conn, &[1, 2], Some(split), &[]);
    let mut store = Store::attached(conn);
    let before = runtime(&store.conn).unwrap().view_revision;
    let mut batch = folder_batch(crate::provider::FolderKind::Inbox);
    batch.poison = true;
    assert!(store.apply(&batch, 42).is_err());
    assert_view(&store.conn, &[1, 2], Some(split), &[]);
    assert_eq!(runtime(&store.conn).unwrap().view_revision, before);
    batch.poison = false;
    store.apply(&batch, 42).unwrap();
    assert_view(&store.conn, &[1, 2], Some(split), &[1]);
    assert_view(&store.conn, &[1, 2], None, &[2, 3]);
    assert!(runtime(&store.conn).unwrap().view_revision > before);
    let state: (i64, i64, String) = store.conn.query_row(
        "SELECT dirty_revision,prepared_revision,input_hash FROM split_thread_state WHERE thread_id=1",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(state, (1, 1, "input-current".into()));
    assert_eq!(
        store
            .conn
            .query_row("SELECT count(*) FROM split_predictions", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
