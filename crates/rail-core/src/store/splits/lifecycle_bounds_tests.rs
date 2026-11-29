use rusqlite::{Connection, params};

use super::test_support::*;
use super::*;
use crate::splits::*;

fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn advance_to_scan(conn: &mut Connection, mut progress: ReconcileProgress) -> ReconcileProgress {
    for _ in 0..100 {
        if progress.phase == ReconcilePhase::Scan {
            return progress;
        }
        progress = write(conn, |tx| reconcile_page(tx, &progress.token));
    }
    panic!("cleanup did not finish");
}

fn plan(conn: &Connection, sql: &str) -> String {
    conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n")
}

#[test]
fn split_g2_retirement_and_physical_cursor_use_index_seeks() {
    let (conn, _) = fixture();
    let retirement = plan(&conn, "DELETE FROM split_definitions WHERE rowid=1");
    assert!(retirement.contains("SEARCH split_rules USING COVERING INDEX split_rules_by_split"));
    assert!(
        retirement
            .contains("SEARCH split_predictions USING COVERING INDEX split_predictions_by_split")
    );
    let cursor = plan(
        &conn,
        "SELECT rowid FROM split_rules WHERE rowid>10 ORDER BY rowid LIMIT 100",
    );
    assert!(cursor.contains("SEARCH split_rules USING INTEGER PRIMARY KEY (rowid>?)"));
    let removers = plan(
        &conn,
        "SELECT split_id FROM split_memberships WHERE thread_id=1 AND kind='included' AND removal_safe=1",
    );
    assert!(removers.contains("split_memberships_safe_removers"));
}

#[test]
fn split_g2_cleanup_bounds_inspected_rows_before_filtering_obsolete_tail() {
    let (mut conn, mut snapshot) = fixture();
    for number in 0..200 {
        let split = snapshot.definitions[usize::from(number >= 100)].id;
        conn.execute("INSERT INTO split_rules(id,account_id,split_id,scope,subject,decision,revision,updated_at)
            VALUES(?1,1,?2,'sender',?3,'include',1,10)",
            params![uuid::Uuid::new_v4().to_string(),split.to_string(),format!("sender{number}@example.test")]).unwrap();
    }
    snapshot.definitions.pop();
    snapshot.revision = ConfigRevision::from_bytes(b"bounded-retired-tail");
    let progress = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    let first = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
    assert_eq!(first.phase, ReconcilePhase::Rules);
    assert_eq!(first.processed, 100);
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_rules"),
        200,
        "a page must inspect the valid prefix before reaching the obsolete tail"
    );
    assert_eq!(
        scalar(&conn, "SELECT cursor FROM split_reconcile_state"),
        100
    );
    let second = write(&mut conn, |tx| reconcile_page(tx, &first.token));
    assert_eq!(second.processed, 100);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_rules"), 100);
    let third = write(&mut conn, |tx| reconcile_page(tx, &second.token));
    assert_eq!(third.phase, ReconcilePhase::Predictions);
    assert_eq!(third.processed, 0);
    assert_eq!(
        scalar(&conn, "SELECT cursor IS NULL FROM split_reconcile_state"),
        1
    );
}

#[test]
fn adding_split_during_sorting_reaches_projection_without_retirement_pages() {
    let (mut conn, mut snapshot) = fixture();
    for id in 3..=252 {
        seed(&conn, 1, id);
    }
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "1970-01-01", 10)
    }));
    let routed = request(&conn, &snapshot, &[2]);
    write(&mut conn, |tx| route(tx, &routed, 10));
    let existing = kinds(&conn, 2);

    let mut added = definition();
    added.name = "Projects".into();
    let added_id = added.id.to_string();
    snapshot.definitions.push(added);
    snapshot.revision = ConfigRevision::from_bytes(b"add-while-sorting");
    let mut progress = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    assert!(!runtime(&conn).unwrap().ready);
    assert!(!lease_is_current(&conn, &claimed.lease, 11).unwrap());
    let mut retirement_pages = 0;
    while progress.phase != ReconcilePhase::Scan {
        progress = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
        retirement_pages += 1;
    }
    while !progress.ready_to_finish {
        progress = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
        assert!(progress.processed <= 100);
    }
    assert!(
        write(&mut conn, |tx| finish_reconcile(tx, &progress.token))
            .unwrap()
            .ready
    );
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_memberships"),
        252 * 3
    );
    let mut memberships = kinds(&conn, 2);
    assert_eq!(memberships.remove(&added_id).as_deref(), Some("pending"));
    assert_eq!(memberships, existing);
    assert_eq!(
        scalar(&conn, "SELECT sum(requests_started) FROM split_budget"),
        1
    );
    assert_eq!(retirement_pages, 0, "no account or definition was retired");
}

