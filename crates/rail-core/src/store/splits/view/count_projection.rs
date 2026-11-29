//! Writer-owned optional sidebar counts. A never-enabled profile has no count objects.
//! The base projection, consent and model provenance remain authoritative.
mod budget;
#[cfg(test)]
mod budget_tests;
mod fences;
mod page;

pub(super) fn selected_sources_within_budget(
    conn: &rusqlite::Connection,
    id: i64,
) -> rusqlite::Result<bool> {
    page::within_budget(conn, &crate::store::view::ids_json(&[id]))
}
mod pending;
#[cfg(test)]
mod reward_tests;

use super::{CONSENTED, CURRENT_INCLUDED};
use crate::store::Store;
pub(crate) use budget::{budget_migration_shape, budget_only_update, finish_budget_migration};
use rusqlite::{Connection, OptionalExtension, Result, TransactionBehavior};

const ELIGIBLE:&str="SELECT EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1)
 AND EXISTS(SELECT 1 FROM split_accounts) AND NOT EXISTS(SELECT 1 FROM split_definitions WHERE enabled=1 LIMIT 1 OFFSET 20)";
const KNOWN:&str="SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='rail_count_v1_state')
 AND NOT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name GLOB 'rail_count_v*' AND name NOT GLOB 'rail_count_v1_*')";
const TOTALS:&str="WITH scope AS (SELECT value FROM json_each(?)), g AS
 (SELECT raw,sum(n) AS n FROM rail_count_v1_total WHERE account IN scope GROUP BY raw HAVING sum(n)>0)
 SELECT NULL,coalesce((SELECT sum(inbox-removed) FROM rail_count_v1_account WHERE account IN scope),0)
 UNION ALL SELECT d.id,g.n FROM g JOIN split_definitions d ON d.id=g.raw";
const LEDGER:&str="WITH scope AS (SELECT value FROM json_each(?)), per_account AS
 (SELECT account,raw,count(*) AS n FROM rail_count_v1_positive WHERE account IN scope GROUP BY account,raw),
 g AS (SELECT raw,sum(n) AS n FROM per_account GROUP BY raw)
 SELECT NULL,coalesce((SELECT sum(inbox-removed) FROM rail_count_v1_thread WHERE account IN scope),0)
 UNION ALL SELECT d.id,g.n FROM g JOIN split_definitions d ON d.id=g.raw";

#[cfg(any(test, feature = "test-gates"))]
pub(crate) fn timed(kind: &str, start: std::time::Instant) {
    if std::env::var_os("RAIL_TEST_COUNT_METRICS").is_some() {
        eprintln!(
            "rail_count_lock phase={kind} us={}",
            start.elapsed().as_micros()
        );
    }
}

pub(crate) fn installed(c: &Connection) -> bool {
    c.query_row(KNOWN, [], |r| r.get(0)).unwrap_or(false)
}

// SQLite's on-disk schema cookie is 32 bits. Previous v1 readers also reject
// this epoch until their existing full restore and reset succeeds.
const DORMANT_COOKIE: i64 = 1_i64 << 32;

fn disabled(c: &Connection) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=0)",
        [],
        |r| r.get(0),
    )
}

pub(crate) fn dormant(c: &Connection) -> bool {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM rail_count_v1_state WHERE id=1 AND version=1 AND cookie=?1)",
        [DORMANT_COOKIE],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Detach the previously verified source triggers and invalidate their published counts
