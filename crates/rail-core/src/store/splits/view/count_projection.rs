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

use super::{CURRENT_INCLUDED, consented_sql};
use crate::store::Store;
pub(crate) use budget::budget_only_update;
use rusqlite::{Connection, OptionalExtension, Result, TransactionBehavior};

fn eligible(c: &Connection) -> Result<bool> {
    let consent = crate::store::splits::consent::current_sql("a");
    c.prepare_cached(&format!(
        "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1)
         AND EXISTS(SELECT 1 FROM split_accounts a WHERE {consent})
         AND NOT EXISTS(SELECT 1 FROM split_definitions WHERE enabled=1 LIMIT 1 OFFSET 20)"
    ))?
    .query_row([], |row| row.get(0))
}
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

// Outside SQLite's 32-bit schema cookie range, even when the cookie wraps.
const DORMANT_COOKIE: i64 = 1_i64 << 32;

fn disabled(c: &Connection) -> Result<bool> {
    let consent = crate::store::splits::consent::current_sql("a");
    c.prepare_cached(&format!(
        "SELECT NOT EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1)
            OR NOT EXISTS(SELECT 1 FROM split_accounts a WHERE {consent})"
    ))?
    .query_row([], |row| row.get(0))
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
    if !c
        .prepare("SELECT 1 FROM rail_count_v1_state WHERE id=1 AND version=1")?
        .exists([])?
    {
        return Ok(false);
    }
    maintenance(c, || {
        c.execute(
            "UPDATE rail_count_v1_state SET cookie=?1,phase='reset',cursor=NULL,
            token=randomblob(16),global_dirty=1,ledger_ok=0,totals_ok=0 WHERE id=1",
            [DORMANT_COOKIE],
        )?;
        c.execute("DELETE FROM rail_count_v1_seal", [])?;
        detach_triggers(c, true)?;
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
    if !installed(c) || !eligible(c).ok()? {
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

// A REPLACE can delete an existing row without firing its DELETE triggers. Only
// admit the conflict keys for which our source fences capture displaced owners.
fn supported_sources(c: &Connection) -> Result<bool> {
    if !c
        .prepare(
            "SELECT 1 FROM main.sqlite_schema WHERE type='trigger'
        AND name='split_invalidate_body' AND tbl_name='messages'",
        )?
        .exists([])?
    {
        return Ok(false);
    }
    let sql = format!(
        "SELECT s.name, i.origin, i.partial,
            (SELECT group_concat(coalesce(x.name,'!expression'), ',' ORDER BY x.seqno)
             FROM pragma_index_xinfo(i.name,'main') x WHERE x.key),
            (SELECT count(*) FROM pragma_index_xinfo(i.name,'main') x
             WHERE x.key AND x.coll <> 'BINARY')
         FROM main.sqlite_schema s CROSS JOIN pragma_index_list(s.name,'main') i
         WHERE s.type='table' AND s.name IN {SOURCE_TABLES} AND i.[unique]"
    );
    let mut stmt = c.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        let origin: String = row.get(1)?;
        let columns: String = row.get(3)?;
        if origin == "c"
            || row.get::<_, bool>(2)?
            || row.get::<_, i64>(4)? != 0
            || !known_conflict(&table, &columns)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn known_conflict(table: &str, columns: &str) -> bool {
    matches!(
        (table, columns),
        ("threads" | "messages" | "folders", "account_id,remote_id")
            | ("accounts", "address")
            | ("outbox", "client_token")
            | ("message_folders", "message_id,folder_id")
            | ("snoozes", "account_id,thread_remote")
            | ("snooze_messages", "snooze_id,message_remote")
            | ("split_thread_state", "incarnation")
            | ("split_definitions", "id")
            | (
                "split_predictions" | "split_memberships" | "split_personal_examples",
                "thread_id,split_id"
            )
            | ("split_reward_models", "account_id,split_id")
    )
}

fn install(c: &Connection) -> Result<()> {
    objects(c)?;
    maintenance(c, || {
        c.execute(
            "INSERT INTO rail_count_v1_state VALUES(1,1,randomblob(16),
            (SELECT schema_version FROM pragma_schema_version),0,0,'scan',NULL,0,1,1)",
            [],
        )?;
        c.execute_batch(
            "INSERT INTO rail_count_v1_seal SELECT id,token,published FROM rail_count_v1_state",
        )
    })
}

fn schema_changed(c: &Connection) -> Result<bool> {
    c.prepare(
        "SELECT 1 FROM rail_count_v1_state WHERE id=1 AND version=1
        AND cookie<>(SELECT schema_version FROM pragma_schema_version)",
    )?
    .exists([])
}

/// Names and parent tables come from the versioned installer. Compare object
/// identity before dropping a trigger, even when a database has been extended.
fn detach_triggers(c: &Connection, sources_only: bool) -> Result<bool> {
    use std::sync::OnceLock;
    static OWNED: OnceLock<Vec<(String, String)>> = OnceLock::new();
    if OWNED.get().is_none() {
        let triggers = crate::store::migrations::count_triggers()
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let _ = OWNED.set(triggers);
    }
    let triggers = OWNED.get().ok_or(rusqlite::Error::InvalidQuery)?;
    let mut lookup = c.prepare(
        "SELECT type='trigger' AND name=?1 AND tbl_name=?2 FROM main.sqlite_schema
         WHERE name=?1 COLLATE NOCASE",
    )?;
    for (name, table) in triggers {
        if sources_only && table.starts_with("rail_count_v1_") {
            continue;
        }
        match lookup
            .query_row([name, table], |row| row.get(0))
            .optional()?
        {
            Some(true) => c.execute_batch(&format!(
                "DROP TRIGGER main.\"{}\"",
                name.replace('"', "\"\"")
            ))?,
            Some(false) if !sources_only => return Ok(false),
            _ => {}
        }
    }
    Ok(true)
}

// Rebuild missing cache scaffolding. Reads use authoritative memberships until
// every cached contribution has been rescanned under the new schema cookie.
fn restore(c: &Connection) -> Result<bool> {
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
    // Existing triggers could have been replaced while the cookie was stale.
    // Reinstall Rail's definitions before certifying a new count publication.
    if !detach_triggers(c, false)? {
        return Ok(false);
    }
    objects(c)?;
    maintenance(c, || {
        c.execute_batch("UPDATE rail_count_v1_state SET global_dirty=1,cookie=(SELECT schema_version FROM pragma_schema_version) WHERE id=1;
        INSERT INTO rail_count_v1_seal SELECT id,token,published FROM rail_count_v1_state WHERE id=1
        ON CONFLICT(id) DO NOTHING;")
    })?;
    Ok(true)
}

pub(crate) fn restore_on_open(c: &mut Connection) -> Result<()> {
    if !installed(c) || dormant(c) || (!disabled(c)? && !schema_changed(c)?) {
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
        if schema_changed(&tx)? && restore(&tx)? {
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
        if !eligible(&self.conn)? {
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
        if !eligible(&tx)? {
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
        if schema_changed(&tx)? {
            if restore(&tx)? {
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
        if h.phase == "ready" && !h.global && h.ledger && h.totals && eligible(c)? {
            page::foreground(c)?;
        }
        Ok(())
    };
    if let Err(err) = try_finish() {
        tracing::debug!(error=%err,"count maintenance deferred");
    }
}
