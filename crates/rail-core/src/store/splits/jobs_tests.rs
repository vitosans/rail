use super::test_support::*;
use super::*;
use crate::splits::*;
use rusqlite::Connection;

mod question_versions;

#[test]
fn final_request_preflight_withdraws_an_excerpt_replaced_by_an_older_writer() {
    let (mut conn, snapshot) = fixture();
    let mut input = prepared(&conn, 1);
    let raw = raw_conversation(&conn, &input.thread).unwrap();
    input.canonical = canonical_input(&raw).unwrap();
    let request = evaluation(&snapshot, &input);
    assert_eq!(request.state["messages"][0]["body_text"], "body");
    write(&mut conn, |tx| prepare(tx, &input));
    let claim = write(&mut conn, |tx| claim(tx, &input, &request, 10)).unwrap();
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claim.lease, "1970-01-01", 10)
    }));
    assert!(lease_is_current(&conn, &claim.lease, 11).unwrap());
    conn.execute("UPDATE messages SET body_text='replacement' WHERE id=1", [])
        .unwrap();
    assert!(!lease_is_current(&conn, &claim.lease, 11).unwrap());
}

#[test]
fn split_question_version_records_the_producer_and_survives_reopen() {
    let (dir, mut conn, snapshot) = persisted_fixture();
    let baseline = question_versions::complete_baseline(&mut conn, &snapshot);
    let upgraded = question_versions::complete_upgrade(&mut conn, &snapshot);
    drop(conn);

    let conn = crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    let count = snapshot.definitions.len();
    question_versions::assert_versions(&conn, &baseline, count, 1);
    question_versions::assert_versions(&conn, &upgraded, count, 2);
    assert!(
        rules_list(&conn, &upgraded)
            .unwrap()
            .question_versions
            .is_empty()
    );
    assert!(due_threads(&conn, 14, 10).unwrap().is_empty());
    assert_eq!(dispatch_status(&conn, 14).unwrap().requests_started, 2);
}

#[test]
fn stale_grants_stop_preparation_and_reservation_before_a_config_refresh() {
    for stale in [
        "consent_version=consent_version+1",
        "payload_version=payload_version+1",
        "approved_at=0",
    ] {
        let (mut conn, snapshot) = fixture();
        let mut input = prepared(&conn, 1);
        input.canonical =
            canonical_input(&raw_conversation(&conn, &input.thread).unwrap()).unwrap();
        write(&mut conn, |tx| prepare(tx, &input));
        let request = evaluation(&snapshot, &input);
        let grant = write(&mut conn, |tx| claim(tx, &input, &request, 10)).unwrap();
        assert!(lease_is_current(&conn, &grant.lease, 11).unwrap());
        conn.execute(
            &format!("UPDATE split_accounts SET {stale} WHERE account_id=?1"),
            [input.thread.account_id],
        )
        .unwrap();
        assert!(matches!(
            raw_conversation(&conn, &input.thread),
            Err(SplitStoreError::NotReady)
        ));
        assert!(!lease_is_current(&conn, &grant.lease, 11).unwrap());
        assert!(
            !due_threads(&conn, 60, 100)
                .unwrap()
                .iter()
                .any(|t| t.account_id == input.thread.account_id)
        );
        let tx = conn.transaction().unwrap();
        assert_eq!(
            reserve_request(&tx, &grant.lease, "1970-01-01", 11),
            Err(SplitStoreError::StaleLease)
        );
        assert_eq!(dispatch_status(&tx, 11).unwrap().requests_started, 0);
        assert!(claim(&tx, &input, &request, 60).unwrap().is_none());
    }
}

