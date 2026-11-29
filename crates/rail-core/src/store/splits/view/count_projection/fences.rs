//! Source fences execute on every SQLite connection, including older Rail writers.
//! High-fanout dependencies set one global bit; they never enumerate an entire account.
use rusqlite::{Connection, Result};

const ENABLED: &str =
    "EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1)";
const ADVANCE: &str = "UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;";

struct Source {
    table: &'static str,
    columns: &'static [&'static str],
    owners: &'static str,
    displaced: &'static str,
}

const SOURCES: &[Source] = &[
    Source {
        table: "threads",
        columns: &["account_id", "remote_id"],
        owners: "SELECT ROW.id",
        displaced: "SELECT id FROM threads WHERE account_id=ROW.account_id AND remote_id=ROW.remote_id",
    },
    Source {
        table: "messages",
        columns: &["thread_id", "account_id", "remote_id"],
        owners: "SELECT ROW.thread_id",
        displaced: "SELECT thread_id FROM messages WHERE id=ROW.id UNION SELECT thread_id FROM messages WHERE account_id=ROW.account_id AND remote_id=ROW.remote_id",
    },
    Source {
        table: "message_folders",
        columns: &["message_id", "folder_id"],
        owners: "SELECT thread_id FROM messages WHERE id=ROW.message_id",
        displaced: "SELECT m.thread_id FROM message_folders f JOIN messages m ON m.id=f.message_id WHERE f.rowid=ROW.rowid",
    },
    Source {
        table: "split_thread_state",
        columns: &[
            "incarnation",
            "dirty_revision",
            "prepared_revision",
            "input_hash",
            "completeness",
        ],
        owners: "SELECT ROW.thread_id",
        displaced: "SELECT thread_id FROM split_thread_state WHERE incarnation=ROW.incarnation",
    },
    Source {
        table: "split_memberships",
        columns: &[
            "thread_id",
            "split_id",
            "definition_hash",
            "input_hash",
            "kind",
            "source",
            "probability",
            "removal_safe",
        ],
        owners: "SELECT ROW.thread_id",
        displaced: "SELECT thread_id FROM split_memberships WHERE rowid=ROW.rowid",
    },
    Source {
        table: "split_predictions",
        columns: &[
            "thread_id",
            "split_id",
            "input_hash",
            "question_hash",
            "requested_model",
            "returned_model",
            "probability",
        ],
        owners: "SELECT ROW.thread_id",
        displaced: "SELECT thread_id FROM split_predictions WHERE rowid=ROW.rowid",
    },
    Source {
        table: "folders",
        columns: &["kind", "account_id", "remote_id"],
        owners: "",
        displaced: "",
    },
    Source {
        table: "accounts",
        columns: &["kind"],
        owners: "",
        displaced: "",
    },
    Source {
        table: "split_accounts",
        columns: &[],
        owners: "",
        displaced: "",
    },
    Source {
        table: "split_definitions",
        columns: &[
            "id",
            "enabled",
            "definition_hash",
            "question_hash",
            "remove_from_unsorted",
        ],
        owners: "",
        displaced: "",
    },
    Source {
        table: "split_runtime",
        columns: &["enabled", "ready", "model", "generation", "config_revision"],
        owners: "",
        displaced: "",
    },
    Source {
        table: "snoozes",
        columns: &["account_id", "thread_remote", "archive_row", "woken_at"],
        owners: "SELECT id FROM threads WHERE account_id=ROW.account_id AND remote_id=ROW.thread_remote",
        displaced: "SELECT t.id FROM snoozes s JOIN threads t ON t.account_id=s.account_id AND t.remote_id=s.thread_remote WHERE s.id=ROW.id",
    },
    Source {
        table: "snooze_messages",
        columns: &["snooze_id", "message_remote"],
        owners: "SELECT t.id FROM snoozes s JOIN threads t ON t.account_id=s.account_id AND t.remote_id=s.thread_remote WHERE s.id=ROW.snooze_id",
        displaced: "SELECT t.id FROM snooze_messages m JOIN snoozes s ON s.id=m.snooze_id JOIN threads t ON t.account_id=s.account_id AND t.remote_id=s.thread_remote WHERE m.rowid=ROW.rowid",
    },
    Source {
        table: "outbox",
        columns: &["state", "client_token"],
        owners: "",
        displaced: "",
    },
];

