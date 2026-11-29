use super::*;
use crate::provider::mock::envelope;
use crate::store::Store;
use crate::sync::batch::Batch;
use rusqlite::Connection;

fn seeded(kind: &str) -> Connection {
    let mut store = Store::open_in_memory().unwrap();
    store.install_split_schema_for_test().unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO accounts(name,kind,address) VALUES ('work',?1,'reader@example.test')",
            [kind],
        )
        .unwrap();
    let mut batch = Batch::new(1);
    batch.upserts.push(envelope("msg", "thread", 1));
    store.apply(&batch, 1).unwrap();
    let conn = store.into_connection();
    conn.execute(
        "UPDATE messages SET body_text='first', body_fetched_at=1",
        [],
    )
    .unwrap();
    conn
}

fn fetch(conn: &mut Connection, text: &str, commit: bool) -> BTreeSet<i64> {
    let body = Body {
        text: text.into(),
        ..Body::default()
    };
    let mut semantic = BTreeSet::new();
    let tx = conn.transaction().unwrap();
    store_verified(&tx, 1, "msg", &body, 2, &mut BTreeSet::new(), &mut semantic).unwrap();
    if commit {
        tx.commit().unwrap();
    }
    semantic
}

fn marked(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM split_verified_bodies)",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn provenance_commits_with_body_and_marks_identical_legacy_text_dirty_once() {
    let mut conn = seeded("gmail");
    assert!(!marked(&conn));
    assert_eq!(fetch(&mut conn, "first", false), BTreeSet::from([1]));
    assert!(!marked(&conn));
    assert_eq!(fetch(&mut conn, "first", true), BTreeSet::from([1]));
    assert!(marked(&conn));
    assert!(fetch(&mut conn, "first", true).is_empty());
    assert_eq!(fetch(&mut conn, "replacement", true), BTreeSet::from([1]));
    conn.execute("UPDATE messages SET body_text='older writer'", [])
        .unwrap();
    assert!(!marked(&conn));
}

#[test]
fn graph_bodies_require_the_same_verification_even_if_the_account_kind_changes() {
    let mut conn = seeded("m365");
    assert!(!marked(&conn));
    conn.execute("UPDATE accounts SET kind='gmail' WHERE id=1", [])
        .unwrap();
    assert!(!marked(&conn));
    assert_eq!(fetch(&mut conn, "first", true), BTreeSet::from([1]));
    assert!(marked(&conn));
    conn.execute("UPDATE accounts SET kind='m365' WHERE id=1", [])
        .unwrap();
    assert!(fetch(&mut conn, "first", true).is_empty());
    assert_eq!(fetch(&mut conn, "changed", true), BTreeSet::from([1]));
    assert!(marked(&conn));
}