#[test]
fn split_provider_cooldown_defers_an_already_claimed_job_without_charging_it() {
    let (mut conn, snapshot) = fixture();
    let first = lease(&mut conn, &snapshot, 1, 10);
    let waiting = lease(&mut conn, &snapshot, 2, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &first.lease, "1970-01-01", 10)
    }));
    assert!(write(&mut conn, |tx| fail(
        tx,
        &first.lease,
        FailureKind::RateLimited,
        Some(30),
        11
    )));
    assert!(!lease_is_current(&conn, &waiting.lease, 12).unwrap());
    assert_eq!(
        write(&mut conn, |tx| reserve_request(
            tx,
            &waiting.lease,
            "1970-01-01",
            12
        )),
        RequestReservation::ProviderDeferred { retry_at: 30 }
    );
    assert_eq!(dispatch_status(&conn, 12).unwrap().requests_started, 1);
    let resumed = lease(&mut conn, &snapshot, 2, 30);
    assert_eq!(resumed.attempt, 1);
    assert_eq!(
        reserved(write(&mut conn, |tx| reserve_request(
            tx,
            &resumed.lease,
            "1970-01-01",
            30
        )))
        .requests_started,
        2
    );
}

#[test]
fn split_retry_releases_expired_lease_but_never_cancels_live_dispatch() {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "2026-11-13", 10)
    }));
    let before = dump(&conn);
    assert_eq!(
        write(&mut conn, |tx| retry(tx, Some(&claimed.lease.thread), 54)),
        0
    );
    assert_eq!(dump(&conn), before);
    assert_eq!(
        write(&mut conn, |tx| retry(tx, Some(&claimed.lease.thread), 55)),
        1
    );
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &answers(&snapshot),
        55
    )));
    let fresh = lease(&mut conn, &snapshot, 1, 56);
    assert_eq!(fresh.attempt, 1);
    assert_ne!(fresh.lease.lease_id, claimed.lease.lease_id);
    assert_eq!(
        conn.query_row("SELECT requests_started FROM split_budget", [], |row| row
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        1
    );
}

#[test]
fn split_increased_request_limit_resumes_budget_pause_without_resetting_attempts() {
    check_resuming_budget_pause(3);
}

#[test]
fn split_unlimited_requests_resume_budget_pause_without_resetting_attempts() {
    check_resuming_budget_pause(0);
}

fn fail_reserved_attempts(conn: &mut Connection, snapshot: &SplitSnapshot, attempts: i64) {
    for attempt in 1..=attempts {
        let now = attempt * 10;
        let claimed = lease(conn, snapshot, 1, now);
        reserved(write(conn, |tx| {
            reserve_request(tx, &claimed.lease, "2026-11-13", now)
        }));
        write(conn, |tx| {
            fail(
                tx,
                &claimed.lease,
                FailureKind::Transient,
                Some(now + 10),
                now + 1,
            )
        });
    }
}

fn check_resuming_budget_pause(new_limit: u32) {
    let (mut conn, mut snapshot) = fixture();
    fail_reserved_attempts(&mut conn, &snapshot, 2);
    let third = lease(&mut conn, &snapshot, 1, 30);
    assert!(matches!(
        write(&mut conn, |tx| reserve_request(
            tx,
            &third.lease,
            "2026-11-13",
            30
        )),
        RequestReservation::BudgetPaused { .. }
    ));
    snapshot.daily_request_limit = new_limit;
    snapshot.revision = ConfigRevision::from_bytes(b"raise-request-limit");
    let change = write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    assert!(
        change.ready_to_finish,
        "changing only the cap must skip the mailbox scan"
    );
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &change.token)).is_some());
    assert!(
        due_threads(&conn, 31, 100)
            .unwrap()
            .iter()
            .any(|thread| thread.thread_id == 1),
        "increased request limit must release the persisted pause"
    );
    let resumed = lease(&mut conn, &snapshot, 1, 31);
    assert_eq!(resumed.attempt, 3);
    assert_eq!(
        reserved(write(&mut conn, |tx| reserve_request(
            tx,
            &resumed.lease,
            "2026-11-13",
            31
        )))
        .requests_started,
        3
    );
}

