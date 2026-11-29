use rusqlite::Connection;

use super::test_support::*;
use super::*;
use crate::splits::*;

fn suspend(conn: &mut Connection) -> bool {
    match write(conn, |tx| apply(tx, &SplitWrite::SuspendProjection, 12)) {
        SplitWriteOutcome::Applied(changed) => changed,
        other => panic!("unexpected suspension outcome: {other:?}"),
    }
}

fn assert_repeat_is_inert(conn: &mut Connection) {
    let before = dump(conn);
    assert!(!suspend(conn));
    assert_eq!(dump(conn), before);
}

fn reserved_with_manual_route(paused: bool) -> (Connection, SplitSnapshot, LeaseToken) {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 2, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "1970-01-01", 10)
    }));
    let change = request(&conn, &snapshot, &[1]);
    write(&mut conn, |tx| route(tx, &change, 11));
    if paused {
        assert!(write(&mut conn, |tx| fail(
            tx,
            &claimed.lease,
            FailureKind::AuthFailed,
            None,
            11
        )));
    }
    (conn, snapshot, claimed.lease)
}

#[test]
fn split_g2_suspend_projection_fences_leases_and_preserves_pause_budget_and_rules() {
    for paused in [false, true] {
        let (mut conn, snapshot, lease) = reserved_with_manual_route(paused);
        let old = runtime(&conn).unwrap();
        let preserved: Vec<_> = dump(&conn)
            .into_iter()
            .filter(|(table, _)| table != "split_runtime")
            .collect();
        let pause = dispatch_status(&conn, 12).unwrap().pause;
        assert!(suspend(&mut conn));
        let withdrawn = runtime(&conn).unwrap();
        assert!(!withdrawn.ready);
        assert_eq!(withdrawn.generation.0, old.generation.0 + 1);
        assert_eq!(withdrawn.view_revision.0, old.view_revision.0 + 1);
        assert_eq!(
            dump(&conn)
                .into_iter()
                .filter(|(table, _)| table != "split_runtime")
                .collect::<Vec<_>>(),
            preserved
        );
        assert_eq!(dispatch_status(&conn, 12).unwrap().pause, pause);
        assert_eq!(dispatch_status(&conn, 12).unwrap().requests_started, 1);
        assert!(due_threads(&conn, 100, 100).unwrap().is_empty());
        assert!(!lease_is_current(&conn, &lease, 12).unwrap());
        assert!(!write(&mut conn, |tx| complete(
            tx,
            &lease,
            &answers(&snapshot),
            12
        )));
        assert_repeat_is_inert(&mut conn);
        assert!(write(&mut conn, |tx| reconcile(tx, &snapshot)).ready);
        assert_eq!(dispatch_status(&conn, 13).unwrap().pause, pause);
        assert_eq!(dispatch_status(&conn, 13).unwrap().requests_started, 1);
    }
}

#[test]
fn split_g2_suspend_projection_fences_unfinished_tokens_and_keeps_retirement_history() {
    let (mut conn, original) = fixture();
    let old_thread = thread_ref(&conn, 1).unwrap().unwrap();
    let change = request(&conn, &original, &[1]);
    write(&mut conn, |tx| route(tx, &change, 10));
    let mut removed = original.clone();
    removed
        .active_accounts
        .retain(|account| account.account_id != 1);
    removed.consented_accounts.retain(|account| *account != 1);
    removed.revision = ConfigRevision::from_bytes(b"retire-before-invalid-config");
    grant(&conn, &removed.consented_accounts);
    let old = write(&mut conn, |tx| begin_reconcile(tx, &removed));
    let view_revision = runtime(&conn).unwrap().view_revision;
    assert!(suspend(&mut conn));
    assert_eq!(runtime(&conn).unwrap().view_revision, view_revision);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        reconcile_page(&tx, &old.token),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        finish_reconcile(&tx, &old.token),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_repeat_is_inert(&mut conn);
    let fresh = write(&mut conn, |tx| begin_reconcile(tx, &removed));
    assert_ne!(
        fresh.token, old.token,
        "same unfinished hash cannot resume a fenced generation"
    );
    assert_eq!(fresh.token.generation, runtime(&conn).unwrap().generation);
    assert_eq!(fresh.phase, ReconcilePhase::Rules);
    grant(&conn, &original.consented_accounts);
    write(&mut conn, |tx| reconcile(tx, &original));
    assert_ne!(
        thread_ref(&conn, 1).unwrap().unwrap().incarnation,
        old_thread.incarnation
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM split_rules WHERE account_id=1",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn split_g2_suspend_projection_is_safe_without_runtime_and_rolls_back_sql_failure() {
    let mut empty = crate::store::Store::open_in_memory()
        .unwrap()
        .into_connection();
    assert_repeat_is_inert(&mut empty);
    let (mut conn, _) = fixture();
    conn.execute_batch(
        "CREATE TRIGGER fail_projection_suspend BEFORE UPDATE OF ready ON split_runtime
        BEGIN SELECT RAISE(ABORT,'synthetic suspension failure'); END;",
    )
    .unwrap();
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        apply(&tx, &SplitWrite::SuspendProjection, 12),
        Err(SplitStoreError::Storage(_))
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}
