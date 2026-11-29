use crate::splits::SplitId;
use crate::store::Store;
use crate::store::splits::{DirtyReason, mark_dirty, test_support, view};
use rusqlite::{Connection, params, params_from_iter};

fn settled(store: &mut Store) {
    assert!((0..64).any(|_| !store.count_projection_step().unwrap()));
    assert_eq!(super::read_sql(store.conn()), Some(super::TOTALS));
}

fn assert_filing(conn: &Connection, split: SplitId, included: bool) {
    let counts = view::counts(conn, &[1]).unwrap();
    assert_eq!(counts.splits[&split], Some(u64::from(included)));
    assert_eq!(counts.unsorted, Some(3 - u64::from(included)));
    for (target, expected) in [(Some(split), included), (None, !included)] {
        let (predicate, values) = view::scope_predicate(&[1], target);
        let sql = format!("SELECT EXISTS(SELECT 1 FROM threads t WHERE t.id=1 AND {predicate})");
        assert_eq!(
            conn.query_row(&sql, params_from_iter(values), |r| r.get::<_, bool>(0))
                .unwrap(),
            expected
        );
    }
}

fn filed_with_witness_and_unused_example() -> (Store, SplitId, i64) {
    let (mut conn, config) = test_support::fixture();
    let split = config.definitions[0].id;
    for id in [3, 4] {
        test_support::seed(&conn, 1, id);
    }
    conn.execute("UPDATE messages SET body_text='A scheduled network exercise is underway.' WHERE thread_id=3", []).unwrap();
    test_support::mark_fetched_thread_bodies(&conn, 3);
    test_support::write(&mut conn, |tx| {
        mark_dirty(tx, &[3, 4], DirtyReason::Semantic)
    });
    let input = crate::store::splits::personal::bounded_input(
        &conn,
        &test_support::prepared(&conn, 3).thread,
    )
    .unwrap()
    .unwrap();
    let encoded = crate::splits::personalization::extract(&input.canonical)
        .unwrap()
        .encode();
    for (id, ordinal, used) in [(3, 31, 1), (4, 41, 0)] {
        conn.execute("INSERT INTO split_personal_examples(thread_id,account_id,split_id,decision,ordinal,features,shown,used)
            VALUES(?1,1,?2,1,?3,?4,1,?5)", params![id, split.to_string(), ordinal, encoded, used]).unwrap();
    }
    let version: i64 = conn
        .query_row(
            "UPDATE split_reward_models SET active=wanted RETURNING active",
            [],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute(
        "UPDATE split_thread_state SET personal_input_revision=dirty_revision WHERE thread_id=1",
        [],
    )
    .unwrap();
    assert_eq!(conn.execute("UPDATE split_memberships SET personal_revision=31,personal_opposition=0,reward_version=?2
        WHERE thread_id=1 AND split_id=?1", params![split.to_string(), version]).unwrap(), 1);
    (Store::attached(conn), split, version)
}

#[test]
fn split_reward_counts_follow_withdrawal_of_a_non_witness_before_and_after_rescore() {
    let (mut store, split, version) = filed_with_witness_and_unused_example();
    settled(&mut store);
    assert_filing(store.conn(), split, true);

    store
        .conn()
        .execute("DELETE FROM split_personal_examples WHERE thread_id=4", [])
        .unwrap();
    assert!(super::repairing_inbox(store.conn()));
    assert_filing(store.conn(), split, false);
    settled(&mut store);
    assert_filing(store.conn(), split, false);
    let new: i64 = store
        .conn()
        .query_row(
            "UPDATE split_reward_models SET active=wanted RETURNING active",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(new, version);
    assert_filing(store.conn(), split, false);
    store
        .conn()
        .execute(
            "UPDATE split_memberships SET reward_version=?2 WHERE thread_id=1 AND split_id=?1",
            params![split.to_string(), new],
        )
        .unwrap();
    assert_filing(store.conn(), split, true);
    settled(&mut store);
    assert_filing(store.conn(), split, true);
}
