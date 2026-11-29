//! A page holds the writer for at most sixteen complete thread projections; background
//! discard removes at most 64 physical rows. Every continuation re-reads durable state.
use super::{CONSENTED, State, maintenance};
use rusqlite::{Connection, OptionalExtension, Result, params};

const PAGE: i64 = 16;
const FOREGROUND: i64 = 4;

fn ids(c: &Connection, sql: &str, values: impl rusqlite::Params) -> Result<Vec<i64>> {
    c.prepare(sql)?.query_map(values, |r| r.get(0))?.collect()
}

fn synchronized(c: &Connection) -> Result<bool> {
    c.query_row("SELECT seq=published AND NOT EXISTS(SELECT 1 FROM rail_count_v1_dirty) FROM rail_count_v1_state WHERE id=1",[],|r|r.get(0))
}

pub(super) struct InboxRepair {
    account: i64,
    removed: i64,
    cursor: Option<i64>,
}

pub(super) fn personal_pending(c: &Connection) -> Result<Option<InboxRepair>> {
    if crate::store::splits::personal::legacy(c)? {
        return Ok(None);
    }
    c.prepare_cached("SELECT account,removed,cursor FROM rail_count_v1_personal_pending ORDER BY account LIMIT 1")?
        .query_row([], |r| Ok(InboxRepair { account: r.get(0)?, removed: r.get(1)?, cursor: r.get(2)? }))
        .optional()
}

// The index orders by account, Inbox membership, removal flag and then thread
// rowid. A lesson can change the removal flag. Visit both buckets; a row that
// crosses into an already visited bucket was just projected or marked dirty.
const REPAIR_PAGE: &str =
    "SELECT thread FROM rail_count_v1_thread INDEXED BY rail_count_v1_eligible
    WHERE account=?1 AND inbox=1 AND removed=?2 AND thread>=?3 ORDER BY thread LIMIT ?4";

fn repair_inbox(c: &Connection, repair: &InboxRepair) -> Result<()> {
    let first = repair
        .cursor
        .map_or(Some(i64::MIN), |last| last.checked_add(1));
    if let Some(first) = first {
        let page = ids(
            c,
            REPAIR_PAGE,
            params![repair.account, repair.removed, first, PAGE],
        )?;
        if let Some(last) = page.last() {
            project(c, &page)?;
            c.execute(
                "UPDATE rail_count_v1_personal_pending SET cursor=?2 WHERE account=?1",
                params![repair.account, last],
            )?;
            return Ok(());
        }
    }
    if repair.removed == 0 {
        c.execute(
            "UPDATE rail_count_v1_personal_pending SET removed=1,cursor=NULL WHERE account=?1",
            [repair.account],
        )?;
    } else {
        c.execute(
            "DELETE FROM rail_count_v1_personal_pending WHERE account=?1",
            [repair.account],
        )?;
    }
    Ok(())
}

pub(super) fn step(c: &Connection, h: &State) -> Result<bool> {
    let repair = personal_pending(c)?;
    if repair.is_none()
        && h.phase == "ready"
        && !h.global
        && synchronized(c)?
        && (h.ledger || h.totals)
    {
        return Ok(false);
    }
    maintenance(c, || {
        if h.global || !h.ledger || !h.totals {
            // Switch token before clearing. Raw writers that cannot identify all affected
            // owners force another restart instead of advancing a potentially mixed epoch.
            c.execute_batch("UPDATE rail_count_v1_state SET phase='reset',cursor=NULL,global_dirty=0,
                ledger_ok=1,totals_ok=1,token=randomblob(16) WHERE id=1;
                UPDATE rail_count_v1_seal SET token=(SELECT token FROM rail_count_v1_state WHERE id=1) WHERE id=1;")?;
            return Ok(true);
        }
        match h.phase.as_str() {
            "reset" => discard(c),
            "scan" => scan(c, h.cursor),
            "dirty" | "ready" => {
                if let Some(repair) = &repair {
                    repair_inbox(c, repair)?;
                    Ok(true)
                } else {
                    drain(c)
                }
            }
            _ => Ok(false),
        }
    })
}

fn discard(c: &Connection) -> Result<bool> {
    for (table, key) in [
        ("positive", "thread,raw"),
        ("thread", "thread"),
        ("total", "account,raw"),
        ("account", "account"),
    ] {
        let deleted = c.execute(
            &format!(
                "DELETE FROM rail_count_v1_{table} WHERE ({key}) IN (
           SELECT {key} FROM rail_count_v1_{table} LIMIT 64)"
            ),
            [],
        )?;
        if deleted > 0 {
            return Ok(true);
        }
    }
    c.execute(
        "UPDATE rail_count_v1_state SET phase='scan',cursor=NULL WHERE id=1",
        [],
    )?;
    Ok(true)
}

