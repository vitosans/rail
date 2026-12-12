use super::cases::mutation;
use super::*;
use rusqlite::types::ValueRef;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) const SCOPES: [&[i64]; 7] = [&[1, 2], &[1], &[2], &[], &[1, 1, 99], &[2, 1, 2], &[99]];
pub(super) const COHORTS: [(&str, &str); 6] = [
    ("current", ""),
    (
        "manual",
        "UPDATE split_memberships SET source='conversation'",
    ),
    (
        "stale-prepared",
        "UPDATE split_thread_state SET dirty_revision=2",
    ),
    (
        "stale-input",
        "UPDATE split_memberships SET input_hash='stale'",
    ),
    (
        "mixed",
        "UPDATE split_memberships SET source='conversation' WHERE thread_id=1; UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=2",
    ),
    ("empty", "DELETE FROM threads"),
];

pub(super) struct Pair {
    pub stores: [Store; 2],
    pub paths: [PathBuf; 2],
    pub config: SplitSnapshot,
    _dir: tempfile::TempDir,
}

impl Pair {
    /// The writer probes compare the two canonical queries. A legacy unique index keeps
    /// both arms on that path, while the actual writer still receives its usual grant.
    pub fn for_mail_writes() -> Self {
        let mut pair = Self::new(false);
        pair.both("CREATE UNIQUE INDEX legacy_thread_key ON threads(account_id,remote_id)");
        for store in &mut pair.stores {
            store
                .split_write(
                    &SplitWrite::Reconcile {
                        snapshot: Box::new(pair.config.clone()),
                    },
                    0,
                )
                .unwrap();
            let tx = store.conn.transaction().unwrap();
            tx.execute_batch(
                "UPDATE split_thread_state SET dirty_revision=1,prepared_revision=1,
                input_hash='input-current',completeness='complete'; DELETE FROM split_jobs",
            )
            .unwrap();
            for id in 1..=3 {
                for definition in &pair.config.definitions {
                    prediction(&tx, id, definition.id);
                }
            }
            reproject(&tx, &[1, 2, 3]).unwrap();
            tx.commit().unwrap();
        }
        pair
    }

    pub async fn resume_writer(&self, writer: &crate::sync::WriterHandle) {
        use crate::store::splits::SplitWriteOutcome;
        let result = writer
            .split_at(
                SplitWrite::StartReconcile {
                    snapshot: Box::new(self.config.clone()),
                },
                0,
            )
            .await
            .unwrap();
        let SplitWriteOutcome::Reconcile(progress) = result else {
            panic!("expected writer reconciliation");
        };
        assert!(progress.ready_to_finish);
        let result = writer
            .split_at(
                SplitWrite::FinishReconcile {
                    token: progress.token,
                },
                0,
            )
            .await
            .unwrap();
        assert!(matches!(result, SplitWriteOutcome::Finished(Some(state)) if state.ready));
    }

    pub fn new(bulk: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("image.sqlite");
        let config = image_store(&image, bulk);
        let paths = [
            dir.path().join("baseline.sqlite"),
            dir.path().join("candidate.sqlite"),
        ];
        for path in &paths {
            std::fs::copy(&image, path).unwrap();
        }
        assert_eq!(
            std::fs::read(&paths[0]).unwrap(),
            std::fs::read(&paths[1]).unwrap()
        );
        let stores = [
            Store::open(&paths[0]).unwrap(),
            Store::open(&paths[1]).unwrap(),
        ];
        Self {
            stores,
            paths,
            config,
            _dir: dir,
        }
    }

    pub fn both(&self, sql: &str) {
        for store in &self.stores {
            store.conn.execute_batch(sql).unwrap();
        }
    }

    pub fn compare(&self, id: &str, expected: impl Fn(&[i64]) -> Result<SplitCounts>) -> usize {
        for (scope, accounts) in SCOPES.into_iter().enumerate() {
            let before = self.stores.each_ref().map(|s| signature(&s.conn));
            let baseline = counts(&self.stores[0].conn, accounts);
            let candidate = candidate_counts(&self.stores[1].conn, accounts);
            assert!(candidate == baseline, "{id} scope {scope}: results differ");
            assert!(
                candidate == expected(accounts),
                "{id} scope {scope}: oracle mismatch"
            );
            assert_eq!(self.stores.each_ref().map(|s| signature(&s.conn)), before);
        }
        println!("prediction_probe_case id={id} scopes=7 comparisons=7 readonly=true");
        SCOPES.len()
    }

