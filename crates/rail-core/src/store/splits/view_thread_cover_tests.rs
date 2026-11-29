//! Disposable admission fixture for the exact thread-first two-index candidate.
//! This module never changes production SQL and contains no timing acceptance test.

use super::*;
use crate::store::splits::{DirtyReason, SplitWrite};
use crate::store::view::{AccountFilter, ListQuery, PageAt, Scope, ThreadKey};
use rusqlite::types::ValueRef;
use std::path::PathBuf;

#[path = "view_thread_cover_cases.rs"]
mod cases;
use cases::*;

const CANDIDATE_DDL: &str = "CREATE INDEX split_counts_memberships_thread_cover
ON split_memberships(thread_id, split_id, definition_hash, input_hash, source, probability, removal_safe)
WHERE kind='included';
CREATE INDEX split_counts_predictions_thread_cover
ON split_predictions(thread_id, split_id, input_hash, question_hash, requested_model, returned_model, probability);";
const INDEX_NAMES: [&str; 2] = [
    "split_counts_memberships_thread_cover",
    "split_counts_predictions_thread_cover",
];
const ACCOUNTS: [&[i64]; 5] = [&[1, 2], &[1], &[2], &[], &[1, 1, 99]];

struct Pair {
    off: Store,
    on: Store,
    config: SplitSnapshot,
    paths: [PathBuf; 2],
    _dir: tempfile::TempDir,
}

impl Pair {
    fn new(bulk: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("image.sqlite");
        let mut store = Store::open(&image).unwrap();
        store.install_split_schema_for_test().unwrap();
        let mut source = store.into_connection();
        let config = seed_initial(&source);
        if bulk {
            seed_large(&mut source, &config);
        } else {
            for thread in 1..=3 {
                for definition in &config.definitions {
                    prediction(&source, thread, definition.id);
                }
            }
            let tx = source.transaction().unwrap();
            reproject(&tx, &[1, 2, 3]).unwrap();
            tx.commit().unwrap();
        }
        checkpoint_seed(source, &image);
        let paths = [dir.path().join("off.sqlite"), dir.path().join("on.sqlite")];
        for path in &paths {
            std::fs::copy(&image, path).unwrap();
        }
        assert_eq!(
            std::fs::read(&paths[0]).unwrap(),
            std::fs::read(&paths[1]).unwrap()
        );
        let off = Store::open(&paths[0]).unwrap();
        let on = Store::open(&paths[1]).unwrap();
        assert_eq!(source_rows(&off.conn), source_rows(&on.conn));
        let prior_schema = source_schema(&off.conn);
        on.conn.execute_batch(CANDIDATE_DDL).unwrap();
        assert_eq!(source_schema(&on.conn), prior_schema);
        assert_eq!(source_rows(&off.conn), source_rows(&on.conn));
        Self {
            off,
            on,
            config,
            paths,
            _dir: dir,
        }
    }

    fn both(&self, sql: &str) {
        self.off.conn.execute_batch(sql).unwrap();
        self.on.conn.execute_batch(sql).unwrap();
    }

    fn parity(&self, case: &str) {
        for (scope, accounts) in ACCOUNTS.into_iter().enumerate() {
            let before = [
                read_signature(&self.off.conn),
                read_signature(&self.on.conn),
            ];
            assert!(
                counts(&self.on.conn, accounts) == counts(&self.off.conn, accounts),
                "{case} scope {scope}: results differ"
            );
            assert_eq!(
                [
                    read_signature(&self.off.conn),
                    read_signature(&self.on.conn)
                ],
                before,
                "{case}: count read changed transaction, data or schema"
            );
        }
        println!("thread_cover_case id={case} account_scopes=5 result=pass");
    }
}

fn read_signature(conn: &Connection) -> (bool, i64, i64) {
    (
        conn.is_autocommit(),
        conn.query_row("SELECT total_changes()", [], |r| r.get(0))
            .unwrap(),
        conn.query_row("PRAGMA schema_version", [], |r| r.get(0))
            .unwrap(),
    )
}

