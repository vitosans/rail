//! The calendar outbox, read without writing: an account's depth by state, when its next row
//! can be sent, and the rows the user sees in the queue.

use rusqlite::params_from_iter;

use super::calendar_outbox::{CalendarOutboxRow, WAITS_FOR_NONE};
use super::calendar_outbox_row::{COLUMNS, read_row};
use super::{Store, StoreError};
use crate::ops::CalendarQueueDepth;

impl Store {
    /// The account's rows waiting to be sent (`queued`), being sent now (`sending`) and refused
    /// (`failed`). A sent row, which waits only for a re-read to show its change, counts
    /// nowhere.
    ///
    /// # Errors
    /// The store's.
    pub fn calendar_queue_depth(&self, account_id: i64) -> Result<CalendarQueueDepth, StoreError> {
        let counts: [i64; 3] = self.conn.query_row(
            "SELECT count(CASE WHEN state = 'pending' THEN 1 END),
               count(CASE WHEN state = 'inflight' THEN 1 END),
               count(CASE WHEN state = 'failed' THEN 1 END)
             FROM calendar_outbox WHERE account_id = ?1",
            [account_id],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]),
        )?;
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        Ok(CalendarQueueDepth {
            queued: count(counts[0]),
            sending: count(counts[1]),
            failed: count(counts[2]),
        })
    }

    /// The earliest `not_before` of a pending row that a claim can take once it is due: a row
    /// that waits for an older one of its occurrence or series is left out, so a sender
    /// sleeping until this time is not woken for a row it cannot take. An expired row counts,
    /// since the claim that falls due fails it. `None` when no row can be sent.
    ///
    /// # Errors
    /// The store's.
    pub fn calendar_next_due(&self, account_id: i64) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT min(o.not_before) FROM calendar_outbox o
                 WHERE o.account_id = ?1 AND o.state = 'pending' AND {WAITS_FOR_NONE}"
            ),
            [account_id],
            |r| r.get(0),
        )?)
    }

    /// Every row of the accounts `account_ids`, in every state, sent ones too, by id. A row
    /// whose change this build cannot read is listed without it.
    ///
    /// # Errors
    /// The store's, or a row whose kind, scope or state this build does not name.
    pub fn calendar_writes(
        &self,
        account_ids: &[i64],
    ) -> Result<Vec<CalendarOutboxRow>, StoreError> {
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let marks = vec!["?"; account_ids.len()].join(", ");
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM calendar_outbox WHERE account_id IN ({marks}) ORDER BY id"
        ))?;
        let rows = statement.query_map(params_from_iter(account_ids), read_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
