use super::*;

fn assert_retargeted_requests_conflict(
    tx: &rusqlite::Transaction<'_>,
    thread: ThreadRef,
    read: &SplitTeachReadRequest,
    change: &SplitTeachApplyRequest,
    reversal: &SplitTeachUndoRequest,
) {
    let stale_read = SplitTeachReadRequest {
        thread: thread.clone(),
        ..read.clone()
    };
    let stale_write = SplitTeachApplyRequest {
        thread: thread.clone(),
        ..change.clone()
    };
    let stale_undo = SplitTeachUndoRequest {
        thread,
        ..reversal.clone()
    };
    assert!(matches!(
        teach_read(tx, &stale_read),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        rules::teach_apply(tx, &stale_write, 4),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        rules::teach_undo(tx, &stale_undo, 4),
        Err(SplitStoreError::Conflict)
    ));
}

#[test]
fn selected_checked_identity_and_rule_cas_reject_retargeting_without_writes() {
    let (mut conn, snapshot) = fixture();
    let read = read_request(&conn, &snapshot, 1);
    let mut change = choice(
        &teach_read(&conn, &read).unwrap(),
        snapshot.definitions[0].id,
    );
    let chosen = write(&mut conn, |tx| rules::teach_apply(tx, &change, 3));
    let reversal = undo_choice(&change, &chosen);
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        rules::teach_apply(&tx, &change, 4),
        Err(SplitStoreError::Conflict)
    ));
    change.expected_rules_revision = chosen.rules_revision;
    for thread in [
        ThreadRef {
            account_id: 2,
            ..read.thread.clone()
        },
        ThreadRef {
            account_address: "other@example.test".into(),
            ..read.thread.clone()
        },
        ThreadRef {
            remote_thread_id: "different-provider-thread".into(),
            ..read.thread.clone()
        },
        ThreadRef {
            incarnation: uuid::Uuid::new_v4(),
            ..read.thread.clone()
        },
    ] {
        assert_retargeted_requests_conflict(&tx, thread, &read, &change, &reversal);
    }
    let other = SplitTeachUndoRequest {
        thread: thread_ref(&tx, 2).unwrap().unwrap(),
        ..reversal
    };
    assert!(matches!(
        rules::teach_undo(&tx, &other, 4),
        Err(SplitStoreError::UndoConflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

#[test]
fn selected_apply_exclude_and_undo_after_dirty_drain_survive_restart_and_publication() {
    let (dir, mut conn, mut snap) = persisted_fixture();
    snap.revision = ConfigRevision::from_bytes(b"dirty-publication-race");
    snap.definitions[0].name = "New name".into();
    let mut progress = write(&mut conn, |tx| begin_reconcile(tx, &snap));
    while !progress.ready_to_finish {
        progress = write(&mut conn, |tx| reconcile_page(tx, &progress.token));
    }
    let read = read_request(&conn, &snap, 1);
    let split = snap.definitions[0].id;
    let choice = choice(&teach_read(&conn, &read).unwrap(), split);
    let included = write(&mut conn, |tx| rules::teach_apply(tx, &choice, 9));
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    assert_eq!(kinds(&conn, 1)[&split.to_string()], "pending");
    assert!(write(&mut conn, |tx| reconcile_page(tx, &progress.token)).ready_to_finish);
    let exclude = SplitTeachApplyRequest {
        expected_rules_revision: included.rules_revision,
        decision: RuleDecision::Exclude,
        ..choice
    };
    let excluded = write(&mut conn, |tx| rules::teach_apply(tx, &exclude, 10));
    assert!(excluded.selected_outcomes[0].requested_effect_applied);
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    assert!(write(&mut conn, |tx| reconcile_page(tx, &progress.token)).ready_to_finish);
    assert_eq!(kinds(&conn, 1)[&split.to_string()], "excluded");
    let restored = write(&mut conn, |tx| {
        rules::teach_undo(tx, &undo_choice(&exclude, &excluded), 11)
    });
    assert!(restored.rules_revision > excluded.rules_revision);
    assert_eq!(
        teach_read(&conn, &read).unwrap().rules.resolutions[&split].kind,
        ResolutionKind::Included
    );
    assert_eq!(kinds(&conn, 1)[&split.to_string()], "excluded");
    drop(conn);
    let mut conn = reopen_db(&dir);
    let resumed = write(&mut conn, |tx| begin_reconcile(tx, &snap));
    assert_eq!(resumed.token, progress.token);
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &resumed.token)).is_none());
    assert!(write(&mut conn, |tx| reconcile_page(tx, &resumed.token)).ready_to_finish);
    assert!(
        write(&mut conn, |tx| finish_reconcile(tx, &resumed.token))
            .unwrap()
            .ready
    );
    assert_eq!(kinds(&conn, 1)[&split.to_string()], "included");
    assert_eq!(dispatch_status(&conn, 12).unwrap().requests_started, 0);
}

