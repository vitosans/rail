//! Issue #317: a saved forward's part names its source by provider id, so a row id handed to
//! other mail (after a sweep, a prune or a move) never decides where its bytes come from.

use super::moves::row_id;
use super::*;
use crate::ops::DraftId;
use crate::provider::AttachmentMeta;
use crate::store::drafts::{Attachment, DraftKind, DraftSaved, DraftWrite};
use crate::store::outbox::{OutboxOutcome, OutboxWrite};

fn part(message: i64, source: Option<&str>) -> Attachment {
    Attachment::Part {
        message,
        part: "2".into(),
        source: source.map(str::to_string),
        name: "report.pdf".into(),
        mime: "application/pdf".into(),
        size: 10,
    }
}

fn forward(id: Option<DraftId>, attachments: Vec<Attachment>) -> DraftWrite {
    DraftWrite {
        id,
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
        attachments,
        message_id: "<f1@example.com>".into(),
        source_remote_id: None,
    }
}

/// Save through the writer's path, as `draft.save` does.
fn save(store: &mut Store, write: DraftWrite) -> DraftId {
    let write = OutboxWrite::DraftSave {
        write: Box::new(write),
        client_token: "t1".into(),
    };
    match store.outbox_write(&write, NOW).unwrap() {
        OutboxOutcome::DraftSaved(DraftSaved::Saved(id)) => id,
        other => panic!("{other:?}"),
    }
}

/// Where the draft's one part would be fetched from.
fn source_of(store: &Store, draft: DraftId) -> Option<String> {
    let stored = store.draft(draft).unwrap().expect("stored");
    let [part] = stored.attachments.as_slice() else {
        panic!("one part attachment: {:?}", stored.attachments);
    };
    store
        .part_source(1, stored.source_remote_id.as_deref(), part)
        .unwrap()
}

/// Give `remote` the attachment list a forward's part was taken from.
fn list_the_part(store: &mut Store, remote: &str) {
    let body = Body {
        attachments: vec![AttachmentMeta {
            part_id: "2".into(),
            filename: "report.pdf".into(),
            mime_type: "application/pdf".into(),
            size: 10,
            plain_file: true,
            content_id: None,
        }],
        ..Body::default()
    };
    let bodies = Batch {
        bodies: vec![(remote.into(), body)],
        ..Batch::new(1)
    };
    store.apply(&bodies, NOW).unwrap();
}

/// Store the message `remote`, dated `day`; its row id.
fn seed(store: &mut Store, remote: &str, day: i64) -> i64 {
    store
        .apply(&upserts(vec![envelope(remote, "t1", day * DAY_MS)]), NOW)
        .unwrap();
    row_id(store, remote)
}

fn move_to(store: &mut Store, old: &str, new: &str) {
    let moved = Batch {
        moves: vec![(old.into(), new.into())],
        ..Batch::new(1)
    };
    store.apply(&moved, NOW).unwrap();
}

/// Store `other` and check it took the row id `freed`.
fn reuse(store: &mut Store, other: &str, freed: i64) {
    store
        .apply(
            &upserts(vec![envelope(other, "t9", 150 * DAY_MS)]),
            NOW + 300,
        )
        .unwrap();
    assert_eq!(
        row_id(store, other),
        freed,
        "the row id was handed out again"
    );
}

#[test]
fn a_part_of_a_swept_message_never_resolves_to_the_mail_that_took_its_row() {
    let mut store = store();
    let row = seed(&mut store, "gone", 150);
    let draft = save(&mut store, forward(None, vec![part(row, Some("gone"))]));
    assert_eq!(source_of(&store, draft).as_deref(), Some("gone"));

    let sweep = Batch {
        sweep: Some(Sweep {
            started_at: NOW + 50,
            window_start_ms: None,
        }),
        ..Batch::new(1)
    };
    assert_eq!(store.apply(&sweep, NOW + 200).unwrap().swept, 1);
    reuse(&mut store, "other", row);

    assert_eq!(source_of(&store, draft), None, "the source is gone");
}

#[test]
fn a_part_of_a_pruned_message_never_resolves_to_the_mail_that_took_its_row() {
    let mut store = store();
    let row = seed(&mut store, "old", 10);
    let draft = save(&mut store, forward(None, vec![part(row, Some("old"))]));

    let prune = Batch {
        prune: Some(Prune {
            window_start_ms: Some(100 * DAY_MS),
            search_before: NOW,
        }),
        ..Batch::new(1)
    };
    assert_eq!(store.apply(&prune, NOW).unwrap().pruned, 1);
    reuse(&mut store, "other", row);

    assert_eq!(source_of(&store, draft), None, "the source is gone");
}

/// A forward of `original` saved before Rail kept a part's provider id.
fn older_forward(row: i64, original: Option<&str>) -> DraftWrite {
    DraftWrite {
        source_remote_id: original.map(str::to_string),
        ..forward(None, vec![part(row, None)])
    }
}

/// A part saved before Rail kept the provider id is sent only while its row is still the
/// message the draft forwards: other mail on the row is not, even with a like attachment.
#[test]
fn a_part_without_a_provider_id_needs_its_row_to_be_the_message_forwarded() {
    let mut store = store();
    let row = seed(&mut store, "m1", 150);
    list_the_part(&mut store, "m1");
    let draft = save(&mut store, older_forward(row, Some("m1")));
    assert_eq!(source_of(&store, draft).as_deref(), Some("m1"));

    let deletes = Batch {
        deletes: vec!["m1".into()],
        ..Batch::new(1)
    };
    store.apply(&deletes, NOW).unwrap();
    reuse(&mut store, "other", row);
    list_the_part(&mut store, "other");

    assert_eq!(source_of(&store, draft), None, "not the mail forwarded");
}