#[test]
fn split_third_reserved_lease_crash_reopens_as_error_and_explicit_retry_recovers() {
    let (dir, mut conn, mut snapshot) = persisted_fixture();
    snapshot.daily_request_limit = 10;
    snapshot.revision = ConfigRevision::from_bytes(b"third-crash-budget");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    fail_reserved_attempts(&mut conn, &snapshot, 2);
    let third = lease(&mut conn, &snapshot, 1, 30);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &third.lease, "2026-11-13", 30)
    }));
    drop(conn);
    let mut conn = crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    assert!(
        due_threads(&conn, 75, 100)
            .unwrap()
            .iter()
            .any(|thread| thread.thread_id == 1),
        "expired third lease must be reclaimed"
    );
    let input = prepared(&conn, 1);
    assert!(
        write(&mut conn, |tx| claim(
            tx,
            &input,
            &evaluation(&snapshot, &input),
            75
        ))
        .is_none()
    );
    assert_eq!(stored_job(&conn, 1), ("error".into(), None, 3));
    assert!(
        !due_threads(&conn, 76, 100)
            .unwrap()
            .iter()
            .any(|thread| thread.thread_id == 1)
    );
    assert_eq!(write(&mut conn, |tx| retry(tx, Some(&input.thread), 76)), 1);
    assert_eq!(lease(&mut conn, &snapshot, 1, 76).attempt, 1);
    assert_eq!(
        conn.query_row("SELECT requests_started FROM split_budget", [], |row| row
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        3
    );
}

#[test]
fn split_s06_reused_thread_row_rejects_old_lease_and_old_reference() {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    let old = claimed.lease.thread.clone();
    conn.execute("DELETE FROM threads WHERE id=1", []).unwrap();
    seed(&conn, 1, 1);
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    assert_ne!(
        thread_ref(&conn, 1).unwrap().unwrap().incarnation,
        old.incarnation
    );
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &answers(&snapshot),
        11
    )));
    let mut req = request(&conn, &snapshot, &[1]);
    req.threads = vec![old];
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        route(&tx, &req, 12),
        Err(SplitStoreError::Conflict)
    ));
}

#[test]
fn split_s08_dirty_withdraws_automatic_removal_before_preparation_and_cas_rejects() {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "2026-11-13", 10)
    });
    assert!(write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &answers(&snapshot),
        11
    )));
    assert_eq!(
        conn.query_row(
            "SELECT min(removal_safe) FROM split_memberships WHERE thread_id=1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    assert!(kinds(&conn, 1).values().all(|v| v == "pending"));
    assert_eq!(
        conn.query_row(
            "SELECT max(removal_safe) FROM split_memberships WHERE thread_id=1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &answers(&snapshot),
        12
    )));
    let input = prepared(&conn, 1);
    write(&mut conn, |tx| prepare(tx, &input));
    assert!(
        kinds(&conn, 1).values().all(|v| v == "included"),
        "unchanged canonical input reuses cache"
    );
}

#[test]
fn split_s08_metadata_only_and_archive_reproject_without_semantic_invalidation() {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "2026-11-13", 10)
    });
    write(&mut conn, |tx| {
        complete(tx, &claimed.lease, &answers(&snapshot), 11)
    });
    let input = prepared(&conn, 1);
    write(&mut conn, |tx| {
        mark_dirty(tx, &[1], DirtyReason::LocalFilter)
    });
    assert_eq!(
        prepared(&conn, 1).expected_dirty_revision,
        input.expected_dirty_revision
    );
    conn.execute("DELETE FROM message_folders WHERE message_id=1", [])
        .unwrap();
    write(&mut conn, |tx| {
        mark_dirty(tx, &[1], DirtyReason::Eligibility)
    });
    assert!(kinds(&conn, 1).values().all(|v| v == "excluded"));
    conn.execute("INSERT INTO message_folders VALUES(1,1)", [])
        .unwrap();
    write(&mut conn, |tx| {
        mark_dirty(tx, &[1], DirtyReason::Eligibility)
    });
    assert!(kinds(&conn, 1).values().all(|v| v == "included"));
}

