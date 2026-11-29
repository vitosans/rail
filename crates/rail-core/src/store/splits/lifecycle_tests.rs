use rusqlite::Connection;

use super::test_support::*;
use super::*;
use crate::ops::splits::{SplitTeachApplyRequest, SplitTeachReadRequest, SplitTeachUndoRequest};
use crate::splits::*;

mod dispatch;
mod mail_tracking;
mod restart;
mod writer_activation;

fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn begin(conn: &mut Connection, snapshot: &SplitSnapshot) -> ReconcileProgress {
    match write(conn, |tx| {
        apply(
            tx,
            &SplitWrite::BeginReconcile {
                snapshot: Box::new(snapshot.clone()),
            },
            10,
        )
    }) {
        SplitWriteOutcome::Reconcile(progress) => progress,
        other => panic!("unexpected outcome: {other:?}"),
    }
}

fn page(conn: &mut Connection, token: &ReconcileToken) -> ReconcileProgress {
    let progress = write(conn, |tx| reconcile_page(tx, token));
    assert!(
        progress.processed <= 100,
        "one command exceeded its page bound"
    );
    assert!(!runtime(conn).unwrap().ready, "page published readiness");
    progress
}

fn finish(conn: &mut Connection, mut progress: ReconcileProgress) -> RuntimeState {
    for _ in 0..1000 {
        if progress.ready_to_finish
            && let Some(state) = write(conn, |tx| finish_reconcile(tx, &progress.token))
        {
            return state;
        }
        progress = page(conn, &progress.token);
    }
    panic!("bounded fixture reconciliation did not finish");
}

fn scan_start(conn: &mut Connection, mut progress: ReconcileProgress) -> ReconcileProgress {
    for _ in 0..1000 {
        if progress.phase == ReconcilePhase::Scan {
            return progress;
        }
        progress = page(conn, &progress.token);
    }
    panic!("cleanup did not reach scan");
}

fn refresh_preferences(conn: &mut Connection, snapshot: &SplitSnapshot) -> ReconcileProgress {
    write(conn, |tx| lifecycle::begin(tx, snapshot, true))
}

#[test]
fn a_reader_preference_edit_preserves_the_published_projection_and_an_active_scan_cursor() {
    let (mut conn, mut snapshot) = fixture();
    for id in 3..=140 {
        seed(&conn, 1, id);
    }
    snapshot.definitions[0].name = "Reading".into();
    snapshot.revision = ConfigRevision::from_bytes(b"split definition edit");
    let first = begin(&mut conn, &snapshot);
    let scanning = scan_start(&mut conn, first);
    let next = page(&mut conn, &scanning.token);
    let cursor = scalar(&conn, "SELECT cursor FROM split_reconcile_state");
    assert!(cursor > 0);

    snapshot.revision = ConfigRevision::from_bytes(b"remote_images_from added while scanning");
    let resumed = refresh_preferences(&mut conn, &snapshot);
    assert_eq!(resumed.phase, next.phase);
    assert_eq!(
        scalar(&conn, "SELECT cursor FROM split_reconcile_state"),
        cursor
    );
    assert_ne!(resumed.token, next.token);
    assert_eq!(resumed.token.revision, snapshot.revision);
    assert!(finish(&mut conn, resumed).ready);

    check_published_preference_refresh(&mut conn, &mut snapshot, next.token.generation);
}

fn check_published_preference_refresh(
    conn: &mut Connection,
    snapshot: &mut SplitSnapshot,
    generation: RuntimeGeneration,
) {
    conn.execute(
        "UPDATE split_jobs SET state='leased',lease_id='outstanding-'||thread_id,lease_until=55
        WHERE thread_id IN (1,2)",
        [],
    )
    .unwrap();
    assert_eq!(
        scalar(conn, "SELECT count(*) FROM split_jobs WHERE state='leased'"),
        2
    );
    snapshot.revision = ConfigRevision::from_bytes(b"remote_images_from removed after publication");
    let kept = refresh_preferences(conn, snapshot);
    assert_eq!(kept.phase, ReconcilePhase::Complete);
    assert!(kept.ready_to_finish);
    assert_eq!(
        scalar(conn, "SELECT count(*) FROM split_jobs WHERE state='leased'"),
        0
    );
    assert_eq!(
        scalar(
            conn,
            "SELECT count(*) FROM split_jobs WHERE state='queued' AND next_attempt_at=55"
        ),
        2
    );
    let runtime = runtime(conn).unwrap();
    assert!(runtime.ready);
    assert_eq!(runtime.revision, snapshot.revision);
    assert_eq!(runtime.generation, generation);
    assert_eq!(finish(conn, kept).revision, snapshot.revision);
}