    pub fn lists(&self, id: &str) -> usize {
        self.compare(id, |accounts| list_oracle(&self.stores[0].conn, accounts))
    }
}

fn image_store(path: &Path, bulk: bool) -> SplitSnapshot {
    let mut store = Store::open(path).unwrap();
    store.install_split_schema_for_test().unwrap();
    let mut conn = store.into_connection();
    let config = seed_initial(&conn);
    if bulk {
        seed_large(&mut conn, &config);
    } else {
        for thread in 1..=3 {
            for definition in &config.definitions {
                prediction(&conn, thread, definition.id);
            }
        }
        let tx = conn.transaction().unwrap();
        reproject(&tx, &[1, 2, 3]).unwrap();
        tx.commit().unwrap();
    }
    let checkpoint: (i64, i64, i64) = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(checkpoint, (0, 0, 0));
    conn.close().unwrap();
    let wal = PathBuf::from(format!("{}-wal", path.display()));
    assert!(!wal.exists() || std::fs::metadata(wal).unwrap().len() == 0);
    config
}

pub(super) fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn expected(
    config: &SplitSnapshot,
    accounts: &[i64],
    visible: u8,
    removed: u8,
    ready: bool,
) -> Result<SplitCounts> {
    let scope = [1, 2, 1].iter().enumerate().fold(0_u8, |mask, (i, a)| {
        if accounts.contains(a) {
            mask | (1 << i)
        } else {
            mask
        }
    });
    Ok(SplitCounts {
        unsorted: Some(u64::from(
            scope.count_ones() - (scope & removed).count_ones(),
        )),
        splits: config
            .definitions
            .iter()
            .map(|d| {
                (
                    d.id,
                    ready.then_some(u64::from((scope & visible).count_ones())),
                )
            })
            .collect(),
    })
}

