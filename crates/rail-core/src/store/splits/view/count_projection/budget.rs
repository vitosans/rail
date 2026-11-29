use rusqlite::{Connection, OptionalExtension, Result, Transaction, params};

use super::{State, installed, maintenance, shape, state, supported_sources};

/// Used by migrations whose DDL preserves all count inputs and source triggers.
pub(crate) fn budget_migration_shape(c: &Connection) -> Result<Option<Vec<u8>>> {
    if !installed(c) || state(c)?.is_none() || !supported_sources(c)? {
        return Ok(None);
    }
    let stored: Option<Vec<u8>> = c
        .query_row(
            "SELECT shape FROM rail_count_v1_state WHERE id=1 AND typeof(shape)='blob' AND length(shape)=32",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let actual = shape(c)?;
    Ok(stored.filter(|digest| *digest == actual))
}

pub(crate) fn finish_budget_migration(c: &Connection, old_shape: &[u8]) -> Result<()> {
    if supported_sources(c)? && shape(c)? == old_shape {
        maintenance(c, || {
            c.execute(
                "UPDATE rail_count_v1_state SET cookie=(SELECT schema_version FROM pragma_schema_version) WHERE id=1",
                [],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

struct CountProgress {
    state: State,
    token: Vec<u8>,
    seq: i64,
    published: i64,
    generation: i64,
    model: String,
}

fn count_progress(c: &Connection) -> Result<Option<CountProgress>> {
    if !installed(c) {
        return Ok(None);
    }
    let Some(state) = state(c)?.filter(|h| !h.global && h.ledger && h.totals) else {
        return Ok(None);
    };
    c.query_row(
        "SELECT h.token,h.seq,h.published,r.generation,r.model FROM rail_count_v1_state h,split_runtime r
         WHERE h.id=1 AND r.singleton=1 AND r.enabled=1 AND r.ready=1 AND h.seq<?1",
        [i64::MAX - 2],
        |r| Ok(CountProgress { state, token: r.get(0)?, seq: r.get(1)?, published: r.get(2)?,
            generation: r.get(3)?, model: r.get(4)? }),
    ).optional()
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
               AND EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1 AND generation=?6 AND model=?7)
             RETURNING published",
            params![old.seq, old.published, old.token, old.state.phase, old.state.cursor, old.generation, old.model],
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
