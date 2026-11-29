use super::*;
use crate::config::AccountConfig;
use crate::store::Store;
use crate::test_support::sample_account;

#[test]
fn superseding_an_account_recheck_preserves_its_pending_scope() {
    let (mut conn, mut snapshot) = fixture();
    seed(&conn, 3, 3);
    snapshot.active_accounts.push(SplitAccount {
        account_id: 3,
        address: "owner3@example.test".into(),
    });
    snapshot.consented_accounts = vec![1];
    grant(&conn, &snapshot.consented_accounts);
    snapshot.revision = ConfigRevision::from_bytes(b"one account");
    let first = begin(&mut conn, &snapshot);
    assert!(finish(&mut conn, first).ready);

    snapshot.consented_accounts.push(2);
    grant(&conn, &snapshot.consented_accounts);
    snapshot.revision = ConfigRevision::from_bytes(b"two accounts");
    begin(&mut conn, &snapshot);
    snapshot.consented_accounts.push(3);
    grant(&conn, &snapshot.consented_accounts);
    snapshot.revision = ConfigRevision::from_bytes(b"three accounts");
    let second = begin(&mut conn, &snapshot);
    let pending = || {
        conn.prepare(
            "SELECT value FROM rail_split_schema, json_each(recheck_accounts) ORDER BY value",
        )
        .unwrap()
        .query_map([], |row| row.get::<_, i64>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
    };
    assert_eq!(pending(), [2, 3]);
    assert!(finish(&mut conn, second).ready);
    assert_eq!(
        scalar(
            &conn,
            "SELECT recheck_accounts IS NULL FROM rail_split_schema"
        ),
        1
    );
}

#[test]
fn disabled_snapshot_never_marks_its_mail_as_tracking() {
    let (mut conn, mut snapshot) = fixture();
    assert!(mail_tracking_observed(&conn).unwrap());
    snapshot.enabled = false;
    let progress = begin(&mut conn, &snapshot);
    let token = progress.token.clone();
    assert!(!mail_tracking_observed(&conn).unwrap());
    let runtime = finish(&mut conn, progress);
    assert!(runtime.ready);
    assert!(!runtime.enabled);
    assert!(!mail_tracking_observed(&conn).unwrap());
    assert!(write(&mut conn, |tx| finish_reconcile(tx, &token)).is_some());
    assert!(!mail_tracking_observed(&conn).unwrap());
}

#[test]
fn account_edit_before_publication_restarts_staged_and_reused_checkpoints() {
    for reuse in [false, true] {
        let (dir, mut conn, snapshot) = persisted_fixture();
        let mut progress = if reuse {
            refresh_preferences(&mut conn, &snapshot)
        } else {
            begin(&mut conn, &snapshot)
        };
        for _ in 0..100 {
            if progress.ready_to_finish {
                break;
            }
            progress = page(&mut conn, &progress.token);
        }
        assert!(progress.ready_to_finish);
        let store = Store::open(&dir.path().join("db")).unwrap();
        let account = AccountConfig {
            name: "Changed while publishing".into(),
            address: "owner1@example.test".into(),
            ..sample_account()
        };
        store.upsert_account(&account).unwrap();
        assert!(!mail_tracking_observed(&conn).unwrap());
        assert!(write(&mut conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
        assert_eq!(
            scalar(
                &conn,
                "SELECT phase='scan' AND cursor IS NULL FROM split_reconcile_state"
            ),
            1
        );
        progress.ready_to_finish = false;
        assert!(finish(&mut conn, progress).ready);
        assert!(mail_tracking_observed(&conn).unwrap());
    }
}
