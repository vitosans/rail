//! Choose the membership lookup for the ordinary list, its bulk targets and sidebar counts.

use rusqlite::{params, types::Value};

use super::{
    AccountFilter, FolderKind, ListQuery, PAGE, Scope, Store, StoreError, ids_json, int,
    kind_condition, scope_condition,
};

pub(super) fn list_scope(
    store: &Store,
    query: &ListQuery,
) -> Result<(String, Vec<Value>), StoreError> {
    let inboxes = match &query.scope {
        Scope::Unified { accounts } => Some(accounts.as_slice()),
        Scope::Inbox { account_id } => Some(std::slice::from_ref(account_id)),
        _ => None,
    };
    if let Some(mut ids) = inboxes {
        if let AccountFilter::Only(ref id) = query.account {
            if !ids.contains(id) {
                return Ok(("0".into(), Vec::new()));
            }
            ids = std::slice::from_ref(id);
        }
        if let Some(condition) = sparse_inbox_condition(store, &ids_json(ids))? {
            return Ok(condition);
        }
    }
    let (mut scope, mut params) = scope_condition(store, &query.scope)?;
    if let AccountFilter::Only(id) = query.account {
        scope.push_str(" AND t.account_id = ?");
        params.push(Value::Integer(id));
    }
    Ok((scope, params))
}

/// A small inbox is cheaper to enumerate and sort than to find in a large history.
/// Probe only folder-index entries, stopping after four pages of message links. A larger
/// inbox keeps the date-index walk, which stops as soon as it fills a page.
pub(in crate::store) fn sparse_inbox_condition(
    store: &Store,
    ids: &str,
) -> Result<Option<(String, Vec<Value>)>, StoreError> {
    let large: bool = store.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM folders f CROSS JOIN message_folders mf
         WHERE f.account_id IN (SELECT value FROM json_each(?)) AND f.kind = 'inbox'
           AND mf.folder_id = f.id LIMIT 1 OFFSET ?)",
        params![ids, int(4 * PAGE)],
        |row| row.get(0),
    )?;
    Ok((!large).then(|| kind_condition(ids, FolderKind::Inbox)))
}
