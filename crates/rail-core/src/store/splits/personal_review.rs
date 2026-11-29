//! Revisit existing Inbox mail locally after an explicit lesson. A durable cursor
//! walks folder membership, so archive size does not determine the work per turn.

#[cfg(test)]
use std::collections::BTreeSet;

#[cfg(test)]
use rusqlite::{Connection, OptionalExtension};
use rusqlite::{Transaction, params};

#[cfg(test)]
use super::common::snapshot_read;
use super::common::{atomic, bump_view, consented, current_input};
use super::types::StoreResult;
use super::{personal, reward, runtime, thread_ref, view};
use crate::splits::{PreparedInput, RuntimeGeneration};

#[cfg(test)]
const PAGE: u16 = 4;

#[cfg(test)]
mod tests;

#[derive(Clone)]
struct Cursor {
    account: i64,
    token: Vec<u8>,
    folder: i64,
    row: i64,
    #[cfg(test)]
    until: i64,
}

#[derive(Clone)]
pub struct PersonalReviewPage {
    generation: RuntimeGeneration,
    cursor: Cursor,
    next: Option<(i64, i64)>,
    inputs: Vec<(PreparedInput, Option<reward::Scores>)>,
}

#[cfg(test)]
pub(crate) fn next_page(
    conn: &Connection,
    generation: RuntimeGeneration,
) -> StoreResult<Option<PersonalReviewPage>> {
    snapshot_read(conn, |conn| {
        let current = super::consent::current_sql("a");
        let cursor = conn
            .prepare_cached(&format!(
                "SELECT q.account_id, q.token, q.folder, q.cursor, q.until_row
            FROM split_personal_reviews q JOIN split_accounts a ON a.account_id=q.account_id
            WHERE {current} ORDER BY q.pages,q.account_id LIMIT 1",
            ))?
            .query_row([], |r| {
                Ok(Cursor {
                    account: r.get(0)?,
                    token: r.get(1)?,
                    folder: r.get(2)?,
                    row: r.get(3)?,
                    until: r.get(4)?,
                })
            })
            .optional()?;
        let Some(cursor) = cursor else {
            return Ok(None);
        };
        let mut page = PersonalReviewPage {
            generation,
            cursor,
            next: None,
            inputs: Vec::new(),
        };
        let folder = conn
            .prepare_cached(
                "SELECT id FROM folders WHERE account_id=?1 AND kind='inbox'
            AND id>=?2 ORDER BY id LIMIT 1",
            )?
            .query_row(params![page.cursor.account, page.cursor.folder], |r| {
                r.get::<_, i64>(0)
            })
            .optional()?;
        if let Some(folder) = folder {
            read_folder(conn, &mut page, folder)?;
        }
        Ok(Some(page))
    })
}

#[cfg(test)]
fn read_folder(conn: &Connection, page: &mut PersonalReviewPage, folder: i64) -> StoreResult<()> {
    let start = if page.cursor.folder == folder {
        page.cursor.row
    } else {
        0
    };
    let mut stmt = conn.prepare_cached("SELECT f.rowid,m.thread_id FROM message_folders AS f INDEXED BY message_folders_by_folder
        CROSS JOIN messages m ON m.id=f.message_id WHERE f.folder_id=?1 AND f.rowid>?2 AND f.rowid<=?3
        ORDER BY f.rowid LIMIT ?4")?;
    let rows = stmt
        .query_map(params![folder, start, page.cursor.until, PAGE], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    page.next = if rows.len() == usize::from(PAGE) {
        rows.last().map(|(row, _)| (folder, *row))
    } else {
        folder.checked_add(1).map(|next| (next, 0))
    };
    for id in rows.into_iter().map(|(_, id)| id).collect::<BTreeSet<_>>() {
        if view::eligible_thread(conn, id)?
            && let Some(thread) = thread_ref(conn, id)?
            && thread.account_id == page.cursor.account
            && let Some(input) = personal::bounded_input(conn, &thread)?
        {
            let scores = reward::rescore(conn, &input)?;
            page.inputs.push((input, scores));
        }
    }
    Ok(())
}

pub(super) fn apply_page(tx: &Transaction<'_>, page: &PersonalReviewPage) -> StoreResult<()> {
    atomic(tx, || {
        let state = runtime(tx)?;
        if state.generation != page.generation
            || !state.enabled
            || !state.ready
            || !consented(tx, page.cursor.account)?
        {
            return Ok(());
        }
        if !advance_cursor(tx, page)? {
            return Ok(());
        }
        if page.next.is_none() {
            reward::finish_overflow(tx, page.cursor.account)?;
        }
        let mut filed = false;
        for (input, scores) in &page.inputs {
            let id = input.thread.thread_id;
            if thread_ref(tx, id)?.as_ref() == Some(&input.thread)
                && view::eligible_thread(tx, id)?
                && current_input(tx, id)?
                    .is_some_and(|(dirty, _, _)| dirty == input.expected_dirty_revision)
            {
                let before = view::resolve_thread(tx, id, &[])?;
                personal::apply_current(tx, input)?;
                if let Some(scores) = scores {
                    reward::apply_scores(tx, scores)?;
                }
                filed |= before != view::resolve_thread(tx, id, &[])?;
            }
        }
        if filed {
            bump_view(tx)?;
        }
        Ok(())
    })
}

fn advance_cursor(tx: &Transaction<'_>, page: &PersonalReviewPage) -> StoreResult<bool> {
    let c = &page.cursor;
    // Cursor movement and publication are one transaction. A new lesson,
    // restart, or racing reader cannot publish an obsolete page.
    let admitted = if let Some((folder, row)) = page.next {
        tx.execute(
            "UPDATE split_personal_reviews SET folder=?5,cursor=?6,pages=pages+1
                WHERE account_id=?1 AND token=?2 AND folder=?3 AND cursor=?4",
            params![c.account, c.token, c.folder, c.row, folder, row],
        )?
    } else {
        tx.execute("DELETE FROM split_personal_reviews WHERE account_id=?1 AND token=?2 AND folder=?3 AND cursor=?4",
                params![c.account,c.token,c.folder,c.row])?
    };
    Ok(admitted != 0)
}