fn scan(c: &Connection, cursor: Option<i64>) -> Result<bool> {
    let page = match cursor {
        None => ids(c, "SELECT id FROM threads ORDER BY id LIMIT ?1", [PAGE])?,
        Some(last) => ids(
            c,
            "SELECT id FROM threads WHERE id>?1 ORDER BY id LIMIT ?2",
            [last, PAGE],
        )?,
    };
    if let Some(last) = page.last() {
        project(c, &page)?;
        c.execute(
            "UPDATE rail_count_v1_state SET cursor=?1 WHERE id=1",
            [last],
        )?;
    } else {
        c.execute(
            "UPDATE rail_count_v1_state SET phase='dirty' WHERE id=1",
            [],
        )?;
    }
    Ok(true)
}

fn drain(c: &Connection) -> Result<bool> {
    let pending = ids(
        c,
        "SELECT thread FROM rail_count_v1_dirty ORDER BY thread LIMIT ?1",
        [PAGE],
    )?;
    if !pending.is_empty() {
        project(c, &pending)?;
    }
    publish(c)
}

/// Return true when at least one more page is required. The empty pending set and
/// both generations are certified while still holding the same IMMEDIATE transaction.
fn publish(c: &Connection) -> Result<bool> {
    let n = c.execute(
        "UPDATE rail_count_v1_state SET phase='ready',published=seq
        WHERE id=1 AND global_dirty=0 AND ledger_ok=1 AND totals_ok=1
        AND NOT EXISTS(SELECT 1 FROM rail_count_v1_dirty)",
        [],
    )?;
    if n == 1 {
        let n=c.execute("UPDATE rail_count_v1_seal SET published=(SELECT published FROM rail_count_v1_state WHERE id=1)
            WHERE id=1 AND token=(SELECT token FROM rail_count_v1_state WHERE id=1)",[])?;
        if n != 1 {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    Ok(n == 0)
}

pub(super) fn foreground(c: &Connection) -> Result<()> {
    if personal_pending(c)?.is_some() || synchronized(c)? {
        return Ok(());
    }
    let pending = ids(
        c,
        "SELECT thread FROM rail_count_v1_dirty ORDER BY thread LIMIT ?1",
        [FOREGROUND + 1],
    )?;
    if pending.len() > FOREGROUND as usize {
        return Ok(());
    }
    maintenance(c, || {
        if !pending.is_empty() {
            project(c, &pending)?;
        }
        publish(c).map(|_| ())
    })
}

/// Keep old debits, new credits, cursor/dirty clearance and epoch publication in one
/// transaction. No source or foreign-key cascades can delete the captured old contributions.
pub(super) fn within_budget(c: &Connection, list: &str) -> Result<bool> {
    // Bound dependent work as well as the number of thread keys. An unusually dense
    // thread leaves counts canonical. No authoritative write or progress is lost.
    let dense:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM json_each(?1) q WHERE
        EXISTS(SELECT 1 FROM messages WHERE thread_id=q.value LIMIT 1 OFFSET 512) OR
        EXISTS(SELECT 1 FROM split_memberships WHERE thread_id=q.value LIMIT 1 OFFSET 64) OR
        EXISTS(SELECT 1 FROM threads t JOIN snoozes s ON s.account_id=t.account_id AND s.thread_remote=t.remote_id
          WHERE t.id=q.value AND EXISTS(SELECT 1 FROM snooze_messages sm WHERE sm.snooze_id=s.id LIMIT 1 OFFSET 512)))",
        [&list],|r|r.get(0))?;
    if dense {
        return Ok(false);
    }
    let dense_folders:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM messages m WHERE m.thread_id IN(SELECT value FROM json_each(?1))
        AND EXISTS(SELECT 1 FROM message_folders mf WHERE mf.message_id=m.id LIMIT 1 OFFSET 128))",
        [&list],|r|r.get(0))?;
    Ok(!dense_folders)
}