#[test]
fn adding_split_during_cleanup_keeps_the_completed_retirement_prefix() {
    let (mut conn, mut snapshot) = fixture();
    for id in 3..=152 {
        seed(&conn, 1, id);
    }
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    // A cleanup that predates the addition still has to visit its remaining rows.
    let mut prior = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    while prior.phase != ReconcilePhase::Memberships {
        prior = write(&mut conn, |tx| reconcile_page(tx, &prior.token));
    }
    prior = write(&mut conn, |tx| reconcile_page(tx, &prior.token));
    let cursor = scalar(&conn, "SELECT cursor FROM split_reconcile_state");
    assert_eq!(prior.processed, 100);
    add_definition(&mut snapshot, "Second edit", b"add-mid-cleanup");
    let mut next = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    assert_eq!(next.phase, prior.phase);
    assert_eq!(
        scalar(&conn, "SELECT cursor FROM split_reconcile_state"),
        cursor
    );
    assert_ne!(next.token, prior.token);
    next = advance_to_scan(&mut conn, next);
    next = write(&mut conn, |tx| reconcile_page(tx, &next.token));
    assert_eq!(next.processed, 100);
    add_definition(&mut snapshot, "Edit during scan", b"add-mid-scan");
    next = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    assert_eq!(next.phase, ReconcilePhase::Scan);
    assert_eq!(
        scalar(&conn, "SELECT cursor IS NULL FROM split_reconcile_state"),
        1
    );
    while !next.ready_to_finish {
        next = write(&mut conn, |tx| reconcile_page(tx, &next.token));
    }
    assert!(
        write(&mut conn, |tx| finish_reconcile(tx, &next.token))
            .unwrap()
            .ready
    );
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_memberships"),
        152 * 4
    );
}

fn add_definition(snapshot: &mut SplitSnapshot, name: &str, revision: &[u8]) {
    let mut added = definition();
    added.name = name.into();
    snapshot.definitions.push(added);
    snapshot.revision = ConfigRevision::from_bytes(revision);
}

#[test]
fn adding_two_splits_and_removing_one_still_retires_deleted_authority() {
    let (mut conn, mut snapshot) = fixture();
    let removed = snapshot.definitions.remove(0).id.to_string();
    for name in ["Projects", "Receipts"] {
        let mut added = definition();
        added.name = name.into();
        snapshot.definitions.push(added);
    }
    snapshot.revision = ConfigRevision::from_bytes(b"replace-one-with-two");
    let mut progress = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    assert_eq!(progress.phase, ReconcilePhase::Rules);
    while !progress.ready_to_finish {
        progress = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
    }
    write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).unwrap();
    let memberships = kinds(&conn, 1);
    assert_eq!(memberships.len(), 3);
    assert!(!memberships.contains_key(&removed));
}