#[test]
fn selected_thread_teach_while_unrelated_projection_is_pending() {
    let (mut conn, mut snapshot) = fixture();
    seed(&conn, 1, 3);
    let [overlap, target] = [snapshot.definitions[0].id, snapshot.definitions[1].id];
    let mut prior = request(&conn, &snapshot, &[1]);
    prior.source_split_id = None;
    prior.destination_split_id = Some(overlap);
    write(&mut conn, |tx| route(tx, &prior, 9));
    snapshot.definitions[0].name = "Renamed".into();
    snapshot.revision = ConfigRevision::from_bytes(b"selected-before-global");
    let progress = begin(&mut conn, &snapshot);
    let read = SplitTeachReadRequest {
        thread: prior.threads[0].clone(),
        expected_revision: snapshot.revision.clone(),
    };
    let undo = teach_pending_thread(&mut conn, &read, overlap, target);
    check_pending_reads(&conn, &snapshot);
    let after = teach_read(&conn, &read).unwrap();
    assert_eq!(
        after.rules.resolutions[&target].source,
        ResolutionSource::Conversation
    );
    assert_eq!(
        after.rules.resolutions[&overlap].kind,
        ResolutionKind::Included
    );
    assert!(finish(&mut conn, progress).ready);
    assert_eq!(kinds(&conn, 1)[&target.to_string()], "included");
    write(&mut conn, |tx| rules::teach_undo(tx, &undo, 12));
    assert_eq!(kinds(&conn, 1)[&target.to_string()], "pending");
    assert_eq!(kinds(&conn, 1)[&overlap.to_string()], "included");
}

fn check_pending_reads(conn: &Connection, snapshot: &SplitSnapshot) {
    assert!(!runtime(conn).unwrap().ready);
    assert_eq!(
        scalar(conn, "SELECT thread_id FROM split_reconcile_dirty"),
        1
    );
    assert!(
        view::counts(conn, &[1])
            .unwrap()
            .splits
            .values()
            .all(Option::is_none)
    );
    assert!(due_threads(conn, 12, 100).unwrap().is_empty());
    let mut broad = request(conn, snapshot, &[1]);
    broad.source_split_id = None;
    assert!(matches!(
        preview_route(conn, &broad),
        Err(SplitStoreError::NotReady)
    ));
}

fn teach_pending_thread(
    conn: &mut Connection,
    read: &SplitTeachReadRequest,
    overlap: SplitId,
    target: SplitId,
) -> SplitTeachUndoRequest {
    let before = dump(conn);
    let authority = teach_read(conn, read).unwrap();
    assert_eq!(dump(conn), before, "opening Teach changed the store");
    assert_eq!(
        authority.rules.resolutions[&overlap].kind,
        ResolutionKind::Included
    );
    assert_eq!(
        authority.rules.resolutions[&target].kind,
        ResolutionKind::Pending
    );
    let selected = SplitTeachApplyRequest {
        thread: read.thread.clone(),
        split_id: target,
        decision: RuleDecision::Include,
        learn_similar: false,
        forget_example: false,
        expected_revision: read.expected_revision.clone(),
        expected_rules_revision: authority.rules.rules_revision,
        expected_epoch: authority.epoch,
    };
    let outcome = write(conn, |tx| rules::teach_apply(tx, &selected, 10));
    assert_eq!(outcome.affected_conversations, 1);
    assert!(outcome.selected_outcomes[0].requested_effect_applied);
    SplitTeachUndoRequest {
        thread: read.thread.clone(),
        split_id: target,
        undo_token: outcome.undo_token,
        expected_revision: read.expected_revision.clone(),
        expected_rules_revision: outcome.rules_revision,
        expected_epoch: authority.epoch,
    }
}

fn thread_state_count(conn: &Connection) -> i64 {
    scalar(conn, "SELECT count(*) FROM split_thread_state")
}

#[test]
fn split_g2_bounded_pages_resume_after_reopen_and_publish_only_after_finish() {
    let (dir, mut conn, mut snapshot) = persisted_fixture();
    for id in 3..=252 {
        seed(&conn, 1, id);
    }
    snapshot.revision = ConfigRevision::from_bytes(b"paged-rename");
    snapshot.definitions[0].name = "Renamed".into();
    let progress = begin(&mut conn, &snapshot);
    assert!(!runtime(&conn).unwrap().ready);
    assert_eq!(thread_state_count(&conn), 2);
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    let progress = scan_start(&mut conn, progress);
    let progress = page(&mut conn, &progress.token);
    assert_eq!(progress.processed, 100);
    assert_eq!(thread_state_count(&conn), 100);
    // A different caller-owned writer transaction can commit between these commands.
    conn.execute(
        "UPDATE threads SET subject='ordinary writer work' WHERE id=252",
        [],
    )
    .unwrap();
    let token = progress.token.clone();
    drop(conn);
    let mut conn = crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    let resumed = begin(&mut conn, &snapshot);
    assert_eq!(resumed.token, token);
    assert_eq!(resumed.phase, progress.phase);
    let next = page(&mut conn, &token);
    assert_eq!(next.processed, 100);
    assert_eq!(thread_state_count(&conn), 200);
    let state = finish(&mut conn, next);
    assert!(state.ready);
    assert_eq!(thread_state_count(&conn), 252);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_memberships"), 504);
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM threads WHERE subject='ordinary writer work'"
        ),
        1
    );
}