fn publish_invoice_prediction(conn: &mut Connection, snap: &SplitSnapshot) {
    conn.execute(
        "UPDATE messages SET subject='invoice' WHERE id IN (1,2)",
        [],
    )
    .unwrap();
    write(conn, |tx| reconcile(tx, snap));
    let claimed = lease(conn, snap, 1, 1);
    reserved(write(conn, |tx| {
        reserve_request(tx, &claimed.lease, "1970-01-01", 1)
    }));
    assert!(write(conn, |tx| complete(
        tx,
        &claimed.lease,
        &answers(snap),
        2
    )));
}

#[test]
fn selected_dirty_input_and_full_text_filter_use_only_current_selected_messages() {
    let (mut conn, mut snap) = fixture();
    let split = snap.definitions[0].id;
    snap.definitions[0].filter = "invoice is:unread".into();
    snap.revision = ConfigRevision::from_bytes(b"selected-word-filter");
    publish_invoice_prediction(&mut conn, &snap);
    assert_eq!(kinds(&conn, 1)[&split.to_string()], "included");
    snap.definitions[0].name = "New name".into();
    snap.revision = ConfigRevision::from_bytes(b"selected-dirty");
    write(&mut conn, |tx| begin_reconcile(tx, &snap));
    let read = read_request(&conn, &snap, 1);
    assert_eq!(
        teach_read(&conn, &read).unwrap().rules.resolutions[&split].source,
        ResolutionSource::Model
    );
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    let decision = teach_read(&conn, &read).unwrap();
    assert_eq!(
        decision.rules.resolutions[&split].kind,
        ResolutionKind::Pending
    );
    assert!(decision.rules.question_versions.is_empty());
    conn.execute("UPDATE messages SET subject='receipt' WHERE id=1", [])
        .unwrap();
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    let fresh = teach_read(&conn, &read).unwrap();
    assert_eq!(
        fresh.rules.resolutions[&split].kind,
        ResolutionKind::Excluded
    );
    assert_eq!(
        fresh.rules.resolutions[&split].source,
        ResolutionSource::Filter
    );
    assert_eq!(kinds(&conn, 1)[&split.to_string()], "included");
}

#[test]
fn selected_rollback_restores_rule_token_anchor_and_revision_on_dirty_queue_error() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.revision = ConfigRevision::from_bytes(b"rollback");
    write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    let read = read_request(&conn, &snapshot, 1);
    let request = choice(
        &teach_read(&conn, &read).unwrap(),
        snapshot.definitions[0].id,
    );
    conn.execute_batch(
        "CREATE TRIGGER fail_selected_dirty BEFORE INSERT ON split_reconcile_dirty
        BEGIN SELECT RAISE(ABORT,'synthetic dirty write failed'); END;",
    )
    .unwrap();
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        rules::teach_apply(&tx, &request, 3),
        Err(SplitStoreError::Storage(_))
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

#[test]
fn selected_source_budgets_reject_dense_links_routing_headers_and_retirement_history() {
    let (mut conn, mut snapshot) = fixture();
    snapshot.revision = ConfigRevision::from_bytes(b"bounded-selected-source");
    write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    let read = read_request(&conn, &snapshot, 1);
    for cause in ["folder links", "headers", "retirement history"] {
        let tx = conn.transaction().unwrap();
        match cause {
            "folder links" => {
                let offsets = serde_json::to_string(&(10..138).collect::<Vec<_>>()).unwrap();
                tx.execute(
                    "INSERT INTO folders(id,account_id,remote_id,name,kind)
                    SELECT value,1,'folder'||value,'folder'||value,'inbox' FROM json_each(?1)",
                    [&offsets],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO message_folders(message_id,folder_id)
                    SELECT 1,value FROM json_each(?1)",
                    [offsets],
                )
                .unwrap();
            }
            "headers" => {
                tx.execute(
                    "UPDATE messages SET subject=?1 WHERE id=1",
                    ["x".repeat(65537)],
                )
                .unwrap();
            }
            _ => {
                let retired = serde_json::to_string(&(1000..6000).collect::<Vec<_>>()).unwrap();
                tx.execute(
                    "UPDATE split_reconcile_state SET retired_accounts_json=?1",
                    [retired],
                )
                .unwrap();
            }
        }
        let before = dump(&tx);
        let error = teach_read(&tx, &read).unwrap_err();
        assert_eq!(error.code(), "input_limited", "{cause}");
        assert_eq!(dump(&tx), before);
        tx.rollback().unwrap();
    }
}
