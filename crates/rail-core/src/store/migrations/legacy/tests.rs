use rusqlite::Connection;

use super::{adopt, migrate_up_to};
use crate::store::StoreError;

#[test]
fn an_unrelated_future_mail_schema_is_left_intact() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_up_to(&mut conn, 13).unwrap();
    conn.execute_batch(
        "CREATE TABLE future_mail_feature(id INTEGER PRIMARY KEY);
         INSERT INTO future_mail_feature VALUES(31);",
    )
    .unwrap();
    assert!(matches!(
        adopt(&mut conn),
        Err(StoreError::TooNew { found: 13, .. })
    ));
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        13
    );
    assert_eq!(
        conn.query_row("SELECT id FROM future_mail_feature", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        31
    );
    assert!(
        !conn
            .prepare("SELECT name FROM sqlite_schema WHERE name='rail_split_schema'")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn a_broken_count_projection_rolls_back_all_preview_upgrade_steps() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_up_to(&mut conn, 13).unwrap();
    conn.execute_batch("CREATE TABLE rail_count_v1_state(id INTEGER PRIMARY KEY)")
        .unwrap();
    assert!(matches!(adopt(&mut conn), Err(StoreError::Sqlite(_))));
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        13
    );
    let mut stmt = conn
        .prepare("SELECT 1 FROM sqlite_schema WHERE name IN ('split_reconcile_state','rail_split_schema')")
        .unwrap();
    assert!(!stmt.exists([]).unwrap());
}

#[test]
fn adoption_keeps_saved_mail_and_works_for_each_published_layout() {
    for version in 13..=21 {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_up_to(&mut conn, version).unwrap();
        conn.execute(
            "INSERT INTO accounts(id,name,kind,address) VALUES(1,'one','gmail','owner@example.test')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO split_budget VALUES('2026-01-01',7)", [])
            .unwrap();
        adopt(&mut conn).unwrap();
        assert!(super::super::splits_installed(&conn).unwrap());
        assert!(
            !conn
                .prepare("SELECT 1 FROM split_verified_bodies")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            12
        );
        assert_eq!(
            conn.query_row("SELECT id FROM accounts", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT requests_started FROM split_budget", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            7
        );
    }
}