/// in the caller's transaction. Authorization can expire while persisted splits are enabled.
pub(crate) fn retire(c: &Connection) -> Result<bool> {
    if !installed(c) || dormant(c) {
        return Ok(false);
    }
    let digest:Option<Vec<u8>>=c.query_row("SELECT shape FROM rail_count_v1_state WHERE id=1 AND version=1 AND typeof(shape)='blob' AND length(shape)=32",[],|r|r.get(0)).optional()?;
    let Some(digest) = digest else {
        return Ok(false);
    };
    // A new UNIQUE constraint makes future projection results unsafe, but does not
    // change the verified count objects that must stop observing ordinary writes.
    if shape(c)? != digest {
        return Ok(false);
    }
    let triggers:Vec<String>=c.prepare(&format!("SELECT name FROM main.sqlite_schema WHERE type='trigger' AND tbl_name IN {SOURCE_TABLES} AND name GLOB 'rail_count_v1_*' ORDER BY name"))?
        .query_map([],|r|r.get(0))?.collect::<Result<_>>()?;
    maintenance(c, || {
        c.execute(
            "UPDATE rail_count_v1_state SET cookie=?1,phase='reset',cursor=NULL,
            token=randomblob(16),global_dirty=1,ledger_ok=0,totals_ok=0 WHERE id=1",
            [DORMANT_COOKIE],
        )?;
        c.execute("DELETE FROM rail_count_v1_seal", [])?;
        for name in triggers {
            c.execute_batch(&format!(
                "DROP TRIGGER main.\"{}\"",
                name.replace('"', "\"\"")
            ))?;
        }
        Ok(())
    })?;
    Ok(true)
}

struct State {
    phase: String,
    cursor: Option<i64>,
    global: bool,
    ledger: bool,
    totals: bool,
}

fn state(c: &Connection) -> Result<Option<State>> {
    c.query_row("SELECT h.phase,h.cursor,h.global_dirty,h.ledger_ok,h.totals_ok
      FROM rail_count_v1_state h JOIN rail_count_v1_seal s ON s.id=h.id AND s.token=h.token AND s.published=h.published
      WHERE h.id=1 AND h.version=1 AND length(h.token)=16 AND typeof(h.token)='blob'
      AND typeof(h.seq)='integer' AND typeof(h.published)='integer' AND h.seq>=h.published
      AND h.cookie=(SELECT schema_version FROM pragma_schema_version)
      AND h.phase IN ('reset','scan','dirty','ready') AND (h.cursor IS NULL OR typeof(h.cursor)='integer')
      AND h.global_dirty IN(0,1) AND h.ledger_ok IN(0,1) AND h.totals_ok IN(0,1)
      AND NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance)",
      [],|r|Ok(State{phase:r.get(0)?,cursor:r.get(1)?,global:r.get(2)?,ledger:r.get(3)?,totals:r.get(4)?})).optional()
}

pub(super) fn repairing_inbox(c: &Connection) -> bool {
    page::personal_pending(c).is_ok_and(|repair| repair.is_some())
}

/// Called inside the same read snapshot as the canonical header and ordered split IDs.
pub(super) fn read_sql(c: &Connection) -> Option<&'static str> {
    if !installed(c) || !c.query_row(ELIGIBLE, [], |r| r.get::<_, bool>(0)).ok()? {
        return None;
    }
    let h = state(c).ok()??;
    if h.phase != "ready" || h.global {
        return None;
    }
    if page::personal_pending(c).ok()?.is_some() {
        return h.ledger.then(|| pending::repair_counts(c)).flatten();
    }
    let (current, dirty):(bool,bool)=c.query_row(
        "SELECT seq=published,EXISTS(SELECT 1 FROM rail_count_v1_dirty) FROM rail_count_v1_state WHERE id=1",
        [], |r|Ok((r.get(0)?,r.get(1)?))).ok()?;
    if dirty {
        return (h.totals && h.ledger).then(|| pending::select(c)).flatten();
    }
    if !current {
        return None;
    }
    if h.totals {
        Some(TOTALS)
    } else if h.ledger {
        Some(LEDGER)
    } else {
        None
    }
}