#[test]
fn split_w04_expired_lease_gets_new_token_and_keeps_reservation() {
    let (dir, mut conn, snapshot) = persisted_fixture();
    let first = lease(&mut conn, &snapshot, 1, 10);
    let budget = write(&mut conn, |tx| {
        reserve_request(tx, &first.lease, "2026-11-13", 10)
    });
    assert_eq!(reserved(budget).requests_started, 1);
    drop(conn);
    let mut conn = crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    assert_eq!(
        conn.query_row(
            "SELECT requests_started FROM split_budget WHERE utc_day='1970-01-01'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        reserve_request(&tx, &first.lease, "2026-11-13", 11),
        Err(SplitStoreError::AlreadyReserved)
    ));
    tx.commit().unwrap();
    let next = lease(&mut conn, &snapshot, 1, 56);
    assert_ne!(next.lease.lease_id, first.lease.lease_id);
    assert_eq!(next.attempt, 2);
    assert_eq!(
        conn.query_row(
            "SELECT requests_started FROM split_budget WHERE utc_day='1970-01-01'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &first.lease,
        &answers(&snapshot),
        57
    )));
}

#[test]
fn split_w06_budget_persists_and_clock_rollback_cannot_evade_cap() {
    let (dir, mut conn, snapshot) = persisted_fixture();
    let day: i64 = conn
        .query_row("SELECT unixepoch('2026-11-13')", [], |r| r.get(0))
        .unwrap();
    spend_budget_across_clock_rollback(&mut conn, &snapshot, day);
    let third = lease(&mut conn, &snapshot, 1, day + 20);
    assert_eq!(
        write(&mut conn, |tx| reserve_request(
            tx,
            &third.lease,
            "2026-11-13",
            day + 20
        )),
        RequestReservation::BudgetPaused {
            retry_at: day + 86400
        }
    );
    assert_eq!(stored_job(&conn, 1), ("budget_paused".into(), None, 2));
    drop(conn);
    let mut conn = crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    assert_pause_survived_reopen(&conn, day);
    let recovered = lease(&mut conn, &snapshot, 1, day + 86400);
    assert_eq!(
        reserved(write(&mut conn, |tx| reserve_request(
            tx,
            &recovered.lease,
            "2026-11-14",
            day + 86400
        )))
        .requests_started,
        1
    );
}

