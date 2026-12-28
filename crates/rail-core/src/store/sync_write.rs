//! `Store::apply`: one sync batch in one transaction. Only the writer thread calls it.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::types::ToSql;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::snoozes::NOT_SNOOZED;
use super::{Store, StoreError, rollup};
use crate::provider::{Body, Envelope, Mailbox, Relabel, RemoteFolder, RemoteId};
use crate::sync::batch::{Batch, BatchOutcome, Origin, Prune, ResumeToken, StateUpdate, Sweep};

const UPSERT: &str = "INSERT INTO messages (account_id, thread_id, remote_id, message_id,
    in_reply_to, references_ids, subject, from_json, to_json, cc_json, bcc_json, date, snippet,
    is_read, is_starred, is_draft, size, internal_date, origin, searched_at, synced_at,
    from_text, to_text, reply_to_json)
  VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19,
    ?20, ?21, ?22, ?23, ?24)
  ON CONFLICT(account_id, remote_id) DO UPDATE SET
    thread_id = excluded.thread_id, message_id = excluded.message_id,
    in_reply_to = excluded.in_reply_to, references_ids = excluded.references_ids,
    subject = excluded.subject, from_json = excluded.from_json, to_json = excluded.to_json,
    cc_json = excluded.cc_json, bcc_json = excluded.bcc_json, date = excluded.date,
    snippet = excluded.snippet, is_read = excluded.is_read, is_starred = excluded.is_starred,
    is_draft = excluded.is_draft, size = excluded.size, internal_date = excluded.internal_date,
    origin = CASE WHEN excluded.origin = 'sync' THEN 'sync' ELSE messages.origin END,
    searched_at = COALESCE(excluded.searched_at, messages.searched_at),
    synced_at = COALESCE(excluded.synced_at, messages.synced_at),
    from_text = excluded.from_text, to_text = excluded.to_text,
    reply_to_json = excluded.reply_to_json
  RETURNING id";

/// `[]`-style JSON of Rail's own types; serialising them cannot fail.
fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "[]".to_string())
}

/// Mailboxes as the full-text index holds them: `Name address` for each, separated by single
/// spaces; only the address when the name is missing or empty. Nothing is escaped (the FTS
/// tokenizer splits on controls and punctuation). Migration 0005 computes the same text in
/// SQL for rows written before it; the two must stay byte for byte equal.
pub(crate) fn address_text<'a>(mailboxes: impl IntoIterator<Item = &'a Mailbox>) -> String {
    let parts: Vec<String> = mailboxes
        .into_iter()
        .map(|m| match m.name.as_deref() {
            None | Some("") => m.address.clone(),
            Some(name) => format!("{name} {}", m.address),
        })
        .collect();
    parts.join(" ")
}

