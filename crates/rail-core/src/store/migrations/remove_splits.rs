use std::collections::BTreeSet;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::split_schema::{self, SplitLayout};
use crate::store::splits::{SplitStoreError, view::count_projection};
use crate::store::{Store, StoreError};

impl Store {
    /// Delete this profile's split data after hosted sorting has been disabled.
    pub fn remove_split_storage(&mut self) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::uninstall_split_schema(&tx)?;
        tx.commit()?;
        self.count_projection_enabled = false;
        self.count_projection_watch = false;
        self.splits_active = false;
        self.split_semantic_accounts.clear();
        self.unobserved_mail.0.set(false);
        Ok(())
    }
}

/// Remove the optional layout inside the caller's transaction. Check every
/// dependency and name collision before dropping even the first trigger.
pub(super) fn uninstall_split_schema(
    tx: &Transaction<'_>,
    layout: SplitLayout,
) -> Result<(), StoreError> {
    if layout == SplitLayout::Product
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE enabled=1)",
            [],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(SplitStoreError::Conflict.into());
    }
    let objects = owned_objects(layout)?;
    let present = present_objects(tx, &objects)?;
    reject_external_dependencies(tx, &objects)?;
    for object in present {
        // All identifiers come from the schema Rail installs in its own reference database.
        let name = object.name.replace('"', "\"\"");
        tx.execute_batch(&format!("DROP {} main.\"{name}\"", object.kind))?;
    }
    Ok(())
}

#[derive(PartialEq)]
struct OwnedObject {
    kind: String,
    name: String,
    parent: String,
    index_keys: Option<String>,
}

/// Ordinary mail databases have none of these prefixes. An unrelated name in
/// the namespace is harmless, but a known Rail object requires a version marker.
pub(super) fn check_absent(conn: &Connection) -> Result<(), StoreError> {
    let possible = conn
        .prepare_cached(
            "SELECT 1 FROM main.sqlite_schema WHERE lower(name) GLOB 'split_*'
         OR lower(name) GLOB 'rail_count_v*' OR name='rail_split_schema' COLLATE NOCASE",
        )?
        .exists([])?;
    if possible && !present_objects(conn, &owned_objects(SplitLayout::Product)?)?.is_empty() {
        return Err(StoreError::DamagedSplitSchema {
            reason: "split storage is missing its version marker",
        });
    }
    Ok(())
}

const OBJECTS: &str = "SELECT type,name,tbl_name,CASE WHEN type='index' THEN
    (SELECT json_group_array(json_array(name,[desc],coll,key) ORDER BY seqno)
     FROM pragma_index_xinfo(s.name,'main')) END FROM main.sqlite_schema s";

fn object_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OwnedObject> {
    Ok(OwnedObject {
        kind: row.get(0)?,
        name: row.get(1)?,
        parent: row.get(2)?,
        index_keys: row.get(3)?,
    })
}

fn present_objects<'a>(
    conn: &Connection,
    objects: &'a [OwnedObject],
) -> Result<Vec<&'a OwnedObject>, StoreError> {
    let mut lookup = conn.prepare(&format!("{OBJECTS} WHERE name=?1 COLLATE NOCASE"))?;
    let mut present = Vec::new();
    for object in objects {
        let mut matches = lookup.query_map([&object.name], object_row)?;
        if let Some(actual) = matches.next().transpose()? {
            if actual != *object || matches.next().transpose()?.is_some() {
                return Err(StoreError::DamagedSplitSchema {
                    reason: "an object conflicts with the installed split schema",
                });
            }
            present.push(object);
        }
    }
    Ok(present)
}

/// The reference contains every optional count fence, including triggers on ordinary
/// mail tables. Drop triggers before tables, then children before their parents.
fn owned_objects(layout: SplitLayout) -> Result<Vec<OwnedObject>, StoreError> {
    let mut reference = Store::open_in_memory()?;
    let tx = reference.conn.transaction()?;
    tx.execute_batch("CREATE TEMP TABLE base_objects AS SELECT name FROM main.sqlite_schema")?;
    split_schema::install_objects(&tx, layout)?;
    if layout == SplitLayout::Product {
        count_projection::objects(&tx)?;
    }
    let mut query = tx.prepare(&format!(
        "{OBJECTS}
         WHERE name NOT GLOB 'sqlite_*' AND type IN ('trigger','index','table')
           AND name NOT IN (SELECT name FROM base_objects)
         ORDER BY CASE type WHEN 'trigger' THEN 1 WHEN 'index' THEN 2 ELSE 3 END, rowid DESC",
    ))?;
    let objects = query
        .query_map([], object_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(objects)
}

/// Canonical count trigger names and attachment points used by writer recovery.
pub(crate) fn count_triggers() -> Result<Vec<(String, String)>, StoreError> {
    let mut triggers: Vec<_> = owned_objects(SplitLayout::Product)?
        .into_iter()
        .filter(|object| object.kind == "trigger" && object.name.starts_with("rail_count_v1_"))
        .map(|object| (object.name, object.parent))
        .collect();
    triggers.sort_unstable();
    Ok(triggers)
}

fn reject_external_dependencies(
    conn: &Connection,
    objects: &[OwnedObject],
) -> Result<(), StoreError> {
    let owned_tables: BTreeSet<_> = objects
        .iter()
        .filter(|o| o.kind == "table")
        .map(|o| o.name.as_str())
        .collect();
    let owned_names: BTreeSet<_> = objects.iter().map(|o| o.name.as_str()).collect();
    // DROP TABLE removes attached objects implicitly and can cascade into another
    // table. Leave the whole transaction untouched if someone has extended a split table.
    let mut q = conn.prepare(
        "SELECT name,tbl_name,CASE WHEN type IN ('trigger','view') THEN sql END
         FROM main.sqlite_schema WHERE type IN ('index','trigger','view') AND sql IS NOT NULL
         UNION ALL
         SELECT s.name,f.[table],NULL FROM main.sqlite_schema s,pragma_foreign_key_list(s.name,'main') f
         WHERE s.type='table'",
    )?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let dependent: String = row.get(0)?;
        if owned_names.contains(dependent.as_str()) {
            continue;
        }
        let table: String = row.get(1)?;
        let sql: Option<String> = row.get(2)?;
        // SQLite does not enumerate dependencies in a view or trigger body.
        // Refuse ambiguous external definitions before making them unusable.
        let mentions_split = sql.as_deref().is_some_and(|sql| {
            sql.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                .any(|identifier| owned_tables.contains(identifier.to_ascii_lowercase().as_str()))
        });
        if owned_tables.contains(table.to_ascii_lowercase().as_str()) || mentions_split {
            return Err(StoreError::SplitSchemaInUse);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