/// This native capability is needed only when explicitly modifying the maintenance lease.
/// All persistent source triggers work on ordinary SQLite connections without extensions.
fn maintenance<T>(c: &Connection, f: impl FnOnce() -> Result<T>) -> Result<T> {
    use rusqlite::functions::FunctionFlags;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct Lease<'a>(&'a Connection, Arc<AtomicBool>, bool);
    impl Drop for Lease<'_> {
        fn drop(&mut self) {
            if self.2 {
                let _ = self.0.execute_batch(
                    "ROLLBACK TO rail_count_maintenance; RELEASE rail_count_maintenance",
                );
            }
            self.1.store(false, Ordering::SeqCst);
            let _ = self.0.remove_function(c"rail_count_v1_guard", 0);
        }
    }
    let enabled = Arc::new(AtomicBool::new(true));
    let gate = Arc::clone(&enabled);
    c.create_scalar_function(
        c"rail_count_v1_guard",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        move |_| Ok(gate.load(Ordering::SeqCst)),
    )?;
    let mut lease = Lease(c, enabled, false);
    c.execute_batch("SAVEPOINT rail_count_maintenance")?;
    lease.2 = true;
    c.execute("INSERT INTO rail_count_v1_maintenance VALUES(1)", [])?;
    let out = f()?;
    c.execute("DELETE FROM rail_count_v1_maintenance", [])?;
    c.execute_batch("RELEASE rail_count_maintenance")?;
    lease.2 = false;
    Ok(out)
}

pub(crate) fn objects(c: &Connection) -> Result<()> {
    c.execute_batch(include_str!("count_projection/schema.sql"))?;
    fences::install(c)
}

const SOURCE_TABLES: &str = "('threads','messages','folders','message_folders','accounts','snoozes','snooze_messages','outbox','split_runtime','split_accounts','split_definitions','split_thread_state','split_memberships','split_predictions','split_personal_examples','split_reward_models')";

fn definition_digest(c: &Connection, sql: &str) -> Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let mut stmt = c.prepare(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        for i in 0..4 {
            let value: String = row.get(i)?;
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
    }
    Ok(digest.finalize().to_vec())
}