#[test]
fn split_g2_new_snapshot_rejects_old_page_and_finish_even_with_same_generation() {
    let (mut conn, mut snapshot) = fixture();
    let first = begin(&mut conn, &snapshot);
    snapshot.revision = ConfigRevision::from_bytes(b"presentation-only");
    snapshot.definitions[0].name = "Another name".into();
    let second = begin(&mut conn, &snapshot);
    assert_eq!(first.token.generation, second.token.generation);
    assert_ne!(first.token.rebuild_id, second.token.rebuild_id);
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        reconcile_page(&tx, &first.token),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        finish_reconcile(&tx, &first.token),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
    snapshot.enabled = false;
    snapshot.revision = ConfigRevision::from_bytes(b"disabled-during-rebuild");
    let disabled = begin(&mut conn, &snapshot);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        finish_reconcile(&tx, &second.token),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    let state = finish(&mut conn, disabled);
    assert!(state.ready);
    assert!(!state.enabled);
    assert!(due_threads(&conn, 100, 100).unwrap().is_empty());
}

#[test]
fn split_g2_dirty_drain_catches_semantic_archive_reuse_and_newly_eligible_behind_cursor() {
    let (mut conn, mut snapshot) = fixture();
    for id in 3..=120 {
        seed(&conn, 1, id);
    }
    snapshot.revision = ConfigRevision::from_bytes(b"seed-interleaved-fixture");
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let old = thread_ref(&conn, 3).unwrap().unwrap();
    let claimed = lease(&mut conn, &snapshot, 1, 10);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "2026-11-13", 10)
    }));
    write(&mut conn, |tx| {
        complete(tx, &claimed.lease, &answers(&snapshot), 11)
    });
    snapshot.revision = ConfigRevision::from_bytes(b"interleaved");
    let progress = begin(&mut conn, &snapshot);
    let progress = scan_start(&mut conn, progress);
    let mut progress = page(&mut conn, &progress.token);
    mutate_threads_behind_cursor(&mut conn);
    while progress.phase == ReconcilePhase::Scan {
        progress = page(&mut conn, &progress.token);
    }
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    finish(&mut conn, progress);
    assert!(kinds(&conn, 1).values().all(|kind| kind == "pending"));
    assert_eq!(
        scalar(
            &conn,
            "SELECT max(removal_safe) FROM split_memberships WHERE thread_id=1"
        ),
        0
    );
    assert!(kinds(&conn, 2).values().all(|kind| kind == "excluded"));
    assert_ne!(
        thread_ref(&conn, 3).unwrap().unwrap().incarnation,
        old.incarnation
    );
    for id in [3, 5] {
        assert_eq!(kinds(&conn, id).len(), 2);
        assert!(kinds(&conn, id).values().all(|kind| kind == "pending"));
    }
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_reconcile_dirty"),
        0
    );
}

fn mutate_threads_behind_cursor(conn: &mut Connection) {
    conn.execute("DELETE FROM message_folders WHERE message_id IN (2,5)", [])
        .unwrap();
    write(conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    write(conn, |tx| mark_dirty(tx, &[2, 5], DirtyReason::Eligibility));
    conn.execute("DELETE FROM threads WHERE id=3", []).unwrap();
    seed(conn, 1, 3);
    write(conn, |tx| mark_dirty(tx, &[3], DirtyReason::Semantic));
    conn.execute("INSERT INTO message_folders VALUES(5,1)", [])
        .unwrap();
    write(conn, |tx| mark_dirty(tx, &[5], DirtyReason::Eligibility));
}

#[test]
fn split_g2_undo_during_rebuild_queues_current_projection() {
    let (mut conn, snapshot) = fixture();
    let request = request(&conn, &snapshot, &[1]);
    let moved = write(&mut conn, |tx| route(tx, &request, 10));
    let progress = begin(&mut conn, &snapshot);
    let progress = scan_start(&mut conn, progress);
    let progress = page(&mut conn, &progress.token);
    write(&mut conn, |tx| undo(tx, moved.undo_token, 11));
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    finish(&mut conn, progress);
    assert!(kinds(&conn, 1).values().all(|kind| kind == "pending"));
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM split_rules WHERE decision<>'cleared'"
        ),
        0
    );
}

