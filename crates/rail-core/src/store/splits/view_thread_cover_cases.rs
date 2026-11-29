//! Original87 cases, mechanically extracted without changing their invocation order.

use super::*;

pub(super) const PROVENANCE: [&str; 11] = [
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
pub(super) const DYNAMIC: [&str; 11] = [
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
pub(super) const HEADER: [&str; 11] = [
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

pub(super) fn mutations(prefix: &str, setup: &str, cases: &[&str]) {
    for (index, sql) in cases.iter().enumerate() {
        let pair = Pair::new(false);
        pair.both(setup);
        pair.both("BEGIN");
        pair.both(sql);
        pair.parity(&format!("{prefix}-{:02}", index + 1));
        pair.both("ROLLBACK");
        pair.parity(&format!("{prefix}-{:02}-rollback", index + 1));
    }
}

pub(super) fn manual_cases() {
    for (index, source) in ["conversation", "sender", "domain"].iter().enumerate() {
        let pair = Pair::new(false);
        pair.both(&format!(
            "UPDATE split_memberships SET source='{source}';
             UPDATE split_thread_state SET dirty_revision=2,completeness='partial',input_hash=NULL;
             UPDATE split_predictions SET input_hash=CAST(X'FF' AS TEXT),question_hash=X'FF',
             requested_model=X'FF',returned_model=CAST(X'FF' AS TEXT);"
        ));
        pair.parity(&format!("A02-{index}-dirty"));
        assert_eq!(counts(&pair.on.conn, &[1, 2]).unwrap().unsorted, Some(0));
        pair.both("DELETE FROM split_predictions");
        pair.parity(&format!("A02-{index}-missing-prediction"));
        assert_eq!(counts(&pair.on.conn, &[1, 2]).unwrap().unsorted, Some(0));
        pair.both("UPDATE split_memberships SET definition_hash='stale' WHERE thread_id=1");
        pair.parity(&format!("A02-{index}-stale-definition"));
        assert_eq!(counts(&pair.on.conn, &[1, 2]).unwrap().unsorted, Some(1));
        for other in ["filter", "none"] {
            pair.both(&format!("UPDATE split_memberships SET source='{other}'"));
            pair.parity(&format!("A02-{index}-{other}"));
            assert_eq!(counts(&pair.on.conn, &[1, 2]).unwrap().unsorted, Some(3));
        }
        pair.both(&format!("UPDATE split_memberships SET source='{source}'"));
        pair.both("PRAGMA foreign_keys=OFF; DELETE FROM split_thread_state WHERE thread_id=2");
        pair.parity(&format!("A02-{index}-missing-state"));
        assert_eq!(counts(&pair.on.conn, &[1, 2]).unwrap().unsorted, Some(2));
    }
}

fn add_alias(conn: &Connection, original: SplitId, raw: &str, threads: i64) {
    conn.execute(
        "INSERT INTO split_definitions SELECT ?1,name,question,filter,definition_hash,question_hash,
         position,enabled,hide_empty,remove_from_unsorted,lower_threshold,upper_threshold
         FROM split_definitions WHERE id=?2", params![raw, original.to_string()]
    ).unwrap();
    conn.execute(
        "INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,probability,removal_safe)
         SELECT thread_id,?1,definition_hash,input_hash,
         kind,'conversation',probability,removal_safe FROM split_memberships
         WHERE split_id=?2 AND thread_id<=?3 ORDER BY thread_id",
        params![raw, original.to_string(), threads],
    )
    .unwrap();
}

pub(super) fn alias_cases(optional: Option<OptionalSchema>) {
    let canonical = "abcdefab-cdef-4abc-8def-abcdefabcdef";
    let parsed: SplitId = canonical.parse().unwrap();
    for reverse in [false, true] {
        let pair = optional_pair(optional);
        let mut aliases = [
            (canonical.to_uppercase(), 1),
            (canonical.replace('-', ""), 2),
        ];
        if reverse {
            aliases.reverse();
        }
        seed_aliases(&pair, &aliases, canonical);
        schema_parity(
            &pair,
            optional,
            &format!("A04-reverse-{reverse}-positive-zero"),
            None,
        );
        assert_eq!(
            counts(&pair.on.conn, &[1, 2]).unwrap().splits[&parsed],
            Some(if reverse { 1 } else { 2 })
        );
        if let Some(schema) = optional {
            optional_inventory(&pair, remaining_index(schema, None));
        }
        for conn in [&pair.off.conn, &pair.on.conn] {
            conn.execute(
                "UPDATE split_memberships SET source='jev' WHERE split_id=?1",
                [canonical.to_uppercase()],
            )
            .unwrap();
        }
        schema_parity(
            &pair,
            optional,
            &format!("A04-reverse-{reverse}-missing-prediction"),
            None,
        );
        assert_eq!(
            counts(&pair.on.conn, &[1, 2]).unwrap().splits[&parsed],
            Some(2)
        );
        if let Some(schema) = optional {
            optional_inventory(&pair, remaining_index(schema, None));
        }
    }
}

pub(super) fn eligibility_cases() {
    let pair = Pair::new(false);
    for (index, sql) in [
        "INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES(3,1,'other-inbox','Other','inbox');
         INSERT INTO message_folders SELECT id,3 FROM messages WHERE account_id=1;
         DELETE FROM split_accounts WHERE account_id=2",
        "INSERT INTO outbox(id,account_id,kind,payload,client_token) VALUES(1,1,'move','{}','thread-cover-held');
         INSERT INTO snoozes(account_id,thread_remote,until,archive_row,created_at)
         VALUES(1,'same-remote',100,1,1)",
        "UPDATE outbox SET state='failed'",
        "UPDATE folders SET kind='archive' WHERE account_id=1",
        "UPDATE folders SET kind='inbox' WHERE account_id=1",
        "UPDATE split_memberships SET removal_safe=0",
        "INSERT OR IGNORE INTO message_folders(message_id,folder_id) VALUES(2,3);
         UPDATE folders SET kind='archive' WHERE id=2",
    ].iter().enumerate() {
        pair.both(sql);
        pair.parity(&format!("A05-{index}"));
    }
}

pub(super) fn schema_cases(optional: Option<OptionalSchema>) {
    for (state, inactive) in [
        "",
        "UPDATE split_runtime SET enabled=0",
        "UPDATE split_runtime SET ready=0",
        "DELETE FROM split_runtime",
    ]
    .iter()
    .enumerate()
    {
        for (damage, sql) in [
            "DROP TABLE split_predictions",
            "DROP TABLE split_memberships",
            "DROP TABLE split_thread_state",
            "ALTER TABLE split_predictions RENAME COLUMN returned_model TO missing_model",
        ]
        .iter()
        .enumerate()
        {
            let pair = optional_pair(optional);
            schema_parity(&pair, optional, &format!("A07-{state}-{damage}-warm"), None);
            pair.both("PRAGMA foreign_keys=OFF; BEGIN");
            pair.both(inactive);
            pair.both(sql);
            schema_parity(
                &pair,
                optional,
                &format!("A07-{state}-{damage}-damaged"),
                Some(damage),
            );
            damaged_results(&pair, optional, damage);
            pair.both("ROLLBACK");
            schema_parity(
                &pair,
                optional,
                &format!("A07-{state}-{damage}-restored"),
                None,
            );
        }
    }
}

pub(super) fn malformed_raw_keys() {
    let pair = Pair::new(false);
    pair.both("PRAGMA foreign_keys=OFF");
    let split = pair.config.definitions[0].id;
    for conn in [&pair.off.conn, &pair.on.conn] {
        for table in ["split_memberships", "split_predictions"] {
            let changed = conn
                .execute(
                    &format!("UPDATE {table} SET split_id=X'FF' WHERE split_id=?1"),
                    [split.to_string()],
                )
                .unwrap();
            assert_eq!(changed, 3);
        }
    }
    pair.parity("A06-raw-blob-keys");
    assert_eq!(
        counts(&pair.on.conn, &[1, 2]).unwrap().splits[&split],
        Some(0)
    );
}

fn page_query(split: Option<SplitId>, accounts: &[i64], filter_text: &str) -> ListQuery {
    ListQuery {
        scope: split.map_or_else(
            || Scope::Unsorted {
                accounts: accounts.to_vec(),
            },
            |split_id| Scope::Split {
                accounts: accounts.to_vec(),
                split_id,
            },
        ),
        filter: filter::parse(filter_text),
        saved: None,
        account: AccountFilter::Any,
        utc_offset: 0,
    }
}

pub(super) fn page_cases(pair: &Pair) {
    let key = ThreadKey {
        last_date: 5_000,
        thread_id: 5_000,
    };
    let mut cases = 0;
    for split in [None, Some(pair.config.definitions[0].id)] {
        for accounts in ACCOUNTS {
            for filter_text in ["", "from:sender@example.test"] {
                for at in [
                    PageAt::First,
                    PageAt::Last,
                    PageAt::Older(key),
                    PageAt::Newer(key),
                    PageAt::From(key),
                ] {
                    let query = page_query(split, accounts, filter_text);
                    let before = [
                        read_signature(&pair.off.conn),
                        read_signature(&pair.on.conn),
                    ];
                    let off = pair.off.thread_page(&query, at);
                    let on = pair.on.thread_page(&query, at);
                    match (off, on) {
                        (Ok(off), Ok(on)) => assert_eq!(on, off),
                        (off, on) => panic!(
                            "A12 page full Result mismatch/unexpected error: off={off:?} on={on:?}"
                        ),
                    }
                    assert_eq!(
                        [
                            read_signature(&pair.off.conn),
                            read_signature(&pair.on.conn)
                        ],
                        before
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 100);
    println!("thread_cover_case id=A12 full_page_results={cases}");
}

pub(super) fn transaction_cases() {
    let pair = Pair::new(false);
    pair.both("BEGIN");
    pair.parity("A08-outer-read");
    assert!(!pair.off.conn.is_autocommit() && !pair.on.conn.is_autocommit());
    pair.both("COMMIT");
    let old = counts(&pair.off.conn, &[1, 2]);
    pair.both("BEGIN; DELETE FROM split_accounts");
    pair.parity("A08-outer-write");
    pair.both("ROLLBACK");
    assert_eq!(counts(&pair.on.conn, &[1, 2]), old);
    pair.parity("A08-outer-write-rollback");

    let mut pair = Pair::new(false);
    for store in [&mut pair.off, &mut pair.on] {
        let before = dump(&store.conn);
        let request = crate::store::splits::test_support::request(&store.conn, &pair.config, &[1]);
        store
            .conn
            .execute_batch(&format!(
                "CREATE TRIGGER thread_cover_fail BEFORE INSERT ON split_rules
             WHEN NEW.split_id='{}' BEGIN SELECT RAISE(ABORT,'synthetic fault'); END;",
                pair.config.definitions[1].id
            ))
            .unwrap();
        let tx = store.conn.transaction().unwrap();
        tx.execute("UPDATE threads SET unread_count=7 WHERE id=3", [])
            .unwrap();
        let error =
            crate::store::splits::apply(&tx, &SplitWrite::Route { request }, 10).unwrap_err();
        assert!(matches!(error, SplitStoreError::Storage(_)));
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
    pair.parity("A08-command-failure-outer-commit");
}

fn raw_change(conn: &Connection, change: &str) {
    conn.execute_batch("BEGIN").unwrap();
    match change {
        "thread_aba" => {
            conn.execute("DELETE FROM threads WHERE id=1", []).unwrap();
            seed(conn, 1, 1);
        }
        "account_aba" => {
            conn.execute("DELETE FROM accounts WHERE id=1", []).unwrap();
            seed(conn, 1, 1);
        }
        _ => conn.execute_batch(change).unwrap(),
    }
    conn.execute_batch("COMMIT").unwrap();
}

pub(super) fn wal_cases() {
    for (index, change) in [
        "UPDATE split_runtime SET ready=0",
        "UPDATE split_definitions SET enabled=0",
        "thread_aba",
        "account_aba",
    ]
    .iter()
    .enumerate()
    {
        let pair = Pair::new(false);
        let readers = [
            Store::open_reader(&pair.paths[0]).unwrap(),
            Store::open_reader(&pair.paths[1]).unwrap(),
        ];
        for reader in &readers {
            reader.conn.execute_batch("BEGIN").unwrap();
        }
        let old = counts(&readers[0].conn, &[1, 2]).unwrap();
        assert_eq!(counts(&readers[1].conn, &[1, 2]).unwrap(), old);
        raw_change(&pair.off.conn, change);
        raw_change(&pair.on.conn, change);
        for reader in &readers {
            assert_eq!(counts(&reader.conn, &[1, 2]).unwrap(), old);
            assert!(!reader.conn.is_autocommit());
            reader.conn.execute_batch("COMMIT").unwrap();
            assert!(reader.conn.is_autocommit());
        }
        let after = counts(&readers[0].conn, &[1, 2]).unwrap();
        assert_ne!(after, old);
        assert_eq!(counts(&readers[1].conn, &[1, 2]).unwrap(), after);
        pair.parity(&format!("A09-{index}-committed"));
    }
}

pub(super) fn raw_and_index_cases() {
    for (index, change) in [
        "thread_aba",
        "account_aba",
        "CREATE TEMP TABLE saved_definition AS SELECT * FROM split_definitions WHERE position=0;
         DELETE FROM split_definitions WHERE position=0;
         INSERT INTO split_definitions SELECT * FROM saved_definition;
         DROP TABLE saved_definition",
        "UPDATE split_memberships SET kind='pending';
         UPDATE split_memberships SET kind='included',source='conversation'",
    ]
    .iter()
    .enumerate()
    {
        let pair = Pair::new(false);
        raw_change(&pair.off.conn, change);
        raw_change(&pair.on.conn, change);
        assert_eq!(source_rows(&pair.off.conn), source_rows(&pair.on.conn));
        pair.parity(&format!("A10-{index}"));
    }
    let pair = Pair::new(false);
    pair.on
        .conn
        .execute_batch(
            "DROP INDEX split_counts_memberships_thread_cover;
         DROP INDEX split_counts_predictions_thread_cover",
        )
        .unwrap();
    pair.parity("A10-index-omission");
    let remaining: i64 = pair
        .on
        .conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name IN
        ('split_counts_memberships_thread_cover','split_counts_predictions_thread_cover')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 0, "count read must not create indexes");
}

pub(super) fn typed_writer_cases() {
    let mut pair = Pair::new(false);
    for (index, reason) in [
        DirtyReason::LocalFilter,
        DirtyReason::LocalFilter,
        DirtyReason::Semantic,
    ]
    .iter()
    .enumerate()
    {
        let command = SplitWrite::MarkDirty {
            threads: vec![1, 2, 3],
            reason: *reason,
        };
        pair.off.split_write(&command, 10 + index as i64).unwrap();
        pair.on.split_write(&command, 10 + index as i64).unwrap();
        pair.parity(&format!("A11-{index}"));
    }
}

#[derive(Clone, Copy)]
pub(super) struct OptionalSchema {
    name: &'static str,
    missing: usize,
}

fn optional_pair(optional: Option<OptionalSchema>) -> Pair {
    let pair = Pair::new(false);
    if let Some(schema) = optional {
        pair.on
            .conn
            .execute_batch(&format!("DROP INDEX {}", INDEX_NAMES[schema.missing]))
            .unwrap();
        optional_inventory(&pair, remaining_index(schema, None));
    }
    pair
}

fn index_inventory(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT name FROM sqlite_schema WHERE type='index' AND name IN
         ('split_counts_memberships_thread_cover','split_counts_predictions_thread_cover')
         ORDER BY name",
    )
    .unwrap()
    .query_map([], |r| r.get(0))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn remaining_index(schema: OptionalSchema, damage: Option<usize>) -> Option<&'static str> {
    let keep = 1 - schema.missing;
    if (damage == Some(0) && keep == 1) || (damage == Some(1) && keep == 0) {
        None
    } else {
        Some(INDEX_NAMES[keep])
    }
}

fn optional_inventory(pair: &Pair, remaining: Option<&str>) {
    let expected: Vec<String> = remaining.into_iter().map(str::to_owned).collect();
    assert!(
        index_inventory(&pair.off.conn).is_empty(),
        "baseline index inventory"
    );
    assert_eq!(
        index_inventory(&pair.on.conn),
        expected,
        "candidate index inventory"
    );
}

fn schema_parity(
    pair: &Pair,
    optional: Option<OptionalSchema>,
    label: &str,
    damage: Option<usize>,
) {
    let Some(schema) = optional else {
        pair.parity(label);
        return;
    };
    let remaining = remaining_index(schema, damage);
    for (scope, accounts) in ACCOUNTS.into_iter().enumerate() {
        optional_inventory(pair, remaining);
        let before = [
            read_signature(&pair.off.conn),
            read_signature(&pair.on.conn),
        ];
        let off = counts(&pair.off.conn, accounts);
        optional_inventory(pair, remaining);
        let on = counts(&pair.on.conn, accounts);
        optional_inventory(pair, remaining);
        if damage.is_some() {
            assert!(matches!(&off, Err(SplitStoreError::Storage(_))));
            assert!(matches!(&on, Err(SplitStoreError::Storage(_))));
        }
        assert!(
            on == off,
            "{}-{label} scope {scope}: results differ",
            schema.name
        );
        assert_eq!(
            [
                read_signature(&pair.off.conn),
                read_signature(&pair.on.conn)
            ],
            before
        );
    }
    println!(
        "thread_cover_case id={}-{label} account_scopes=5 result=pass",
        schema.name
    );
}

fn optional_headers(schema: OptionalSchema) {
    for (index, sql) in HEADER.iter().enumerate() {
        let pair = optional_pair(Some(schema));
        pair.both("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON");
        schema_parity(
            &pair,
            Some(schema),
            &format!("A06-{:02}-warm", index + 1),
            None,
        );
        pair.both("BEGIN");
        pair.both(sql);
        schema_parity(
            &pair,
            Some(schema),
            &format!("A06-{:02}-mutated", index + 1),
            None,
        );
        pair.both("ROLLBACK");
        schema_parity(
            &pair,
            Some(schema),
            &format!("A06-{:02}-restored", index + 1),
            None,
        );
    }
}

pub(super) fn optional_index_cases() {
    for schema in [
        OptionalSchema {
            name: "A13-membership-only",
            missing: 1,
        },
        OptionalSchema {
            name: "A14-prediction-only",
            missing: 0,
        },
    ] {
        let pair = optional_pair(Some(schema));
        schema_parity(&pair, Some(schema), "ordinary", None);
        alias_cases(Some(schema));
        optional_headers(schema);
        schema_cases(Some(schema));
    }
}

fn seed_aliases(pair: &Pair, aliases: &[(String, i64)], canonical: &str) {
    for conn in [&pair.off.conn, &pair.on.conn] {
        for (raw, total) in aliases {
            add_alias(conn, pair.config.definitions[0].id, raw, *total);
        }
        add_alias(conn, pair.config.definitions[0].id, canonical, 0);
    }
    assert_eq!(source_rows(&pair.off.conn), source_rows(&pair.on.conn));
}

fn damaged_results(pair: &Pair, optional: Option<OptionalSchema>, damage: usize) {
    if optional.is_none() {
        for conn in [&pair.off.conn, &pair.on.conn] {
            for accounts in ACCOUNTS {
                assert!(matches!(
                    counts(conn, accounts),
                    Err(SplitStoreError::Storage(_))
                ));
            }
        }
    }
    if let Some(schema) = optional {
        optional_inventory(pair, remaining_index(schema, Some(damage)));
    }
}