fn project(c: &Connection, page: &[i64]) -> Result<()> {
    let list = crate::store::view::ids_json(page);
    if !within_budget(c, &list)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let scope = "(SELECT value FROM json_each(?1))";
    let statement = |sql: &str| c.execute(&sql.replace("PAGE_IDS", scope), [&list]);
    statement("UPDATE rail_count_v1_account AS a SET inbox=a.inbox-o.i,removed=a.removed-o.r FROM
        (SELECT account,sum(inbox) i,sum(removed) r FROM rail_count_v1_thread WHERE thread IN PAGE_IDS GROUP BY account) o WHERE a.account=o.account")?;
    statement("UPDATE rail_count_v1_total AS t SET n=t.n-o.n FROM
        (SELECT account,raw,count(*) n FROM rail_count_v1_positive WHERE thread IN PAGE_IDS GROUP BY account,raw) o
        WHERE t.account=o.account AND t.raw=o.raw")?;
    statement("DELETE FROM rail_count_v1_positive WHERE thread IN PAGE_IDS")?;
    statement("DELETE FROM rail_count_v1_thread WHERE thread IN PAGE_IDS")?;
    statement(&format!(
        "INSERT INTO rail_count_v1_thread SELECT t.id,t.account_id,(({}) AND NOT ({})),0 FROM threads t WHERE t.id IN PAGE_IDS",
        crate::store::view::IN_INBOX,
        crate::store::snoozes::HELD_POINT
    ))?;
    let (included, removes) =
        super::super::count_clauses(c).map_err(|_| rusqlite::Error::InvalidQuery)?;
    statement(&format!("INSERT INTO rail_count_v1_positive(thread,raw,account,safe)
        SELECT m.thread_id,d.id,(SELECT account FROM rail_count_v1_thread WHERE thread=m.thread_id),coalesce(({removes}),0)
        FROM split_memberships m {included} AND m.thread_id IN
        (SELECT t.id FROM threads t JOIN rail_count_v1_thread l ON l.thread=t.id WHERE t.id IN PAGE_IDS AND l.inbox=1 AND {CONSENTED})"))?;
    statement("UPDATE rail_count_v1_thread SET removed=EXISTS(
        SELECT 1 FROM rail_count_v1_positive p WHERE p.thread=rail_count_v1_thread.thread AND p.safe=1) WHERE thread IN PAGE_IDS")?;
    statement("INSERT INTO rail_count_v1_account SELECT account,sum(inbox),sum(removed) FROM rail_count_v1_thread WHERE thread IN PAGE_IDS GROUP BY account
        ON CONFLICT(account) DO UPDATE SET inbox=inbox+excluded.inbox,removed=removed+excluded.removed")?;
    statement("INSERT INTO rail_count_v1_total SELECT account,raw,count(*) FROM rail_count_v1_positive WHERE thread IN PAGE_IDS GROUP BY account,raw
        ON CONFLICT(account,raw) DO UPDATE SET n=n+excluded.n")?;
    statement("DELETE FROM rail_count_v1_dirty WHERE thread IN PAGE_IDS")?;
    Ok(())
}