// A UNIQUE expression, partial index or changed table constraint can cause REPLACE
// to displace an owner our v1 BEFORE triggers cannot identify. Compare with an
// independently migrated schema, including every source conflict and trigger.
fn source_shape(c: &Connection) -> Result<Vec<u8>> {
    definition_digest(c,&format!("SELECT type,name,tbl_name,sql FROM main.sqlite_schema AS s
        WHERE tbl_name IN {SOURCE_TABLES} AND (type='table' OR
          (type='trigger' AND name NOT GLOB 'rail_count_v1_*') OR
          (type='index' AND sql IS NOT NULL AND EXISTS(SELECT 1 FROM pragma_index_list(s.tbl_name,'main') i WHERE i.name=s.name AND i.[unique])))
        ORDER BY type,name"))
}

fn supported_sources(c: &Connection) -> Result<bool> {
    use crate::store::migrations;
    use std::sync::OnceLock;
    const FIRST: i64 = 14;
    const LAST: i64 = 21;
    const LAYOUTS: usize = (LAST - FIRST + 1) as usize;
    static LEGACY: [[OnceLock<Vec<u8>>; 2]; LAYOUTS] =
        [const { [const { OnceLock::new() }; 2] }; LAYOUTS];
    static OPTIONAL: [OnceLock<Vec<u8>>; 2] = [const { OnceLock::new() }; 2];
    let source_version = migrations::split_layout_version(c)?;
    if !(FIRST..=LAST).contains(&source_version) {
        return Ok(false);
    }
    let versioned = source_version >= 17 && super::super::prediction_version::installed(c)?;
    let optional = c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?
        == migrations::LATEST_VERSION;
    let layouts = if optional {
        &OPTIONAL
    } else {
        &LEGACY[(source_version - FIRST) as usize]
    };
    let expected = &layouts[usize::from(versioned)];
    if expected.get().is_none() {
        let mut reference = Connection::open_in_memory()?;
        if optional {
            migrations::migrate(&mut reference).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let tx = reference.transaction()?;
            migrations::install_split_schema(&tx)?;
            tx.commit()?;
        } else {
            migrations::legacy::migrate_up_to(&mut reference, source_version)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
        }
        if versioned {
            super::super::prediction_version::install_objects(&reference)?;
        }
        let _ = expected.set(source_shape(&reference)?);
    }
    Ok(expected.get() == Some(&source_shape(c)?))
}

fn shape(c: &Connection) -> Result<Vec<u8>> {
    definition_digest(
        c,
        "SELECT type,name,tbl_name,sql FROM main.sqlite_schema WHERE name GLOB 'rail_count_v1_*' ORDER BY type,name",
    )
}

fn install(c: &Connection) -> Result<()> {
    objects(c)?;
    let digest = shape(c)?;
    maintenance(c, || {
        c.execute(
            "INSERT INTO rail_count_v1_state VALUES(1,1,randomblob(16),
            (SELECT schema_version FROM pragma_schema_version),0,0,'scan',NULL,0,1,1,?1)",
            [&digest],
        )?;
        c.execute_batch(
            "INSERT INTO rail_count_v1_seal SELECT id,token,published FROM rail_count_v1_state",
        )
    })
}

/// New lesson tables start empty. Extend a verified publication's source fences
/// and certify its new shape and DDL cookie in the migration transaction.
pub(crate) fn finish_fence_migration(c: &Connection, old_shape: &[u8], version: i64) -> Result<()> {
    if shape(c)? != old_shape || !supported_sources(c)? {
        return Ok(());
    }
    match version {
        18 => fences::personal(c)?,
        20 => fences::reward(c)?,
        _ => return Err(rusqlite::Error::InvalidQuery),
    }
    let digest = shape(c)?;
    maintenance(c, || {
        c.execute("UPDATE rail_count_v1_state SET cookie=(SELECT schema_version FROM pragma_schema_version),shape=?1 WHERE id=1",
            [&digest])?;
        Ok(())
    })
}

pub(crate) fn restore_before_fence_migration(c: &Connection) -> Result<()> {
    if installed(c)
        && let Some(digest) = stale_shape(c)?
    {
        restore(c, &digest)?;
    }
    Ok(())
}

fn stale_shape(c: &Connection) -> Result<Option<Vec<u8>>> {
    c.query_row("SELECT shape FROM rail_count_v1_state WHERE id=1 AND version=1 AND typeof(shape)='blob' AND length(shape)=32
        AND cookie<>(SELECT schema_version FROM pragma_schema_version)",[],|r|r.get(0)).optional()
}

/// Re-create only missing v1 scaffolding using compiled DDL. A mismatch rolls back every
/// tentative write. A missing large index is left for explicit repair rather than rebuilt
/// on a foreground open. Source rows and unknown projection namespaces are never rewritten.
fn restore(c: &Connection, digest: &[u8]) -> Result<bool> {
    if !supported_sources(c)? {
        return Ok(false);
    }
    for (table, index) in [
        ("rail_count_v1_positive", "rail_count_v1_grouped"),
        ("rail_count_v1_thread", "rail_count_v1_eligible"),
    ] {
        let missing: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)
            AND NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name=?2)",
            [table, index],
            |r| r.get(0),
        )?;
        if missing
            && c.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Ok(false);
        }
    }
    objects(c)?;
    if shape(c)? != digest {
        return Ok(false);
    }
    maintenance(c, || {
        c.execute_batch("UPDATE rail_count_v1_state SET global_dirty=1,cookie=(SELECT schema_version FROM pragma_schema_version) WHERE id=1;
        INSERT INTO rail_count_v1_seal SELECT id,token,published FROM rail_count_v1_state WHERE id=1
        ON CONFLICT(id) DO NOTHING;")
    })?;
    Ok(true)
}