fn source_schema(conn: &Connection) -> Vec<(String, String, Option<String>)> {
    conn.prepare(
        "SELECT type,name,sql FROM sqlite_schema
         WHERE name NOT IN ('split_counts_memberships_thread_cover',
                            'split_counts_predictions_thread_cover')
         ORDER BY type,name",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn source_rows(conn: &Connection) -> Vec<(String, Vec<Vec<String>>)> {
    let names: Vec<String> = conn
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type='table'
         AND (name LIKE 'split_%' OR name IN
         ('accounts','folders','threads','messages','message_folders','outbox','snoozes'))
         ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    names
        .into_iter()
        .map(|name| {
            let escaped = name.replace('"', "\"\"");
            let mut statement = conn
                .prepare(&format!("SELECT rowid,* FROM \"{escaped}\" ORDER BY rowid"))
                .unwrap();
            let columns = statement.column_count();
            let rows = statement
                .query_map([], |row| {
                    (0..columns)
                        .map(|i| {
                            Ok(match row.get_ref(i)? {
                                ValueRef::Null => "N".to_owned(),
                                ValueRef::Integer(value) => format!("I{value}"),
                                ValueRef::Real(value) => format!("R{:016x}", value.to_bits()),
                                ValueRef::Text(value) => format!("T{value:?}"),
                                ValueRef::Blob(value) => format!("B{value:?}"),
                            })
                        })
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            (name, rows)
        })
        .collect()
}

fn plan(conn: &Connection) -> Vec<String> {
    conn.prepare(&format!("EXPLAIN QUERY PLAN {}", counts_sql()))
        .unwrap()
        .query_map([ids_json(&[1, 2])], |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn mechanism(pair: &Pair) {
    record_runtime(pair);
    let baseline = plan(&pair.off.conn);
    let candidate = plan(&pair.on.conn);
    println!("thread_cover_plan arm=off details={baseline:?}");
    println!("thread_cover_plan arm=on details={candidate:?}");
    for name in INDEX_NAMES {
        assert!(
            !baseline.iter().any(|detail| detail.contains(name)),
            "index-off negative control"
        );
    }
    assert!(
        candidate.iter().any(|detail| detail
            .contains("USING COVERING INDEX split_counts_memberships_thread_cover")
            && detail.contains("(thread_id=?)")),
        "STOP: membership covering mechanism absent"
    );
    assert!(
        candidate.iter().any(|detail| detail
            .contains("USING COVERING INDEX split_counts_predictions_thread_cover")
            && detail.contains("(thread_id=? AND split_id=?)")),
        "STOP: prediction covering mechanism absent"
    );
    let population: (i64, i64, i64, i64, i64) = pair
        .on
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM threads),(SELECT count(*) FROM split_definitions),
         (SELECT count(*) FROM split_memberships),(SELECT count(*) FROM split_predictions),
         (SELECT count(*) FROM split_memberships WHERE kind='included')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(population, (10_000, 20, 200_000, 150_000, 100_000));
    pair.parity("A00");
}

fn seed_initial(conn: &Connection) -> SplitSnapshot {
    for (account, thread) in [(1, 1), (2, 2), (1, 3)] {
        seed(conn, account, thread);
    }
    let config = snapshot();
    conn.execute(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,model,
         daily_request_limit) VALUES(1,?1,'synthetic-dispatch',1,1,?2,2)",
        params![config.revision.to_string(), config.model],
    )
    .unwrap();
    conn.execute_batch("INSERT INTO split_accounts(account_id) VALUES(1),(2)")
        .unwrap();
    for (position, definition) in config.definitions.iter().enumerate() {
        seed_definition(conn, definition, position);
    }
    for id in 1..=3 {
        conn.execute(
            "INSERT INTO split_thread_state(thread_id,incarnation,anchor_sender,anchor_domain,
             dirty_revision,prepared_revision,input_hash,completeness)
             VALUES(?1,?2,'sender@example.test','example.test',1,1,'input-current','complete')",
            params![id, uuid::Uuid::new_v4().to_string()],
        )
        .unwrap();
    }
    config
}

fn seed_definition(conn: &Connection, definition: &SplitDefinition, position: usize) {
    conn.execute(
        "INSERT INTO split_definitions(id,name,question,filter,definition_hash,question_hash,
         position,enabled,hide_empty,remove_from_unsorted,lower_threshold,upper_threshold)
         VALUES(?1,?2,?3,'',?4,?5,?6,1,0,1,0.3,0.7)",
        params![
            definition.id.to_string(),
            definition.name,
            definition.question,
            format!("definition-{position}"),
            format!("question-{position}"),
            position as i64
        ],
    )
    .unwrap();
}

fn seed_large(conn: &mut Connection, config: &SplitSnapshot) {
    let tx = conn.transaction().unwrap();
    for position in config.definitions.len()..20 {
        tx.execute(
            "INSERT INTO split_definitions(id,name,question,filter,definition_hash,question_hash,
             position,enabled,hide_empty,remove_from_unsorted,lower_threshold,upper_threshold)
             VALUES(?1,'Synthetic','Synthetic question','',?2,?3,?4,1,0,1,0.3,0.7)",
            params![
                SplitId::new().to_string(),
                format!("definition-{position}"),
                format!("question-{position}"),
                position as i64
            ],
        )
        .unwrap();
    }
    seed_bulk_mail(&tx);
    seed_bulk_projection(&tx);
    tx.commit().unwrap();
}