#[test]
fn split_g2_retirement_survives_superseding_readd_and_cleanup_is_bounded() {
    let (mut conn, mut snapshot) = fixture();
    let old_lease = seed_retirement(&mut conn, &mut snapshot);
    let old = thread_ref(&conn, 1).unwrap().unwrap();
    let unrelated = thread_ref(&conn, 2).unwrap().unwrap();
    let original = snapshot.clone();
    snapshot.active_accounts.retain(|a| a.account_id != 1);
    snapshot.consented_accounts.retain(|a| *a != 1);
    grant(&conn, &snapshot.consented_accounts);
    snapshot.revision = ConfigRevision::from_bytes(b"retire-before-complete");
    let progress = begin(&mut conn, &snapshot);
    let before = scalar(&conn, "SELECT count(*) FROM split_rules");
    let progress = page(&mut conn, &progress.token);
    assert_eq!(progress.processed, 100);
    assert_eq!(
        before - scalar(&conn, "SELECT count(*) FROM split_rules"),
        100
    );
    let mut original = original;
    original.revision = ConfigRevision::from_bytes(b"readd-before-cleanup");
    grant(&conn, &original.consented_accounts);
    let progress = begin(&mut conn, &original);
    finish(&mut conn, progress);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_rules"), 0);
    assert_ne!(
        thread_ref(&conn, 1).unwrap().unwrap().incarnation,
        old.incarnation
    );
    assert_eq!(
        thread_ref(&conn, 2).unwrap().unwrap().incarnation,
        unrelated.incarnation
    );
    assert!(kinds(&conn, 1).values().all(|kind| kind == "pending"));
    assert!(kinds(&conn, 3).values().all(|kind| kind == "pending"));
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_predictions"), 0);
    check_retired_writes(&mut conn, &original, old, &old_lease.lease);
}

fn seed_retirement(conn: &mut Connection, snapshot: &mut SplitSnapshot) -> ClaimedEvaluation {
    for id in 3..=152 {
        seed(conn, 1, id);
    }
    snapshot.revision = ConfigRevision::from_bytes(b"seed-retirement-fixture");
    write(conn, |tx| reconcile(tx, snapshot));
    let old_lease = lease(conn, snapshot, 1, 10);
    let cached = lease(conn, snapshot, 3, 10);
    for lease in [&old_lease.lease, &cached.lease] {
        reserved(write(conn, |tx| {
            reserve_request(tx, lease, "2026-11-13", 10)
        }));
    }
    write(conn, |tx| {
        complete(tx, &cached.lease, &answers(snapshot), 11)
    });
    conn.execute("INSERT INTO split_rules(id,account_id,split_id,scope,subject,thread_id,decision,revision,updated_at)
        SELECT 'rule-'||t.id||'-'||d.id,t.account_id,d.id,'conversation',t.remote_id,t.id,'include',1,1
        FROM threads t CROSS JOIN split_definitions d WHERE t.account_id=1", []).unwrap();
    old_lease
}

fn check_retired_writes(
    conn: &mut Connection,
    original: &SplitSnapshot,
    old: ThreadRef,
    old_lease: &LeaseToken,
) {
    let before = dump(conn);
    let mut stale_route = request(conn, original, &[1]);
    stale_route.threads = vec![old];
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        reserve_request(&tx, old_lease, "2026-11-13", 12),
        Err(SplitStoreError::StaleLease)
    ));
    assert!(!complete(&tx, old_lease, &answers(original), 12).unwrap());
    assert!(matches!(
        route(&tx, &stale_route, 12),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(conn), before);
    assert_eq!(scalar(conn, "SELECT requests_started FROM split_budget"), 2);
}

#[test]
fn split_g2_failed_page_rolls_back_projection_and_persisted_cursor_together() {
    let (mut conn, snapshot) = fixture();
    for id in 3..=120 {
        seed(&conn, 1, id);
    }
    let progress = begin(&mut conn, &snapshot);
    let progress = scan_start(&mut conn, progress);
    let progress = page(&mut conn, &progress.token);
    conn.execute_batch(
        "CREATE TEMP TRIGGER reject_projection BEFORE INSERT ON split_memberships
        WHEN NEW.thread_id=101 BEGIN SELECT RAISE(ABORT,'synthetic fault'); END;",
    )
    .unwrap();
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(reconcile_page(&tx, &progress.token).is_err());
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
    conn.execute_batch("DROP TRIGGER reject_projection")
        .unwrap();
    let progress = page(&mut conn, &progress.token);
    assert_eq!(progress.processed, 20);
    finish(&mut conn, progress);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_memberships"), 240);
}
