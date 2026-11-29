//! Update split membership in the same transaction that processes an outbox action.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{
    OutboxOutcome, OutboxRow, OutboxWrite, claim_next, complete, enqueue, fail, one, recover,
    release, remove_pending, retry,
};
use crate::ops::Action;
use crate::store::{Store, StoreError, outbox_drafts::draft_write, snoozes, splits, sync_write};

/// A completed send can change the meaning of its source conversation even when its draft row
/// disappears. Read the source before the outbox action commits.
fn completed_send_thread(tx: &Transaction, row: &OutboxRow) -> Result<Option<i64>, StoreError> {
    Ok(tx
        .query_row(
            "SELECT COALESCE(m.thread_id,t.id) FROM drafts d
         LEFT JOIN messages m ON m.account_id=d.account_id AND m.remote_id=d.source_remote_id
         LEFT JOIN threads t ON t.id=d.thread_id AND t.account_id=d.account_id
         WHERE d.id=?1 AND d.account_id=?2",
            params![row.draft_id, row.account_id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten())
}

/// Resolve identities before outbox completion/deletion can erase their source rows.
fn split_affected(
    tx: &Transaction,
    write: &OutboxWrite,
) -> Result<(BTreeSet<i64>, BTreeSet<i64>), StoreError> {
    let mut touched = BTreeSet::new();
    let mut semantic = BTreeSet::new();
    let rows = match write {
        OutboxWrite::Enqueue(new) => {
            touched.extend(&new.threads);
            Vec::new()
        }
        OutboxWrite::Snooze(new) => {
            touched.extend(&new.threads);
            Vec::new()
        }
        OutboxWrite::Unsnooze { threads, .. } => {
            touched.extend(threads);
            Vec::new()
        }
        OutboxWrite::Complete { id, .. }
        | OutboxWrite::Fail { id, .. }
        | OutboxWrite::Retry { id, .. } => vec![*id],
        OutboxWrite::Undo { rows } => rows.iter().map(|row| row.row).collect(),
        _ => Vec::new(),
    };
    for id in rows {
        if let Some(row) = one(tx, id)? {
            touched.extend(&row.thread_ids);
            if matches!(write, OutboxWrite::Complete { .. })
                && matches!(row.action, Action::Send { .. })
            {
                semantic.extend(completed_send_thread(tx, &row)?);
            }
        }
    }
    touched.extend(&semantic);
    Ok((touched, semantic))
}

impl Store {
    /// One outbox write in one `IMMEDIATE` transaction.
    pub fn outbox_write(
        &mut self,
        write: &OutboxWrite,
        now: i64,
    ) -> Result<OutboxOutcome, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = self.unobserved_mail.before(&tx);
        let affected = self
            .splits_active
            .then(|| split_affected(&tx, write))
            .transpose()?;
        let outcome = apply(&tx, write, now)?;
        if let Some((mut touched, semantic)) = affected {
            if let OutboxOutcome::Woke { threads } = &outcome {
                touched.extend(threads);
            }
            sync_write::refresh_splits(&tx, &touched, &semantic)?;
            if self.count_projection_enabled {
                splits::view::count_projection::foreground(&tx);
            }
        }
        self.unobserved_mail.commit(tx, before)?;
        Ok(outcome)
    }
}

fn apply(tx: &Transaction, write: &OutboxWrite, now: i64) -> Result<OutboxOutcome, StoreError> {
    Ok(match write {
        OutboxWrite::Enqueue(new) => {
            let (rows, applied) =
                enqueue(tx, new)?.map_or((Vec::new(), 0), |(id, n)| (vec![id], n));
            OutboxOutcome::Enqueued { rows, applied }
        }
        OutboxWrite::Claim { account_id } => {
            OutboxOutcome::Claimed(claim_next(tx, *account_id, now)?)
        }
        OutboxWrite::Complete { id, draft_consumed } => {
            complete(tx, *id, *draft_consumed, now)?;
            OutboxOutcome::Done
        }
        OutboxWrite::Fail { id, failure } => {
            let (gave_up, row) = fail(tx, *id, failure)?;
            OutboxOutcome::Failed { gave_up, row }
        }
        OutboxWrite::Release { id } => {
            release(tx, *id)?;
            OutboxOutcome::Done
        }
        OutboxWrite::Undo { rows } => {
            let (undone, too_late) = remove_pending(tx, rows)?;
            OutboxOutcome::Undone { undone, too_late }
        }
        OutboxWrite::Retry { id, client_token } => {
            OutboxOutcome::Retried(retry(tx, *id, client_token, now)?)
        }
        OutboxWrite::Recover { account_id } => OutboxOutcome::Recovered(recover(tx, *account_id)?),
        OutboxWrite::DraftSendAttempted { .. }
        | OutboxWrite::DraftSave { .. }
        | OutboxWrite::DraftDelete(_)
        | OutboxWrite::CompletePush { .. }
        | OutboxWrite::DraftImport { .. } => draft_write(tx, write, now)?,
        OutboxWrite::Snooze(new) => snoozes::snooze(tx, new, now)?,
        OutboxWrite::Unsnooze {
            account_id,
            threads,
        } => snoozes::clear(tx, *account_id, threads, now)?,
        OutboxWrite::Wake { account_id } => snoozes::wake(tx, *account_id, now)?,
    })
}

#[cfg(test)]
mod tests {
    use crate::ops::Action;
    use crate::store::apply_local_tests::{enqueue, seeded, thread, undo};
    use crate::store::outbox::OutboxOutcome;

    #[test]
    fn enqueue_and_undo_need_no_split_runtime_when_disabled() {
        let mut store = seeded();
        let thread_id = thread(&store, "t1");
        // Shadow any installed schema so a split runtime lookup fails at prepare time.
        store
            .conn()
            .execute_batch("CREATE TEMP TABLE split_runtime (unexpected INTEGER)")
            .unwrap();
        let row = enqueue(
            &mut store,
            Action::Star { on: true },
            vec![thread_id],
            "star",
        );
        assert!(matches!(
            undo(&mut store, vec![row]),
            OutboxOutcome::Undone { undone, too_late } if undone == [row] && too_late.is_empty()
        ));
    }
}
