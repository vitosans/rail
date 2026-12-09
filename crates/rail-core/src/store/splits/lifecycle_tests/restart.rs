use super::*;

#[test]
fn split_cold_start_fences_unreserved_and_suspended_leases_without_resetting_ledgers() {
    let (mut conn, snapshot) = fixture();
    let unreserved = lease(&mut conn, &snapshot, 1, 10);
    let suspended = lease(&mut conn, &snapshot, 2, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &suspended.lease, "2026-11-13", 10)
    }));
    let change = request(&conn, &snapshot, &[2]);
    write(&mut conn, |tx| route(tx, &change, 11));
    let state = runtime(&conn).unwrap();
    let progress = write(&mut conn, |tx| lifecycle::begin(tx, &snapshot, true));
    assert!(progress.ready_to_finish);
    assert_eq!(finish(&mut conn, progress), state);
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM split_jobs WHERE state='queued' AND next_attempt_at=55
        AND lease_id IS NULL AND lease_until IS NULL AND request_reserved=0"
        ),
        2
    );
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM split_jobs WHERE thread_id=2 AND suspended=1 AND attempts=1"
        ),
        1
    );
    assert_eq!(
        scalar(&conn, "SELECT attempts FROM split_jobs WHERE thread_id=1"),
        0
    );
    assert_eq!(
        scalar(&conn, "SELECT requests_started FROM split_budget"),
        1
    );
    assert!(!lease_is_current(&conn, &unreserved.lease, 12).unwrap());
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &suspended.lease,
        &answers(&snapshot),
        12
    )));
    assert!(due_threads(&conn, 54, 100).unwrap().is_empty());
    assert_eq!(
        due_threads(&conn, 55, 100).unwrap(),
        [unreserved.lease.thread]
    );
}

#[test]
fn split_cold_start_excess_leases_fall_back_to_fenced_pages() {
    let (mut conn, snapshot) = fixture();
    for id in 3..=101 {
        seed(&conn, 1, id);
    }
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    conn.execute(
        "UPDATE split_jobs SET state='leased',lease_id='old-'||thread_id,lease_until=55",
        [],
    )
    .unwrap();
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM split_jobs WHERE state='leased'"
        ),
        101
    );
    let progress = write(&mut conn, |tx| lifecycle::begin(tx, &snapshot, true));
    assert_eq!(progress.phase, ReconcilePhase::Rules);
    assert!(!runtime(&conn).unwrap().ready);
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM split_jobs WHERE state='leased'"
        ),
        101
    );
    assert!(finish(&mut conn, progress).ready);
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM split_jobs WHERE state='queued' AND next_attempt_at=55"
        ),
        101
    );
}

#[test]
fn split_cold_start_rebuilds_invalid_publication_markers() {
    for invalidate in [
        "UPDATE split_reconcile_state SET phase='dirty'",
        "UPDATE split_runtime SET ready=0",
        "UPDATE split_runtime SET generation=generation+1",
        "UPDATE split_runtime SET dispatch_hash='invalid'",
        "UPDATE split_reconcile_state SET active_accounts_json='[]'",
        "INSERT INTO split_reconcile_dirty(thread_id) VALUES(1)",
    ] {
        let (mut conn, snapshot) = fixture();
        conn.execute(invalidate, []).unwrap();
        let progress = write(&mut conn, |tx| lifecycle::begin(tx, &snapshot, true));
        assert_eq!(progress.phase, ReconcilePhase::Rules, "{invalidate}");
        assert!(!runtime(&conn).unwrap().ready);
        assert!(finish(&mut conn, progress).ready);
    }
}

#[test]
fn split_g2_unchanged_restart_preserves_lease_cooldown_and_invalidates_old_token() {
    let (dir, mut conn, snapshot) = persisted_fixture();
    let first = lease(&mut conn, &snapshot, 1, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &first.lease, "2026-11-13", 10)
    }));
    let progress = begin(&mut conn, &snapshot);
    finish(&mut conn, progress);
    let repeat = begin(&mut conn, &snapshot);
    drop(conn);
    let mut conn = crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    let resumed = begin(&mut conn, &snapshot);
    assert_eq!(resumed.token, repeat.token);
    finish(&mut conn, resumed);
    assert!(!lease_is_current(&conn, &first.lease, 11).unwrap());
    assert!(
        !due_threads(&conn, 54, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    assert!(
        due_threads(&conn, 55, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    let next = lease(&mut conn, &snapshot, 1, 55);
    assert_ne!(next.lease.lease_id, first.lease.lease_id);
    assert_eq!(next.attempt, 2);
    assert!(!write(&mut conn, |tx| fail(
        tx,
        &first.lease,
        FailureKind::AuthFailed,
        None,
        55
    )));
    assert_eq!(
        scalar(&conn, "SELECT requests_started FROM split_budget"),
        1
    );
}
