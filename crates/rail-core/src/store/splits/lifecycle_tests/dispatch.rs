use super::*;

#[test]
fn split_g2_auth_model_pause_survives_reload_toggle_restart_and_requires_current_repair() {
    for (kind, expected) in [
        (FailureKind::AuthFailed, DispatchPause::AuthFailed),
        (FailureKind::ModelMismatch, DispatchPause::ModelMismatch),
    ] {
        let (dir, mut conn, mut snapshot) = persisted_fixture();
        let second = trigger_dispatch_pause(&mut conn, &snapshot, kind, expected);
        for enabled in [true, false, true] {
            snapshot.enabled = enabled;
            snapshot.revision = ConfigRevision::from_bytes(format!("toggle-{enabled}").as_bytes());
            write(&mut conn, |tx| reconcile(tx, &snapshot));
            assert_eq!(dispatch_status(&conn, 12).unwrap().pause, Some(expected));
            assert!(due_threads(&conn, 100, 100).unwrap().is_empty());
        }
        drop(conn);
        let mut conn = crate::store::Store::open(&dir.path().join("db"))
            .unwrap()
            .into_connection();
        let stale_context = repair_context(&conn).unwrap();
        snapshot.setup.as_mut().unwrap().credential_ref = CredentialRef::new();
        snapshot.revision = ConfigRevision::from_bytes(b"new-binding");
        write(&mut conn, |tx| reconcile(tx, &snapshot));
        assert_eq!(dispatch_status(&conn, 12).unwrap().pause, Some(expected));
        assert!(!write(&mut conn, |tx| repair_verified(tx, &stale_context)));
        let verified = repair_context(&conn).unwrap();
        let generation = runtime(&conn).unwrap().generation;
        assert!(write(&mut conn, |tx| repair_verified(tx, &verified)));
        assert_ne!(runtime(&conn).unwrap().generation, generation);
        assert!(dispatch_status(&conn, 12).unwrap().pause.is_none());
        assert!(!write(&mut conn, |tx| repair_verified(tx, &verified)));
        assert!(!write(&mut conn, |tx| fail(
            tx,
            &second.lease,
            kind,
            None,
            12
        )));
        assert_eq!(
            scalar(&conn, "SELECT requests_started FROM split_budget"),
            2
        );
        assert!(!due_threads(&conn, 100, 100).unwrap().is_empty());
    }
}

fn trigger_dispatch_pause(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    kind: FailureKind,
    expected: DispatchPause,
) -> ClaimedEvaluation {
    let first = lease(conn, snapshot, 1, 10);
    let second = lease(conn, snapshot, 2, 10);
    for lease in [&first.lease, &second.lease] {
        reserved(write(conn, |tx| {
            reserve_request(tx, lease, "2026-11-13", 10)
        }));
    }
    let before_failure = repair_context(conn).unwrap();
    assert!(write(conn, |tx| fail(tx, &first.lease, kind, None, 11)));
    assert_eq!(dispatch_status(conn, 11).unwrap().pause, Some(expected));
    assert!(
        runtime(conn).unwrap().ready,
        "auth pause is separate from projection readiness"
    );
    assert!(!lease_is_current(conn, &second.lease, 11).unwrap());
    assert!(!write(conn, |tx| repair_verified(tx, &before_failure)));
    second
}

