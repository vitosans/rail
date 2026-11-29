use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use super::{install_split_schema, splits_installed};
use crate::store::splits::{SplitStoreError, prediction_version, view::count_projection};
use crate::store::{Store, StoreError};

impl Store {
    /// Delete this profile's split data after hosted sorting has been disabled.
    pub fn remove_split_storage(&mut self) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if splits_installed(&tx)? {
            let active = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE enabled=1)",
                [],
                |row| row.get::<_, bool>(0),
            )?;
            if active {
                return Err(SplitStoreError::Conflict.into());
            }
            let objects = owned_objects(prediction_version::installed(&tx)?)?;
            reject_external_dependencies(&tx, &objects)?;
            for object in objects {
                object.drop_if_owned(&tx)?;
            }
        } else {
            // A missing version marker alongside retained feature data is corruption.
            // The caller must not receive a successful purge in that case.
            let mut exists =
                tx.prepare("SELECT 1 FROM main.sqlite_schema WHERE name=?1 COLLATE NOCASE")?;
            for object in owned_objects(true)? {
                if exists.exists([object.name])? {
                    return Err(SplitStoreError::Conflict.into());
                }
            }
        }
        tx.commit()?;
        self.count_projection_enabled = false;
        self.count_projection_watch = false;
        self.splits_active = false;
        self.split_semantic_accounts.clear();
        self.unobserved_mail.0.set(false);
        Ok(())
    }
}

struct OwnedObject {
    kind: String,
    name: String,
    definition: String,
}

impl OwnedObject {
    fn drop_if_owned(&self, conn: &Connection) -> Result<(), StoreError> {
        let actual: Option<String> = conn
            .query_row(
                "SELECT sql FROM main.sqlite_schema WHERE name=?2 COLLATE NOCASE
                 ORDER BY type=?1 DESC LIMIT 1",
                [&self.kind, &self.name],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(actual) = actual {
            if actual != self.definition {
                return Err(SplitStoreError::Conflict.into());
            }
            // Both identifiers come from Rail's own migration, never from the target database.
            let name = self.name.replace('"', "\"\"");
            conn.execute_batch(&format!("DROP {} main.\"{name}\"", self.kind))?;
        }
        Ok(())
    }
}

/// The reference contains every optional count fence, including triggers on ordinary
/// mail tables. Drop triggers before tables, then children before their parents.
fn owned_objects(versioned_predictions: bool) -> Result<Vec<OwnedObject>, StoreError> {
    let mut reference = Store::open_in_memory()?;
    let tx = reference.conn.transaction()?;
    tx.execute_batch("CREATE TEMP TABLE base_objects AS SELECT name FROM main.sqlite_schema")?;
    install_split_schema(&tx)?;
    count_projection::objects(&tx)?;
    if versioned_predictions {
        prediction_version::install_objects(&tx)?;
    }
    let mut query = tx.prepare(
        "SELECT type,name,sql FROM main.sqlite_schema
         WHERE sql IS NOT NULL AND type IN ('trigger','index','table')
           AND name NOT IN (SELECT name FROM base_objects)
         ORDER BY CASE type WHEN 'trigger' THEN 1 WHEN 'index' THEN 2 ELSE 3 END, rowid DESC",
    )?;
    let objects = query
        .query_map([], |row| {
            Ok(OwnedObject {
                kind: row.get(0)?,
                name: row.get(1)?,
                definition: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(objects)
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
            return Err(SplitStoreError::Conflict.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