fn enqueue(query: &str, side: &str) -> String {
    let ids = query.replace("ROW.", &format!("{side}."));
    format!("INSERT INTO rail_count_v1_dirty(thread) SELECT id FROM (WITH affected(id) AS ({ids}) SELECT id FROM affected)
        WHERE id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM rail_count_v1_dirty WHERE thread=id)
        ON CONFLICT(thread) DO NOTHING;")
}

pub(super) fn install(conn: &Connection) -> Result<()> {
    if conn
        .prepare_cached(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='split_personal_scopes'",
        )?
        .exists([])?
    {
        personal(conn)?;
    }
    if crate::store::migrations::split_layout_version(conn)? >= 20 {
        reward(conn)?;
    }
    for src in SOURCES {
        let enabled = if src.table == "split_runtime" {
            "1"
        } else {
            ENABLED
        };
        let changes = std::iter::once("OLD.rowid IS NOT NEW.rowid".to_owned())
            .chain(
                src.columns
                    .iter()
                    .map(|key| format!("OLD.{key} IS NOT NEW.{key}")),
            )
            .collect::<Vec<_>>()
            .join(" OR ");
        install_source_triggers(conn, src, enabled, &changes)?;
        install_conflict_triggers(conn, src, enabled, &changes)?;
    }
    for (table, flag) in [
        ("thread", "ledger_ok"),
        ("positive", "ledger_ok"),
        ("account", "totals_ok"),
        ("total", "totals_ok"),
    ] {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS rail_count_v1_watch_{table}_{event} AFTER {event} ON rail_count_v1_{table}
                WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance) BEGIN
                UPDATE rail_count_v1_state SET {flag}=0 WHERE id=1; END;"))?;
        }
    }
    Ok(())
}

fn install_source_triggers(
    conn: &Connection,
    src: &Source,
    enabled: &str,
    changes: &str,
) -> Result<()> {
    for (suffix, operation, side) in [
        ("insert", "AFTER INSERT", "NEW"),
        ("delete", "BEFORE DELETE", "OLD"),
        ("old", "BEFORE UPDATE", "OLD"),
        ("new", "AFTER UPDATE", "NEW"),
    ] {
        let mut guard = enabled.to_owned();
        if src.table == "outbox" {
            guard.push_str(&format!(
                " AND EXISTS(SELECT 1 FROM snoozes WHERE archive_row={side}.id)"
            ));
        }
        if operation.ends_with("UPDATE") {
            guard.push_str(&format!(" AND ({changes})"));
        }
        let action = if src.owners.is_empty() {
            "UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1;".to_owned()
        } else {
            enqueue(src.owners, side)
        };
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS rail_count_v1_src_{table}_{suffix} {operation} ON {table}
                WHEN {guard} BEGIN {ADVANCE} {action} END;",
            table = src.table
        ))?;
    }
    Ok(())
}