pub(super) fn list_oracle(conn: &Connection, accounts: &[i64]) -> Result<SplitCounts> {
    let ready = match runtime(conn) {
        Ok(state) => state.ready,
        Err(SplitStoreError::NotReady) => false,
        Err(error) => return Err(error),
    };
    let raw: Vec<String> = conn
        .prepare("SELECT id FROM split_definitions ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut splits = BTreeMap::new();
    for id in raw {
        let id = id.parse().map_err(|_| SplitStoreError::InvalidInput)?;
        splits.insert(
            id,
            if ready {
                Some(set(conn, accounts, Some(id))?.len() as u64)
            } else {
                None
            },
        );
    }
    Ok(SplitCounts {
        unsorted: Some(set(conn, accounts, None)?.len() as u64),
        splits,
    })
}

pub(super) fn set(
    conn: &Connection,
    accounts: &[i64],
    split: Option<SplitId>,
) -> Result<BTreeSet<i64>> {
    let (predicate, values) = scope_predicate(accounts, split);
    let sql = format!("SELECT t.id FROM threads t WHERE {predicate}");
    Ok(conn
        .prepare(&sql)?
        .query_map(rusqlite::params_from_iter(values), |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Signature {
    autocommit: bool,
    total_changes: u64,
    schema_version: i64,
    schema: Vec<(String, String, String)>,
    rows: Vec<(String, usize, String)>,
    pages: (i64, i64),
}

pub(super) fn signature(conn: &Connection) -> Signature {
    Signature {
        autocommit: conn.is_autocommit(),
        total_changes: conn.total_changes(),
        schema_version: conn
            .pragma_query_value(None, "schema_version", |row| row.get(0))
            .unwrap(),
        schema: conn
            .prepare("SELECT type,name,tbl_name FROM sqlite_schema ORDER BY type,name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap(),
        rows: all_rows(conn),
        pages: (
            conn.query_row("PRAGMA page_count", [], |r| r.get(0))
                .unwrap(),
            conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))
                .unwrap(),
        ),
    }
}

fn all_rows(conn: &Connection) -> Vec<(String, usize, String)> {
    let tables: Vec<(String, bool)> = conn
        .prepare(
            "SELECT name,wr FROM pragma_table_list WHERE schema='main' AND type<>'view'
         AND name<>'sqlite_schema' ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    tables
        .into_iter()
        .map(|(name, without_rowid)| {
            let columns = if without_rowid { "*" } else { "rowid,*" };
            let escaped = name.replace('"', "\"\"");
            let mut statement = conn
                .prepare(&format!("SELECT {columns} FROM \"{escaped}\""))
                .unwrap();
            let width = statement.column_count();
            let mut rows = statement
                .query_map([], |row| {
                    let fields = (0..width)
                        .map(|i| Ok(value(row.get_ref(i)?)))
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(hash(serde_json::to_string(&fields).unwrap().as_bytes()))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            rows.sort();
            let digest = hash(rows.join("\n").as_bytes());
            (name, rows.len(), digest)
        })
        .collect()
}

impl Signature {
    pub fn assert_same_contents(&self, other: &Self) {
        assert_eq!(self.schema, other.schema);
        assert_eq!(self.rows, other.rows);
        assert_eq!(self.pages, other.pages);
    }
}

pub(super) fn value(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => "N".into(),
        ValueRef::Integer(v) => format!("I{v}"),
        ValueRef::Real(v) => format!("R{:016x}", v.to_bits()),
        ValueRef::Text(v) => format!("T{v:?}"),
        ValueRef::Blob(v) => format!("B{v:?}"),
    }
}

pub(super) fn population(conn: &Connection) -> (i64, i64, i64, i64, i64) {
    conn.query_row(
        "SELECT (SELECT count(*) FROM threads),(SELECT count(*) FROM split_definitions),
         (SELECT count(*) FROM split_memberships),(SELECT count(*) FROM split_predictions),
         (SELECT count(*) FROM split_memberships WHERE kind='included')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )
    .unwrap()
}

fn seed_initial(conn: &Connection) -> SplitSnapshot {
    for (account, thread) in [(1, 1), (2, 2), (1, 3)] {
        seed(conn, account, thread);
    }
    let config = snapshot();
    conn.execute(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,
         daily_request_limit) VALUES(1,?1,'synthetic-dispatch',1,1,2)",
        [config.revision.to_string()],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
        VALUES(1,1,1700000000,1),(2,1,1700000000,1)",
    )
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
         position,enabled,hide_empty,remove_from_unsorted)
         VALUES(?1,?2,?3,'',?4,?5,?6,1,0,1)",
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
             position,enabled,hide_empty,remove_from_unsorted)
             VALUES(?1,'Synthetic','Synthetic question','',?2,?3,?4,1,0,1)",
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
         probability,computed_at)
         SELECT s.thread_id,d.id,s.input_hash,d.question_hash,
           CASE WHEN s.thread_id%4=2 THEN 0.5 ELSE 0.9 END,1
         FROM split_thread_state s CROSS JOIN split_definitions d WHERE s.thread_id%4<>3;
         INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,
           kind,source,probability,removal_safe)
         SELECT s.thread_id,d.id,d.definition_hash,s.input_hash,
           CASE s.thread_id%4 WHEN 3 THEN 'pending' WHEN 2 THEN 'uncertain' ELSE 'included' END,
           CASE WHEN s.thread_id%4=3 THEN 'none' ELSE 'model' END,
           CASE s.thread_id%4 WHEN 3 THEN NULL WHEN 2 THEN 0.5 ELSE 0.9 END,
           s.thread_id%4=1 FROM split_thread_state s CROSS JOIN split_definitions d;",
    )
    .unwrap();
}

pub(super) fn other_writers() -> usize {
    let mut pair = Pair::new(false);
    let mut n = 0;
    for store in &mut pair.stores {
        let start = std::time::Instant::now();
        store
            .outbox_write(
                &crate::store::outbox::OutboxWrite::Enqueue(crate::store::outbox::NewAction {
                    account_id: 1,
                    action: crate::ops::Action::Archive {},
                    threads: vec![1],
                    not_before: 0,
                    client_token: "prediction-probe-archive".into(),
                }),
                40,
            )
            .unwrap();
        println!(
            "prediction_probe_writer path=outbox elapsed_us={}",
            start.elapsed().as_micros()
        );
    }
    n += pair.lists("real-outbox-archive");
    let mut draft_ids = Vec::new();
    for store in &mut pair.stores {
        draft_ids.push(timed_write("draft-insert", || {
            store.draft_upsert(&draft(), 41).unwrap().unwrap()
        }));
    }
    n += pair.lists("real-draft-insert");
    for (store, id) in pair.stores.iter_mut().zip(draft_ids) {
        let mut write = draft();
        write.id = Some(id);
        write.body = "updated synthetic body".into();
        timed_write("draft-update", || store.draft_upsert(&write, 42).unwrap());
        timed_write("draft-delete", || store.draft_delete(id).unwrap());
    }
    n += pair.lists("real-draft-update-delete");
    account_writes(&mut pair);
    n + pair.lists("real-account-writers")
}

