use super::*;
use fixture::{Pair, SCOPES, expected};

const PROVENANCE: [&str; 11] = [
    "UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=1",
    "UPDATE split_thread_state SET input_hash=NULL WHERE thread_id=1",
    "UPDATE split_memberships SET input_hash=NULL WHERE thread_id=1",
    "UPDATE split_memberships SET definition_hash='stale' WHERE thread_id=1",
    "UPDATE split_predictions SET input_hash='stale' WHERE thread_id=1",
    "UPDATE split_predictions SET question_hash='stale' WHERE thread_id=1",
    "UPDATE split_predictions SET requested_model='stale' WHERE thread_id=1",
    "UPDATE split_predictions SET returned_model='stale' WHERE thread_id=1",
    "UPDATE split_predictions SET probability=0.8 WHERE thread_id=1",
    "UPDATE split_memberships SET probability=NULL WHERE thread_id=1",
    "DELETE FROM split_predictions WHERE thread_id=1",
];
const DYNAMIC: [&str; 11] = [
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
];
const HEADER: [&str; 11] = [
    "UPDATE split_runtime SET enabled=0",
    "UPDATE split_runtime SET enabled=2",
    "UPDATE split_runtime SET ready=0",
    "UPDATE split_runtime SET ready=2",
    "DELETE FROM split_runtime",
    "UPDATE split_runtime SET enabled=0,model=X'FF'",
    "UPDATE split_runtime SET config_revision='invalid'",
    "UPDATE split_runtime SET generation=X'FF'",
    "UPDATE split_definitions SET id='invalid',enabled=0 WHERE position=0",
    "UPDATE split_definitions SET enabled=0,definition_hash=CAST(X'FF' AS TEXT)",
    "DELETE FROM split_thread_state WHERE thread_id=1",
];

pub(super) fn run() {
    let mut comparisons = matrices();
    comparisons += fixture::extra_values();
    comparisons += fixture::held_cases();
    comparisons += fixture::other_writers();
    comparisons += manual();
    comparisons += aliases();
    comparisons += schemas();
    comparisons += eligibility();
    comparisons += transactions();
    comparisons += wal_snapshots();
    comparisons += super::wal::run();
    comparisons += raw_changes();
    comparisons += super::writers::run();
    comparisons += large();
    comparisons += super::s08::run();
    assert!(
        comparisons > 1000,
        "finite contract population unexpectedly shrank"
    );
    println!(
        "prediction_probe_contract comparisons={comparisons} scopes=7 full_result=true independent_oracles=true vm_step=retired"
    );
}

fn matrices() -> usize {
    let mut n = 0;
    for (i, sql) in PROVENANCE.iter().enumerate() {
        n += mutation(&format!("provenance-{i}"), sql, Some((6, 6, true)), None);
    }
    for (i, sql) in DYNAMIC.iter().enumerate() {
        let masks = match i {
            7 | 10 => (0, 0, true),
            9 => (7, 0, true),
            _ => (7, 7, true),
        };
        n += mutation(&format!("dynamic-{i}"), sql, Some(masks), None);
    }
    for (i, sql) in HEADER.iter().enumerate() {
        let (masks, error) = match i {
            0 | 1 | 3 | 9 => (Some((0, 0, true)), None),
            2 | 4 => (Some((0, 0, false)), None),
            5 | 7 => (None, Some(SplitStoreError::Storage(ErrorClass::Permanent))),
            6 | 8 => (None, Some(SplitStoreError::InvalidInput)),
            10 => (Some((6, 6, true)), None),
            _ => unreachable!(),
        };
        n += mutation(&format!("header-{i}"), sql, masks, error);
    }
    n
}

pub(super) fn mutation(
    id: &str,
    sql: &str,
    masks: Option<(u8, u8, bool)>,
    error: Option<SplitStoreError>,
) -> usize {
    let pair = Pair::new(false);
    pair.both("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON; BEGIN");
    pair.both(sql);
    let mut n = pair.compare(id, |a| {
        if let Some(error) = error {
            return Err(error);
        }
        let (visible, removed, ready) = masks.unwrap();
        expected(&pair.config, a, visible, removed, ready)
    });
    pair.both("ROLLBACK");
    n += pair.compare(&format!("{id}-rollback"), |a| {
        expected(&pair.config, a, 7, 7, true)
    });
    n
}