fn install_conflict_triggers(
    conn: &Connection,
    src: &Source,
    enabled: &str,
    changes: &str,
) -> Result<()> {
    if src.table == "outbox" {
        for event in ["INSERT", "UPDATE"] {
            conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS rail_count_v1_outbox_displaced_{event} BEFORE {event} ON outbox
                    WHEN {enabled} AND EXISTS(SELECT 1 FROM outbox o JOIN snoozes s ON s.archive_row=o.id
                    WHERE o.client_token=NEW.client_token AND o.id IS NOT NEW.id)
                    BEGIN {ADVANCE} UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1; END;"))?;
        }
    }
    if !src.displaced.is_empty() {
        // REPLACE suppresses implicit DELETE notifications when recursive_triggers is off.
        // Look up the actual old owners before SQLite removes conflicting physical rows.
        for (suffix, event, guard) in [
            ("ins", "INSERT", enabled.to_owned()),
            ("upd", "UPDATE", format!("{enabled} AND ({changes})")),
        ] {
            let capture = enqueue(src.displaced, "NEW");
            conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS rail_count_v1_conflict_{table}_{suffix} BEFORE {event} ON {table}
                    WHEN {guard} BEGIN {capture} END;",table=src.table))?;
        }
    }
    Ok(())
}

pub(super) fn personal(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS rail_count_v1_personal_pending(
          account INTEGER PRIMARY KEY, removed INTEGER NOT NULL DEFAULT 0 CHECK(removed IN(0,1)),
          cursor INTEGER);
         CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_pending_insert
          AFTER INSERT ON rail_count_v1_personal_pending
          WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance) AND
            (NEW.removed<>0 OR NEW.cursor IS NOT NULL)
          BEGIN UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_pending_delete
          AFTER DELETE ON rail_count_v1_personal_pending
          WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance)
          BEGIN UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_pending_move
          AFTER UPDATE ON rail_count_v1_personal_pending
          WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance) AND
            (NEW.account IS NOT OLD.account OR NEW.removed<>0 OR NEW.cursor IS NOT NULL)
          BEGIN UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1; END;",
    )?;
    conn.execute_batch(&format!(
        "CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_input
        AFTER UPDATE OF personal_input_revision ON split_thread_state
        WHEN OLD.personal_input_revision IS NOT NEW.personal_input_revision AND {ENABLED}
        BEGIN {ADVANCE} INSERT INTO rail_count_v1_dirty(thread) VALUES(NEW.thread_id)
        ON CONFLICT(thread) DO NOTHING; END;"
    ))?;
    conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_hit
        AFTER UPDATE OF personal_revision,personal_opposition ON split_memberships
        WHEN (OLD.personal_revision IS NOT NEW.personal_revision OR OLD.personal_opposition IS NOT NEW.personal_opposition) AND {ENABLED}
        BEGIN {ADVANCE} INSERT INTO rail_count_v1_dirty(thread) VALUES(NEW.thread_id)
        ON CONFLICT(thread) DO NOTHING; END;"))?;
    install_personal_scope_fences(conn)
}

fn install_personal_scope_fences(conn: &Connection) -> Result<()> {
    // Only entries in the current Inbox can contribute to sidebar counts. Coalesce
    // repeated changes to an account while a background reader repairs its ledger.
    let opposing = "NEW.used=1 OR EXISTS(SELECT 1 FROM split_personal_examples e
       WHERE e.account_id=NEW.account_id AND e.split_id=NEW.split_id AND e.decision<>NEW.decision AND e.used=1)";
    for (name, event, condition, side) in [
        ("insert", "AFTER INSERT", opposing, "NEW"),
        ("delete", "BEFORE DELETE", "OLD.used=1", "OLD"),
        (
            "old",
            "BEFORE UPDATE OF decision,features,ordinal,thread_id,account_id,split_id",
            "OLD.used=1",
            "OLD",
        ),
        (
            "new",
            "AFTER UPDATE OF decision,features,ordinal,thread_id,account_id,split_id",
            opposing,
            "NEW",
        ),
    ] {
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_scope_{name}
            {event} ON split_personal_examples WHEN {ENABLED} AND ({condition}) BEGIN {ADVANCE}
            INSERT INTO rail_count_v1_personal_pending(account) VALUES({side}.account_id)
            ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;"
        ))?;
    }
    Ok(())
}

/// A new or withdrawn policy can change many existing Inbox decisions. Mark the
/// account once. The background projection visits its Inbox in bounded pages.
pub(super) fn reward(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!("reward_fences.sql"))
}