#[test]
fn split_g2_scan_bounds_inspected_archived_prefix_before_eligible_tail() {
    let mut conn = crate::store::Store::open_in_memory()
        .unwrap()
        .into_connection();
    for id in 1..=201 {
        seed(&conn, if id == 2 { 2 } else { 1 }, id);
    }
    conn.execute("DELETE FROM message_folders WHERE message_id<=200", [])
        .unwrap();
    let snapshot = snapshot();
    grant(&conn, &snapshot.consented_accounts);
    let progress = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    let progress = advance_to_scan(&mut conn, progress);
    for cursor in [100, 200] {
        let page = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
        assert_eq!(page.phase, ReconcilePhase::Scan);
        assert_eq!(
            page.processed, 100,
            "archived identities count toward the work bound even without projection"
        );
        assert_eq!(
            scalar(&conn, "SELECT cursor FROM split_reconcile_state"),
            cursor
        );
        assert_eq!(scalar(&conn, "SELECT count(*) FROM split_thread_state"), 0);
    }
    let tail = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
    assert_eq!(tail.processed, 1);
    assert_eq!(tail.phase, ReconcilePhase::Dirty);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_thread_state"), 1);
    assert_eq!(
        scalar(&conn, "SELECT thread_id FROM split_thread_state"),
        201
    );
    let complete = write(&mut conn, |tx| reconcile_page(tx, &tail.token));
    assert!(complete.ready_to_finish);
    assert!(
        write(&mut conn, |tx| finish_reconcile(tx, &complete.token))
            .unwrap()
            .ready
    );
}

#[test]
#[ignore = "measures bounded scan pages on 420,000 synthetic threads"]
fn split_rebuild_scan_page_measurement() {
    let (mut conn, progress) = large_scan_fixture();
    measure_full_inbox_pages(&mut conn, &progress.token);
    let start = measure_sparse_inbox_pages(&mut conn, &progress.token);
    measure_scan_to_publish(&mut conn, &progress.token, start);
}

fn large_scan_fixture() -> (Connection, ReconcileProgress) {
    let (mut conn, mut snapshot) = fixture();
    conn.execute_batch(
        "BEGIN;
         WITH RECURSIVE ids(id) AS (VALUES(3) UNION ALL SELECT id+1 FROM ids WHERE id<420000)
         INSERT INTO threads(id,account_id,remote_id)
         SELECT id,1,printf('synthetic-thread-%d',id) FROM ids;
         INSERT INTO messages(id,account_id,thread_id,remote_id)
         SELECT id,1,id,printf('synthetic-message-%d',id) FROM threads WHERE id>2;
         INSERT INTO message_folders(message_id,folder_id) SELECT id,1 FROM messages WHERE id>2;
         COMMIT;",
    )
    .unwrap();
    snapshot.revision = ConfigRevision::from_bytes(b"scan-measurement");
    let progress = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    let progress = advance_to_scan(&mut conn, progress);
    // Include queued work ahead of the cursor, as during an initial mail sync.
    conn.execute(
        "INSERT INTO split_reconcile_dirty(thread_id) SELECT id FROM threads WHERE id<=2000",
        [],
    )
    .unwrap();
    (conn, progress)
}

fn measure_full_inbox_pages(conn: &mut Connection, token: &ReconcileToken) {
    let start = std::time::Instant::now();
    for _ in 0..20 {
        let page = write(conn, |tx| reconcile_page(tx, token));
        assert_eq!(page.processed, 100);
        assert_eq!(page.phase, ReconcilePhase::Scan);
    }
    let elapsed = start.elapsed();
    assert_eq!(scalar(conn, "SELECT count(*) FROM split_memberships"), 4000);
    println!(
        "synthetic_rebuild threads=420000 splits=2 storage=memory scan_pages=20 elapsed_ms={} dirty_remaining={}",
        elapsed.as_millis(),
        scalar(conn, "SELECT count(*) FROM split_reconcile_dirty"),
    );
}