impl Store {
    /// Whether a sweep at this point could delete mail. The final page's pending upserts
    /// may still account for some of these rows.
    pub(crate) fn has_sweep_candidates(
        &self,
        account: i64,
        sweep: Sweep,
    ) -> Result<bool, StoreError> {
        let query = format!(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE {})",
            sweep_condition()
        );
        let start = sweep.window_start_ms.unwrap_or(i64::MIN);
        Ok(self
            .conn
            .query_row(&query, params![account, sweep.started_at, start], |r| {
                r.get(0)
            })?)
    }

    /// Apply `batch` in one `IMMEDIATE` transaction, recomputing rollups for the threads it
    /// touched. Any failure rolls all of it back.
    pub fn apply(&mut self, batch: &Batch, now: i64) -> Result<BatchOutcome, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let account = batch.account_id;
        let mut touched = BTreeSet::new();
        let mut outcome = BatchOutcome::default();
        if let Some(start) = batch.begin_delta_inventory {
            begin_delta_inventory(&tx, account, start)?;
        }
        if let Some(folders) = &batch.folders {
            store_folders(&tx, account, folders, batch.partial_folders)?;
        }
        outcome.upserted = write_messages(&tx, batch, now, &mut touched)?;
        outcome.deleted = delete(&tx, account, &batch.deletes, &mut touched)?
            + delete_gone_from_inbox(&tx, account, &batch.gone_from_inbox, &mut touched)?;
        // Fresh server state settles the threads' failed actions.
        outcome.failed_cleared = super::outbox::clear_failed(&tx, account, &touched)?;
        for (id, body) in &batch.bodies {
            store_body(&tx, account, id, body, now, &mut touched)?;
        }
        mark_searched(&tx, account, &batch.searched, now)?;
        if let Some(sweep) = batch.sweep {
            outcome.swept = sweep_unseen(&tx, account, sweep, &mut touched)?;
        }
        if let Some(prune) = batch.prune {
            outcome.pruned = prune_old(&tx, account, prune, &mut touched)?;
        }
        // Before the waiting actions are applied again: a snooze's own archive never hides it.
        outcome.snoozes_due = incoming_snoozes(&tx, batch, now)?;
        // The conflict rule: actions still waiting for Gmail stay on top of what it said.
        super::apply_local::reapply_live(&tx, account, &touched)?;
        super::snoozes::settle_woken(&tx, account, &touched)?;
        let deleted = rollup::refresh(&tx, &touched)?;
        // A thread the rollup deleted leaves the outbox before its rowid can be reused.
        super::apply_local::forget_threads(&tx, &deleted)?;
        update_state(&tx, account, &batch.state)?;
        #[cfg(test)]
        if batch.poison {
            return Err(StoreError::Sqlite(rusqlite::Error::InvalidQuery));
        }
        tx.commit()?;
        Ok(outcome)
    }
}

/// Per-batch id lookup cache for `write_messages` so repeated folder and thread ids within one
/// sync page avoid redundant SQLite round-trips.
#[derive(Default)]
struct BatchCache {
    folders: HashMap<String, i64>,
    threads: HashMap<String, i64>,
}

/// The batch's messages, in the order that keeps ids straight: new and changed envelopes,
/// then provider ids that changed (a move), then folder and flag changes. How many envelopes
/// were written.
fn write_messages(
    tx: &Transaction,
    batch: &Batch,
    now: i64,
    touched: &mut BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let account = batch.account_id;
    let mut cache = BatchCache::default();
    for envelope in &batch.upserts {
        upsert(
            tx,
            account,
            envelope,
            batch.origin,
            now,
            touched,
            &mut cache,
        )?;
    }
    for (old, new) in &batch.moves {
        move_message(tx, account, old, new, touched)?;
    }
    for change in &batch.relabels {
        relabel(tx, account, change, touched, &mut cache)?;
    }
    Ok(batch.upserts.len())
}

/// Mail the batch put in the inbox brings a snoozed thread back early: how many snoozes that
/// made due.
fn incoming_snoozes(tx: &Transaction, batch: &Batch, now: i64) -> Result<usize, StoreError> {
    let arrived: Vec<&str> = (batch.upserts.iter().map(|e| e.remote_id.as_str()))
        .chain(batch.relabels.iter().map(|r| r.remote_id.as_str()))
        .collect();
    super::snoozes::incoming(tx, batch.account_id, &arrived, now)
}

/// A message that moved in its mailbox keeps its local row (and so its folder links, body and
/// thread) but takes its new provider id.
fn move_message(
    tx: &Transaction,
    account: i64,
    old: &RemoteId,
    new: &RemoteId,
    touched: &mut BTreeSet<i64>,
) -> Result<(), StoreError> {
    if let Some((id, thread_id)) = message_row(tx, account, old)? {
        if let Some((existing_id, existing_thread)) = message_row(tx, account, new)?
            && existing_id != id
        {
            // A concurrent sync already inserted the destination row; drop the duplicate so
            // the moved row keeps its rowid (referenced by in-flight outbox reversals) and body.
            // A forward saved from the duplicate names it by row id, which the next insert may
            // reuse: it follows the surviving row, the same provider message.
            super::draft_parts::remap_part_message(tx, account, existing_id, id)?;
            tx.execute("DELETE FROM messages WHERE id = ?1", [existing_id])?;
            touched.insert(existing_thread);
        }
        tx.execute(
            "UPDATE messages SET remote_id = ?2 WHERE id = ?1",
            params![id, new],
        )?;
        super::apply_local::keep_folder_of_moved(tx, account, id)?;
        touched.insert(thread_id);
    }
    tx.execute(
        "UPDATE drafts SET source_remote_id = ?2 WHERE account_id = ?1 AND source_remote_id = ?3",
        params![account, new, old],
    )?;
    super::draft_parts::follow_move(tx, account, old, new)?;
    Ok(())
}

