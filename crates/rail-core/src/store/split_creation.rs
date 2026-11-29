//! Local split criteria that can be copied from one selected message.

use std::fmt;

use rusqlite::{OptionalExtension, Row, params};

use super::filter::{ExactMatch, MAX_FILTER_CHARS};
use super::view::{MAX_SIDEBAR_FOLDERS, int, mailboxes, read_thread_reference, thread_reference};
use super::{Store, StoreError};
use crate::config::is_format_char;
use crate::provider::gmail::MAX_ADDRESSES;
use crate::splits::ThreadRef;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitCreationKind {
    Sender,
    Domain,
    Recipient,
    Subject,
    Label,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SplitCreationChoice {
    pub kind: SplitCreationKind,
    /// The header value or label name shown in the picker.
    pub value: String,
    /// The exact filter to persist, including the account and remote ID for labels.
    pub filter: String,
}

impl fmt::Debug for SplitCreationChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SplitCreationChoice")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SplitCreationContext {
    pub thread_id: i64,
    pub account_id: i64,
    pub message_id: i64,
    /// Provider identity to compare with the reader's selection if SQLite reuses a row ID.
    pub remote_message_id: String,
    pub split_ref: Option<ThreadRef>,
    pub choices: Vec<SplitCreationChoice>,
}

impl fmt::Debug for SplitCreationContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SplitCreationContext")
            .field("thread_id", &self.thread_id)
            .field("account_id", &self.account_id)
            .field("message_id", &self.message_id)
            .field("choices", &self.choices.len())
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Read only this message's metadata and label memberships in one snapshot. A missing
    /// selection yields `None`. Only a caller without a message selection gets the newest
    /// message, using the same date and tie-break order as the reader.
    pub fn split_creation_context(
        &self,
        thread_id: i64,
        message_id: Option<i64>,
    ) -> Result<Option<SplitCreationContext>, StoreError> {
        let _snapshot = self
            .conn
            .is_autocommit()
            .then(|| self.conn.unchecked_transaction())
            .transpose()?;
        let reference = thread_reference(self.conn())?;
        let sql = format!(
            "SELECT t.id, t.account_id, m.id, {reference}, a.address,
                    m.from_json, m.to_json, m.cc_json, m.bcc_json, m.subject, m.remote_id
             FROM threads t JOIN accounts a ON a.id = t.account_id
             JOIN messages m ON m.thread_id = t.id AND m.account_id = t.account_id
             WHERE t.id = ?1 AND m.id = coalesce(?2, (
                 SELECT latest.id FROM messages latest INDEXED BY messages_by_thread_internal
                 WHERE latest.thread_id = t.id AND latest.account_id = t.account_id
                 ORDER BY latest.internal_date DESC, latest.id DESC LIMIT 1
             ))"
        );
        let Some((mut context, account)) = self
            .conn
            .query_row(&sql, params![thread_id, message_id], read_headers)
            .optional()?
        else {
            return Ok(None);
        };
        self.add_creation_labels(&mut context, &account)?;
        Ok(Some(context))
    }

    fn add_creation_labels(
        &self,
        context: &mut SplitCreationContext,
        account: &str,
    ) -> Result<(), StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT f.name, f.remote_id FROM message_folders mf
             JOIN folders f ON f.id = mf.folder_id
             WHERE mf.message_id = ?1 AND f.account_id = ?2
               AND f.kind IN ('user', 'label')
             ORDER BY f.kind = 'label', f.name, f.id LIMIT ?3",
        )?;
        let mut labels = stmt.query(params![
            context.message_id,
            context.account_id,
            int(MAX_SIDEBAR_FOLDERS)
        ])?;
        while let Some(row) = labels.next()? {
            let name = row.get_ref(0)?.as_str().unwrap_or_default();
            let remote_id = row.get_ref(1)?.as_str().unwrap_or_default();
            if displayable(name) && displayable(remote_id) {
                push_choice(
                    &mut context.choices,
                    SplitCreationKind::Label,
                    name,
                    ExactMatch::Label {
                        account: account.to_owned(),
                        remote_id: remote_id.to_owned(),
                    },
                );
            }
        }
        Ok(())
    }
}

fn read_headers(row: &Row<'_>) -> rusqlite::Result<(SplitCreationContext, String)> {
    let mut choices = Vec::new();
    for (column, sender) in [(5, true), (6, false), (7, false), (8, false)] {
        let encoded = row.get_ref(column)?.as_str().unwrap_or_default();
        // Both providers bound each list to 100 mailboxes. Avoid decoding a corrupt, oversized
        // local row. 256 KiB covers all of their capped names and addresses in escaped JSON.
        if encoded.len() <= 256 * 1024 {
            for mailbox in mailboxes(encoded).into_iter().take(MAX_ADDRESSES) {
                add_address(&mut choices, &mailbox.address, sender);
            }
        }
    }
    let subject = row.get_ref(9)?.as_str().unwrap_or_default();
    if displayable(subject) {
        push_choice(
            &mut choices,
            SplitCreationKind::Subject,
            subject,
            ExactMatch::Subject(subject.to_owned()),
        );
    }
    let context = SplitCreationContext {
        thread_id: row.get(0)?,
        account_id: row.get(1)?,
        message_id: row.get(2)?,
        remote_message_id: row.get(10)?,
        split_ref: read_thread_reference(row, 3)?,
        choices,
    };
    let account = row.get_ref(4)?.as_str().unwrap_or_default();
    Ok((
        context,
        if displayable(account) {
            account.to_owned()
        } else {
            String::new()
        },
    ))
}

fn displayable(value: &str) -> bool {
    value.len() <= MAX_FILTER_CHARS
        && !value.trim().is_empty()
        && !value
            .chars()
            .any(|c| c.is_control() || is_format_char(c) || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn add_address(choices: &mut Vec<SplitCreationChoice>, address: &str, sender: bool) {
    if !displayable(address) {
        return;
    }
    let (kind, exact) = if sender {
        (
            SplitCreationKind::Sender,
            ExactMatch::Sender(address.to_owned()),
        )
    } else {
        (
            SplitCreationKind::Recipient,
            ExactMatch::Recipient(address.to_owned()),
        )
    };
    // Only a representable, valid From mailbox supplies a domain.
    if push_address(choices, kind, address, exact)
        && sender
        && let Some((_, domain)) = address.rsplit_once('@')
    {
        push_address(
            choices,
            SplitCreationKind::Domain,
            domain,
            ExactMatch::Domain(domain.to_owned()),
        );
    }
}

fn push_address(
    choices: &mut Vec<SplitCreationChoice>,
    kind: SplitCreationKind,
    value: &str,
    exact: ExactMatch,
) -> bool {
    if choices
        .iter()
        .any(|choice| choice.kind == kind && choice.value.eq_ignore_ascii_case(value))
    {
        return false;
    }
    push_choice(choices, kind, value, exact)
}

fn push_choice(
    choices: &mut Vec<SplitCreationChoice>,
    kind: SplitCreationKind,
    value: &str,
    exact: ExactMatch,
) -> bool {
    if let Some(filter) = exact.to_filter_text() {
        choices.push(SplitCreationChoice {
            kind,
            value: value.to_owned(),
            filter,
        });
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests;
