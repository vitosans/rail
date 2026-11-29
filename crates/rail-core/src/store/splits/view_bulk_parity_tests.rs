//! Differential contract gates for the fixture-only snapshot-local count candidate.

use super::*;

fn populated() -> (Connection, SplitSnapshot) {
    let (mut conn, config) = fixture();
    for thread in 1..=3 {
        for definition in &config.definitions {
            prediction(&conn, thread, definition.id);
        }
    }
    project(&mut conn, &[1, 2, 3]);
    (conn, config)
}

fn parity(conn: &Connection) {
    for accounts in [&[1, 2][..], &[1][..], &[2][..], &[][..], &[1, 1, 99][..]] {
        assert_eq!(candidate_counts(conn, accounts), counts(conn, accounts));
    }
}

#[test]
fn split_query_bulk_numeric_scalar_comparison_matches_sqlite_at_integer_boundaries() {
    let conn = Connection::open_in_memory().unwrap();
    for integer in [
        i64::MIN,
        -9_007_199_254_740_993,
        -1,
        0,
        1,
        9_007_199_254_740_993,
        i64::MAX,
    ] {
        for real in [
            -9_223_372_036_854_775_808.0,
            -0.0,
            0.5,
            1.0,
            9_007_199_254_740_992.0,
            9_223_372_036_854_775_808.0,
            f64::INFINITY,
            f64::NAN,
        ] {
            let expected: bool = conn
                .query_row("SELECT COALESCE(?1=?2,0)", params![integer, real], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(
                integer_real_equal(integer, real),
                expected,
                "{integer} vs {real}"
            );
        }
    }
}

pub(super) fn record_bulk_plan(conn: &Connection) {
    for (label, sql) in [("bulk_members", MEMBERS), ("bulk_predictions", PREDICTIONS)] {
        let plan: Vec<(i64, i64, String)> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(params!["[1,2]", "[]"], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(3)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for (node, parent, detail) in &plan {
            println!("split_query_plan {label}: {detail} node={node} parent={parent}");
        }
        assert!(
            plan.iter()
                .any(|(_, _, detail)| detail.contains("(thread_id=?)"))
        );
        assert!(
            !plan
                .iter()
                .any(|(_, _, detail)| detail.contains("split_id=?")
                    || detail.contains("TEMP B-TREE")
                    || detail == "SCAN m"
                    || detail == "SCAN p")
        );
    }
    let sql = format!(
        "WITH eligible AS MATERIALIZED (SELECT t.id FROM threads t WHERE {} AND {})
        SELECT (SELECT count(*) FROM eligible),
          (SELECT count(*) FROM split_memberships WHERE thread_id IN (SELECT id FROM eligible)),
          (SELECT count(*) FROM split_predictions WHERE thread_id IN (SELECT id FROM eligible))",
        inbox_scope_sql(),
        consented_sql()
    );
    let (threads, members, predictions): (i64, i64, i64) = conn
        .query_row(&sql, [ids_json(&[1, 2])], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    println!(
        "split_query_bulk_scope consented_threads={threads} membership_range_rows={members} prediction_range_rows={predictions} diagnostic_outside_timing=true"
    );
}

#[test]
fn split_query_bulk_every_provenance_field_and_missing_prediction_matches_sql() {
    let (conn, config) = populated();
    let split = config.definitions[0].id;
    for mutation in [
        "UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=1",
        "UPDATE split_thread_state SET input_hash=NULL WHERE thread_id=1",
        "UPDATE split_memberships SET input_hash=NULL WHERE thread_id=1",
        "UPDATE split_memberships SET definition_hash='stale' WHERE thread_id=1",
        "UPDATE split_predictions SET input_hash='stale' WHERE thread_id=1",
        "UPDATE split_predictions SET question_hash='stale' WHERE thread_id=1",
        "UPDATE split_predictions SET probability=0.8 WHERE thread_id=1",
        "UPDATE split_memberships SET probability=NULL WHERE thread_id=1",
        "DELETE FROM split_predictions WHERE thread_id=1",
    ] {
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute_batch(mutation).unwrap();
        parity(&tx);
        assert_eq!(
            candidate_counts(&tx, &[1, 2]).unwrap().splits[&split],
            Some(2),
            "{mutation}"
        );
        tx.rollback().unwrap();
    }
    parity(&conn);
}

#[test]
fn split_query_bulk_counts_exclude_stale_account_grants() {
    let (conn, config) = populated();
    for update in [
        "UPDATE split_accounts SET consent_version=2 WHERE account_id=1",
        "UPDATE split_accounts SET payload_version=2 WHERE account_id=1",
        "UPDATE split_accounts SET approved_at=0 WHERE account_id=1",
    ] {
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute(update, []).unwrap();
        parity(&tx);
        let result = candidate_counts(&tx, &[1, 2]).unwrap();
        assert_eq!(result.splits[&config.definitions[0].id], Some(1));
        assert_eq!(result.unsorted, Some(2));
        tx.rollback().unwrap();
    }
}

#[test]
fn split_query_bulk_manual_winners_bypass_only_semantic_provenance() {
    let (conn, _) = populated();
    for source in ["conversation", "sender", "domain"] {
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("UPDATE split_memberships SET source=?1", [source])
            .unwrap();
        tx.execute_batch(
            "UPDATE split_thread_state SET dirty_revision=2,completeness='partial',input_hash=NULL;
             UPDATE split_predictions SET input_hash=CAST(X'FF' AS TEXT),question_hash=X'FF'",
        )
        .unwrap();
        parity(&tx);
        assert_eq!(candidate_counts(&tx, &[1, 2]).unwrap().unsorted, Some(0));
        tx.execute(
            "UPDATE split_memberships SET definition_hash='stale' WHERE thread_id=1",
            [],
        )
        .unwrap();
        parity(&tx);
        assert_eq!(candidate_counts(&tx, &[1, 2]).unwrap().unsorted, Some(1));
        tx.execute("UPDATE split_memberships SET source='filter'", [])
            .unwrap();
        parity(&tx);
        assert_eq!(candidate_counts(&tx, &[1, 2]).unwrap().unsorted, Some(3));
        tx.rollback().unwrap();
    }
}

#[test]
fn split_query_bulk_dynamic_values_nulls_and_probability_equality_match_sql() {
    let (conn, _) = populated();
    conn.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    for mutation in [
        "UPDATE split_thread_state SET input_hash=X'0102'; UPDATE split_memberships SET input_hash=X'0102'; UPDATE split_predictions SET input_hash=X'0102'",
        "UPDATE split_thread_state SET input_hash=CAST(X'FF' AS TEXT); UPDATE split_memberships SET input_hash=CAST(X'FF' AS TEXT); UPDATE split_predictions SET input_hash=CAST(X'FF' AS TEXT)",
        "UPDATE split_definitions SET definition_hash=X'FF',question_hash=X'FE'; UPDATE split_memberships SET definition_hash=X'FF'; UPDATE split_predictions SET question_hash=X'FE'",
        "UPDATE split_memberships SET probability=0.5; UPDATE split_predictions SET probability=0.5",
        "UPDATE split_memberships SET probability=X'FF'; UPDATE split_predictions SET probability=X'FF'",
        "UPDATE split_memberships SET probability='bad'; UPDATE split_predictions SET probability='bad'",
        "UPDATE split_memberships SET probability=0; UPDATE split_predictions SET probability=0.0",
        "UPDATE split_memberships SET probability=1; UPDATE split_predictions SET probability=0.9999999999999999",
        "UPDATE split_thread_state SET prepared_revision='bad',dirty_revision='bad'",
        "UPDATE split_thread_state SET completeness=X'636F6D706C657465'",
        "UPDATE split_memberships SET kind='excluded'; UPDATE split_predictions SET input_hash=CAST(X'FF' AS TEXT)",
    ] {
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute_batch(mutation).unwrap();
        parity(&tx);
        tx.rollback().unwrap();
    }
}

fn alias(conn: &Connection, original: SplitId, raw: &str, threads: i64) {
    conn.execute(
        "INSERT INTO split_definitions SELECT ?1,name,question,filter,definition_hash,question_hash,
         position,enabled,hide_empty,remove_from_unsorted
         FROM split_definitions WHERE id=?2", params![raw, original.to_string()],
    ).unwrap();
    conn.execute(
        "INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,probability,removal_safe)
         SELECT thread_id,?1,definition_hash,input_hash,
         kind,'conversation',probability,removal_safe FROM split_memberships
         WHERE split_id=?2 AND thread_id<=?3",
        params![raw, original.to_string(), threads],
    )
    .unwrap();
}

#[test]
fn split_query_bulk_raw_uuid_alias_groups_keep_output_overwrite_semantics() {
    let canonical = "abcdefab-cdef-4abc-8def-abcdefabcdef";
    let parsed: SplitId = canonical.parse().unwrap();
    for reverse in [false, true] {
        let (conn, config) = populated();
        let mut spellings = [
            (canonical.to_uppercase(), 1),
            (canonical.replace('-', ""), 2),
        ];
        if reverse {
            spellings.reverse();
        }
        for (raw, total) in &spellings {
            alias(&conn, config.definitions[0].id, raw, *total);
        }
        // This last raw definition initializes zero, but emits no positive SQL group.
        alias(&conn, config.definitions[0].id, canonical, 0);
        parity(&conn);
        let expected = if reverse { 1 } else { 2 };
        assert_eq!(
            counts(&conn, &[1, 2]).unwrap().splits[&parsed],
            Some(expected)
        );
        conn.execute(
            "UPDATE split_memberships SET source='model' WHERE split_id=?1",
            [canonical.to_uppercase()],
        )
        .unwrap();
        parity(&conn); // The other raw spelling cannot supply this spelling's missing prediction.
        assert_eq!(
            candidate_counts(&conn, &[1, 2]).unwrap().splits[&parsed],
            Some(2)
        );
    }
}

#[test]
fn split_query_bulk_inbox_consent_overlap_and_held_changes_match_sql() {
    let (conn, _) = populated();
    conn.execute_batch(
        "INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES(3,1,'other-inbox','Other','inbox');
         INSERT INTO message_folders SELECT id,3 FROM messages WHERE account_id=1;
         DELETE FROM split_accounts WHERE account_id=2",
    ).unwrap();
    parity(&conn);
    assert_eq!(candidate_counts(&conn, &[1, 2]).unwrap().unsorted, Some(1));
    conn.execute_batch(
        "INSERT INTO outbox(id,account_id,kind,payload,client_token) VALUES(1,1,'move','{}','bulk-held');
         INSERT INTO snoozes(account_id,thread_remote,until,archive_row,created_at)
         VALUES(1,'same-remote',100,1,1)",
    ).unwrap();
    parity(&conn);
    conn.execute("UPDATE outbox SET state='failed'", [])
        .unwrap();
    parity(&conn);
    conn.execute("UPDATE folders SET kind='archive' WHERE account_id=1", [])
        .unwrap();
    parity(&conn);
    conn.execute("UPDATE folders SET kind='inbox' WHERE account_id=1", [])
        .unwrap();
    conn.execute("UPDATE split_memberships SET removal_safe=0", [])
        .unwrap();
    parity(&conn);
    assert_eq!(candidate_counts(&conn, &[1, 2]).unwrap().unsorted, Some(3));
}

#[test]
fn split_query_bulk_header_errors_disabled_unknown_and_irrelevant_rows_match_sql() {
    let (conn, config) = populated();
    conn.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON")
        .unwrap();
    for mutation in [
        "UPDATE split_runtime SET enabled=0",
        "UPDATE split_runtime SET enabled=2",
        "UPDATE split_runtime SET ready=0",
        "UPDATE split_runtime SET ready=2",
        "DELETE FROM split_runtime",
        "UPDATE split_runtime SET enabled=0,generation=X'FF'",
        "UPDATE split_runtime SET config_revision='invalid'",
        "UPDATE split_runtime SET generation=X'FF'",
        "UPDATE split_definitions SET id='invalid',enabled=0 WHERE position=0",
        "UPDATE split_definitions SET enabled=0,definition_hash=CAST(X'FF' AS TEXT)",
        "DELETE FROM split_thread_state WHERE thread_id=1",
    ] {
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute_batch(mutation).unwrap();
        parity(&tx);
        tx.rollback().unwrap();
    }
    // Corrupt one definition's keys, leaving the other key in each thread distinct.
    let tx = conn.unchecked_transaction().unwrap();
    let split = config.definitions[0].id;
    for table in ["split_memberships", "split_predictions"] {
        let changed = tx
            .execute(
                &format!("UPDATE {table} SET split_id=X'FF' WHERE split_id=?1"),
                [split.to_string()],
            )
            .unwrap();
        assert_eq!(changed, 3, "all selected definition rows must be malformed");
    }
    parity(&tx);
    assert_eq!(counts(&tx, &[1, 2]).unwrap().splits[&split], Some(0));
    tx.rollback().unwrap();
}

#[test]
fn split_query_bulk_inactive_missing_schema_keeps_genuine_storage_errors() {
    for inactive in [
        "UPDATE split_runtime SET enabled=0",
        "UPDATE split_runtime SET ready=0",
        "DELETE FROM split_runtime",
    ] {
        for damage in [
            "DROP TABLE split_predictions",
            "DROP TABLE split_memberships",
            "DROP TABLE split_thread_state",
            "ALTER TABLE split_predictions RENAME COLUMN question_hash TO missing_hash",
        ] {
            let (conn, _) = populated();
            conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
            parity(&conn); // Populate the existing production statement cache before schema loss.
            let tx = conn.unchecked_transaction().unwrap();
            tx.execute_batch(inactive).unwrap();
            tx.execute_batch(damage).unwrap();
            let expected = counts(&tx, &[1, 2]);
            assert!(matches!(expected, Err(SplitStoreError::Storage(_))));
            assert_eq!(
                candidate_counts(&tx, &[1, 2]),
                expected,
                "{inactive}; {damage}"
            );
            tx.rollback().unwrap();
            parity(&conn);
        }
    }
}

fn committed_change(writer: &Connection, change: &str) {
    writer.execute_batch("BEGIN").unwrap();
    match change {
        "thread_aba" => {
            writer
                .execute("DELETE FROM threads WHERE id=1", [])
                .unwrap();
            seed(writer, 1, 1);
        }
        "account_aba" => {
            writer
                .execute("DELETE FROM accounts WHERE id=1", [])
                .unwrap();
            seed(writer, 1, 1);
        }
        _ => {
            writer.execute_batch(change).unwrap();
        }
    }
    writer.execute_batch("COMMIT").unwrap();
}

#[test]
fn split_query_bulk_wal_phase_gates_preserve_one_epoch_and_outer_transactions() {
    for phase in [
        BulkPhase::Header,
        BulkPhase::Eligibility,
        BulkPhase::State,
        BulkPhase::Membership,
    ] {
        for outer in [false, true] {
            for change in [
                "UPDATE split_runtime SET ready=0",
                "UPDATE split_definitions SET enabled=0",
                "thread_aba",
                "account_aba",
            ] {
                wal_case(phase, outer, change);
            }
        }
    }
}

fn wal_case(phase: BulkPhase, outer: bool, change: &str) {
    let (dir, mut writer, config) = crate::store::splits::test_support::persisted_fixture();
    include(&writer, 1, config.definitions[0].id);
    project(&mut writer, &[1, 2]);
    let reader = Store::open_reader(&dir.path().join("db")).unwrap();
    let old = counts(&reader.conn, &[1, 2]).unwrap();
    if outer {
        reader.conn.execute_batch("BEGIN").unwrap();
    }
    let mut changed = false;
    let (actual, _) = bulk_counts_with_phase(&reader.conn, &[1, 2], |current| {
        if current == phase {
            committed_change(&writer, change);
            changed = true;
        }
        Ok(())
    })
    .unwrap();
    assert!(changed);
    assert_eq!(actual, old, "{phase:?} outer={outer} change={change}");
    assert_eq!(reader.conn.is_autocommit(), !outer);
    if outer {
        assert_eq!(counts(&reader.conn, &[1, 2]).unwrap(), old);
        reader.conn.execute_batch("COMMIT").unwrap();
    }
    let new = counts(&reader.conn, &[1, 2]).unwrap();
    assert_ne!(new, old);
    assert_eq!(candidate_counts(&reader.conn, &[1, 2]).unwrap(), new);
}

#[test]
fn split_query_bulk_outer_write_rollback_keeps_no_transient_cache() {
    let (conn, _) = populated();
    let old = counts(&conn, &[1, 2]).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    tx.execute("DELETE FROM split_accounts", []).unwrap();
    parity(&tx);
    assert!(!tx.is_autocommit());
    tx.rollback().unwrap();
    assert_eq!(candidate_counts(&conn, &[1, 2]).unwrap(), old);
}
