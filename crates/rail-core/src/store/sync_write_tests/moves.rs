//! A provider move: the message keeps its row and takes its new id.

use super::*;
use crate::store::drafts::{Attachment, DraftKind, DraftWrite};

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

pub(super) fn row_id(store: &Store, remote: &str) -> i64 {
    store
        .conn()
        .query_row(
            "SELECT id FROM messages WHERE remote_id = ?1",
            params![remote],
            |r| r.get(0),
        )
        .unwrap()
}

fn forward_of(message: i64) -> DraftWrite {
    DraftWrite {
        id: None,
        account_id: 1,
        kind: DraftKind::Forward,
        thread_id: None,
        remote_thread_id: None,
        in_reply_to: None,
        references: None,
        to: vec![],
        cc: vec![],
        bcc: vec![],
        subject: "Fwd: report".into(),
        body: String::new(),
        attachments: vec![Attachment::Part {
            message,
            part: "2".into(),
            source: Some("Archive:777:99".into()),
            name: "report.pdf".into(),
            mime: "application/pdf".into(),
            size: 10,
        }],
        message_id: "<f1@example.com>".into(),
        source_remote_id: Some("Archive:777:99".into()),
    }
}

/// Review round 1, S2: the move's destination was already synced as its own row, and a forward
/// saved from that row names it by row id. The move drops that row, and SQLite hands the id of
/// the highest deleted row to the next insert: the forward's part must follow the surviving
/// row, never the unrelated message that took the id.
#[test]
fn a_forward_made_from_the_dropped_destination_row_follows_the_surviving_row() {
    let mut store = store();
    store
        .apply(
            &upserts(vec![
                envelope("INBOX:100:42", "t1", 10 * DAY_MS),
                envelope("Archive:777:99", "t1", 10 * DAY_MS),
            ]),
            NOW,
        )
        .unwrap();
    let survivor = row_id(&store, "INBOX:100:42");
    let dropped = row_id(&store, "Archive:777:99");
    let draft = store
        .draft_upsert(&forward_of(dropped), NOW)
        .unwrap()
        .expect("created");

    store
        .apply(
            &Batch {
                moves: vec![("INBOX:100:42".into(), "Archive:777:99".into())],
                ..Batch::new(1)
            },
            NOW,
        )
        .unwrap();
    store
        .apply(
            &upserts(vec![envelope("INBOX:100:43", "t2", 11 * DAY_MS)]),
            NOW,
        )
        .unwrap();
    assert_eq!(
        row_id(&store, "INBOX:100:43"),
        dropped,
        "the unrelated message took the dropped row's id"
    );

    assert_eq!(row_id(&store, "Archive:777:99"), survivor);
    let stored = store.draft(draft).unwrap().expect("stored");
    let [Attachment::Part { message, part, .. }] = stored.attachments.as_slice() else {
        panic!("one part attachment: {:?}", stored.attachments);
    };
    assert_eq!(part, "2");
    assert_eq!(
        store.message_remote_id(1, *message).unwrap().as_deref(),
        Some("Archive:777:99"),
        "the part resolves to the moved message"
    );
}
