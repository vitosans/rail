//! Opt-in, disposable validation of the accepted conditional-prediction query.
//! Production SQL and the rejected87 fixture remain independent.
use super::*;
use crate::error::ErrorClass;
use crate::store::splits::{DirtyReason, SplitWrite};

#[path = "view_prediction_probe_tests/cases.rs"]
mod cases;
#[path = "view_prediction_probe_tests/fixture.rs"]
mod fixture;
#[path = "view_prediction_probe_tests/mechanism.rs"]
mod mechanism;
#[path = "view_prediction_probe_tests/production_counts.rs"]
mod production_counts;
#[path = "view_prediction_probe_tests/s08.rs"]
mod s08;
#[path = "view_prediction_probe_tests/timing.rs"]
mod timing;
#[path = "view_prediction_probe_tests/wal.rs"]
mod wal;
#[path = "view_prediction_probe_tests/writers.rs"]
mod writers;

const BASELINE_SQL_SHA: &str = "e1db77d2cbfd04f1162d7cf51f0a54c66b30d454f638b9282d5464a4b30fc459";
const CANDIDATE_SQL_SHA: &str = "06e7481f38ff2be509fe78d378160cafeb318b8b8290011d19b5eda3c220f539";

const CANDIDATE_CURRENT: &str = "JOIN split_definitions d ON d.id=m.split_id\nJOIN split_thread_state s ON s.thread_id=m.thread_id\nJOIN split_runtime r ON r.singleton=1\nWHERE r.enabled=1 AND r.ready=1 AND d.enabled=1 AND m.kind='included'\n  AND m.definition_hash=d.definition_hash\n  AND CASE\n    WHEN m.source IN ('conversation','sender','domain') THEN 1\n    WHEN m.source='jev' AND s.prepared_revision=s.dirty_revision\n      AND m.input_hash=s.input_hash THEN EXISTS (\n        SELECT 1 FROM split_predictions p\n        WHERE p.thread_id=m.thread_id AND p.split_id=m.split_id\n          AND p.input_hash=s.input_hash AND p.question_hash=d.question_hash\n          AND p.requested_model=r.model AND p.returned_model=r.model\n          AND p.probability=m.probability\n      )\n    ELSE 0 END";

fn candidate_sql() -> String {
    let removes = "d.remove_from_unsorted=1 AND m.removal_safe=1
        AND (m.source IN ('conversation','sender','domain','filter') OR s.completeness='complete')";
    format!(
        "WITH inbox AS MATERIALIZED (
           SELECT t.id,t.account_id FROM threads t WHERE {}
         ), current AS MATERIALIZED (
           SELECT m.thread_id,d.rowid AS definition_key,({removes}) AS removes
           FROM split_memberships m {CANDIDATE_CURRENT}
           AND m.thread_id IN (SELECT t.id FROM inbox t WHERE {CONSENTED})
         )
         SELECT NULL,(SELECT count(*) FROM inbox)-
           (SELECT count(DISTINCT thread_id) FROM current WHERE removes)
         UNION ALL SELECT d.id,c.total FROM
           (SELECT definition_key,count(*) AS total FROM current GROUP BY definition_key) c
           JOIN split_definitions d ON d.rowid=c.definition_key",
        inbox_scope_sql()
    )
}

fn candidate_counts(conn: &Connection, accounts: &[i64]) -> Result<SplitCounts> {
    candidate_counts_with_phase(conn, accounts, |_, _| Ok(()))
}

fn candidate_counts_with_phase(
    conn: &Connection,
    accounts: &[i64],
    mut checkpoint: impl FnMut(&Connection, CountPhase) -> Result<()>,
) -> Result<SplitCounts> {
    snapshot_read(conn, |conn| {
        let ready = match runtime(conn) {
            Ok(state) => state.ready,
            Err(SplitStoreError::NotReady) => false,
            Err(error) => return Err(error),
        };
        checkpoint(conn, CountPhase::HeaderRead)?;
        let ids: Vec<String> = conn
            .prepare("SELECT id FROM split_definitions ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        checkpoint(conn, CountPhase::IdsRead)?;
        let mut splits = BTreeMap::new();
        for id in ids {
            let id = id.parse().map_err(|_| SplitStoreError::InvalidInput)?;
            splits.insert(id, ready.then_some(0));
        }
        let mut result = SplitCounts {
            unsorted: Some(0),
            splits,
        };
        read_candidate_counts(conn, accounts, &mut result, &mut checkpoint)?;
        Ok(result)
    })
}

fn read_candidate_counts(
    conn: &Connection,
    accounts: &[i64],
    result: &mut SplitCounts,
    checkpoint: &mut impl FnMut(&Connection, CountPhase) -> Result<()>,
) -> Result<()> {
    let mut statement = conn.prepare_cached(&candidate_sql())?;
    let mut rows = statement.query([ids_json(accounts)])?;
    checkpoint(conn, CountPhase::BeforeAggregate)?;
    let mut first = true;
    while let Some(row) = rows.next()? {
        if first {
            checkpoint(conn, CountPhase::FirstAggregateRow)?;
            first = false;
        }
        let id: Option<String> = row.get(0)?;
        let total: i64 = row.get(1)?;
        let total = u64::try_from(total).map_err(|_| SplitStoreError::InvalidInput)?;
        if let Some(id) = id {
            let id = id.parse().map_err(|_| SplitStoreError::InvalidInput)?;
            result.splits.insert(id, Some(total));
        } else {
            result.unsorted = Some(total);
        }
    }
    Ok(())
}

#[test]
#[ignore = "sole runner: separately admitted plan-only artifact capture"]
fn split_query_prediction_probe_plan_preflight() {
    mechanism::preflight();
}

#[test]
#[ignore = "sole runner: separately admitted full PhaseA contract"]
fn split_query_prediction_probe_phase_a_contract() {
    mechanism::preflight();
    cases::run();
    println!(
        "prediction_probe_phase_a assertions_complete=true independent_plan_review_required=true timing_executions=0 vm_step=retired api_owned_wal_interleaving=assertions_complete"
    );
}

#[test]
#[ignore = "sole runner: separately admitted actual-count WAL contract"]
fn split_query_prediction_probe_wal_contract() {
    wal::run();
}

#[test]
#[ignore = "sole runner: separate PhaseB admission after independent PhaseA acceptance"]
fn split_query_prediction_probe_full_api_measurement() {
    timing::run();
}