fn assert_pause_survived_reopen(conn: &Connection, day: i64) {
    assert_eq!(
        conn.query_row(
            "SELECT requests_started FROM split_budget WHERE utc_day='2026-11-13'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    for now in [day + 86399, day - 86400] {
        assert!(
            !due_threads(conn, now, 100)
                .unwrap()
                .iter()
                .any(|t| t.thread_id == 1)
        );
    }
}

fn stored_job(conn: &Connection, thread_id: i64) -> (String, Option<String>, i64) {
    conn.query_row(
        "SELECT state,lease_id,attempts FROM split_jobs WHERE thread_id=?1",
        [thread_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

fn spend_budget_across_clock_rollback(conn: &mut Connection, snapshot: &SplitSnapshot, day: i64) {
    let first = lease(conn, snapshot, 1, day + 10);
    write(conn, |tx| {
        reserve_request(tx, &first.lease, "2026-11-13", day + 10)
    });
    write(conn, |tx| {
        fail(
            tx,
            &first.lease,
            FailureKind::Transient,
            Some(day + 12),
            day + 11,
        )
    });
    let second = lease(conn, snapshot, 1, day + 12);
    let reservation = reserved(write(conn, |tx| {
        reserve_request(tx, &second.lease, "2026-11-12", day + 12)
    }));
    assert_eq!(reservation.requests_started, 2);
    write(conn, |tx| {
        fail(
            tx,
            &second.lease,
            FailureKind::Transient,
            Some(day + 20),
            day + 13,
        )
    });
}

#[test]
fn split_expired_failures_cannot_pause_or_change_any_state() {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "2026-11-13", 10)
    });
    let before = dump(&conn);
    for kind in [FailureKind::AuthFailed, FailureKind::Transient] {
        assert!(!write(&mut conn, |tx| fail(
            tx,
            &claimed.lease,
            kind,
            Some(100),
            claimed.lease_until
        )));
        assert_eq!(dump(&conn), before);
    }
}

#[test]
fn split_success_on_third_attempt_does_not_starve_the_next_question_batch() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.daily_request_limit = 10;
    snapshot.revision = ConfigRevision::from_bytes(b"larger-budget");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let input = prepared(&conn, 1);
    write(&mut conn, |tx| prepare(tx, &input));
    let mut first = evaluation(&snapshot, &input);
    first
        .questions
        .retain(|key, _| *key == snapshot.definitions[0].id.question_id());
    complete_first_question_on_third_attempt(&mut conn, &snapshot, &input, &first);
    assert!(
        due_threads(&conn, 40, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    let claimed = write(&mut conn, |tx| {
        claim(tx, &input, &evaluation(&snapshot, &input), 40)
    })
    .unwrap();
    assert_eq!(claimed.attempt, 1);
    assert_eq!(
        claimed
            .lease
            .question_hashes
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![snapshot.definitions[1].id]
    );
    assert_eq!(
        conn.query_row("SELECT requests_started FROM split_budget", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
}

fn complete_first_question_on_third_attempt(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    input: &PreparedInput,
    first: &EvaluationRequest,
) {
    for attempt in 1..=3 {
        let now = 10 * attempt;
        let claimed = write(conn, |tx| claim(tx, input, first, now)).unwrap();
        assert_eq!(i64::from(claimed.attempt), attempt);
        reserved(write(conn, |tx| {
            reserve_request(tx, &claimed.lease, "2026-11-13", now)
        }));
        if attempt < 3 {
            write(conn, |tx| {
                fail(
                    tx,
                    &claimed.lease,
                    FailureKind::Transient,
                    Some(now + 10),
                    now + 1,
                )
            });
        } else {
            let mut batch = answers(snapshot);
            batch
                .answers
                .retain(|id, _| *id == snapshot.definitions[0].id);
            assert!(write(conn, |tx| complete(
                tx,
                &claimed.lease,
                &batch,
                now + 1
            )));
        }
    }
}

#[test]
fn split_changed_question_recovers_exhausted_batch_without_refunding_budget() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.daily_request_limit = 10;
    snapshot.revision = ConfigRevision::from_bytes(b"allow-three");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    for attempt in 1..=3 {
        let now = 10 * attempt;
        let claimed = lease(&mut conn, &snapshot, 1, now);
        reserved(write(&mut conn, |tx| {
            reserve_request(tx, &claimed.lease, "2026-11-13", now)
        }));
        write(&mut conn, |tx| {
            fail(
                tx,
                &claimed.lease,
                FailureKind::Transient,
                Some(now + 10),
                now + 1,
            )
        });
    }
    assert!(
        !due_threads(&conn, 40, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    snapshot.definitions[0].question = "Is payment overdue?".into();
    snapshot.revision = ConfigRevision::from_bytes(b"new-question");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert!(
        due_threads(&conn, 40, 100)
            .unwrap()
            .iter()
            .any(|t| t.thread_id == 1)
    );
    assert_eq!(lease(&mut conn, &snapshot, 1, 40).attempt, 1);
    assert_eq!(
        conn.query_row("SELECT requests_started FROM split_budget", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
}

#[test]
fn split_reservation_rejects_the_exact_lease_expiry_without_charging() {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        reserve_request(&tx, &claimed.lease, "2026-11-13", claimed.lease_until),
        Err(SplitStoreError::StaleLease)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

#[test]
fn split_w01_generation_and_dirty_revision_prevent_stale_prepare_and_completion() {
    let (mut conn, mut snapshot) = fixture();
    let old_input = prepared(&conn, 1);
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    assert!(!write(&mut conn, |tx| prepare(tx, &old_input)));
    snapshot.enabled = false;
    snapshot.revision = ConfigRevision::from_bytes(b"off");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &answers(&snapshot),
        11
    )));
}