fn manual() -> usize {
    let mut n = 0;
    for source in ["conversation", "sender", "domain"] {
        let pair = Pair::new(false);
        pair.both(&format!(
            "UPDATE split_memberships SET source='{source}';
            UPDATE split_thread_state SET dirty_revision=2,completeness='partial',input_hash=NULL;
            UPDATE split_predictions SET input_hash=CAST(X'FF' AS TEXT),question_hash=X'FF',
            requested_model=X'FF',returned_model=CAST(X'FF' AS TEXT)"
        ));
        n += pair.compare(&format!("manual-{source}-dirty"), |a| {
            expected(&pair.config, a, 7, 7, true)
        });
        pair.both("DELETE FROM split_predictions");
        n += pair.compare(&format!("manual-{source}-missing-p"), |a| {
            expected(&pair.config, a, 7, 7, true)
        });
        pair.both("UPDATE split_memberships SET definition_hash='stale' WHERE thread_id=1");
        n += pair.compare(&format!("manual-{source}-stale-d"), |a| {
            expected(&pair.config, a, 6, 6, true)
        });
        for other in ["filter", "none"] {
            pair.both(&format!("UPDATE split_memberships SET source='{other}'"));
            n += pair.compare(&format!("manual-{source}-{other}"), |a| {
                expected(&pair.config, a, 0, 0, true)
            });
        }
        pair.both(&format!(
            "UPDATE split_memberships SET source='{source}';
            PRAGMA foreign_keys=OFF; DELETE FROM split_thread_state WHERE thread_id=2"
        ));
        n += pair.compare(&format!("manual-{source}-missing-s"), |a| {
            expected(&pair.config, a, 4, 4, true)
        });
    }
    n
}

