//! `draft.save` updates and a forward's parts, through a real daemon over the fake Gmail: a
//! part named by a row id a move has since remapped (#327), and a `reply_to` that names
//! another message than the one the kept parts come from (#328).

use super::draft_tests::{DaemonHarness, save_request};
use crate::error::ErrorClass;
use crate::ops::op::DraftSave;
use crate::ops::{
    DraftAttachment, DraftId, DraftSaveRequest, DraftSaveResponse, ErrorCode, ReplyTo,
};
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

/// An update of `draft` that names the message `remote` and keeps the parts `kept` of m1.
fn renamed(h: &DaemonHarness, draft: DraftId, remote: &str, kept: &[&str]) -> DraftSaveRequest {
    let m1 = h.message_id("m1");
    DraftSaveRequest {
        reply_to: Some(ReplyTo {
            message: h.message_id(remote),
        }),
        ..update(draft, kept.iter().map(|p| part(m1, p)).collect(), "u")
    }
}

const OTHER_MESSAGE: &str = "reply_to: this draft keeps attachments forwarded from another message";

/// #328: parts forwarded from m1 cannot ride along when the update names m2, and the refusal
/// comes before anything is written.
#[tokio::test]
async fn an_update_naming_another_message_while_keeping_forwarded_parts_is_refused() {
    let h = DaemonHarness::with_messages().await;
    let made = h.forward_of_m1("a1").await;
    let before = h.store(|s| s.draft(made.draft).unwrap().unwrap());

    let refused = h
        .call::<DraftSave>(&renamed(&h, made.draft, "m2", &["p1"]))
        .await
        .unwrap_err();

    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert_eq!(refused.class, ErrorClass::Permanent);
    assert_eq!(refused.message, OTHER_MESSAGE);
    assert_eq!(
        refused.hint.as_deref(),
        Some("remove the forwarded attachments, or keep the message the draft was made from")
    );
    let after = h.store(|s| s.draft(made.draft).unwrap().unwrap());
    assert_eq!(after.source_remote_id.as_deref(), Some("m1"));
    assert_eq!(after.attachments, before.attachments);
    assert_eq!(after.updated_at, before.updated_at, "nothing was written");
}

/// #328: the same message named again, or another one with no forwarded part kept, saves as
/// before.
#[tokio::test]
async fn an_update_naming_the_same_message_or_keeping_no_parts_is_saved() {
    let h = DaemonHarness::with_messages().await;
    let made = h.forward_of_m1("b1").await;

    let same = h
        .call::<DraftSave>(&renamed(&h, made.draft, "m1", &["p1", "p2"]))
        .await
        .unwrap();
    assert_eq!(same.attachments.len(), 2);

    let other = h
        .call::<DraftSave>(&renamed(&h, made.draft, "m2", &[]))
        .await
        .unwrap();
    assert!(other.attachments.is_empty());
    let stored = h.store(|s| s.draft(made.draft).unwrap().unwrap());
    assert_eq!(stored.source_remote_id.as_deref(), Some("m2"));
}

/// #328: a part saved before Rail kept its provider id comes from the message the draft
/// records; with no such record it cannot be shown to come from the message named.
#[tokio::test]
async fn an_older_part_is_checked_against_the_message_the_draft_records() {
    let h = DaemonHarness::with_messages().await;
    let made = h.forward_of_m1("c1").await;
    h.rewrite_parts(made.draft, |attachment| {
        if let Attachment::Part { source, .. } = attachment {
            *source = None;
        }
    });

    let other = h
        .call::<DraftSave>(&renamed(&h, made.draft, "m2", &["p1"]))
        .await
        .unwrap_err();
    assert_eq!(other.message, OTHER_MESSAGE);
    h.call::<DraftSave>(&renamed(&h, made.draft, "m1", &["p1"]))
        .await
        .unwrap();

    h.write(
        "UPDATE drafts SET source_remote_id = NULL WHERE id = ?1",
        [made.draft],
    );
    let unrecorded = h
        .call::<DraftSave>(&renamed(&h, made.draft, "m1", &["p1"]))
        .await
        .unwrap_err();
    assert_eq!(unrecorded.message, OTHER_MESSAGE);
}
