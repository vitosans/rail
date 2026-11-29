//! Reproducible synthetic workload. Timings are observations, never CI timing assertions.

use super::*;
use rusqlite::types::ValueRef;
use std::collections::HashMap;
use std::time::Instant;

#[path = "view_bulk_parity_tests.rs"]
mod bulk_parity;

const THREADS: i64 = 10_000;
const SPLITS: usize = 20;
const SAMPLES: usize = 30;

fn synthetic_store() -> (Store, SplitId) {
    let (mut conn, config) = fixture();
    let tx = conn.transaction().unwrap();
    for position in config.definitions.len()..SPLITS {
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
    (Store::attached(conn), config.definitions[0].id)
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

fn measure(label: &str, mut run: impl FnMut()) {
    for _ in 0..3 {
        run();
    }
    let mut elapsed = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        run();
        elapsed.push(start.elapsed().as_micros());
    }
    report_measurements(label, &mut elapsed);
}

fn report_measurements(label: &str, elapsed: &mut [u128]) {
    assert_eq!(elapsed.len(), SAMPLES);
    elapsed.sort_unstable();
    println!(
        "split_query_perf os={} arch={} threads={} splits={} storage=memory warmup=3 samples={} percentile_method=nearest_rank label={} p50_us={} p95_us={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        THREADS,
        SPLITS,
        SAMPLES,
        label,
        elapsed[(SAMPLES * 50).div_ceil(100) - 1],
        elapsed[(SAMPLES * 95).div_ceil(100) - 1]
    );
}

fn record_runtime(conn: &Connection) {
    let (version, source): (String, String) = conn
        .query_row("SELECT sqlite_version(),sqlite_source_id()", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    let options: Vec<String> = conn
        .prepare("PRAGMA compile_options")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    println!(
        "split_query_context debug_assertions={} sqlite_linkage=bundled sqlite_version={} sqlite_source_id={} sqlite_compile_options={:?}",
        cfg!(debug_assertions),
        version,
        source,
        options
    );
}

fn total(conn: &Connection, split: Option<SplitId>) -> u64 {
    let (predicate, values) = scope_predicate(&[1, 2], split);
    let total: i64 = conn
        .query_row(
            &format!("SELECT count(*) FROM threads t WHERE {predicate}"),
            params_from_iter(values),
            |row| row.get(0),
        )
        .unwrap();
    u64::try_from(total).unwrap()
}

fn explain(conn: &Connection, split: Option<SplitId>, label: &str) {
    let (predicate, values) = scope_predicate(&[1, 2], split);
    let sql = format!(
        "EXPLAIN QUERY PLAN SELECT t.id FROM threads t WHERE {predicate}
        ORDER BY t.last_date DESC,t.id DESC LIMIT 101"
    );
    let details: Vec<String> = conn
        .prepare(&sql)
        .unwrap()
        .query_map(params_from_iter(values), |row| row.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for detail in details {
        println!("split_query_plan {label}: {detail}");
    }
}

fn measure_inbox_baseline(store: &Store) {
    let mut inbox = query(None, &[1, 2]);
    inbox.scope = Scope::Unified {
        accounts: vec![1, 2],
    };
    store
        .conn
        .execute("UPDATE split_runtime SET enabled=0", [])
        .unwrap();
    measure("inbox_page_disabled", || {
        store.thread_page(&inbox, PageAt::First).unwrap();
    });
    store
        .conn
        .execute("UPDATE split_runtime SET enabled=1", [])
        .unwrap();
    measure("inbox_page_enabled", || {
        store.thread_page(&inbox, PageAt::First).unwrap();
    });
}

fn count_plan(conn: &Connection, query: &str) -> Vec<(i64, i64, String)> {
    let sql = format!("EXPLAIN QUERY PLAN {query}");
    conn.prepare(&sql)
        .unwrap()
        .query_map([ids_json(&[1, 2])], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn explain_count_sql(conn: &Connection, query: &str, label: &str) {
    for (node, parent, detail) in count_plan(conn, query) {
        println!("split_query_plan {label}: {detail} node={node} parent={parent}");
    }
}

const MEMBERS: &str = "SELECT m.thread_id,m.split_id,m.definition_hash,m.input_hash,
    m.source<>'jev',COALESCE(m.removal_safe=1,0),m.probability
    FROM split_memberships m INDEXED BY sqlite_autoindex_split_memberships_1
    WHERE m.thread_id IN (SELECT value FROM json_each(?1))
      AND +m.split_id IN (SELECT value FROM json_each(?2))
      AND m.kind='included' AND m.source IN ('conversation','sender','domain','jev')
    ORDER BY m.thread_id,m.split_id COLLATE BINARY";
const PREDICTIONS: &str = "SELECT p.thread_id,p.split_id,p.input_hash,p.question_hash,
    p.requested_model,p.returned_model,p.probability
    FROM split_predictions p INDEXED BY sqlite_autoindex_split_predictions_1
    WHERE p.thread_id IN (SELECT value FROM json_each(?1))
      AND +p.split_id IN (SELECT value FROM json_each(?2))
    ORDER BY p.thread_id,p.split_id COLLATE BINARY";
const STATES: &str = "SELECT thread_id,input_hash,
    COALESCE(prepared_revision=dirty_revision,0),COALESCE(completeness='complete',0)
    FROM split_thread_state WHERE thread_id IN (SELECT value FROM json_each(?1))";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BulkPhase {
    Header,
    Eligibility,
    State,
    Membership,
}

// SQL only compares these fields: invalid UTF-8 must not become a new decoding error.
enum Scalar {
    Null,
    Integer(i64),
    Real(f64),
    Text(Vec<u8>),
    Blob(Vec<u8>),
}

impl Scalar {
    fn read(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Self> {
        Ok(match row.get_ref(column)? {
            ValueRef::Null => Self::Null,
            ValueRef::Integer(value) => Self::Integer(value),
            ValueRef::Real(value) => Self::Real(value),
            ValueRef::Text(value) => Self::Text(value.to_vec()),
            ValueRef::Blob(value) => Self::Blob(value.to_vec()),
        })
    }

    fn as_ref(&self) -> ValueRef<'_> {
        match self {
            Self::Null => ValueRef::Null,
            Self::Integer(value) => ValueRef::Integer(*value),
            Self::Real(value) => ValueRef::Real(*value),
            Self::Text(value) => ValueRef::Text(value),
            Self::Blob(value) => ValueRef::Blob(value),
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Text(value) | Self::Blob(value) => value.capacity(),
            _ => 0,
        }
    }
}

fn sql_equal(left: ValueRef<'_>, right: ValueRef<'_>) -> bool {
    match (left, right) {
        (ValueRef::Null, _) | (_, ValueRef::Null) => false,
        (ValueRef::Integer(integer), ValueRef::Real(real))
        | (ValueRef::Real(real), ValueRef::Integer(integer)) => integer_real_equal(integer, real),
        _ => left == right,
    }
}

fn integer_real_equal(integer: i64, real: f64) -> bool {
    // Compare the exact binary integer, including i64::MIN, without lossy i64 -> f64 casts.
    let bits = real.to_bits();
    let exponent = i32::try_from((bits >> 52) & 0x7ff).unwrap() - 1023;
    if exponent < 0 {
        return integer == 0 && real == 0.0;
    }
    if exponent > 63 {
        return false;
    }
    let mantissa = (bits & ((1_u64 << 52) - 1)) | (1_u64 << 52);
    let magnitude = if exponent >= 52 {
        u128::from(mantissa) << u32::try_from(exponent - 52).unwrap()
    } else {
        let shift = u32::try_from(52 - exponent).unwrap();
        if mantissa & ((1_u64 << shift) - 1) != 0 {
            return false;
        }
        u128::from(mantissa >> shift)
    };
    let sign = if bits >> 63 == 0 { 1 } else { -1 };
    i128::try_from(magnitude).unwrap() * sign == i128::from(integer)
}

struct BulkDefinition {
    rowid: i64,
    raw: String,
    id: SplitId,
    definition: Scalar,
    question: Scalar,
    enabled: bool,
    removes: bool,
}

struct BulkState {
    input: Scalar,
    prepared: bool,
    complete: bool,
    removed: bool,
}

#[derive(Debug, Default)]
struct BulkMetrics {
    inbox_rows: u64,
    consented_rows: usize,
    state_rows: usize,
    member_rows: usize,
    prediction_rows: usize,
    retained_payload_bytes: usize,
}

struct BulkRead {
    definitions: Vec<BulkDefinition>,
    keys: HashMap<Vec<u8>, usize>,
    totals: Vec<u64>,
    states: HashMap<i64, BulkState>,
    ids: String,
    split_ids: String,
    model: String,
    metrics: BulkMetrics,
}

fn bulk_definitions(conn: &Connection, ready: bool) -> Result<(Vec<BulkDefinition>, SplitCounts)> {
    let mut statement = conn.prepare(
        "SELECT rowid,id,definition_hash,question_hash,
        COALESCE(enabled=1,0),COALESCE(remove_from_unsorted=1,0)
        FROM split_definitions ORDER BY id",
    )?;
    let mut rows = statement.query([])?;
    let mut definitions = Vec::new();
    let mut result = SplitCounts {
        unsorted: Some(0),
        splits: BTreeMap::new(),
    };
    while let Some(row) = rows.next()? {
        let raw: String = row.get(1)?;
        let id = raw.parse().map_err(|_| SplitStoreError::InvalidInput)?;
        result.splits.insert(id, ready.then_some(0));
        definitions.push(BulkDefinition {
            rowid: row.get(0)?,
            raw,
            id,
            definition: Scalar::read(row, 2)?,
            question: Scalar::read(row, 3)?,
            enabled: row.get(4)?,
            removes: row.get(5)?,
        });
    }
    Ok((definitions, result))
}

fn bulk_eligible(
    conn: &Connection,
    accounts: &[i64],
    metrics: &mut BulkMetrics,
) -> Result<Vec<i64>> {
    let sql = format!(
        "SELECT t.id,({CONSENTED}) FROM threads t WHERE {}",
        inbox_scope_sql()
    );
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query([ids_json(accounts)])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        metrics.inbox_rows += 1;
        if row.get::<_, bool>(1)? {
            ids.push(row.get(0)?);
        }
    }
    metrics.consented_rows = ids.len();
    metrics.retained_payload_bytes += ids.capacity() * size_of::<i64>();
    Ok(ids)
}

fn bulk_states(conn: &Connection, work: &mut BulkRead) -> Result<()> {
    let mut statement = conn.prepare_cached(STATES)?;
    let mut rows = statement.query([&work.ids])?;
    while let Some(row) = rows.next()? {
        let input = Scalar::read(row, 1)?;
        work.metrics.retained_payload_bytes += input.bytes();
        work.states.insert(
            row.get(0)?,
            BulkState {
                input,
                prepared: row.get(2)?,
                complete: row.get(3)?,
                removed: false,
            },
        );
    }
    work.metrics.state_rows = work.states.len();
    work.metrics.retained_payload_bytes += work.states.capacity() * size_of::<(i64, BulkState)>();
    Ok(())
}

fn bulk_work(
    definitions: Vec<BulkDefinition>,
    ids: Vec<i64>,
    model: String,
    mut metrics: BulkMetrics,
) -> BulkRead {
    let keys: HashMap<Vec<u8>, usize> = definitions
        .iter()
        .enumerate()
        .filter(|(_, definition)| definition.enabled)
        .map(|(index, definition)| (definition.raw.as_bytes().to_vec(), index))
        .collect();
    let split_ids = serde_json::to_string(
        &definitions
            .iter()
            .filter(|d| d.enabled)
            .map(|d| d.raw.as_str())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let totals = vec![0; definitions.len()];
    let ids = ids_json(&ids);
    metrics.retained_payload_bytes += ids.capacity()
        + split_ids.capacity()
        + model.capacity()
        + definitions.capacity() * size_of::<BulkDefinition>()
        + totals.capacity() * size_of::<u64>()
        + keys.capacity() * size_of::<(Vec<u8>, usize)>();
    metrics.retained_payload_bytes += definitions
        .iter()
        .map(|d| d.raw.capacity() + d.definition.bytes() + d.question.bytes())
        .sum::<usize>();
    metrics.retained_payload_bytes += keys.keys().map(Vec::capacity).sum::<usize>();
    BulkRead {
        definitions,
        keys,
        totals,
        states: HashMap::new(),
        ids,
        split_ids,
        model,
        metrics,
    }
}

fn stream_key<'a>(row: &'a rusqlite::Row<'_>) -> Result<(i64, &'a [u8])> {
    let ValueRef::Text(id) = row.get_ref(1)? else {
        return Err(SplitStoreError::InvalidInput);
    };
    Ok((row.get(0)?, id))
}

fn automatic_current(
    member: &rusqlite::Row<'_>,
    prediction: Option<&rusqlite::Row<'_>>,
    state: &BulkState,
    definition: &BulkDefinition,
    model: &str,
) -> Result<bool> {
    if !state.prepared || !sql_equal(member.get_ref(3)?, state.input.as_ref()) {
        return Ok(false);
    }
    let Some(prediction) = prediction else {
        return Ok(false);
    };
    Ok(sql_equal(prediction.get_ref(2)?, state.input.as_ref())
        && sql_equal(prediction.get_ref(3)?, definition.question.as_ref())
        && sql_equal(prediction.get_ref(4)?, ValueRef::Text(model.as_bytes()))
        && sql_equal(prediction.get_ref(5)?, ValueRef::Text(model.as_bytes()))
        && sql_equal(prediction.get_ref(6)?, member.get_ref(6)?))
}

fn bulk_member(
    member: &rusqlite::Row<'_>,
    prediction: Option<&rusqlite::Row<'_>>,
    work: &mut BulkRead,
) -> Result<()> {
    let (thread, raw) = stream_key(member)?;
    let Some(state) = work.states.get_mut(&thread) else {
        return Ok(());
    };
    let Some(&index) = work.keys.get(raw) else {
        return Ok(());
    };
    let definition = &work.definitions[index];
    if !sql_equal(member.get_ref(2)?, definition.definition.as_ref()) {
        return Ok(());
    }
    let manual: bool = member.get(4)?;
    if !manual && !automatic_current(member, prediction, state, definition, &work.model)? {
        return Ok(());
    }
    work.totals[index] = work.totals[index]
        .checked_add(1)
        .ok_or(SplitStoreError::InvalidInput)?;
    state.removed |= definition.removes && member.get::<_, bool>(5)? && (manual || state.complete);
    Ok(())
}

fn bulk_merge(
    conn: &Connection,
    work: &mut BulkRead,
    phase: &mut impl FnMut(BulkPhase) -> Result<()>,
) -> Result<()> {
    let mut members = conn.prepare_cached(MEMBERS)?;
    let mut member_rows = members.query(params![work.ids, work.split_ids])?;
    let mut member = member_rows.next()?;
    phase(BulkPhase::Membership)?;
    let mut predictions = conn.prepare_cached(PREDICTIONS)?;
    let mut prediction_rows = predictions.query(params![work.ids, work.split_ids])?;
    let mut prediction = prediction_rows.next()?;
    work.metrics.prediction_rows += usize::from(prediction.is_some());
    while let Some(row) = member {
        work.metrics.member_rows += 1;
        let key = stream_key(row)?;
        while let Some(next) = prediction {
            if stream_key(next)? >= key {
                break;
            }
            prediction = prediction_rows.next()?;
            work.metrics.prediction_rows += usize::from(prediction.is_some());
        }
        let matched = match prediction {
            Some(next) if stream_key(next)? == key => Some(next),
            _ => None,
        };
        bulk_member(row, matched, work)?;
        member = member_rows.next()?;
    }
    Ok(())
}

fn bulk_finish(work: &BulkRead, result: &mut SplitCounts) -> Result<()> {
    let removed = u64::try_from(work.states.values().filter(|state| state.removed).count())
        .map_err(|_| SplitStoreError::InvalidInput)?;
    result.unsorted = Some(
        work.metrics
            .inbox_rows
            .checked_sub(removed)
            .ok_or(SplitStoreError::InvalidInput)?,
    );
    let mut groups: Vec<_> = work
        .definitions
        .iter()
        .zip(&work.totals)
        .filter(|(_, total)| **total != 0)
        .collect();
    groups.sort_unstable_by_key(|(definition, _)| definition.rowid);
    // Match GROUP BY rowid emission: raw UUID aliases overwrite, rather than add, at output.
    for (definition, total) in groups {
        result.splits.insert(definition.id, Some(*total));
    }
    Ok(())
}

fn bulk_counts_with_phase(
    conn: &Connection,
    accounts: &[i64],
    mut phase: impl FnMut(BulkPhase) -> Result<()>,
) -> Result<(SplitCounts, BulkMetrics)> {
    snapshot_read(conn, |conn| {
        let state = match runtime(conn) {
            Ok(state) => Some(state),
            Err(SplitStoreError::NotReady) => None,
            Err(error) => return Err(error),
        };
        let ready = state.as_ref().is_some_and(|state| state.ready);
        let active = conn
            .query_row(
                "SELECT COALESCE(enabled=1 AND ready=1,0) FROM split_runtime WHERE singleton=1",
                [],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false);
        let (definitions, mut result) = bulk_definitions(conn, ready)?;
        // Validate every authoritative schema dependency even on the inactive fast path.
        // Fresh prepare detects schema loss without relying on a cached statement's next step.
        drop(conn.prepare(&counts_sql())?);
        phase(BulkPhase::Header)?;
        let mut metrics = BulkMetrics::default();
        let ids = bulk_eligible(conn, accounts, &mut metrics)?;
        result.unsorted = Some(metrics.inbox_rows);
        phase(BulkPhase::Eligibility)?;
        if !active {
            return Ok((result, metrics));
        }
        let mut work = bulk_work(
            definitions,
            ids,
            state.map(|state| state.model).unwrap_or_default(),
            metrics,
        );
        bulk_states(conn, &mut work)?;
        phase(BulkPhase::State)?;
        bulk_merge(conn, &mut work, &mut phase)?;
        bulk_finish(&work, &mut result)?;
        Ok((result, work.metrics))
    })
}

fn candidate_counts(conn: &Connection, accounts: &[i64]) -> Result<SplitCounts> {
    bulk_counts_with_phase(conn, accounts, |_| Ok(())).map(|(counts, _)| counts)
}

fn candidate_envelope_parity(conn: &Connection) {
    let tx = conn.unchecked_transaction().unwrap();
    for accounts in [&[1, 2][..], &[1][..], &[2][..], &[][..]] {
        assert_eq!(
            candidate_counts(&tx, accounts).unwrap(),
            counts(&tx, accounts).unwrap()
        );
    }
    tx.execute(
        "UPDATE split_definitions SET enabled=0 WHERE position=0",
        [],
    )
    .unwrap();
    let zero = candidate_counts(&tx, &[1, 2]).unwrap();
    assert_eq!(zero, counts(&tx, &[1, 2]).unwrap());
    assert!(zero.splits.values().any(|value| *value == Some(0)));
    tx.execute("UPDATE split_runtime SET ready=0", []).unwrap();
    let unknown = candidate_counts(&tx, &[1, 2]).unwrap();
    assert_eq!(unknown, counts(&tx, &[1, 2]).unwrap());
    assert!(unknown.splits.values().all(Option::is_none));
    tx.rollback().unwrap();
}

fn database_pages(conn: &Connection) -> (i64, i64, i64) {
    (
        conn.query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap(),
        conn.query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap(),
        conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))
            .unwrap(),
    )
}

type FixtureRows = Vec<Vec<Value>>;

fn fixture_rows(conn: &Connection, sql: &str, values: impl rusqlite::Params) -> FixtureRows {
    let mut statement = conn.prepare(sql).unwrap();
    let columns = statement.column_count();
    statement
        .query_map(values, |row| {
            (0..columns).map(|column| row.get(column)).collect()
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn measure_count_pair(conn: &Connection, expected: &SplitCounts) {
    let labels = [
        "bulk_paired_production_full_api",
        "bulk_paired_candidate_full_api",
    ];
    let mut samples = [Vec::with_capacity(SAMPLES), Vec::with_capacity(SAMPLES)];
    assert!(
        conn.is_autocommit(),
        "time each complete API's snapshot setup"
    );
    for round in 0..(3 + SAMPLES) {
        let order = [round % 2, 1 - round % 2];
        let mut pair = [0_u128; 2];
        for arm in order {
            let start = Instant::now();
            let actual = match arm {
                0 => counts(conn, &[1, 2]),
                _ => candidate_counts(conn, &[1, 2]),
            }
            .unwrap();
            pair[arm] = start.elapsed().as_micros();
            assert_eq!(&actual, expected);
            assert!(conn.is_autocommit());
            if round >= 3 {
                samples[arm].push(pair[arm]);
            }
        }
        if round >= 3 {
            println!(
                "split_query_pair sample={} first={} production_us={} candidate_us={} checks_timed=false",
                round - 3,
                labels[order[0]],
                pair[0],
                pair[1]
            );
        }
    }
    for (label, elapsed) in labels.into_iter().zip(&mut samples) {
        report_measurements(label, elapsed);
    }
}

fn snapshot_bulk_candidate(conn: &Connection) {
    const SCHEMA: &str = "SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name";
    let before = database_pages(conn);
    let schema = fixture_rows(conn, SCHEMA, []);
    println!(
        "split_query_candidate_context scope=fixture_only_full_api_equivalent sample_order=alternating warmup_pairs=3 measured_pairs=30 original_schema_and_indexes_preserved=true checks_timed=false"
    );
    bulk_parity::record_bulk_plan(conn);
    candidate_envelope_parity(conn);
    let baseline = counts(conn, &[1, 2]).unwrap();
    let (actual, metrics) = bulk_counts_with_phase(conn, &[1, 2], |_| Ok(())).unwrap();
    assert_eq!(actual, baseline);
    println!(
        "split_query_bulk_rows {metrics:?} memory_method=owned_payload_and_container_capacity_excludes_allocator_hash_control_sqlite_and_result_not_peak bounded_stream_rows=2 retained_membership_prediction_maps=0"
    );
    let changes = conn.total_changes();
    measure_count_pair(conn, &baseline);
    assert_eq!(conn.total_changes(), changes, "count APIs must not write");
    assert_eq!(fixture_rows(conn, SCHEMA, []), schema);
    let after = database_pages(conn);
    assert_eq!(after, before, "bulk experiment must not change storage");
    println!(
        "split_query_candidate_space before_page_size={} before_page_count={} before_freelist={} after_page_size={} after_page_count={} after_freelist={} allocated_growth_bytes=0 schema_and_index_set_unchanged=true",
        before.0, before.1, before.2, after.0, after.1, after.2
    );
}

#[test]
fn split_query_synthetic_10000_threads_20_splits_reports_measurements() {
    let (store, split) = synthetic_store();
    record_runtime(&store.conn);
    let custom = query(Some(split), &[1, 2]);
    let unsorted = query(None, &[1, 2]);
    assert_eq!(total(&store.conn, Some(split)), 5_000);
    assert_eq!(total(&store.conn, None), 7_500);
    measure_inbox_baseline(&store);
    let before = store.conn.total_changes();
    measure("custom_page", || {
        store.thread_page(&custom, PageAt::First).unwrap();
    });
    measure("custom_total", || {
        assert_eq!(total(&store.conn, Some(split)), 5_000);
    });
    measure("unsorted_page", || {
        store.thread_page(&unsorted, PageAt::First).unwrap();
    });
    measure("unsorted_total", || {
        assert_eq!(total(&store.conn, None), 7_500);
    });
    measure("all_sidebar_counts", || {
        let result = counts(&store.conn, &[1, 2]).unwrap();
        assert_eq!(result.unsorted, Some(7_500));
        assert_eq!(result.splits.len(), SPLITS);
        assert!(result.splits.values().all(|value| *value == Some(5_000)));
    });
    assert_eq!(
        store.conn.total_changes(),
        before,
        "render queries must not write"
    );
    explain(&store.conn, Some(split), "custom");
    explain(&store.conn, None, "unsorted");
    explain_count_sql(&store.conn, &counts_sql(), "all_sidebar_counts");
    snapshot_bulk_candidate(&store.conn);
}
