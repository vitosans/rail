//! The sidebar's folder cap applies to each account on its own, so one account with many
//! labels cannot hide another account's folders.

use super::Store;
use super::view::MAX_SIDEBAR_FOLDERS;
use crate::provider::{FolderKind, RemoteFolder};
use crate::sync::batch::Batch;

const NOW: i64 = 1_760_100_000;

/// The inbox and `count` user labels named `{prefix} 0000`, `{prefix} 0001`, ...
fn labels(prefix: &str, count: usize) -> Vec<RemoteFolder> {
    let inbox = RemoteFolder {
        parent: None,
        remote_id: "INBOX".into(),
        name: "Inbox".into(),
        kind: FolderKind::Inbox,
    };
    let user = (0..count).map(|n| RemoteFolder {
        parent: None,
        remote_id: format!("Label_{n}"),
        name: format!("{prefix} {n:04}"),
        kind: FolderKind::User,
    });
    std::iter::once(inbox).chain(user).collect()
}

#[test]
fn the_folder_cap_applies_to_each_account_on_its_own() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', 'w@example.com');
             INSERT INTO accounts (name, kind, address) VALUES ('home', 'gmail', 'h@example.com');",
        )
        .unwrap();
    for (account, folders) in [
        (1, labels("Work", MAX_SIDEBAR_FOLDERS + 20)),
        (2, labels("Home", 3)),
    ] {
        let batch = Batch {
            folders: Some(folders),
            ..Batch::new(account)
        };
        store.apply(&batch, NOW).unwrap();
    }
    let counts = store.sidebar_counts(&[1, 2], &[], 0).unwrap();
    let of = |account: i64| {
        counts
            .folders
            .iter()
            .filter(|f| f.account_id == account)
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of(1).len(),
        MAX_SIDEBAR_FOLDERS,
        "the busy account is capped"
    );
    assert_eq!(of(1)[..2], ["Inbox", "Work 0000"], "kind first, then name");
    assert_eq!(
        of(2),
        ["Inbox", "Home 0000", "Home 0001", "Home 0002"],
        "the other account keeps every folder"
    );
    let mut accounts: Vec<i64> = counts.folders.iter().map(|f| f.account_id).collect();
    accounts.dedup();
    assert_eq!(accounts, [1, 2], "grouped by account, in order");
}

#[test]
fn hot_store_queries_use_the_perf_indexes_without_temp_sorts() {
    let store = Store::open_in_memory().unwrap();
    let explain = |sql: &str| -> String {
        let mut stmt = store
            .conn()
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        rows.join("\n")
    };
    let bodies_plan = explain(
        "SELECT m.remote_id FROM messages m
         WHERE m.account_id = 1 AND m.body_fetched_at IS NULL
           AND m.thread_id IN (SELECT thread_id FROM messages WHERE account_id = 1 AND internal_date >= 0)
         ORDER BY m.internal_date DESC LIMIT 50",
    );
    assert!(
        bodies_plan.contains("messages_without_body_date"),
        "{bodies_plan}"
    );
    assert!(!bodies_plan.contains("TEMP B-TREE"), "{bodies_plan}");

    let addr_plan =
        explain("SELECT address, name FROM addresses ORDER BY hits DESC, last_seen DESC, address");
    assert!(addr_plan.contains("addresses_by_rank"), "{addr_plan}");
    assert!(!addr_plan.contains("TEMP B-TREE"), "{addr_plan}");

    let outbox_plan = explain(
        "SELECT min(o.not_before) FROM outbox o
         WHERE o.account_id = 1 AND o.state = 'pending'
           AND NOT EXISTS (
             SELECT 1 FROM outbox p
             WHERE p.account_id = o.account_id AND p.id < o.id AND p.state IN ('pending', 'inflight')
           )",
    );
    assert!(outbox_plan.contains("outbox_by_state"), "{outbox_plan}");
}
