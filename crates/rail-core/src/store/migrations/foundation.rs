//! Recognize the storage-only foundation before adopting or removing it.
//! Compare SQLite's public metadata. Column order may differ after adoption.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use rusqlite::Connection;

use super::split_schema::{SplitLayout, install_objects};
use crate::store::{Store, StoreError};

type Objects = BTreeMap<String, (String, String)>;
type Inventory = BTreeMap<String, (String, String, Vec<String>)>;

const TABLE_SHAPE: &str = "
    SELECT json_array('table', wr, strict) FROM pragma_table_list(?1) WHERE schema='main'
    UNION ALL
    SELECT json_array('column',name,upper(type),[notnull],dflt_value,pk,hidden)
      FROM pragma_table_xinfo(?1,'main')
    UNION ALL
    SELECT json_array('fk',id,seq,[table],[from],[to],on_update,on_delete,[match])
      FROM pragma_foreign_key_list(?1,'main')
    UNION ALL
    SELECT json_array('constraint',i.origin,(
        SELECT json_group_array(json_array(x.name,x.[desc],x.coll,x.key) ORDER BY x.seqno)
          FROM pragma_index_xinfo(i.name,'main') x WHERE x.key=1))
      FROM pragma_index_list(?1,'main') i WHERE i.origin<>'c'
    ORDER BY 1";

const INDEX_SHAPE: &str = "
    SELECT json_array('index',[unique],origin,partial) FROM pragma_index_list(?2,'main')
      WHERE name=?1 COLLATE NOCASE
    UNION ALL
    SELECT json_array('key',seqno,name,[desc],coll,key) FROM pragma_index_xinfo(?1,'main')
      ORDER BY 1";

fn objects(conn: &Connection) -> rusqlite::Result<Objects> {
    conn.prepare_cached(
        "SELECT lower(name),CASE WHEN count(*)=1 THEN type ELSE 'conflict' END,lower(tbl_name)
         FROM main.sqlite_schema WHERE lower(name) GLOB 'split_*' OR name='rail_split_schema' COLLATE NOCASE
         GROUP BY lower(name)",
    )?
    .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
    .collect()
}

fn shape(conn: &Connection, name: &str, kind: &str, owner: &str) -> rusqlite::Result<Vec<String>> {
    let (query, args): (&str, &[&str]) = match kind {
        "table" => (TABLE_SHAPE, &[name]),
        "index" => (INDEX_SHAPE, &[name, owner]),
        _ => return Ok(Vec::new()),
    };
    conn.prepare_cached(query)?
        .query_map(rusqlite::params_from_iter(args), |row| row.get(0))?
        .collect()
}

fn reference(layout: SplitLayout) -> Result<&'static Inventory, StoreError> {
    static FOUNDATION: OnceLock<Inventory> = OnceLock::new();
    static PRODUCT: OnceLock<Inventory> = OnceLock::new();
    let cache = match layout {
        SplitLayout::Foundation => &FOUNDATION,
        SplitLayout::Product => &PRODUCT,
    };
    if let Some(inventory) = cache.get() {
        return Ok(inventory);
    }
    let mut conn = Store::open_in_memory()?.into_connection();
    let tx = conn.transaction()?;
    install_objects(&tx, layout)?;
    let mut inventory = Inventory::new();
    for (name, (kind, owner)) in objects(&tx)? {
        let metadata = shape(&tx, &name, &kind, &owner)?;
        inventory.insert(name, (kind, owner, metadata));
    }
    Ok(cache.get_or_init(|| inventory))
}

fn require_layout(
    conn: &Connection,
    actual: &Objects,
    expected: &Inventory,
) -> Result<(), StoreError> {
    for (name, (kind, owner, metadata)) in expected {
        if !actual
            .get(name)
            .is_some_and(|(k, o)| k == kind && o == owner)
            || shape(conn, name, kind, owner)? != *metadata
        {
            return Err(StoreError::DamagedSplitSchema {
                reason: "a required split schema object is missing or has incompatible metadata",
            });
        }
    }
    Ok(())
}

pub(super) fn validate(conn: &Connection) -> Result<(), StoreError> {
    let actual = objects(conn)?;
    let foundation = reference(SplitLayout::Foundation)?;
    require_layout(conn, &actual, foundation)?;
    if reference(SplitLayout::Product)?
        .keys()
        .any(|name| !foundation.contains_key(name) && actual.contains_key(name))
    {
        return Err(StoreError::DamagedSplitSchema {
            reason: "product storage already exists alongside the storage-only foundation",
        });
    }
    Ok(())
}

pub(super) fn validate_foundation_cleanup(conn: &Connection) -> Result<(), StoreError> {
    require_layout(conn, &objects(conn)?, reference(SplitLayout::Foundation)?)
}

pub(super) fn validate_product(conn: &Connection) -> Result<(), StoreError> {
    require_layout(conn, &objects(conn)?, reference(SplitLayout::Product)?)
}