#[test]
fn split_g2_preparation_failure_cas_prevents_spin_and_stale_input_error() {
    let (mut conn, snapshot) = fixture();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    let input = prepared(&conn, 1);
    let generation = runtime(&conn).unwrap().generation;
    let command = SplitWrite::PreparationFailed {
        thread: thread.clone(),
        dirty_revision: input.expected_dirty_revision,
        generation,
    };
    assert!(matches!(
        write(&mut conn, |tx| apply(tx, &command, 10)),
        SplitWriteOutcome::Applied(true)
    ));
    assert!(
        !due_threads(&conn, 10, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    assert_eq!(dispatch_status(&conn, 10).unwrap().errors, 1);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_budget"), 0);
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    let before = dump(&conn);
    assert!(matches!(
        write(&mut conn, |tx| apply(tx, &command, 11)),
        SplitWriteOutcome::Applied(false)
    ));
    assert_eq!(dump(&conn), before);
    assert!(
        due_threads(&conn, 11, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    assert_eq!(lease(&mut conn, &snapshot, 1, 11).attempt, 1);
}

#[test]
fn split_g2_per_account_candidates_do_not_starve_accounts_beyond_global_page() {
    let (mut conn, mut snapshot) = fixture();
    for id in 3..=130 {
        seed(&conn, id, id);
        snapshot.active_accounts.push(SplitAccount {
            account_id: id,
            address: format!("owner{id}@example.test"),
        });
        snapshot.consented_accounts.push(id);
    }
    snapshot.revision = ConfigRevision::from_bytes(b"many-accounts");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert_eq!(due_threads(&conn, 10, 100).unwrap().len(), 100);
    let tail = due_threads_for_account(&conn, 130, 10, 100).unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].account_id, 130);
    assert_eq!(dispatch_status(&conn, 10).unwrap().pending, 130);
    assert!(
        due_threads_for_account(&conn, 999, 10, 100)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn split_g2_migration_retains_existing_auth_pause_budget_and_mail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("upgrade.sqlite");
    seed_paused_v13(&path);
    let current = crate::store::Store::open(&path).unwrap();
    assert_eq!(
        current.schema_version().unwrap(),
        crate::store::migrations::LATEST_VERSION
    );
    assert_eq!(
        current
            .conn()
            .query_row(
                "SELECT dispatch_pause,pause_epoch FROM split_runtime",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            )
            .unwrap(),
        ("auth_failed".into(), 1)
    );
    assert_eq!(
        scalar(current.conn(), "SELECT requests_started FROM split_budget"),
        1
    );
    assert_eq!(
        scalar(
            current.conn(),
            "SELECT count(*) FROM messages WHERE body_text='body'"
        ),
        1
    );
    let before = dump(current.conn());
    drop(current);
    assert_eq!(
        dump(crate::store::Store::open(&path).unwrap().conn()),
        before
    );
}

fn seed_paused_v13(path: &std::path::Path) {
    let old = crate::store::Store::open_at_version(path, 13).unwrap();
    seed(old.conn(), 1, 1);
    old.conn().execute("INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,generation,enabled,ready,model,daily_request_limit)
        VALUES(1,?1,?2,7,1,0,'jev-1.14.0',10)", rusqlite::params![ConfigRevision::from_bytes(b"upgrade").as_str(),DefinitionHash::from_bytes(b"dispatch").as_str()]).unwrap();
    old.conn()
        .execute(
            "INSERT INTO split_thread_state(thread_id,incarnation) VALUES(1,?1)",
            [uuid::Uuid::new_v4().to_string()],
        )
        .unwrap();
    old.conn().execute("INSERT INTO split_jobs(thread_id,state,generation,error_code,attempts) VALUES(1,'error',7,'auth_failed',1)", []).unwrap();
    old.conn()
        .execute("INSERT INTO split_budget VALUES('2026-11-13',1)", [])
        .unwrap();
    drop(old);
}

#[test]
fn split_g2_reservation_crossing_midnight_uses_injected_start_clock() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.daily_request_limit = 1;
    snapshot.revision = ConfigRevision::from_bytes(b"midnight-budget");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let midnight = scalar(&conn, "SELECT unixepoch('2026-11-14')");
    let first = lease(&mut conn, &snapshot, 1, midnight - 1);
    let charged = reserved(write(&mut conn, |tx| {
        reserve_request(tx, &first.lease, "2026-11-13", midnight)
    }));
    assert_eq!(charged.utc_day, "2026-11-14");
    let second = lease(&mut conn, &snapshot, 2, midnight + 1);
    assert_eq!(
        write(&mut conn, |tx| reserve_request(
            tx,
            &second.lease,
            "2099-01-01",
            midnight + 1
        )),
        RequestReservation::BudgetPaused {
            retry_at: midnight + 86400
        }
    );
    let status = dispatch_status(&conn, midnight + 1).unwrap();
    assert_eq!(status.utc_day, "2026-11-14");
    assert_eq!(status.requests_started, 1);
    assert_eq!(status.budget_reset_at, midnight + 86400);
    assert_eq!(
        scalar(&conn, "SELECT sum(requests_started) FROM split_budget"),
        1
    );
}

#[test]
fn split_g2_semantic_mutation_can_prepare_an_exhausted_batch_without_resetting_unchanged_input() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.daily_request_limit = 10;
    snapshot.revision = ConfigRevision::from_bytes(b"exhausted-semantic-batch");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    exhaust_claims(&mut conn, &snapshot);
    for changed in [false, true] {
        write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
        assert!(
            due_threads(&conn, 40, 100)
                .unwrap()
                .iter()
                .any(|thread| thread.thread_id == 1),
            "dirty evidence must reach preparation before the old attempt cap applies"
        );
        let mut input = prepared(&conn, 1);
        if changed {
            input.canonical.hash = InputHash::from_bytes(b"new-semantic-evidence");
        }
        write(&mut conn, |tx| prepare(tx, &input));
        let claimed = write(&mut conn, |tx| {
            claim(tx, &input, &evaluation(&snapshot, &input), 40)
        });
        if changed {
            assert_eq!(claimed.unwrap().attempt, 1);
        } else {
            assert!(claimed.is_none());
            assert_eq!(
                scalar(
                    &conn,
                    "SELECT count(*) FROM split_jobs WHERE thread_id=1 AND state='error' AND attempts=3"
                ),
                1
            );
            assert!(
                !due_threads(&conn, 40, 100)
                    .unwrap()
                    .iter()
                    .any(|thread| thread.thread_id == 1)
            );
        }
    }
    assert_eq!(
        scalar(&conn, "SELECT sum(requests_started) FROM split_budget"),
        3
    );
}

fn exhaust_claims(conn: &mut Connection, snapshot: &SplitSnapshot) {
    for attempt in 1..=3 {
        let now = attempt * 10;
        let claimed = lease(conn, snapshot, 1, now);
        reserved(write(conn, |tx| {
            reserve_request(tx, &claimed.lease, "1970-01-01", now)
        }));
        write(conn, |tx| {
            fail(
                tx,
                &claimed.lease,
                FailureKind::Transient,
                Some(now + 2),
                now + 1,
            )
        });
    }
}

#[test]
fn split_g2_clock_rollback_and_future_hint_cannot_bypass_persisted_budget() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.daily_request_limit = 1;
    snapshot.revision = ConfigRevision::from_bytes(b"authoritative-admission-clock");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let day = scalar(&conn, "SELECT unixepoch('2026-11-14')");
    let first = lease(&mut conn, &snapshot, 1, day + 10);
    assert_eq!(
        reserved(write(&mut conn, |tx| reserve_request(
            tx,
            &first.lease,
            "2099-01-01",
            day + 10
        )))
        .utc_day,
        "2026-11-14"
    );
    write(&mut conn, |tx| {
        fail(tx, &first.lease, FailureKind::Permanent, None, day + 11)
    });
    let rollback = day - 86400 + 20;
    let second = lease(&mut conn, &snapshot, 2, rollback);
    assert_eq!(
        write(&mut conn, |tx| reserve_request(
            tx,
            &second.lease,
            "2026-11-13",
            rollback
        )),
        RequestReservation::BudgetPaused {
            retry_at: day + 86400
        }
    );
    assert_eq!(
        dispatch_status(&conn, rollback).unwrap().utc_day,
        "2026-11-14"
    );
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_budget"), 1);
    assert_eq!(
        scalar(&conn, "SELECT sum(requests_started) FROM split_budget"),
        1
    );
}