/// A previous pass can share the new inventory's Unix second. Only fresh observations
/// may count toward its sweep, even if the wall clock moved backwards.
fn begin_delta_inventory(tx: &Transaction, account: i64, start: i64) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE messages SET synced_at = NULL
         WHERE account_id = ?1 AND origin = 'sync' AND synced_at >= ?2",
        params![account, start],
    )?;
    Ok(())
}

fn store_folders(
    tx: &Transaction,
    account: i64,
    folders: &[RemoteFolder],
    partial: bool,
) -> Result<(), StoreError> {
    for folder in folders {
        tx.execute(
            "INSERT INTO folders (account_id, remote_id, name, kind) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(account_id, remote_id) DO UPDATE SET name = excluded.name, kind = excluded.kind",
            params![account, folder.remote_id, folder.name, folder.kind.as_str()],
        )?;
    }
    // A second pass: a child may be listed before its parent.
    for folder in folders {
        tx.execute(
            "UPDATE folders SET parent_id = (SELECT p.id FROM folders p
                 WHERE p.account_id = ?1 AND p.remote_id = ?3)
             WHERE account_id = ?1 AND remote_id = ?2",
            params![account, folder.remote_id, folder.parent],
        )?;
    }
    if partial {
        return Ok(());
    }
    let keep: HashSet<&str> = folders.iter().map(|f| f.remote_id.as_str()).collect();
    let mut stmt = tx.prepare("SELECT id, remote_id FROM folders WHERE account_id = ?1")?;
    let rows: Vec<(i64, String)> = stmt
        .query_map(params![account], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let stale = rows
        .into_iter()
        .filter(|(_, remote)| !keep.contains(remote.as_str()));
    for (id, _) in stale {
        // `message_folders` rows cascade; the messages stay.
        tx.execute("DELETE FROM folders WHERE id = ?1", params![id])?;
    }
    Ok(())
}

/// The folder row for `remote`; a label Rail has not seen yet gets a placeholder named after
/// its id, which the next labels step renames.
fn folder_id(
    tx: &Transaction,
    account: i64,
    remote: &str,
    cache: &mut BatchCache,
) -> Result<i64, StoreError> {
    if let Some(&id) = cache.folders.get(remote) {
        return Ok(id);
    }
    tx.prepare_cached(
        "INSERT INTO folders (account_id, remote_id, name, kind) VALUES (?1, ?2, ?2, 'label')
         ON CONFLICT(account_id, remote_id) DO NOTHING",
    )?
    .execute(params![account, remote])?;
    let id: i64 = tx
        .prepare_cached("SELECT id FROM folders WHERE account_id = ?1 AND remote_id = ?2")?
        .query_row(params![account, remote], |r| r.get(0))?;
    cache.folders.insert(remote.to_string(), id);
    Ok(id)
}

