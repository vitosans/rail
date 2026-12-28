//! A draft's forwarded parts and the message each comes from. A part names its source twice:
//! by the store's row id (how a save names it) and by the provider's message id (what it is).
//! Row ids are handed out again once a message is deleted, so only the provider id says where
//! the bytes come from; the writer keeps both current when a move changes either.

use rusqlite::{Connection, OptionalExtension, params};

use super::drafts::{Attachment, DraftWrite, json};
use super::{Store, StoreError};
use crate::ops::DraftId;

/// Rewrite the part attachments of the account's drafts that `change` alters. A list that
/// does not parse is left as it is (`draft_attachments_readable` refuses to send it).
fn rewrite_parts(
    conn: &Connection,
    account: i64,
    mut change: impl FnMut(&mut Attachment) -> bool,
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, attachments_json FROM drafts
         WHERE account_id = ?1 AND attachments_json <> '[]'",
    )?;
    let lists: Vec<(DraftId, String)> = stmt
        .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (draft, text) in lists {
        let Ok(mut attachments) = serde_json::from_str::<Vec<Attachment>>(&text) else {
            continue;
        };
        let mut changed = false;
        for attachment in &mut attachments {
            changed |= change(attachment);
        }
        if changed {
            conn.execute(
                "UPDATE drafts SET attachments_json = ?2 WHERE id = ?1",
                params![draft, json(&attachments)],
            )?;
        }
    }
    Ok(())
}

/// Point the account's drafts' part attachments at `to` where they name the message row
/// `from`: a move is about to drop `from`, the same provider message as `to`, and SQLite may
/// hand its id to the next message stored.
pub(super) fn remap_part_message(
    conn: &Connection,
    account: i64,
    from: i64,
    to: i64,
) -> Result<(), StoreError> {
    rewrite_parts(conn, account, |attachment| match attachment {
        Attachment::Part { message, .. } if *message == from => {
            *message = to;
            true
        }
        _ => false,
    })
}

/// Give the account's drafts' parts the provider id `new` where they carry `old`: the source
/// message moved and its provider id changed with it.
pub(super) fn follow_move(
    conn: &Connection,
    account: i64,
    old: &str,
    new: &str,
) -> Result<(), StoreError> {
    rewrite_parts(conn, account, |attachment| match attachment {
        Attachment::Part {
            source: Some(source),
            ..
        } if source == old => {
            *source = new.to_string();
            true
        }
        _ => false,
    })
}

/// The row of the account's message with the provider id `remote`.
fn row_of(conn: &Connection, account: i64, remote: &str) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT id FROM messages WHERE account_id = ?1 AND remote_id = ?2",
            params![account, remote],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether `stored` is the part `written` names: the same part id, of the same row or the
/// same provider message.
fn same_part(stored: &Attachment, written: &Attachment) -> bool {
    match (stored, written) {
        (
            Attachment::Part {
                message: m,
                part: p,
                source: s,
                ..
            },
            Attachment::Part {
                message,
                part,
                source,
                ..
            },
        ) => p == part && (m == message || (source.is_some() && s == source)),
        _ => false,
    }
}

/// Whether `stored` is a part with the part id, name and size of the part `written`.
fn alike(stored: &Attachment, written: &Attachment) -> bool {
    match (stored, written) {
        (
            Attachment::Part {
                part: p,
                name: n,
                size: s,
                ..
            },
            Attachment::Part {
                part, name, size, ..
            },
        ) => p == part && n == name && s == size,
        _ => false,
    }
}

/// The stored part a save means by `written` when neither its row nor its provider id
/// matches one (`same_part`): a move dropped the row after the save read the draft, and a
/// part saved before Rail kept the provider id has nothing else to follow. Exactly one
/// stored part must be `alike`; with none or several the save's own part stands.
fn moved_part<'a>(stored: &'a [Attachment], written: &Attachment) -> Option<&'a Attachment> {
    let mut alike = stored.iter().filter(|s| alike(s, written));
    let only = alike.next()?;
    alike.next().is_none().then_some(only)
}

/// One attachment of a save as the writer stores it. The save was put together outside the
/// writer, and a move may have landed since: a part the draft already holds is kept as the
/// store has it now (the move brought its row and provider id up to date); any other part
/// names the row that holds its source today.
fn settled_one(
    conn: &Connection,
    account: i64,
    stored: &[Attachment],
    written: &Attachment,
) -> Result<Attachment, StoreError> {
    let held = stored.iter().find(|s| same_part(s, written));
    if let Some(current) = held.or_else(|| moved_part(stored, written)) {
        return Ok(current.clone());
    }
    let mut settled = written.clone();
    if let Attachment::Part {
        message,
        source: Some(source),
        ..
    } = &mut settled
        && let Some(row) = row_of(conn, account, source)?
    {
        *message = row;
    }
    Ok(settled)
}

/// The attachments `w` writes, with its parts settled against the store inside the writer's
/// transaction (`settled_one`). A stored list that does not parse settles nothing.
pub(super) fn settled(conn: &Connection, w: &DraftWrite) -> Result<Vec<Attachment>, StoreError> {
    let stored: Vec<Attachment> = match w.id {
        Some(id) => conn
            .query_row(
                "SELECT attachments_json FROM drafts WHERE id = ?1 AND account_id = ?2",
                params![id, w.account_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    w.attachments
        .iter()
        .map(|written| settled_one(conn, w.account_id, &stored, written))
        .collect()
}

/// The provider id of the message a part is fetched from, or `None` when the store cannot
/// show it is the message the part was taken from. A part that carries its source's provider
/// id needs a message with that id in the account. One saved before Rail kept it has only
/// its row id, which other mail may hold by now, even mail with a like attachment: the row
/// must be the message the draft forwards (`original`, the draft's `source_remote_id`, which
/// a move keeps current) and still list an attachment with the part's id, name and size. A
/// draft with no such record sends no such part.
fn source_in(
    conn: &Connection,
    account: i64,
    original: Option<&str>,
    attachment: &Attachment,
) -> Result<Option<String>, StoreError> {
    let Attachment::Part {
        message,
        part,
        source,
        name,
        size,
        ..
    } = attachment
    else {
        return Ok(None);
    };
    if let Some(source) = source {
        return Ok(row_of(conn, account, source)?.map(|_| source.clone()));
    }
    let Some(original) = original else {
        return Ok(None);
    };
    Ok(conn
        .query_row(
            "SELECT m.remote_id FROM messages m JOIN attachments a ON a.message_id = m.id
             WHERE m.id = ?1 AND m.account_id = ?2 AND m.remote_id = ?3
               AND a.remote_part_id = ?4 AND a.filename = ?5 AND a.size = ?6 LIMIT 1",
            params![message, account, original, part, name, size],
            |r| r.get(0),
        )
        .optional()?)
}

impl Store {
    /// Where a part of one of the account's drafts is fetched from: its source message's
    /// provider id. `original` is the draft's `source_remote_id`, the message it forwards.
    /// `None` when the source left the store or cannot be told from other mail (`source_in`),
    /// and for a file: a send then fails rather than attach other mail's bytes.
    pub fn part_source(
        &self,
        account_id: i64,
        original: Option<&str>,
        attachment: &Attachment,
    ) -> Result<Option<String>, StoreError> {
        source_in(&self.conn, account_id, original, attachment)
    }
}
