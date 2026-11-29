use super::test_support::*;
use super::*;
use crate::ops::splits::{
    SplitTeachApplyRequest, SplitTeachReadRequest, SplitTeachReadResponse, SplitTeachUndoRequest,
};
use crate::splits::*;
use rusqlite::Connection;

#[path = "teach_tests/authority.rs"]
mod authority;
#[path = "teach_tests/bulk.rs"]
mod bulk;
#[path = "teach_tests/personal.rs"]
mod personal;
#[path = "teach_tests/reward.rs"]
mod reward_learning;

fn reopen_db(dir: &tempfile::TempDir) -> Connection {
    crate::store::Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection()
}

fn read_request(conn: &Connection, snapshot: &SplitSnapshot, id: i64) -> SplitTeachReadRequest {
    SplitTeachReadRequest {
        thread: thread_ref(conn, id).unwrap().unwrap(),
        expected_revision: snapshot.revision.clone(),
    }
}

fn choice(authority: &SplitTeachReadResponse, split_id: SplitId) -> SplitTeachApplyRequest {
    SplitTeachApplyRequest {
        thread: authority.thread.clone(),
        split_id,
        decision: RuleDecision::Include,
        learn_similar: false,
        forget_example: false,
        expected_revision: authority.rules.revision.clone(),
        expected_rules_revision: authority.rules.rules_revision,
        expected_epoch: authority.epoch,
    }
}

fn undo_choice(
    change: &SplitTeachApplyRequest,
    result: &crate::ops::splits::SplitRouteResponse,
) -> SplitTeachUndoRequest {
    SplitTeachUndoRequest {
        thread: change.thread.clone(),
        split_id: change.split_id,
        undo_token: result.undo_token,
        expected_revision: change.expected_revision.clone(),
        expected_rules_revision: result.rules_revision,
        expected_epoch: change.expected_epoch,
    }
}

fn route_by_sender_and_domain(conn: &mut Connection, snapshot: &SplitSnapshot) {
    let input = prepared(conn, 1);
    write(conn, |tx| prepare(tx, &input));
    let mut sender = request(conn, snapshot, &[1]);
    sender.scope = SplitScope::Sender;
    sender.source_split_id = None;
    write(conn, |tx| route(tx, &sender, 1));
    let mut domain = request(conn, snapshot, &[1]);
    domain.scope = SplitScope::Domain;
    domain.destination_split_id = None;
    write(conn, |tx| route(tx, &domain, 2));
}

#[test]
fn selected_unscanned_thread_derives_sender_and_domain_without_writes() {
    let (mut conn, mut snapshot) = fixture();
    route_by_sender_and_domain(&mut conn, &snapshot);
    seed(&conn, 1, 3);
    snapshot.revision = ConfigRevision::from_bytes(b"unscanned-anchor");
    write(&mut conn, |tx| begin_reconcile(tx, &snapshot));
    write(&mut conn, |tx| mark_dirty(tx, &[3], DirtyReason::Semantic));
    assert!(kinds(&conn, 3).is_empty());
    let read = read_request(&conn, &snapshot, 3);
    let before = dump(&conn);
    let authority = teach_read(&conn, &read).unwrap();
    assert_eq!(dump(&conn), before);
    let first = snapshot.definitions[0].id;
    let second = snapshot.definitions[1].id;
    let domain = &authority.rules.resolutions[&first];
    assert_eq!(domain.source, ResolutionSource::Domain);
    assert_eq!(domain.kind, ResolutionKind::Excluded);
    let sender = &authority.rules.resolutions[&second];
    assert_eq!(sender.source, ResolutionSource::Sender);
    assert_eq!(sender.kind, ResolutionKind::Included);
    assert_eq!(authority.rules.applicable_rules.len(), 2);
    assert_eq!(
        authority.rules.routing_sender.unwrap().address,
        "sender@example.test"
    );

    conn.execute(
        "INSERT INTO messages(id,account_id,thread_id,remote_id,date,from_json,to_json)
        SELECT value+100,1,3,'long-'||value,1700000000,'[]','[]' FROM json_each(?1)",
        [serde_json::to_string(&(0..100).collect::<Vec<_>>()).unwrap()],
    )
    .unwrap();
    let before = dump(&conn);
    assert!(matches!(
        teach_read(&conn, &read),
        Err(SplitStoreError::InputLimited)
    ));
    assert_eq!(dump(&conn), before);
}