/// `(message id, thread id)` of a stored message.
fn message_row(
    tx: &Transaction,
    account: i64,
    remote: &str,
) -> Result<Option<(i64, i64)>, StoreError> {
    Ok(tx
        .prepare_cached(
            "SELECT id, thread_id FROM messages WHERE account_id = ?1 AND remote_id = ?2",
        )?
        .query_row(params![account, remote], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}

fn thread_row(
    tx: &Transaction,
    account: i64,
    remote: &str,
    cache: &mut BatchCache,
) -> Result<i64, StoreError> {
    if let Some(&id) = cache.threads.get(remote) {
        return Ok(id);
    }
    tx.prepare_cached(
        "INSERT INTO threads (account_id, remote_id) VALUES (?1, ?2)
         ON CONFLICT(account_id, remote_id) DO NOTHING",
    )?
    .execute(params![account, remote])?;
    let id: i64 = tx
        .prepare_cached("SELECT id FROM threads WHERE account_id = ?1 AND remote_id = ?2")?
        .query_row(params![account, remote], |r| r.get(0))?;
    cache.threads.insert(remote.to_string(), id);
    Ok(id)
}

fn upsert(
    tx: &Transaction,
    account: i64,
    env: &Envelope,
    origin: Origin,
    now: i64,
    touched: &mut BTreeSet<i64>,
    cache: &mut BatchCache,
) -> Result<(), StoreError> {
    let existing = message_row(tx, account, &env.remote_id)?;
    if let Some((_, old_thread)) = existing {
        touched.insert(old_thread);
    }
    let thread = thread_row(tx, account, &env.thread_id, cache)?;
    let message = write_envelope(tx, account, thread, env, origin, now)?;
    super::addresses::remember(tx, env, now)?;
    if existing.is_some() {
        tx.prepare_cached("DELETE FROM message_folders WHERE message_id = ?1")?
            .execute(params![message])?;
    }
    for remote in &env.folders {
        add_folder(tx, account, message, remote, cache)?;
    }
    touched.insert(thread);
    Ok(())
}

/// Insert or update the `messages` row of `env` in `thread`, returning its rowid.
fn write_envelope(
    tx: &Transaction,
    account: i64,
    thread: i64,
    env: &Envelope,
    origin: Origin,
    now: i64,
) -> Result<i64, StoreError> {
    let (searched, synced) = match origin {
        Origin::Search => (Some(now), None),
        Origin::Sync => (None, Some(now)),
    };
    let id: i64 = tx.prepare_cached(UPSERT)?.query_row(
        params![
            account,
            thread,
            env.remote_id,
            env.message_id,
            env.in_reply_to,
            json(&env.references),
            env.subject,
            json(&env.from),
            json(&env.to),
            json(&env.cc),
            json(&env.bcc),
            env.date,
            env.snippet,
            env.is_read,
            env.is_starred,
            env.is_draft,
            env.size,
            env.internal_date,
            origin.as_str(),
            searched,
            synced,
            address_text(&env.from),
            address_text(env.to.iter().chain(&env.cc).chain(&env.bcc)),
            json(&env.reply_to)
        ],
        |r| r.get(0),
    )?;
    Ok(id)
}

fn add_folder(
    tx: &Transaction,
    account: i64,
    message: i64,
    remote: &str,
    cache: &mut BatchCache,
) -> Result<(), StoreError> {
    let folder = folder_id(tx, account, remote, cache)?;
    tx.prepare_cached(
        "INSERT OR IGNORE INTO message_folders (message_id, folder_id) VALUES (?1, ?2)",
    )?
    .execute(params![message, folder])?;
    Ok(())
}

fn relabel(
    tx: &Transaction,
    account: i64,
    change: &Relabel,
    touched: &mut BTreeSet<i64>,
    cache: &mut BatchCache,
) -> Result<(), StoreError> {
    let Some((message, thread)) = message_row(tx, account, &change.remote_id)? else {
        return Ok(());
    };
    for remote in &change.add_folders {
        add_folder(tx, account, message, remote, cache)?;
    }
    for remote in &change.remove_folders {
        tx.prepare_cached(
            "DELETE FROM message_folders WHERE message_id = ?1 AND folder_id =
               (SELECT id FROM folders WHERE account_id = ?2 AND remote_id = ?3)",
        )?
        .execute(params![message, account, remote])?;
    }
    if let Some(read) = change.read {
        tx.prepare_cached("UPDATE messages SET is_read = ?2 WHERE id = ?1")?
            .execute(params![message, read])?;
    }
    if let Some(starred) = change.starred {
        tx.prepare_cached("UPDATE messages SET is_starred = ?2 WHERE id = ?1")?
            .execute(params![message, starred])?;
    }
    touched.insert(thread);
    Ok(())
}

fn delete(
    tx: &Transaction,
    account: i64,
    ids: &[RemoteId],
    touched: &mut BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let mut deleted = 0;
    for id in ids {
        if let Some((message, thread)) = message_row(tx, account, id)? {
            tx.execute("DELETE FROM messages WHERE id = ?1", params![message])?;
            touched.insert(thread);
            deleted += 1;
        }
    }
    Ok(deleted)
}

/// Delete the `ids` a listing of the inbox no longer found, each only if it is certain that
/// the listing is why it is missing. Judged here, in the transaction that deletes, so that
/// nothing changes between the check and the delete:
/// - the message is in the inbox now. Mail Rail moved out of it (archived, trashed, moved)
///   keeps its inbox id when the server gives no new one; the inbox not listing it says
///   nothing, and Rail's row is the only copy it shows.
/// - no outbox row waits on or is sending for its thread. A move in progress has left the
///   inbox before its new id is stored, and deleting the thread would drop the action.
fn delete_gone_from_inbox(
    tx: &Transaction,
    account: i64,
    ids: &[RemoteId],
    touched: &mut BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let mut gone = tx.prepare_cached(
        "DELETE FROM messages WHERE account_id = ?1 AND remote_id = ?2
           AND EXISTS (SELECT 1 FROM message_folders mf JOIN folders f ON f.id = mf.folder_id
                       WHERE mf.message_id = messages.id AND f.kind = 'inbox')
           AND NOT EXISTS (SELECT 1 FROM outbox o, json_each(o.thread_ids) t
                           WHERE o.state IN ('pending', 'inflight')
                             AND t.value = messages.thread_id)
         RETURNING thread_id",
    )?;
    let mut deleted = 0;
    for id in ids {
        if let Some(thread) = (gone.query_row(params![account, id], |r| r.get(0))).optional()? {
            touched.insert(thread);
            deleted += 1;
        }
    }
    Ok(deleted)
}

fn store_body(
    tx: &Transaction,
    account: i64,
    remote: &str,
    body: &Body,
    now: i64,
    touched: &mut BTreeSet<i64>,
) -> Result<(), StoreError> {
    let Some((message, thread)) = message_row(tx, account, remote)? else {
        return Ok(());
    };
    let links = (!body.links.is_empty()).then(|| json(&body.links));
    let vouched = (!body.vouched_domains.is_empty()).then(|| json(&body.vouched_domains));
    tx.execute(
        "UPDATE messages SET body_text = ?2, body_html = ?3, body_fetched_at = ?4, links = ?5,
                             vouched_domains = ?6
         WHERE id = ?1",
        params![message, body.text, body.html, now, links, vouched],
    )?;
    touched.insert(thread);
    // A list the provider could not give says nothing: the stored one stays.
    if body.attachments_unknown {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM attachments WHERE message_id = ?1",
        params![message],
    )?;
    for a in &body.attachments {
        tx.execute(
            "INSERT INTO attachments (message_id, remote_part_id, filename, mime_type, size,
                                      plain_file, content_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                message,
                a.part_id,
                a.filename,
                a.mime_type,
                a.size,
                a.plain_file,
                a.content_id
            ],
        )?;
    }
    Ok(())
}

fn mark_searched(
    tx: &Transaction,
    account: i64,
    ids: &[RemoteId],
    now: i64,
) -> Result<(), StoreError> {
    for id in ids {
        tx.execute(
            "UPDATE messages SET searched_at = ?3 WHERE account_id = ?1 AND remote_id = ?2 AND origin = 'search'",
            params![account, id, now],
        )?;
    }
    Ok(())
}

/// Delete the messages `condition` selects, noting their threads first.
fn delete_where(
    tx: &Transaction,
    condition: &str,
    args: &[&dyn ToSql],
    touched: &mut BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let mut stmt = tx.prepare(&format!(
        "SELECT DISTINCT thread_id FROM messages WHERE {condition}"
    ))?;
    for thread in stmt.query_map(args, |r| r.get::<_, i64>(0))? {
        touched.insert(thread?);
    }
    Ok(tx.execute(&format!("DELETE FROM messages WHERE {condition}"), args)?)
}

fn sweep_condition() -> String {
    format!(
        "account_id = ?1 AND origin = 'sync' AND (synced_at IS NULL OR synced_at < ?2)
         AND internal_date >= ?3 AND {NOT_SNOOZED}"
    )
}

fn sweep_unseen(
    tx: &Transaction,
    account: i64,
    sweep: Sweep,
    touched: &mut BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let start = sweep.window_start_ms.unwrap_or(i64::MIN);
    delete_where(
        tx,
        &sweep_condition(),
        &[&account, &sweep.started_at, &start],
        touched,
    )
}

fn prune_old(
    tx: &Transaction,
    account: i64,
    prune: Prune,
    touched: &mut BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let mut pruned = 0;
    if let Some(start) = prune.window_start_ms {
        pruned += delete_where(
            tx,
            &format!(
                "account_id = ?1 AND origin = 'sync' AND internal_date < ?2 AND is_starred = 0
                 AND NOT EXISTS (SELECT 1 FROM messages k WHERE k.thread_id = messages.thread_id
                                 AND k.internal_date >= ?2) AND {NOT_SNOOZED}"
            ),
            &[&account, &start],
            touched,
        )?;
    }
    let start = prune.window_start_ms.unwrap_or(i64::MIN);
    pruned += delete_where(
        tx,
        &format!(
            "account_id = ?1 AND origin = 'search' AND COALESCE(searched_at, 0) < ?2 AND is_starred = 0
             AND NOT EXISTS (SELECT 1 FROM messages k WHERE k.thread_id = messages.thread_id
                             AND k.internal_date >= ?3) AND {NOT_SNOOZED}"
        ),
        &[&account, &prune.search_before, &start],
        touched,
    )?;
    Ok(pruned)
}

/// `UPDATE accounts SET <column> = ?` for Rail's own column names only.
fn set_column(
    tx: &Transaction,
    account: i64,
    column: &str,
    value: &dyn ToSql,
) -> Result<(), StoreError> {
    tx.execute(
        &format!("UPDATE accounts SET {column} = ?2 WHERE id = ?1"),
        params![account, value],
    )?;
    Ok(())
}

fn set_resume(
    tx: &Transaction,
    account: i64,
    resume: Option<&ResumeToken>,
) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE accounts SET backfill_page_token = ?2, backfill_list_after_ms = ?3,
                backfill_list_before_ms = ?4, backfill_token_at = ?5 WHERE id = ?1",
        params![
            account,
            resume.map(|r| r.token.0.as_str()),
            resume.and_then(|r| r.listing.after_ms),
            resume.and_then(|r| r.listing.before_ms),
            resume.map(|r| r.issued_at),
        ],
    )?;
    Ok(())
}

