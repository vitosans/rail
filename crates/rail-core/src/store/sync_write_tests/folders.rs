//! Folder snapshots, hierarchy, and rollup invalidation.

use super::*;

fn parent_of(store: &Store, folder: &str) -> Option<String> {
    store
        .conn()
        .query_row(
            "SELECT p.remote_id FROM folders f LEFT JOIN folders p ON p.id = f.parent_id
             WHERE f.remote_id = ?1",
            params![folder],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn a_nested_folder_keeps_its_parent_even_when_listed_first() {
    let mut store = store();
    let folder = |id: &str, parent: Option<&str>| RemoteFolder {
        remote_id: id.into(),
        name: id.into(),
        kind: FolderKind::User,
        parent: parent.map(Into::into),
    };
    let nested = Batch {
        folders: Some(vec![folder("child", Some("top")), folder("top", None)]),
        ..Batch::new(1)
    };
    store.apply(&nested, NOW).unwrap();
    assert_eq!(parent_of(&store, "child").as_deref(), Some("top"));
    assert_eq!(parent_of(&store, "top"), None);
    let flat = Batch {
        folders: Some(vec![folder("child", None), folder("top", None)]),
        ..Batch::new(1)
    };
    store.apply(&flat, NOW).unwrap();
    assert_eq!(parent_of(&store, "child"), None, "moved to the top");
}

fn folder_snapshot() -> Batch {
    Batch {
        folders: Some(vec![
            RemoteFolder {
                remote_id: "child".into(),
                name: "Child".into(),
                kind: FolderKind::Label,
                parent: Some("INBOX".into()),
            },
            RemoteFolder {
                remote_id: "INBOX".into(),
                name: "Inbox".into(),
                kind: FolderKind::Inbox,
                parent: None,
            },
        ]),
        upserts: vec![envelope("m1", "t1", DAY_MS), envelope("m2", "t2", DAY_MS)],
        ..Batch::new(1)
    }
}

#[test]
fn an_unchanged_partial_listing_preserves_unseen_folders_without_refreshing_threads() {
    let mut store = store();
    let mut batch = folder_snapshot();
    batch.upserts[0].folders = vec!["child".into()];
    store.apply(&batch, NOW).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER unexpected_rollup BEFORE UPDATE OF message_count ON threads
             BEGIN SELECT RAISE(ABORT, 'unchanged folder caused a thread rollup'); END;",
        )
        .unwrap();

    batch.upserts.clear();
    batch.partial_folders = true;
    batch
        .folders
        .as_mut()
        .unwrap()
        .retain(|folder| folder.remote_id == "INBOX");
    store.apply(&batch, NOW).unwrap();
    assert_eq!(folders_of(&store, "m1"), ["child"]);
    assert_eq!(parent_of(&store, "child").as_deref(), Some("INBOX"));

    store
        .conn()
        .execute_batch("DROP TRIGGER unexpected_rollup")
        .unwrap();
    batch.partial_folders = false;
    store.apply(&batch, NOW).unwrap();
    assert!(folders_of(&store, "m1").is_empty());
    assert_eq!(folders_of(&store, "m2"), ["INBOX"]);
}
