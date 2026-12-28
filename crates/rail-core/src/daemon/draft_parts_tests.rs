//! `draft.save` updates and a forward's parts, through a real daemon over the fake Gmail: a
//! part named by a row id a move has since remapped (#327), and a `reply_to` that names
//! another message than the one the kept parts come from (#328).

use super::draft_tests::{DaemonHarness, save_request};
use crate::ops::op::DraftSave;
use crate::ops::{DraftAttachment, DraftId, DraftSaveRequest, DraftSaveResponse, ReplyTo};
use crate::store::Store;
use crate::store::drafts::{Attachment, DraftKind};

impl DaemonHarness {
    /// A forward of m1 with its two parts, `p1` (plan.pdf) and `p2` (notes.txt).
    async fn forward_of_m1(&self, token: &str) -> DraftSaveResponse {
        let message = self.message_id("m1");
        self.write(
            "INSERT INTO attachments (message_id, remote_part_id, filename, mime_type, size)
             VALUES (?1, 'p2', 'notes.txt', 'text/plain', 10)",
            rusqlite::params![message],
        );
        let forward = DraftSaveRequest {
            kind: DraftKind::Forward,
            reply_to: Some(ReplyTo { message }),
            ..save_request(None, token)
        };
        self.call::<DraftSave>(&forward).await.unwrap()
    }

    fn write(&self, sql: &str, params: impl rusqlite::Params) {
        let store = Store::open(&self.paths.db_file()).unwrap();
        store.conn().execute(sql, params).unwrap();
    }

    /// Rewrite the draft's stored parts as a move in the writer would.
    fn rewrite_parts(&self, draft: DraftId, change: impl Fn(&mut Attachment)) {
        let mut parts = self.store(|s| s.draft(draft).unwrap().unwrap()).attachments;
        parts.iter_mut().for_each(change);
        self.write(
            "UPDATE drafts SET attachments_json = ?2 WHERE id = ?1",
            rusqlite::params![draft, serde_json::to_string(&parts).unwrap()],
        );
    }
}

fn update(draft: DraftId, attachments: Vec<DraftAttachment>, token: &str) -> DraftSaveRequest {
    DraftSaveRequest {
        kind: DraftKind::Forward,
        draft: Some(draft),
        attachments,
        ..save_request(None, token)
    }
}

fn part(message: i64, part: &str) -> DraftAttachment {
    DraftAttachment::Part {
        message,
        part: part.into(),
    }
}

/// A row no message of the test holds: where a collision move left the draft's parts.
const SURVIVOR: i64 = 9_001;

fn remapped(attachment: &mut Attachment) {
    if let Attachment::Part { message, .. } = attachment {
        *message = SURVIVOR;
    }
}

/// #327: the composer still names the row a collision move dropped. The stored part with
/// that part id is the one it means, and it is kept as the store has it now.
#[tokio::test]
async fn an_update_naming_a_parts_old_row_keeps_the_part_as_stored() {
    let h = DaemonHarness::with_messages().await;
    let made = h.forward_of_m1("p1").await;
    let old = h.message_id("m1");
    h.rewrite_parts(made.draft, remapped);

    let kept = h
        .call::<DraftSave>(&update(made.draft, vec![part(old, "p2")], "p2"))
        .await
        .unwrap();

    assert_eq!(kept.attachments.len(), 1);
    assert_eq!(kept.attachments[0].name, "notes.txt");
    assert_eq!(
        kept.attachments[0].message,
        Some(SURVIVOR),
        "the row it has"
    );
    let stored = h.store(|s| s.draft(made.draft).unwrap().unwrap());
    assert!(matches!(
        &stored.attachments[..],
        [Attachment::Part { message: SURVIVOR, part, source: Some(source), .. }]
            if part == "p2" && source == "m1"
    ));
}

/// #327: an old row is accepted only for a part the draft holds, and only when one stored
/// part answers to the part id.
#[tokio::test]
async fn an_update_naming_an_old_row_is_refused_without_exactly_one_stored_match() {
    let h = DaemonHarness::with_messages().await;
    let made = h.forward_of_m1("q1").await;
    let old = h.message_id("m1");
    h.rewrite_parts(made.draft, remapped);

    let never_held = h
        .call::<DraftSave>(&update(made.draft, vec![part(old, "p7")], "q2"))
        .await
        .unwrap_err();
    assert_eq!(
        never_held.message,
        "attachments: not an attachment of this draft"
    );

    // Two stored parts answer to `p1`: the old row cannot say which.
    h.rewrite_parts(made.draft, |attachment| {
        if let Attachment::Part { part, .. } = attachment {
            *part = "p1".into();
        }
    });
    let ambiguous = h
        .call::<DraftSave>(&update(made.draft, vec![part(old, "p1")], "q3"))
        .await
        .unwrap_err();
    assert_eq!(
        ambiguous.message,
        "attachments: not an attachment of this draft"
    );
    let by_row = h
        .call::<DraftSave>(&update(made.draft, vec![part(SURVIVOR, "p1")], "q4"))
        .await
        .unwrap();
    assert_eq!(by_row.attachments.len(), 2, "its own row still names both");
}
