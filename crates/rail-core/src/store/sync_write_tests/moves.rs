//! A provider move: the message keeps its row and takes its new id.

use super::*;

#[test]
fn a_move_records_the_messages_new_provider_id() {
    let mut store = store();
    store
        .apply(
            &upserts(vec![envelope("INBOX:100:42", "t1", 10 * DAY_MS)]),
            NOW,
        )
        .unwrap();
    store
        .apply(
            &Batch {
                moves: vec![("INBOX:100:42".into(), "Archive:777:99".into())],
                ..Batch::new(1)
            },
            NOW,
        )
        .unwrap();
    assert_eq!(ids(&store), vec!["Archive:777:99".to_string()]);
    assert!(thread(&store, "t1").is_some());
}

/// Brief 2, F7: what the store holds after a copy whose original could not be removed. The
/// row has the copy's id; the original's id is unknown from then on, so the flag refresh a
/// later sync sends for it changes nothing and brings no message back.
#[test]
fn after_a_recorded_copy_the_originals_id_means_nothing_to_the_store() {
    let mut store = store();
    store
        .apply(
            &upserts(vec![envelope("INBOX:100:42", "t1", 10 * DAY_MS)]),
            NOW,
        )
        .unwrap();
    store
        .apply(
            &Batch {
                moves: vec![("INBOX:100:42".into(), "Trash:777:1042".into())],
                ..Batch::new(1)
            },
            NOW,
        )
        .unwrap();

    let refresh = Batch {
        relabels: vec![Relabel {
            remote_id: "INBOX:100:42".into(),
            read: Some(true),
            starred: Some(true),
            ..Relabel::default()
        }],
        ..Batch::new(1)
    };
    store.apply(&refresh, NOW).unwrap();

    assert_eq!(ids(&store), vec!["Trash:777:1042".to_string()]);
    let starred: i64 = store
        .conn()
        .query_row("SELECT is_starred FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(starred, 0, "the refresh for the original touched nothing");
}
