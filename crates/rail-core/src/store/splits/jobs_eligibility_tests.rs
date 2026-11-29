use rusqlite::Connection;

use super::test_support::*;
use super::*;
use crate::splits::*;

fn archived(conn: &mut Connection, archived: bool) {
    write(conn, |tx| {
        if archived {
            tx.execute("DELETE FROM message_folders WHERE message_id=1", [])?;
        } else {
            tx.execute("INSERT INTO message_folders VALUES(1,1)", [])?;
        }
        mark_dirty(tx, &[1], DirtyReason::Eligibility)
    });
}

fn attempts(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT attempts FROM split_jobs WHERE thread_id=1",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn unchanged_failure_after_reactivation() -> (Connection, SplitSnapshot, PreparedInput) {
    let (mut conn, snapshot) = fixture();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "1970-01-01", 10)
    }));
    assert!(write(&mut conn, |tx| fail(
        tx,
        &claimed.lease,
        FailureKind::InvalidResponse,
        None,
        11
    )));
    write(&mut conn, |tx| {
        apply(tx, &SplitWrite::SuspendProjection, 12)
    });
    let current = write(&mut conn, |tx| reconcile(tx, &snapshot));
    assert_ne!(claimed.lease.generation, current.generation);
    let input = prepared(&conn, 1);
    assert!(write(&mut conn, |tx| prepare(tx, &input)));
    (conn, snapshot, input)
}