fn update_state(tx: &Transaction, account: i64, state: &StateUpdate) -> Result<(), StoreError> {
    if let Some(v) = &state.cursor {
        set_column(tx, account, "sync_cursor", v)?;
    }
    if let Some(v) = &state.backfill_before {
        set_column(tx, account, "backfill_before", v)?;
    }
    if let Some(v) = &state.backfill_cursor {
        set_column(tx, account, "backfill_cursor", v)?;
    }
    if let Some(v) = &state.backfill_window {
        set_column(tx, account, "backfill_window", v)?;
    }
    if let Some(v) = &state.backfill_started_at {
        set_column(tx, account, "backfill_started_at", v)?;
    }
    if let Some(resume) = &state.backfill_resume {
        set_resume(tx, account, resume.as_ref())?;
    }
    if let Some(v) = &state.phase {
        set_column(tx, account, "sync_phase", v)?;
    }
    if let Some(v) = &state.last_sync_at {
        set_column(tx, account, "last_sync_at", v)?;
    }
    if let Some(error) = &state.last_error {
        set_column(
            tx,
            account,
            "last_error_code",
            &error.as_ref().map(|(code, _)| code.as_str()),
        )?;
        set_column(
            tx,
            account,
            "last_error_at",
            &error.as_ref().map(|(_, at)| *at),
        )?;
    }
    if let Some(v) = state.needs_auth {
        set_column(tx, account, "needs_auth", &v)?;
    }
    Ok(())
}
