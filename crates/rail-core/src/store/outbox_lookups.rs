//! What the outbox worker looks up before it sends a row: the provider ids of threads and
//! folders, and whether a set of labels is still the account's.

use std::collections::BTreeSet;

use rusqlite::params;

use super::outbox::json;
use super::{Store, StoreError};

impl Store {
    /// The provider ids of the threads of `threads` the store still holds for the account.
    pub fn thread_remotes(
        &self,
        account_id: i64,
        threads: &[i64],
    ) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT remote_id FROM threads WHERE account_id = ?1
             AND id IN (SELECT value FROM json_each(?2)) ORDER BY id",
        )?;
        let rows = stmt.query_map(params![account_id, json(&threads)], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// True when every id of `labels` is one of the account's labels (kind `label` or `user`).
    pub fn user_labels(&self, account_id: i64, labels: &[i64]) -> Result<bool, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM folders WHERE account_id = ?1 AND kind IN ('label', 'user')
             AND id IN (SELECT value FROM json_each(?2))",
            params![account_id, json(&labels)],
            |r| r.get(0),
        )?;
        let distinct: BTreeSet<i64> = labels.iter().copied().collect();
        Ok(usize::try_from(n).unwrap_or(0) == distinct.len())
    }

    /// The provider id of one of the account's folders.
    pub fn folder_remote(
        &self,
        account_id: i64,
        folder_id: i64,
    ) -> Result<Option<String>, StoreError> {
        super::targets::folder_remote_in(&self.conn, account_id, folder_id)
    }
}
