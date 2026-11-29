use super::*;
use fixture::{COHORTS, Pair, SCOPES, hash, population, signature, value};

pub(super) fn preflight() {
    assert_eq!(hash(counts_sql().as_bytes()), BASELINE_SQL_SHA);
    assert_eq!(hash(candidate_sql().as_bytes()), CANDIDATE_SQL_SHA);
    let binary = std::env::current_exe().unwrap();
    println!(
        "prediction_probe_binary sha256={}",
        hash(&std::fs::read(binary).unwrap())
    );
    let mut programs = 0;
    for (cohort, mutation) in COHORTS {
        let pair = Pair::new(false);
        pair.both(mutation);
        programs += inspect(&pair, cohort);
    }
    programs += inspect(&Pair::new(true), "large-10000-20");
    assert_eq!(programs, 98);
    println!(
        "prediction_probe_preflight programs={programs} count_statement_executions=0 counter_observations=0 vm_step=retired independent_compiled_case_review_required=true"
    );
}

fn inspect(pair: &Pair, cohort: &str) -> usize {
    for (arm, store) in pair.stores.iter().enumerate() {
        let conn = &store.conn;
        metadata(conn, cohort, arm);
        let before = signature(conn);
        let sql = if arm == 0 {
            counts_sql()
        } else {
            candidate_sql()
        };
        for accounts in SCOPES {
            program(conn, cohort, arm, &sql, accounts);
        }
        assert_eq!(signature(conn), before, "plan inspection changed fixture");
    }
    SCOPES.len() * 2
}

fn metadata(conn: &Connection, cohort: &str, arm: usize) {
    let identity: (String, String) = conn
        .query_row("SELECT sqlite_version(),sqlite_source_id()", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    println!(
        "prediction_probe_metadata {}",
        serde_json::json!({
            "cohort":cohort, "arm":arm, "sqlite":identity, "population":population(conn),
            "options":rows(conn,"PRAGMA compile_options",None),
            "schema":rows(conn,"SELECT type,name,tbl_name,rootpage,sql FROM sqlite_schema ORDER BY type,name",None),
            "pragmas":rows(conn,"SELECT * FROM pragma_journal_mode,pragma_page_size,pragma_cache_size,pragma_automatic_index,pragma_foreign_keys,pragma_schema_version",None),
            "snoozes":rows(conn,"SELECT (SELECT count(*) FROM snoozes),(SELECT count(*) FROM snooze_messages)",None),
            "dbstat":storage_pages(conn)
        })
    );
}

fn program(conn: &Connection, cohort: &str, arm: usize, sql: &str, accounts: &[i64]) {
    let accounts_json = ids_json(accounts);
    let mut normal = conn.prepare(sql).unwrap();
    normal.raw_bind_parameter(1, &accounts_json).unwrap();
    assert!(
        normal.readonly(),
        "normal count statement must be read-only"
    );
    let expanded = normal.expanded_sql().unwrap();
    drop(normal); // The count statement is prepared and bound, never stepped here.
    let eqp = rows(
        conn,
        &format!("EXPLAIN QUERY PLAN {sql}"),
        Some(&accounts_json),
    );
    let bytecode = rows(conn, &format!("EXPLAIN {sql}"), Some(&accounts_json));
    let detail = serde_json::to_string(&eqp).unwrap();
    println!(
        "prediction_probe_program {}",
        serde_json::json!({
            "cohort":cohort,"arm":arm,"sql_sha256":hash(sql.as_bytes()),"sql":sql,
            "accounts_json":accounts_json,"expanded_sql":expanded,"eqp":eqp,
            "explain_columns":["addr","opcode","p1","p2","p3","p4","p5","comment"],
            "explain":bytecode,"count_statement_executions":0,"counter_observations":0,
            "vm_step":"retired","saved_probe_claim":false
        })
    );
    assert!(!eqp.is_empty() && !bytecode.is_empty());
    assert!(!detail.contains("SCAN p"), "unexpected prediction scan");
    if arm == 1 {
        assert!(sql.contains("AND CASE") && sql.contains("THEN EXISTS"));
        assert!(detail.contains("CORRELATED SCALAR SUBQUERY"));
        assert!(
            detail.contains("SEARCH p USING"),
            "indexed prediction existence lookup"
        );
    }
}

fn rows(conn: &Connection, sql: &str, parameter: Option<&str>) -> Vec<Vec<String>> {
    let mut statement = conn.prepare(sql).unwrap();
    let width = statement.column_count();
    let decode = |row: &rusqlite::Row<'_>| {
        (0..width)
            .map(|i| Ok(plan_value(row.get_ref(i)?)))
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    if let Some(parameter) = parameter {
        statement
            .query_map([parameter], decode)
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    } else {
        statement
            .query_map([], decode)
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
}

fn storage_pages(conn: &Connection) -> serde_json::Value {
    let available: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_module_list WHERE name='dbstat')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    if available {
        serde_json::json!({"available":true,"by_object":rows(conn,
            "SELECT name,count(*),sum(pgsize),sum(payload),sum(unused) FROM dbstat GROUP BY name ORDER BY name",None)})
    } else {
        serde_json::json!({"available":false,"reason":"SQLite dbstat module unavailable"})
    }
}

fn plan_value(value_ref: rusqlite::types::ValueRef<'_>) -> String {
    if let rusqlite::types::ValueRef::Text(bytes) = value_ref {
        format!("T{:?};bytes={bytes:?}", std::str::from_utf8(bytes).ok())
    } else {
        value(value_ref)
    }
}