#[test]
fn a_part_without_a_provider_id_in_a_draft_that_records_no_original_is_refused() {
    let mut store = store();
    let row = seed(&mut store, "m1", 150);
    list_the_part(&mut store, "m1");

    let draft = save(&mut store, older_forward(row, None));

    assert_eq!(source_of(&store, draft), None);
}

/// A move changes the original's provider id (Graph) and the draft's record of it together.
#[test]
fn a_part_without_a_provider_id_follows_its_original_through_a_move() {
    let mut store = store();
    let row = seed(&mut store, "INBOX:1", 150);
    list_the_part(&mut store, "INBOX:1");
    let draft = save(&mut store, older_forward(row, Some("INBOX:1")));

    move_to(&mut store, "INBOX:1", "Archive:9");

    assert_eq!(source_of(&store, draft).as_deref(), Some("Archive:9"));
}

#[test]
fn a_move_keeps_a_parts_provider_id_current() {
    let mut store = store();
    let row = seed(&mut store, "INBOX:1", 150);
    let draft = save(&mut store, forward(None, vec![part(row, Some("INBOX:1"))]));

    move_to(&mut store, "INBOX:1", "Archive:9");

    assert_eq!(source_of(&store, draft).as_deref(), Some("Archive:9"));
}

/// The second open path: `draft.save` read the draft, a move then dropped the row its part
/// named and remapped the stored draft, and the save wrote what it had read. The old row id
/// must not come back for the next message stored to take.
#[test]
fn a_save_prepared_before_a_move_does_not_write_the_dropped_row_back() {
    let mut store = store();
    let both = vec![
        envelope("INBOX:1", "t1", 150 * DAY_MS),
        envelope("Archive:9", "t1", 150 * DAY_MS),
    ];
    store.apply(&upserts(both), NOW).unwrap();
    let (survivor, dropped) = (row_id(&store, "INBOX:1"), row_id(&store, "Archive:9"));
    let read = vec![part(dropped, Some("Archive:9"))];
    let draft = save(&mut store, forward(None, read.clone()));

    move_to(&mut store, "INBOX:1", "Archive:9");
    save(&mut store, forward(Some(draft), read));
    reuse(&mut store, "other", dropped);

    let stored = store.draft(draft).unwrap().expect("stored");
    assert_eq!(stored.attachments, [part(survivor, Some("Archive:9"))]);
    assert_eq!(source_of(&store, draft).as_deref(), Some("Archive:9"));
}

/// #327: the same race for a part saved before Rail kept its provider id. Nothing but the
/// part id, name and size ties what the save read to the part the move remapped.
#[test]
fn a_save_prepared_before_a_move_does_not_write_an_older_parts_dropped_row_back() {
    let mut store = store();
    let both = vec![
        envelope("INBOX:1", "t1", 150 * DAY_MS),
        envelope("Archive:9", "t1", 150 * DAY_MS),
    ];
    store.apply(&upserts(both), NOW).unwrap();
    let (survivor, dropped) = (row_id(&store, "INBOX:1"), row_id(&store, "Archive:9"));
    let read = vec![part(dropped, None)];
    let draft = save(&mut store, forward(None, read.clone()));

    move_to(&mut store, "INBOX:1", "Archive:9");
    save(&mut store, forward(Some(draft), read));

    let stored = store.draft(draft).unwrap().expect("stored");
    assert_eq!(stored.attachments, [part(survivor, None)]);
}

/// Two stored parts alike in part id, name and size: an unknown row names neither.
#[test]
fn a_save_naming_an_unknown_row_takes_no_stored_part_when_two_are_alike() {
    let mut store = store();
    let (a, b) = (seed(&mut store, "a", 150), seed(&mut store, "b", 151));
    let draft = save(
        &mut store,
        forward(None, vec![part(a, None), part(b, None)]),
    );

    save(&mut store, forward(Some(draft), vec![part(4_242, None)]));

    let stored = store.draft(draft).unwrap().expect("stored");
    assert_eq!(stored.attachments, [part(4_242, None)]);
}

/// The same race with a move that keeps the row: the save read the old provider id.
#[test]
fn a_save_prepared_before_a_move_keeps_the_parts_new_provider_id() {
    let mut store = store();
    let row = seed(&mut store, "INBOX:1", 150);
    let read = vec![part(row, Some("INBOX:1"))];
    let draft = save(&mut store, forward(None, read.clone()));

    move_to(&mut store, "INBOX:1", "Archive:9");
    save(&mut store, forward(Some(draft), read));

    assert_eq!(source_of(&store, draft).as_deref(), Some("Archive:9"));
}

/// A create prepared before the move dropped its source's row names the surviving row.
#[test]
fn a_create_prepared_before_a_move_names_the_row_that_holds_its_source() {
    let mut store = store();
    store
        .apply(
            &upserts(vec![envelope("Archive:9", "t1", 150 * DAY_MS)]),
            NOW,
        )
        .unwrap();
    let held = row_id(&store, "Archive:9");
    let draft = save(
        &mut store,
        forward(None, vec![part(4_242, Some("Archive:9"))]),
    );
    let stored = store.draft(draft).unwrap().expect("stored");
    assert_eq!(stored.attachments, [part(held, Some("Archive:9"))]);
}