fn seed_bulk_mail(conn: &Connection) {
    conn.execute_batch(
        "WITH RECURSIVE ids(id) AS (VALUES(4) UNION ALL SELECT id+1 FROM ids WHERE id<10000)
         INSERT INTO threads(id,account_id,remote_id,last_date)
         SELECT id,1+id%2,printf('synthetic-thread-%d',id),id FROM ids;
         INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,internal_date)
         SELECT id,account_id,id,printf('synthetic-message-%d',id),
           '[{\"address\":\"sender@example.test\"}]',1700000000000 FROM threads WHERE id>3;
         INSERT INTO message_folders(message_id,folder_id)
         SELECT id,account_id FROM messages WHERE id>3;
         INSERT INTO split_thread_state(thread_id,incarnation,dirty_revision,prepared_revision,
           input_hash,completeness)
         SELECT id,printf('00000000-0000-4000-8000-%012x',id),1,1,'input-current','complete'
           FROM threads WHERE id>3;
         UPDATE threads SET last_date=id;
         UPDATE split_thread_state SET completeness='partial' WHERE thread_id%4=0;",
    )
    .unwrap();
}

fn seed_bulk_projection(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO split_predictions(thread_id,split_id,input_hash,question_hash,
         requested_model,returned_model,probability,computed_at)
         SELECT s.thread_id,d.id,s.input_hash,d.question_hash,'jev-1.14.0','jev-1.14.0',
           CASE WHEN s.thread_id%4=2 THEN 0.5 ELSE 0.9 END,1
         FROM split_thread_state s CROSS JOIN split_definitions d WHERE s.thread_id%4<>3;
         INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,
           kind,source,probability,removal_safe)
         SELECT s.thread_id,d.id,d.definition_hash,s.input_hash,
           CASE s.thread_id%4 WHEN 3 THEN 'pending' WHEN 2 THEN 'uncertain' ELSE 'included' END,
           CASE WHEN s.thread_id%4=3 THEN 'none' ELSE 'jev' END,
           CASE s.thread_id%4 WHEN 3 THEN NULL WHEN 2 THEN 0.5 ELSE 0.9 END,
           s.thread_id%4=1 FROM split_thread_state s CROSS JOIN split_definitions d;",
    )
    .unwrap();
}

#[test]
#[ignore = "one separately released disposable two-index admission; sole runner only"]
fn split_query_thread_cover_admission() {
    let bulk = Pair::new(true);
    mechanism(&bulk);
    page_cases(&bulk);
    mutations("A01", "", &PROVENANCE);
    manual_cases();
    mutations("A03", "PRAGMA ignore_check_constraints=ON", &DYNAMIC);
    alias_cases(None);
    eligibility_cases();
    mutations(
        "A06",
        "PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON",
        &HEADER,
    );
    malformed_raw_keys();
    schema_cases(None);
    transaction_cases();
    wal_cases();
    raw_and_index_cases();
    typed_writer_cases();
    optional_index_cases();
    println!("thread_cover_admission complete=true timing_acceptance=false");
}

fn checkpoint_seed(source: Connection, image: &std::path::Path) {
    let checkpoint: (i64, i64, i64) = source
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(
        checkpoint,
        (0, 0, 0),
        "seed checkpoint must finish before cloning"
    );
    source.close().unwrap();
    let wal = PathBuf::from(format!("{}-wal", image.display()));
    assert!(!wal.exists() || std::fs::metadata(&wal).unwrap().len() == 0);
}

fn record_runtime(pair: &Pair) {
    let (version, source): (String, String) = pair
        .on
        .conn
        .query_row("SELECT sqlite_version(),sqlite_source_id()", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    println!("thread_cover_runtime sqlite_version={version} sqlite_source_id={source}");
    let options: Vec<String> = pair
        .on
        .conn
        .prepare("PRAGMA compile_options")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    println!("thread_cover_runtime compile_options={options:?}");
    for sql in [
        "PRAGMA page_size",
        "PRAGMA cache_size",
        "PRAGMA temp_store",
        "PRAGMA synchronous",
        "PRAGMA journal_mode",
    ] {
        let value: String = pair
            .on
            .conn
            .query_row(sql, [], |r| Ok(format!("{:?}", r.get_ref(0)?)))
            .unwrap();
        println!("thread_cover_pragma sql={sql:?} value={value}");
    }
}