#[test]
fn unchanged_terminal_failure_remains_visible_after_reactivation_without_another_request() {
    let (mut conn, snapshot, input) = unchanged_failure_after_reactivation();
    // The worker can stop after Prepare commits and before it compares the pending questions.
    assert!(
        due_threads_for_account(&conn, 1, 20, 100)
            .unwrap()
            .contains(&input.thread)
    );
    let result = write(&mut conn, |tx| {
        claim(tx, &input, &evaluation(&snapshot, &input), 20)
    });
    assert!(result.is_none());
    let memberships = kinds(&conn, 1);
    assert_eq!(memberships.len(), snapshot.definitions.len());
    assert!(memberships.values().all(|kind| kind == "error"));
    assert!(
        due_threads_for_account(&conn, 1, 20, 100)
            .unwrap()
            .is_empty()
    );
    let intact: bool = conn
        .query_row(
            "SELECT state='error' AND error_code='invalid_response' AND attempts=1
         AND request_reserved=0 AND lease_id IS NULL AND next_attempt_at=0
         AND generation=(SELECT generation FROM split_runtime WHERE singleton=1)
         FROM split_jobs WHERE thread_id=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(intact);
    assert_eq!(dispatch_status(&conn, 20).unwrap().requests_started, 1);
}

#[test]
fn changed_input_or_questions_can_start_a_new_batch_after_a_terminal_failure() {
    for change_question in [false, true] {
        let (mut conn, mut snapshot, mut input) = unchanged_failure_after_reactivation();
        if change_question {
            snapshot.definitions[0].question = "Is a refund due?".into();
            snapshot.revision = ConfigRevision::from_bytes(b"new question");
            write(&mut conn, |tx| reconcile(tx, &snapshot));
        } else {
            write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
            input = prepared(&conn, 1);
            input.canonical.hash = InputHash::from_bytes(b"changed after failure");
            assert!(write(&mut conn, |tx| prepare(tx, &input)));
        }
        let next = write(&mut conn, |tx| {
            claim(tx, &input, &evaluation(&snapshot, &input), 21)
        })
        .unwrap();
        assert_eq!(next.attempt, 1);
        assert_eq!(dispatch_status(&conn, 21).unwrap().requests_started, 1);
    }
}

fn exhausted_fixture() -> (Connection, SplitSnapshot) {
    let (mut conn, mut snapshot) = fixture();
    snapshot.daily_request_limit = 10;
    snapshot.revision = ConfigRevision::from_bytes(b"archive-retry-ledger");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    for attempt in 1..=3 {
        let now = attempt * 10;
        let claimed = lease(&mut conn, &snapshot, 1, now);
        reserved(write(&mut conn, |tx| {
            reserve_request(tx, &claimed.lease, "1970-01-01", now)
        }));
        assert!(write(&mut conn, |tx| fail(
            tx,
            &claimed.lease,
            FailureKind::Transient,
            Some(now + 2),
            now + 1
        )));
    }
    (conn, snapshot)
}

fn assert_exhausted(conn: &mut Connection, snapshot: &SplitSnapshot, now: i64) {
    let input = prepared(conn, 1);
    write(conn, |tx| prepare(tx, &input));
    assert!(
        write(conn, |tx| claim(
            tx,
            &input,
            &evaluation(snapshot, &input),
            now
        ))
        .is_none(),
        "metadata-only re-entry must not grant a fourth automatic attempt"
    );
    assert_eq!(attempts(conn), 3);
    assert!(
        !due_threads(conn, now, 100)
            .unwrap()
            .iter()
            .any(|thread| thread.thread_id == 1)
    );
}

#[test]
fn split_exhausted_queue_finishes_after_interruption_between_prepare_and_claim() {
    let (mut conn, snapshot) = exhausted_fixture();
    write(&mut conn, |tx| {
        tx.execute("DELETE FROM message_folders WHERE message_id=2", [])?;
        mark_dirty(tx, &[2], DirtyReason::Eligibility)?;
        mark_dirty(tx, &[1], DirtyReason::Semantic)
    });
    let input = prepared(&conn, 1);
    write(&mut conn, |tx| prepare(tx, &input));

    // Preparation committed unchanged input after three reservations. The next
    // scheduler cycle has to finish this job even if the prior actor stopped here.
    let now = 1_000;
    assert_eq!(attempts(&conn), 3);
    let status = dispatch_status(&conn, now).unwrap();
    assert_eq!(status.pending, 1);
    assert_eq!(status.public_retry_at(), Some(now));
    assert_eq!(
        due_threads(&conn, now, 10).unwrap(),
        std::slice::from_ref(&input.thread)
    );
    assert!(
        write(&mut conn, |tx| claim(
            tx,
            &input,
            &evaluation(&snapshot, &input),
            now
        ))
        .is_none()
    );

    let status = dispatch_status(&conn, now).unwrap();
    assert_eq!(
        (status.pending, status.errors, status.requests_started),
        (0, 1, 3)
    );
    assert!(status.recovery.is_none());
    assert!(status.public_retry_at().is_none());
    assert!(due_threads(&conn, now + 1, 10).unwrap().is_empty());
    assert_eq!(
        write(&mut conn, |tx| retry(tx, Some(&input.thread), now + 1)),
        1
    );
    assert_eq!(lease(&mut conn, &snapshot, 1, now + 1).attempt, 1);
}

#[test]
fn split_g2_archive_reentry_preserves_exhausted_batch_and_new_input_can_retry() {
    let (mut conn, snapshot) = exhausted_fixture();
    archived(&mut conn, true);
    assert!(
        !due_threads(&conn, 40, 100)
            .unwrap()
            .iter()
            .any(|thread| thread.thread_id == 1)
    );
    archived(&mut conn, false);
    assert_exhausted(&mut conn, &snapshot, 40);
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    let mut changed = prepared(&conn, 1);
    changed.canonical.hash = InputHash::from_bytes(b"meaningfully-new-after-reentry");
    write(&mut conn, |tx| prepare(tx, &changed));
    let fresh = write(&mut conn, |tx| {
        claim(tx, &changed, &evaluation(&snapshot, &changed), 41)
    })
    .unwrap();
    assert_eq!(fresh.attempt, 1);
    let RequestReservation::ProviderDeferred { retry_at } = write(&mut conn, |tx| {
        reserve_request(tx, &fresh.lease, "1970-01-01", 41)
    }) else {
        panic!("new input must respect the shared outage");
    };
    assert!(retry_at > 41);
    assert_eq!(attempts(&conn), 0);
    let recovered = write(&mut conn, |tx| {
        claim(tx, &changed, &evaluation(&snapshot, &changed), retry_at)
    })
    .unwrap();
    let charged = reserved(write(&mut conn, |tx| {
        reserve_request(tx, &recovered.lease, "1970-01-01", retry_at)
    }));
    assert_eq!(charged.requests_started, 4);
}

#[test]
fn split_g2_filter_and_manual_undo_preserve_the_unchanged_batch_allowance() {
    for manual in [false, true] {
        let (mut conn, mut snapshot) = exhausted_fixture();
        if manual {
            let change = request(&conn, &snapshot, &[1]);
            let routed = write(&mut conn, |tx| route(tx, &change, 40));
            assert!(
                !due_threads(&conn, 40, 100)
                    .unwrap()
                    .iter()
                    .any(|thread| thread.thread_id == 1)
            );
            write(&mut conn, |tx| undo(tx, routed.undo_token, 41));
        } else {
            for filtered in [true, false] {
                for definition in &mut snapshot.definitions {
                    definition.filter = if filtered {
                        "subject:absent".into()
                    } else {
                        String::new()
                    };
                }
                snapshot.revision =
                    ConfigRevision::from_bytes(format!("filter-{filtered}").as_bytes());
                write(&mut conn, |tx| reconcile(tx, &snapshot));
                if filtered {
                    assert!(
                        !due_threads(&conn, 40, 100)
                            .unwrap()
                            .iter()
                            .any(|thread| thread.thread_id == 1)
                    );
                }
            }
        }
        assert_exhausted(&mut conn, &snapshot, 42);
        assert_eq!(dispatch_status(&conn, 42).unwrap().requests_started, 3);
    }
}

#[test]
fn split_g2_archive_reentry_retires_lease_but_preserves_attempt_and_deadline() {
    let (mut conn, snapshot) = fixture();
    let old = lease(&mut conn, &snapshot, 1, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &old.lease, "1970-01-01", 10)
    }));
    archived(&mut conn, true);
    assert!(!lease_is_current(&conn, &old.lease, 11).unwrap());
    archived(&mut conn, false);
    assert!(!lease_is_current(&conn, &old.lease, 12).unwrap());
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &old.lease,
        &answers(&snapshot),
        12
    )));
    assert_eq!(attempts(&conn), 1);
    let input = prepared(&conn, 1);
    assert!(
        write(&mut conn, |tx| claim(
            tx,
            &input,
            &evaluation(&snapshot, &input),
            54
        ))
        .is_none()
    );
    let fresh = write(&mut conn, |tx| {
        claim(tx, &input, &evaluation(&snapshot, &input), 55)
    })
    .unwrap();
    assert_ne!(fresh.lease.lease_id, old.lease.lease_id);
    assert_eq!(fresh.attempt, 2);
    assert_eq!(
        reserved(write(&mut conn, |tx| reserve_request(
            tx,
            &fresh.lease,
            "1970-01-01",
            55
        )))
        .requests_started,
        2
    );
}