fn draft() -> crate::store::drafts::DraftWrite {
    crate::store::drafts::DraftWrite {
        id: None,
        account_id: 1,
        kind: crate::store::drafts::DraftKind::Reply,
        thread_id: Some(1),
        remote_thread_id: Some("same-remote".into()),
        in_reply_to: None,
        references: None,
        to: vec![],
        cc: vec![],
        bcc: vec![],
        subject: "Synthetic".into(),
        body: "Synthetic body".into(),
        attachments: vec![],
        message_id: "prediction-probe@example.test".into(),
        source_remote_id: Some("1".into()),
    }
}

fn account() -> crate::config::AccountConfig {
    crate::config::AccountConfig {
        name: "renamed-account1".into(),
        kind: crate::config::AccountKind::Gmail,
        address: "owner1@example.test".into(),
        color: None,
        label: None,
        client_id: "synthetic".into(),
        client_secret: None,
        tenant: None,
        signature: None,
        from_name: None,
        ai_send: None,
        history_days: None,
        body_cache_days: None,
        calendar: false,
    }
}

pub(super) fn page_checks(pair: &Pair) -> usize {
    use crate::store::view::{PageAt, ThreadKey};
    let key = ThreadKey {
        last_date: 5000,
        thread_id: 5000,
    };
    let before = pair.stores.each_ref().map(|s| signature(&s.conn));
    let mut pages = 0;
    for split in [None, Some(pair.config.definitions[0].id)] {
        for accounts in SCOPES {
            let expected = set(&pair.stores[0].conn, accounts, split).unwrap();
            for at in [
                PageAt::First,
                PageAt::Last,
                PageAt::Older(key),
                PageAt::Newer(key),
                PageAt::From(key),
            ] {
                check_page(pair, split, accounts, at, &expected);
                pages += 1;
            }
        }
    }
    assert_eq!(pages, 70);
    assert_eq!(pair.stores.each_ref().map(|s| signature(&s.conn)), before);
    println!("prediction_probe_pages full_page_results={pages}");
    pages
}

fn check_page(
    pair: &Pair,
    split: Option<SplitId>,
    accounts: &[i64],
    at: crate::store::view::PageAt,
    expected: &BTreeSet<i64>,
) {
    use crate::store::view::{AccountFilter, ListQuery, Scope};
    let query = ListQuery {
        scope: split.map_or_else(
            || Scope::Unsorted {
                accounts: accounts.to_vec(),
            },
            |split_id| Scope::Split {
                accounts: accounts.to_vec(),
                split_id,
            },
        ),
        filter: filter::parse(""),
        saved: None,
        account: AccountFilter::Any,
        utc_offset: 0,
    };
    let baseline = pair.stores[0].thread_page(&query, at).unwrap();
    let candidate = pair.stores[1].thread_page(&query, at).unwrap();
    assert_eq!(candidate, baseline);
    assert_eq!(
        candidate
            .rows
            .iter()
            .map(|r| r.key.thread_id)
            .collect::<Vec<_>>(),
        expected_page(expected, at)
    );
    assert!(candidate.rows.windows(2).all(|w| w[0].key > w[1].key));
}

fn expected_page(set: &BTreeSet<i64>, at: crate::store::view::PageAt) -> Vec<i64> {
    use crate::store::view::{PAGE, PageAt};
    let mut ids: Vec<_> = set
        .iter()
        .copied()
        .filter(|id| match at {
            PageAt::Older(key) => *id < key.thread_id,
            PageAt::Newer(key) => *id > key.thread_id,
            PageAt::From(key) => *id <= key.thread_id,
            _ => true,
        })
        .collect();
    if matches!(at, PageAt::First | PageAt::Older(_) | PageAt::From(_)) {
        ids.reverse();
    }
    ids.truncate(PAGE);
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids
}

fn timed_write<T>(path: &str, write: impl FnOnce() -> T) -> T {
    let start = std::time::Instant::now();
    let result = write();
    println!(
        "prediction_probe_writer path={path} elapsed_us={}",
        start.elapsed().as_micros()
    );
    result
}

