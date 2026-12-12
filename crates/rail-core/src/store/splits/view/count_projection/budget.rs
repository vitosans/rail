use rusqlite::{Connection, OptionalExtension, Result, Transaction, params};

use super::{State, installed, maintenance, state};

struct CountProgress {
    state: State,
    token: Vec<u8>,
    seq: i64,
    published: i64,
    generation: i64,
}

fn count_progress(c: &Connection) -> Result<Option<CountProgress>> {
    if !installed(c) {
        return Ok(None);
    }
    let Some(state) = state(c)?.filter(|h| !h.global && h.ledger && h.totals) else {
        return Ok(None);
    };
    c.query_row(
        "SELECT h.token,h.seq,h.published,r.generation FROM rail_count_v1_state h,split_runtime r
         WHERE h.id=1 AND r.singleton=1 AND r.enabled=1 AND r.ready=1 AND h.seq<?1",
        [i64::MAX - 2],
        |r| {
            Ok(CountProgress {
                state,
                token: r.get(0)?,
                seq: r.get(1)?,
                published: r.get(2)?,
                generation: r.get(3)?,
            })
        },
    )
    .optional()
}

fn preserve_progress(c: &Connection, old: &CountProgress) -> Result<()> {
    maintenance(c, || {
        // Only the two runtime UPDATE fences may have fired. Keep outstanding dirty rows
        // and the scan cursor. Advance the seal only for an already synchronized publication.
        let published: Option<i64> = c.query_row(
            "UPDATE rail_count_v1_state SET global_dirty=0,published=CASE
               WHEN phase='ready' AND published=?1 AND NOT EXISTS(SELECT 1 FROM rail_count_v1_dirty) THEN seq ELSE published END
             WHERE id=1 AND seq=?1+2 AND published=?2 AND token=?3 AND phase=?4 AND cursor IS ?5
               AND global_dirty=1 AND ledger_ok=1 AND totals_ok=1 AND cookie=(SELECT schema_version FROM pragma_schema_version)
               AND EXISTS(SELECT 1 FROM rail_count_v1_seal WHERE id=1 AND token=?3 AND published=?2)
               AND EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1 AND generation=?6)
             RETURNING published",
            params![old.seq, old.published, old.token, old.state.phase, old.state.cursor, old.generation],
            |r| r.get(0),
        ).optional()?;
        if let Some(published) = published
            && published != old.published
            && c.execute("UPDATE rail_count_v1_seal SET published=?1 WHERE id=1 AND token=?2 AND published=?3",
                params![published, old.token, old.published])? != 1
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        Ok(())
    })
}

/// A cap-only configuration revision fires two runtime fences even though every count
/// input is unchanged. The caller wraps the single runtime UPDATE in its transaction.
pub(crate) fn budget_only_update<T, E>(
    tx: &Transaction<'_>,
    update: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let progress = count_progress(tx).unwrap_or_default();
    let result = update()?;
    if let Some(progress) = progress
        && let Err(error) = preserve_progress(tx, &progress)
    {
        tracing::debug!(%error, "optional count publication deferred after budget change");
    }
    Ok(result)
}