fn add_alias(conn: &Connection, original: SplitId, raw: &str, threads: i64) {
    conn.execute("INSERT INTO split_definitions SELECT ?1,name,question,filter,definition_hash,question_hash,
        position,enabled,hide_empty,remove_from_unsorted,lower_threshold,upper_threshold
        FROM split_definitions WHERE id=?2", params![raw,original.to_string()]).unwrap();
    conn.execute(
        "INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,probability,removal_safe)
         SELECT thread_id,?1,definition_hash,input_hash,
        kind,'conversation',probability,removal_safe FROM split_memberships
        WHERE split_id=?2 AND thread_id<=?3 ORDER BY thread_id",
        params![raw, original.to_string(), threads],
    )
    .unwrap();
}

fn alias_pair(pair: &Pair, reverse: bool) -> usize {
    let canonical = "abcdefab-cdef-4abc-8def-abcdefabcdef";
    let mut aliases = [
        (canonical.to_uppercase(), 1_u8),
        (canonical.replace('-', ""), 3_u8),
    ];
    if reverse {
        aliases.reverse();
    }
    for store in &pair.stores {
        for (raw, mask) in &aliases {
            add_alias(
                &store.conn,
                pair.config.definitions[0].id,
                raw,
                i64::from(mask.count_ones()),
            );
        }
        add_alias(&store.conn, pair.config.definitions[0].id, canonical, 0);
    }
    let mut n = alias_check(pair, &aliases, canonical, "positive-zero");
    for store in &pair.stores {
        store
            .conn
            .execute(
                "UPDATE split_memberships SET source='jev' WHERE split_id=?1",
                [canonical.to_uppercase()],
            )
            .unwrap();
    }
    for (raw, mask) in &mut aliases {
        if raw == &canonical.to_uppercase() {
            *mask = 0;
        }
    }
    n += alias_check(pair, &aliases, canonical, "missing-p");
    n
}

fn alias_rows(
    conn: &Connection,
    arm: usize,
    accounts: &[i64],
    parsed: SplitId,
) -> Vec<(String, i64)> {
    let sql = if arm == 0 {
        counts_sql()
    } else {
        candidate_sql()
    };
    conn.prepare(&sql)
        .unwrap()
        .query_map([ids_json(accounts)], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .filter_map(|(id, n)| {
            id.filter(|s| s.parse::<SplitId>().ok() == Some(parsed))
                .map(|s| (s, n))
        })
        .collect()
}

fn alias_total(mask: u8, accounts: &[i64]) -> u64 {
    [1, 2, 1]
        .iter()
        .enumerate()
        .filter(|(i, a)| mask & (1 << i) != 0 && accounts.contains(a))
        .count() as u64
}

fn alias_check(pair: &Pair, aliases: &[(String, u8)], canonical: &str, label: &str) -> usize {
    let parsed: SplitId = canonical.parse().unwrap();
    for accounts in SCOPES {
        let wanted: Vec<_> = aliases
            .iter()
            .filter_map(|(raw, mask)| {
                let total = alias_total(*mask, accounts);
                (total > 0).then(|| (raw.clone(), total as i64))
            })
            .collect();
        for (arm, store) in pair.stores.iter().enumerate() {
            assert_eq!(
                alias_rows(&store.conn, arm, accounts, parsed),
                wanted,
                "raw positive group emission order"
            );
        }
    }
    pair.compare(&format!("alias-{label}"), |accounts| {
        let mut result = expected(&pair.config, accounts, 7, 7, true)?;
        let total = aliases
            .iter()
            .map(|(_, mask)| alias_total(*mask, accounts))
            .rfind(|n| *n > 0)
            .unwrap_or(0);
        result.splits.insert(parsed, Some(total));
        Ok(result)
    })
}

fn aliases() -> usize {
    [false, true]
        .into_iter()
        .map(|reverse| alias_pair(&Pair::new(false), reverse))
        .sum()
}

const OPTIONAL: [&str; 2] = [
    "CREATE INDEX split_counts_memberships_thread_cover ON split_memberships(thread_id, split_id, definition_hash, input_hash, source, probability, removal_safe) WHERE kind='included'",
    "CREATE INDEX split_counts_predictions_thread_cover ON split_predictions(thread_id, split_id, input_hash, question_hash, requested_model, returned_model, probability)",
];
const DAMAGE: [&str; 6] = [
    "DROP TABLE split_predictions",
    "DROP TABLE split_memberships",
    "DROP TABLE split_thread_state",
    "ALTER TABLE split_predictions RENAME COLUMN returned_model TO missing_model",
    "ALTER TABLE split_memberships RENAME COLUMN definition_hash TO missing_hash",
    "ALTER TABLE split_thread_state RENAME COLUMN input_hash TO missing_input",
];

fn optional(pair: &Pair, mask: usize) {
    for (bit, ddl) in OPTIONAL.iter().enumerate() {
        if mask & (1 << bit) != 0 {
            pair.stores[1].conn.execute_batch(ddl).unwrap();
        }
    }
}

fn schemas() -> usize {
    let mut n = 0;
    for mask in 0..4 {
        let pair = Pair::new(false);
        optional(&pair, mask);
        n += pair.lists(&format!("optional-{mask}-warm"));
        if mask != 0 {
            pair.stores[1]
                .conn
                .execute_batch(
                    "DROP INDEX IF EXISTS split_counts_memberships_thread_cover;
                DROP INDEX IF EXISTS split_counts_predictions_thread_cover",
                )
                .unwrap();
            n += pair.lists("optional-drop-after-cache");
        }
        for reverse in [false, true] {
            let pair = Pair::new(false);
            optional(&pair, mask);
            n += alias_pair(&pair, reverse);
        }
        n += required_damage(mask);
    }
    n
}

fn required_damage(mask: usize) -> usize {
    let mut n = 0;
    for inactive in [
        "",
        "UPDATE split_runtime SET enabled=0",
        "UPDATE split_runtime SET ready=0",
        "DELETE FROM split_runtime",
        "DELETE FROM threads",
        "UPDATE split_memberships SET source='conversation'",
    ] {
        for damage in DAMAGE {
            let pair = Pair::new(false);
            optional(&pair, mask);
            n += pair.lists("required-schema-cache-warm");
            pair.both("PRAGMA foreign_keys=OFF; BEGIN");
            pair.both(inactive);
            pair.both(damage);
            n += pair.compare("required-schema-damaged", |_| {
                Err(SplitStoreError::Storage(ErrorClass::Permanent))
            });
            pair.both("UPDATE split_definitions SET id='invalid',enabled=0 WHERE position=0");
            n += pair.compare("all-id-error-before-missing-schema", |_| {
                Err(SplitStoreError::InvalidInput)
            });
            pair.both("UPDATE split_runtime SET model=X'FF'");
            if !inactive.contains("DELETE FROM split_runtime") {
                n += pair.compare("header-error-before-all-id", |_| {
                    Err(SplitStoreError::Storage(ErrorClass::Permanent))
                });
            }
            pair.both("ROLLBACK");
            n += pair.lists("required-schema-restored");
        }
    }
    n
}

fn eligibility() -> usize {
    let pair = Pair::new(false);
    let mut n = 0;
    for sql in [
        "INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES(3,1,'other-inbox','Other','inbox');
         INSERT INTO message_folders SELECT id,3 FROM messages WHERE account_id=1;
         DELETE FROM split_accounts WHERE account_id=2",
        "INSERT INTO outbox(id,account_id,kind,payload,client_token) VALUES(1,1,'move','{}','prediction-probe-held');
         INSERT INTO snoozes(account_id,thread_remote,until,archive_row,created_at)
         VALUES(1,'same-remote',100,1,1)",
        "UPDATE outbox SET state='failed'",
        "UPDATE folders SET kind='archive' WHERE account_id=1",
        "UPDATE folders SET kind='inbox' WHERE account_id=1",
        "UPDATE split_memberships SET removal_safe=0",
        "INSERT OR IGNORE INTO message_folders(message_id,folder_id) VALUES(2,3);
         UPDATE folders SET kind='archive' WHERE id=2; UPDATE threads SET unread_count=9",
    ] { pair.both(sql); n+=pair.lists("inbox-consent-held-cross-account"); }
    n
}

fn transactions() -> usize {
    let pair = Pair::new(false);
    pair.both("BEGIN");
    let mut n = pair.lists("caller-read-transaction");
    pair.both(
        "COMMIT; BEGIN; UPDATE threads SET unread_count=7 WHERE id=3; SAVEPOINT probe;
        DELETE FROM split_accounts",
    );
    n += pair.compare("caller-write-savepoint", |a| {
        expected(&pair.config, a, 0, 0, true)
    });
    pair.both("ROLLBACK TO probe; RELEASE probe");
    n += pair.lists("caller-savepoint-restored");
    pair.both("COMMIT");
    n += pair.lists("caller-outer-committed");
    let mut pair = Pair::new(false);
    for store in &mut pair.stores {
        failing_route(store, &pair.config);
    }
    n + pair.lists("command-failure-keeps-unrelated-outer-write")
}

fn failing_route(store: &mut Store, config: &SplitSnapshot) {
    let before = dump(&store.conn);
    let request = crate::store::splits::test_support::request(&store.conn, config, &[1]);
    store
        .conn
        .execute_batch(&format!(
            "CREATE TRIGGER probe_fail BEFORE INSERT ON split_rules
        WHEN NEW.split_id='{}' BEGIN SELECT RAISE(ABORT,'synthetic fault'); END;",
            config.definitions[1].id
        ))
        .unwrap();
    let tx = store.conn.transaction().unwrap();
    tx.execute("UPDATE threads SET unread_count=7 WHERE id=3", [])
        .unwrap();
    let error = crate::store::splits::apply(&tx, &SplitWrite::Route { request }, 10).unwrap_err();
    assert_eq!(error, SplitStoreError::Storage(ErrorClass::Permanent));
    tx.commit().unwrap();
    assert_eq!(dump(&store.conn), before);
    assert_eq!(
        store
            .conn
            .query_row("SELECT unread_count FROM threads WHERE id=3", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        7
    );
}

pub(super) fn raw_change(conn: &Connection, change: &str) {
    conn.execute_batch("BEGIN").unwrap();
    match change {
        "thread-aba" => {
            conn.execute("DELETE FROM threads WHERE id=1", []).unwrap();
            seed(conn, 1, 1);
        }
        "account-aba" => {
            conn.execute("DELETE FROM accounts WHERE id=1", []).unwrap();
            seed(conn, 1, 1);
        }
        _ => conn.execute_batch(change).unwrap(),
    }
    conn.execute_batch("COMMIT").unwrap();
}

fn wal_snapshots() -> usize {
    let mut n = 0;
    for boundary in ["header", "all-ids", "eligibility", "query-step"] {
        for change in [
            "UPDATE split_runtime SET ready=0",
            "UPDATE split_definitions SET enabled=0",
            "thread-aba",
            "account-aba",
        ] {
            let pair = Pair::new(false);
            for (arm, path) in pair.paths.iter().enumerate() {
                let reader = Store::open_reader(path).unwrap();
                reader.conn.execute_batch("BEGIN").unwrap();
                pin_and_commit(&reader.conn, &pair.stores[arm].conn, boundary, change, arm);
                let actual = if arm == 0 {
                    counts(&reader.conn, &[1, 2])
                } else {
                    candidate_counts(&reader.conn, &[1, 2])
                };
                assert_eq!(actual, expected(&pair.config, &[1, 2], 7, 7, true));
                assert!(!reader.conn.is_autocommit());
                reader.conn.execute_batch("COMMIT").unwrap();
                let fresh = if arm == 0 {
                    counts(&reader.conn, &[1, 2])
                } else {
                    candidate_counts(&reader.conn, &[1, 2])
                };
                assert_eq!(fresh, fixture::list_oracle(&pair.stores[arm].conn, &[1, 2]));
                assert_ne!(fresh, expected(&pair.config, &[1, 2], 7, 7, true));
            }
            n += pair.lists(&format!("caller-held-wal-{boundary}-{change}"));
        }
    }
    n
}

fn pin_and_commit(
    reader: &Connection,
    writer: &Connection,
    boundary: &str,
    change: &str,
    arm: usize,
) {
    match boundary {
        "header" => {
            runtime(reader).unwrap();
            raw_change(writer, change);
        }
        "all-ids" => {
            reader
                .prepare("SELECT id FROM split_definitions ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            raw_change(writer, change);
        }
        _ => {
            let sql = if boundary == "eligibility" {
                format!("SELECT t.id FROM threads t WHERE {}", inbox_scope_sql())
            } else if arm == 0 {
                counts_sql()
            } else {
                candidate_sql()
            };
            let mut statement = reader.prepare(&sql).unwrap();
            let mut rows = statement.query([ids_json(&[1, 2])]).unwrap();
            assert!(rows.next().unwrap().is_some());
            raw_change(writer, change);
            while rows.next().unwrap().is_some() {}
        }
    }
}

fn raw_changes() -> usize {
    let mut n = 0;
    for change in ["thread-aba","account-aba",
        "CREATE TEMP TABLE saved AS SELECT * FROM split_definitions WHERE position=0;
         DELETE FROM split_definitions WHERE position=0; INSERT INTO split_definitions SELECT * FROM saved; DROP TABLE saved",
        "UPDATE split_memberships SET kind='pending'; UPDATE split_memberships SET kind='included',source='conversation'"] {
        let pair=Pair::new(false);
        for store in &pair.stores {raw_change(&store.conn,change);}
        n+=pair.lists("raw-dml-no-drain");
    }
    n
}

fn large() -> usize {
    let pair = Pair::new(true);
    assert_eq!(
        fixture::population(&pair.stores[0].conn),
        (10000, 20, 200000, 150000, 100000)
    );
    let n = pair.lists("large-independent-set-oracle") + fixture::page_checks(&pair);
    for accounts in SCOPES {
        let expected_ids: std::collections::BTreeSet<_> = (1..=10000_i64)
            .filter(|id| {
                accounts.contains(&if *id <= 3 {
                    [1, 2, 1][(*id - 1) as usize]
                } else {
                    1 + id % 2
                })
            })
            .filter(|id| id % 4 == 0 || id % 4 == 1)
            .collect();
        for definition in &pair.config.definitions {
            assert_eq!(
                fixture::set(&pair.stores[0].conn, accounts, Some(definition.id)).unwrap(),
                expected_ids
            );
        }
    }
    n
}