fn account_writes(pair: &mut Pair) {
    for store in &mut pair.stores {
        assert_eq!(
            timed_write("account-upsert", || store
                .upsert_account(&account())
                .unwrap()),
            1
        );
        timed_write("account-sync", || {
            store.sync_account_rows(&[account()]).unwrap()
        });
    }
}

const BRANCHES: [(&str, &str, u8, u8); 7] = [
    (
        "partial",
        "UPDATE split_thread_state SET completeness='partial'",
        7,
        0,
    ),
    (
        "unsafe",
        "UPDATE split_memberships SET removal_safe=0",
        7,
        0,
    ),
    (
        "keep-unsorted",
        "UPDATE split_definitions SET remove_from_unsorted=0",
        7,
        0,
    ),
    (
        "pending",
        "UPDATE split_memberships SET kind='pending'",
        0,
        0,
    ),
    (
        "uncertain",
        "UPDATE split_memberships SET kind='uncertain'",
        0,
        0,
    ),
    ("error", "UPDATE split_memberships SET kind='error'", 0, 0),
    (
        "other-source",
        "UPDATE split_memberships SET source='none'",
        0,
        0,
    ),
];

pub(super) fn extra_values() -> usize {
    let mut n = 0;
    for (id, sql, visible, removed) in BRANCHES {
        n += mutation(id, sql, Some((visible, removed, true)), None);
    }
    for sql in [
        "UPDATE split_definitions SET id=X'FF' WHERE position=0",
        "UPDATE split_definitions SET id=CAST(X'FF' AS TEXT) WHERE position=0",
    ] {
        n += mutation(
            "non-text-or-invalid-utf8-id",
            sql,
            None,
            Some(SplitStoreError::Storage(ErrorClass::Permanent)),
        );
    }
    let pair = Pair::new(false);
    pair.both(
        "PRAGMA foreign_keys=OFF; UPDATE split_memberships SET split_id=X'FF'
        WHERE split_id=(SELECT id FROM split_definitions WHERE position=0);
        UPDATE split_predictions SET split_id=X'FF'
        WHERE split_id=(SELECT id FROM split_definitions WHERE position=0)",
    );
    n + pair.compare("raw-blob-child-keys", |a| {
        let mut result = expected(&pair.config, a, 7, 7, true)?;
        result.splits.insert(pair.config.definitions[0].id, Some(0));
        Ok(result)
    })
}

pub(super) fn held_cases() -> usize {
    let pair = Pair::new(false);
    pair.both(
        "INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,internal_date)
        VALUES(4,1,1,'archived-sibling','[]',1700000000000);
        INSERT INTO snoozes(id,account_id,thread_remote,until,archive_row,created_at)
        VALUES(1,1,'same-remote',100,NULL,1);
        INSERT INTO snooze_messages(snooze_id,message_remote) VALUES(1,'archived-sibling')",
    );
    let mut n = held_check(&pair, "settled-recorded-archived-sibling", true);
    pair.both("INSERT INTO message_folders(message_id,folder_id) VALUES(4,1)");
    n += held_check(&pair, "recorded-sibling-returned-to-inbox", false);
    let pair = Pair::new(false);
    pair.both(
        "INSERT INTO outbox(id,account_id,kind,payload,client_token)
        VALUES(1,2,'move','{}','prediction-probe-cross-account');
        INSERT INTO snoozes(id,account_id,thread_remote,until,archive_row,created_at)
        VALUES(1,1,'same-remote',100,1,1)",
    );
    n += held_check(&pair, "cross-account-outbox-pending", true);
    pair.both("UPDATE outbox SET state='failed' WHERE id=1");
    n += held_check(&pair, "cross-account-outbox-failed", false);
    pair.both("UPDATE outbox SET state='pending' WHERE id=1");
    n + held_check(&pair, "cross-account-outbox-pending-again", true)
}

fn held_check(pair: &Pair, label: &str, held: bool) -> usize {
    pair.compare(label, |accounts| {
        let mask = if held { 6 } else { 7 };
        let mut result = expected(&pair.config, accounts, mask, mask, true)?;
        // Every eligible Inbox thread is removed; the held thread is not in Inbox's universe.
        result.unsorted = Some(0);
        Ok(result)
    })
}