#[test]
fn split_g2_manual_decision_keeps_reserved_response_but_blocks_unreserved_dispatch() {
    for was_reserved in [true, false] {
        let (mut conn, snapshot) = fixture();
        let old = lease(&mut conn, &snapshot, 1, 10);
        if was_reserved {
            reserved(write(&mut conn, |tx| {
                reserve_request(tx, &old.lease, "1970-01-01", 10)
            }));
        }
        let change = request(&conn, &snapshot, &[1]);
        write(&mut conn, |tx| route(tx, &change, 11));
        let manual = kinds(&conn, 1);
        assert_manual_dispatch_blocked(&mut conn, &snapshot, &old.lease, was_reserved);
        assert_eq!(
            write(&mut conn, |tx| complete(
                tx,
                &old.lease,
                &answers(&snapshot),
                12
            )),
            was_reserved
        );
        assert_eq!(
            kinds(&conn, 1),
            manual,
            "the current manual winner remains authoritative"
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM split_predictions WHERE thread_id=1",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            2 * i64::from(was_reserved)
        );
        assert_eq!(
            dispatch_status(&conn, 12).unwrap().requests_started,
            u32::from(was_reserved)
        );
    }
}

fn assert_manual_dispatch_blocked(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    old: &LeaseToken,
    was_reserved: bool,
) {
    let input = prepared(conn, 1);
    assert!(
        write(conn, |tx| claim(
            tx,
            &input,
            &evaluation(snapshot, &input),
            11
        ))
        .is_none()
    );
    assert!(
        !due_threads(conn, 11, 100)
            .unwrap()
            .iter()
            .any(|thread| thread.thread_id == 1)
    );
    assert!(
        !lease_is_current(conn, old, 11).unwrap(),
        "even reserved work must not first-poll HTTP after becoming dormant"
    );
    let status = dispatch_status(conn, 11).unwrap();
    assert_eq!(status.inflight, u64::from(was_reserved));
    assert_eq!(
        status.pending, 1,
        "only the other conversation needs new work"
    );
    let tx = conn.transaction().unwrap();
    assert_eq!(
        reserve_request(&tx, old, "1970-01-01", 11),
        Err(SplitStoreError::StaleLease)
    );
    tx.commit().unwrap();
}