fn measure_sparse_inbox_pages(conn: &mut Connection, token: &ReconcileToken) -> std::time::Instant {
    // Revisit the same 20 pages with retained split identities and just 77 inbox rows.
    // Reset the scan position inside this isolated benchmark to exclude cleanup/seeding costs.
    conn.execute_batch(
        "BEGIN;
         DELETE FROM message_folders WHERE message_id>77;
         INSERT INTO split_thread_state(thread_id,incarnation)
           SELECT id,printf('00000000-0000-4000-8000-%012x',id) FROM threads WHERE id BETWEEN 2001 AND 236000;
         INSERT OR IGNORE INTO split_reconcile_dirty(thread_id) SELECT id FROM threads WHERE id<=230000;
         UPDATE split_reconcile_state SET cursor=NULL;
         COMMIT;",
    ).unwrap();
    let start = std::time::Instant::now();
    for _ in 0..20 {
        let page = write(conn, |tx| reconcile_page(tx, token));
        assert_eq!(page.processed, 100);
    }
    let elapsed = start.elapsed();
    assert_eq!(
        scalar(
            conn,
            "SELECT count(*) FROM split_memberships WHERE kind='excluded'"
        ),
        2 * (2000 - 77)
    );
    println!(
        "synthetic_rebuild threads=420000 inbox=77 state=236000 splits=2 storage=memory scan_pages=20 elapsed_ms={} dirty_remaining={}",
        elapsed.as_millis(),
        scalar(conn, "SELECT count(*) FROM split_reconcile_dirty")
    );
    start
}

fn measure_scan_to_publish(
    conn: &mut Connection,
    token: &ReconcileToken,
    start: std::time::Instant,
) {
    let mut phase = ReconcilePhase::Scan;
    let mut scanned = 2000;
    let mut dirty = 0;
    loop {
        let page = write(conn, |tx| reconcile_page(tx, token));
        if phase == ReconcilePhase::Scan {
            scanned += page.processed;
        } else {
            dirty += page.processed;
        }
        if page.ready_to_finish {
            assert!(
                write(conn, |tx| finish_reconcile(tx, &page.token))
                    .unwrap()
                    .ready
            );
            break;
        }
        phase = page.phase;
    }
    assert_eq!(scanned, 420_000);
    assert_eq!(dirty, 0);
    assert_eq!(
        scalar(conn, "SELECT count(*) FROM split_memberships"),
        472_000
    );
    println!(
        "synthetic_rebuild scan_to_publish scanned={scanned} dirty_reprojected={dirty} elapsed_ms={}",
        start.elapsed().as_millis()
    );
}

#[test]
fn split_scan_consumes_only_current_work_and_archived_threads_can_reenter() {
    let (mut conn, snapshot) = fixture();
    let incarnation = thread_ref(&conn, 1).unwrap().unwrap().incarnation;
    let request = request(&conn, &snapshot, &[1]);
    write(&mut conn, |tx| route(tx, &request, 1));
    let progress = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    let progress = advance_to_scan(&mut conn, progress);
    seed(&conn, 1, 3);
    archive_scan_threads(&mut conn);
    assert!(thread_ref(&conn, 3).unwrap().is_none());
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_reconcile_dirty"),
        1
    );
    // An older writer can have queued a configured identity with no split state.
    // Scanning its archived mail must preserve that outstanding delivery.
    conn.execute("INSERT INTO split_reconcile_dirty(thread_id) VALUES(3)", [])
        .unwrap();

    let scanned = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
    assert_eq!(scanned.phase, ReconcilePhase::Dirty);
    assert_archived_scan_state(&conn, incarnation);

    conn.execute("INSERT INTO message_folders VALUES (1,1),(3,1)", [])
        .unwrap();
    write(&mut conn, |tx| {
        mark_dirty(tx, &[1, 3], DirtyReason::Eligibility)
    });
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_reconcile_dirty"),
        2
    );
    let drained = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
    assert!(drained.ready_to_finish);
    assert!(
        write(&mut conn, |tx| finish_reconcile(tx, &progress.token))
            .unwrap()
            .ready
    );
    assert_eq!(
        kinds(&conn, 1)[&snapshot.definitions[1].id.to_string()],
        "included"
    );
    assert_eq!(kinds(&conn, 3).len(), 2);
    assert!(kinds(&conn, 3).values().all(|kind| kind == "pending"));
}