#[test]
fn selected_rejects_legacy_tokens_and_general_undo_cannot_redeem_selected_origin() {
    let (mut conn, snapshot) = fixture();
    let legacy = request(&conn, &snapshot, &[1]);
    let old_action = write(&mut conn, |tx| route(tx, &legacy, 1));
    let read = read_request(&conn, &snapshot, 1);
    let authority = teach_read(&conn, &read).unwrap();
    let change = choice(&authority, snapshot.definitions[0].id);
    let selected = write(&mut conn, |tx| rules::teach_apply(tx, &change, 2));
    let reversal = undo_choice(&change, &selected);
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        undo(&tx, selected.undo_token, 3),
        Err(SplitStoreError::UndoConflict)
    ));
    let broad = SplitTeachUndoRequest {
        undo_token: old_action.undo_token,
        ..reversal.clone()
    };
    assert!(matches!(
        rules::teach_undo(&tx, &broad, 3),
        Err(SplitStoreError::UndoConflict)
    ));
    assert!(matches!(
        rules::teach_undo(&tx, &reversal, 602),
        Err(SplitStoreError::UndoExpired)
    ));
    let wrong_split = SplitTeachUndoRequest {
        split_id: snapshot.definitions[1].id,
        ..reversal.clone()
    };
    assert!(matches!(
        rules::teach_undo(&tx, &wrong_split, 3),
        Err(SplitStoreError::UndoConflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);

    // Even a caller who supplies the new global revision cannot redeem an older selected action.
    assert_superseded_undo_conflicts(&mut conn, &snapshot, reversal);
}

fn assert_superseded_undo_conflicts(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    reversal: SplitTeachUndoRequest,
) {
    let outside = request(conn, snapshot, &[2]);
    let latest = write(conn, |tx| route(tx, &outside, 4));
    let forged = SplitTeachUndoRequest {
        expected_rules_revision: latest.rules_revision,
        ..reversal
    };
    let before = dump(conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        rules::teach_undo(&tx, &forged, 5),
        Err(SplitStoreError::UndoConflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(conn), before);
}

fn retire_and_readd_filter(
    conn: &mut Connection,
    original: &SplitSnapshot,
    read: &SplitTeachReadRequest,
) {
    let split = original.definitions[0].id;
    let mut retired = original.clone();
    retired.definitions.remove(0);
    retired.revision = ConfigRevision::from_bytes(b"without-local");
    write(conn, |tx| begin_reconcile(tx, &retired));
    // Reintroducing an ID before its old rows are purged cannot resurrect them.
    write(conn, |tx| begin_reconcile(tx, original));
    let pending = teach_read(conn, read).unwrap();
    assert!(!pending.rules.resolutions.contains_key(&split));
    assert!(
        !pending
            .rules
            .applicable_rules
            .iter()
            .any(|rule| rule.split_id == split)
    );
    write(conn, |tx| reconcile(tx, original));
}

#[test]
fn selected_rebuild_uuid_fences_retired_and_readded_filter_at_identical_config_and_generation() {
    let (mut conn, mut original) = fixture();
    original.definitions[0].question.clear();
    original.definitions[0].filter = "is:unread".into();
    original.revision = ConfigRevision::from_bytes(b"with-local");
    write(&mut conn, |tx| reconcile(tx, &original));
    let read = read_request(&conn, &original, 1);
    let authority = teach_read(&conn, &read).unwrap();
    let change = choice(&authority, original.definitions[0].id);
    let chosen = write(&mut conn, |tx| rules::teach_apply(tx, &change, 6));
    retire_and_readd_filter(&mut conn, &original, &read);
    let authority = teach_read(&conn, &read).unwrap();
    assert_eq!(authority.epoch.generation, change.expected_epoch.generation);
    assert_ne!(authority.epoch.rebuild_id, change.expected_epoch.rebuild_id);
    let stale = SplitTeachApplyRequest {
        expected_rules_revision: authority.rules.rules_revision,
        ..change.clone()
    };
    let old_undo = undo_choice(&change, &chosen);
    let reissued = SplitTeachUndoRequest {
        expected_epoch: authority.epoch,
        ..old_undo.clone()
    };
    let before = dump(&conn);
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        rules::teach_apply(&tx, &stale, 7),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        rules::teach_undo(&tx, &old_undo, 7),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        rules::teach_undo(&tx, &reissued, 7),
        Err(SplitStoreError::UndoConflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&conn), before);
}

fn invalidate_selected_authority(conn: &mut Connection, snapshot: &mut SplitSnapshot, cause: &str) {
    match cause {
        "off" => snapshot.enabled = false,
        "unconsented" => {
            snapshot.consented_accounts = vec![2];
            grant(conn, &snapshot.consented_accounts);
        }
        "invalid setup" => snapshot.setup = None,
        "suspended" => {
            write(conn, lifecycle::suspend_projection);
        }
        "archived" => {
            conn.execute("DELETE FROM message_folders WHERE message_id=1", [])
                .unwrap();
        }
        "new incarnation" => {
            conn.execute(
                "UPDATE split_thread_state SET incarnation=?1 WHERE thread_id=1",
                [uuid::Uuid::new_v4().to_string()],
            )
            .unwrap();
        }
        _ => panic!("unknown authority change: {cause}"),
    }
    if ["off", "unconsented", "invalid setup"].contains(&cause) {
        snapshot.revision = ConfigRevision::from_bytes(cause.as_bytes());
        write(conn, |tx| begin_reconcile(tx, snapshot));
    }
}

#[test]
fn selected_authority_rejects_off_suspension_revocation_archive_and_identity_drift_atomically() {
    for cause in [
        "off",
        "suspended",
        "unconsented",
        "archived",
        "new incarnation",
        "invalid setup",
    ] {
        let (mut conn, mut snapshot) = fixture();
        let read = read_request(&conn, &snapshot, 1);
        let authority = teach_read(&conn, &read).unwrap();
        let change = choice(&authority, snapshot.definitions[0].id);
        let chosen = write(&mut conn, |tx| rules::teach_apply(tx, &change, 5));
        let mut reversal = undo_choice(&change, &chosen);
        invalidate_selected_authority(&mut conn, &mut snapshot, cause);
        let current_read = SplitTeachReadRequest {
            expected_revision: snapshot.revision.clone(),
            ..read
        };
        let mut fresh = change;
        fresh.expected_revision = snapshot.revision.clone();
        fresh.expected_rules_revision = chosen.rules_revision;
        reversal.expected_revision = snapshot.revision.clone();
        let before = dump(&conn);
        let tx = conn.transaction().unwrap();
        assert!(teach_read(&tx, &current_read).is_err(), "{cause} read");
        assert!(rules::teach_apply(&tx, &fresh, 6).is_err(), "{cause} apply");
        assert!(
            rules::teach_undo(&tx, &reversal, 6).is_err(),
            "{cause} undo"
        );
        tx.commit().unwrap();
        assert_eq!(dump(&conn), before, "{cause}");
    }
}
