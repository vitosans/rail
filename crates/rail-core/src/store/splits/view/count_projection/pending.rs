//! Count the current values of a bounded set of dirty threads inside the reader's
//! existing snapshot. Old contributions remain available until the writer replaces
//! them and the corresponding totals together, deleting each dirty key atomically.
use super::{CURRENT_INCLUDED, consented_sql, page};
use rusqlite::Connection;
use std::sync::OnceLock;

const LIMIT: i64 = 128;

/// Forgetting a lesson can invalidate every split decision in its account, while
/// leaving Inbox membership intact. The certified ledger locates the selected
/// accounts' Inbox threads; dirty keys cover new arrivals and account moves.
pub(super) fn repair_counts(c: &Connection) -> Option<&'static str> {
    let overflow: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM rail_count_v1_dirty LIMIT 1 OFFSET ?1)",
            [LIMIT],
            |r| r.get(0),
        )
        .ok()?;
    if overflow {
        return None;
    }
    static BASE: OnceLock<String> = OnceLock::new();
    static PERSONAL: OnceLock<String> = OnceLock::new();
    let clauses = super::super::count_clauses(c).ok()?;
    let sql = if clauses.0 == CURRENT_INCLUDED {
        &PERSONAL
    } else {
        &BASE
    };
    Some(sql.get_or_init(|| {
        let scope = format!(
            "t.id IN (SELECT k.thread FROM json_each(?1) a CROSS JOIN rail_count_v1_thread k
                INDEXED BY rail_count_v1_eligible WHERE k.account=a.value AND k.inbox=1
                UNION ALL SELECT thread FROM rail_count_v1_dirty)
             AND +t.account_id IN (SELECT value FROM json_each(?1)) AND {}",
            super::super::inbox_eligible_point_sql()
        );
        super::super::counts::aggregate_counts_sql(&scope, clauses)
    }))
}

pub(super) fn select(c: &Connection) -> Option<&'static str> {
    let (n, ids): (i64, String) = c
        .query_row(
            "SELECT count(*),json_group_array(thread)
        FROM (SELECT thread FROM rail_count_v1_dirty LIMIT ?1)",
            [LIMIT + 1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    if n == 0 || n > LIMIT || !page::within_budget(c, &ids).ok()? {
        return None;
    }
    static BASE: OnceLock<String> = OnceLock::new();
    static PERSONAL: OnceLock<String> = OnceLock::new();
    let (included, removes) = super::super::count_clauses(c).ok()?;
    let query = if included == CURRENT_INCLUDED {
        &PERSONAL
    } else {
        &BASE
    };
    Some(query.get_or_init(|| sql(included, removes)))
}

fn sql(included: &str, removes: &str) -> String {
    // CROSS JOIN preserves point probes from the capped key set. Apply scope to old
    // and new account IDs independently to handle moves, deletion and rowid reuse.
    format!("/* pending */ WITH
        scope(account) AS MATERIALIZED (SELECT DISTINCT value FROM json_each(?)),
        dirty(thread) AS MATERIALIZED (SELECT thread FROM rail_count_v1_dirty),
        inbox(id,account_id) AS MATERIALIZED (SELECT t.id,t.account_id FROM dirty k
            CROSS JOIN threads t ON t.id=k.thread WHERE t.account_id IN scope
            AND ({inbox}) AND NOT ({held})),
        current(raw,thread,safe) AS MATERIALIZED (SELECT d.id,m.thread_id,coalesce(({removes}),0)
            FROM inbox t CROSS JOIN split_memberships m ON m.thread_id=t.id
            {included} AND {consent}),
        net(raw,n) AS (SELECT raw,n FROM rail_count_v1_total WHERE account IN scope
            UNION ALL SELECT p.raw,-count(*) FROM dirty k
            CROSS JOIN rail_count_v1_positive p ON p.thread=k.thread WHERE p.account IN scope GROUP BY p.raw
            UNION ALL SELECT raw,count(*) FROM current GROUP BY raw),
        grouped(raw,n) AS (SELECT raw,sum(n) FROM net GROUP BY raw HAVING sum(n)>0)
        SELECT NULL,coalesce((SELECT sum(inbox-removed) FROM rail_count_v1_account WHERE account IN scope),0)
            -coalesce((SELECT sum(o.inbox-o.removed) FROM dirty k
                CROSS JOIN rail_count_v1_thread o ON o.thread=k.thread WHERE o.account IN scope),0)
            +(SELECT count(*) FROM inbox)-(SELECT count(DISTINCT thread) FROM current WHERE safe=1)
        UNION ALL SELECT d.id,g.n FROM grouped g JOIN split_definitions d ON d.id=g.raw",
        consent=consented_sql(),inbox=crate::store::view::IN_INBOX,held=crate::store::snoozes::HELD_POINT)
}