fn archive_scan_threads(conn: &mut Connection) {
    conn.execute("DELETE FROM message_folders WHERE message_id IN (1,3)", [])
        .unwrap();
    write(conn, |tx| mark_dirty(tx, &[1, 3], DirtyReason::Semantic));
}

fn assert_archived_scan_state(conn: &Connection, incarnation: uuid::Uuid) {
    assert_eq!(
        scalar(conn, "SELECT count(*) FROM split_reconcile_dirty"),
        1
    );
    assert_eq!(
        scalar(conn, "SELECT thread_id FROM split_reconcile_dirty"),
        3
    );
    assert_eq!(
        scalar(
            conn,
            "SELECT count(*) FROM split_memberships WHERE thread_id=1
        AND kind='excluded' AND source='none' AND probability IS NULL AND removal_safe=0"
        ),
        2
    );
    assert_eq!(
        scalar(conn, "SELECT suspended FROM split_jobs WHERE thread_id=1"),
        1
    );
    assert_eq!(
        thread_ref(conn, 1).unwrap().unwrap().incarnation,
        incarnation
    );
}

#[test]
fn empty_split_definitions_preserve_incarnations_and_suspend_retained_jobs() {
    let (mut conn, mut snapshot) = fixture();
    let existing = thread_ref(&conn, 1).unwrap().unwrap();
    seed(&conn, 1, 3);
    snapshot.definitions.clear();
    snapshot.revision = ConfigRevision::from_bytes(b"empty-definitions");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert_eq!(
        thread_ref(&conn, 1).unwrap().unwrap().incarnation,
        existing.incarnation
    );
    assert!(thread_ref(&conn, 3).unwrap().is_some());
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_memberships"), 0);
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_jobs WHERE suspended=1"),
        2
    );
}

fn one_consented_account_with_archived_neighbor() -> (crate::store::Store, SplitId) {
    let (mut conn, mut snapshot) = fixture();
    snapshot.consented_accounts = vec![1];
    grant(&conn, &snapshot.consented_accounts);
    snapshot.revision = ConfigRevision::from_bytes(b"one-consented-account");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let request = request(&conn, &snapshot, &[1]);
    write(&mut conn, |tx| route(tx, &request, 1));
    let destination = snapshot.definitions[1].id;
    seed(&conn, 2, 3);
    conn.execute("DELETE FROM message_folders WHERE message_id=3", [])
        .unwrap();
    (crate::store::Store::attached(conn), destination)
}

#[test]
fn split_counts_notify_for_unconsented_inbox_and_cascaded_membership_deletion() {
    use crate::provider::Relabel;
    use crate::sync::batch::Batch;

    let (mut store, destination) = one_consented_account_with_archived_neighbor();
    let before = view::counts(store.conn(), &[1, 2]).unwrap();
    assert_eq!(before.splits[&destination], Some(1));
    let revision = runtime(store.conn()).unwrap().view_revision;
    store
        .apply(
            &Batch {
                relabels: vec![Relabel {
                    remote_id: "3".into(),
                    add_folders: vec!["inbox".into()],
                    remove_folders: vec![],
                    read: None,
                    starred: None,
                }],
                ..Batch::new(2)
            },
            2,
        )
        .unwrap();
    assert!(thread_ref(store.conn(), 3).unwrap().is_none());
    let counted = view::counts(store.conn(), &[1, 2]).unwrap();
    assert_eq!(counted.unsorted, before.unsorted.map(|n| n + 1));
    let after_inbox = runtime(store.conn()).unwrap().view_revision;
    assert!(after_inbox > revision);

    store
        .apply(
            &Batch {
                deletes: vec!["1".into()],
                ..Batch::new(1)
            },
            3,
        )
        .unwrap();
    assert!(thread_ref(store.conn(), 1).unwrap().is_none());
    assert_eq!(
        view::counts(store.conn(), &[1, 2]).unwrap().splits[&destination],
        Some(0)
    );
    assert!(runtime(store.conn()).unwrap().view_revision > after_inbox);
}