pub(crate) fn restore_on_open(c: &mut Connection) -> Result<()> {
    if !installed(c) || dormant(c) || (!disabled(c)? && stale_shape(c)?.is_none()) {
        return Ok(());
    }
    c.busy_timeout(std::time::Duration::ZERO)?;
    let result = (|| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !installed(&tx) {
            return Ok(());
        }
        let off = disabled(&tx)?;
        if dormant(&tx) {
            return Ok(());
        }
        if off && retire(&tx)? {
            tx.commit()?;
            return Ok(());
        }
        if let Some(digest) = stale_shape(&tx)?
            && restore(&tx, &digest)?
        {
            if off && !retire(&tx)? {
                return Ok(());
            }
            tx.commit()?;
        }
        Ok(())
    })();
    c.busy_timeout(crate::store::BUSY_TIMEOUT)?;
    result
}

impl Store {
    /// A newly started writer has not received the current process's consent snapshot.
    /// A valid projection left active by its predecessor must stop observing ordinary mail.
    pub(crate) fn retire_counts_on_writer_start(&mut self) -> Result<()> {
        if installed(&self.conn) && !dormant(&self.conn) {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            if retire(&tx)? {
                tx.commit()?;
            }
        }
        Ok(())
    }

    /// One optional writer transaction. A true result schedules another quantum; a false
    /// result leaves the writer asleep until foreground work or the next configuration event.
    pub(crate) fn count_projection_step(&mut self) -> Result<bool> {
        if !self.conn.query_row(ELIGIBLE, [], |r| r.get::<_, bool>(0))? {
            self.count_projection_enabled = false;
            if !self.count_projection_watch || dormant(&self.conn) || !disabled(&self.conn)? {
                return Ok(false);
            }
        }
        self.conn.busy_timeout(std::time::Duration::ZERO)?;
        let result = self.count_projection_transaction();
        self.conn.busy_timeout(crate::store::BUSY_TIMEOUT)?;
        result
    }

    fn count_projection_transaction(&mut self) -> Result<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        #[cfg(any(test, feature = "test-gates"))]
        let acquired = std::time::Instant::now();
        if !tx.query_row(ELIGIBLE, [], |r| r.get::<_, bool>(0))? {
            if self.count_projection_watch && retire(&tx)? {
                tx.commit()?;
            }
            return Ok(false);
        }
        if !installed(&tx) {
            let collision: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name GLOB 'rail_count_v*')",
                [],
                |r| r.get(0),
            )?;
            if collision || !supported_sources(&tx)? {
                return Ok(false);
            }
            install(&tx)?;
            tx.commit()?;
            #[cfg(any(test, feature = "test-gates"))]
            timed("install", acquired);
            self.count_projection_enabled = true;
            self.count_projection_watch = true;
            return Ok(true);
        }
        self.count_projection_enabled = true;
        self.count_projection_watch = true;
        if let Some(digest) = stale_shape(&tx)? {
            if restore(&tx, &digest)? {
                tx.commit()?;
                return Ok(true);
            }
            return Ok(false);
        }
        let Some(h) = state(&tx)? else {
            return Ok(false);
        };
        let more = page::step(&tx, &h)?;
        tx.commit()?;
        #[cfg(any(test, feature = "test-gates"))]
        timed(&h.phase, acquired);
        Ok(more)
    }
}

/// Finish only a bounded set of trusted incremental deltas. Source triggers have already
/// fenced stale reads. Failure of optional maintenance leaves the source transaction valid.
pub(crate) fn foreground(c: &Connection) {
    let try_finish = || -> Result<()> {
        let Some(h) = state(c)? else {
            return Ok(());
        };
        if h.phase == "ready"
            && !h.global
            && h.ledger
            && h.totals
            && c.query_row(ELIGIBLE, [], |r| r.get::<_, bool>(0))?
        {
            page::foreground(c)?;
        }
        Ok(())
    };
    if let Err(err) = try_finish() {
        tracing::debug!(error=%err,"count maintenance deferred");
    }
}
