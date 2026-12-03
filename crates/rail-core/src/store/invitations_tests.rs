//! The invitation a body carries, stored with it: every parsed column written, the answer kept
//! when the body is fetched again, the row gone with the invitation or the message, and the
//! account's own address picked out of the attendees.

use jiff::Timestamp;
use jiff::civil::date;
use rusqlite::OptionalExtension;

use super::Store;
use crate::calendar::invitation::{InvitationFacts, InviteMethod, InviteStart};
use crate::provider::mock::envelope;
use crate::provider::{Body, FolderKind, RemoteFolder};
use crate::sync::batch::Batch;

const BASE_MS: i64 = 1_760_000_000_000;
const NOW: i64 = 1_760_100_000;
const START: i64 = 1_759_912_200;
const END: i64 = 1_759_915_800;

/// The account of `m1`, the message the invitations belong to.
const WORK: i64 = 2;
/// The account added before it.
const OTHER: i64 = 1;

/// Two Gmail accounts: `other` (`ana@example.com`, an address `facts` invites) with messages
/// `o1` and `o2`, then `work` (`w@example.com`) with one message, `m1` in thread `t1`. No
/// account id is `m1`'s message id, and the work account's id is another message's.
pub(crate) fn one_message() -> Store {
    let mut store = Store::open_in_memory().unwrap();
    for (name, address) in [("other", "ana@example.com"), ("work", "w@example.com")] {
        store
            .conn()
            .execute(
                "INSERT INTO accounts (name, kind, address) VALUES (?1, 'gmail', ?2)",
                [name, address],
            )
            .unwrap();
    }
    for (account, remotes) in [(OTHER, ["o1", "o2"].as_slice()), (WORK, &["m1"])] {
        let folders = vec![RemoteFolder {
            parent: None,
            remote_id: "INBOX".into(),
            name: "Inbox".into(),
            kind: FolderKind::Inbox,
        }];
        let batch = Batch {
            folders: Some(folders),
            upserts: remotes
                .iter()
                .map(|id| envelope(id, "t1", BASE_MS))
                .collect(),
            ..Batch::new(account)
        };
        store.apply(&batch, NOW).unwrap();
    }
    let ids: (i64, i64) = store
        .conn()
        .query_row(
            "SELECT id, account_id FROM messages WHERE remote_id = 'm1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(ids, (3, WORK), "m1's id is neither account's");
    store
}

fn facts() -> InvitationFacts {
    InvitationFacts {
        ical_uid: Some("budget@example.com".into()),
        sequence: 2,
        recurrence_id: Some(";TZID=Europe/Berlin:20251008T103000".into()),
        recurring: true,
        organizer: Some("sam@example.com".into()),
        attendees: vec!["ana@example.com".into(), "w@example.com".into()],
        summary: Some("Budget sync".into()),
        starts: Some(InviteStart::Instant {
            start: Timestamp::from_second(START).unwrap(),
            end: Timestamp::from_second(END).unwrap(),
        }),
        event_remote: Some("AAMkAD-event".into()),
        outdated: false,
        ..InvitationFacts::new(InviteMethod::Request)
    }
}

pub(crate) fn store_body(store: &mut Store, body: Body) {
    let batch = Batch {
        bodies: vec![("m1".into(), body)],
        ..Batch::new(WORK)
    };
    store.apply(&batch, NOW).unwrap();
}

fn store_invitation(store: &mut Store, invitation: Option<InvitationFacts>) {
    let body = Body {
        text: "Join us".into(),
        invitation,
        ..Body::default()
    };
    store_body(store, body);
}

/// The row's columns other than the times, in table order.
pub(crate) type Parsed = (
    String,
    Option<String>,
    i64,
    Option<String>,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
);

/// Where the row of the message whose remote id is `?1` is.
const ROW_OF: &str =
    "FROM invitations WHERE message_id = (SELECT id FROM messages WHERE remote_id = ?1)";

/// The parsed columns of message `remote`'s row.
pub(crate) fn parsed(store: &Store, remote: &str) -> Option<Parsed> {
    store
        .conn()
        .query_row(
            &format!(
                "SELECT method, ical_uid, sequence, recurrence_id, recurring, organizer,
                        attendee, summary, event_remote, outdated {ROW_OF}"
            ),
            [remote],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                ))
            },
        )
        .optional()
        .unwrap()
}

/// `starts_at`, `ends_at`, `start_date`, `end_date`, `start_text`.
type Times = (
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn times(store: &Store, remote: &str) -> Option<Times> {
    store
        .conn()
        .query_row(
            &format!("SELECT starts_at, ends_at, start_date, end_date, start_text {ROW_OF}"),
            [remote],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .unwrap()
}

/// `answer`, `answered_at`, `answered_by`.
pub(crate) type Answer = (Option<String>, Option<i64>, Option<String>);

/// The answer kept in message `remote`'s row.
pub(crate) fn answer(store: &Store, remote: &str) -> Option<Answer> {
    store
        .conn()
        .query_row(
            &format!("SELECT answer, answered_at, answered_by {ROW_OF}"),
            [remote],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .unwrap()
}

/// Answer the stored invitation by mail, as a sent reply would.
pub(crate) fn answer_by_mail(store: &Store) {
    store
        .conn()
        .execute(
            "UPDATE invitations SET answer = 'accepted', answered_at = 5, answered_by = 'mail'",
            [],
        )
        .unwrap();
}

/// The answer `answer_by_mail` stores.
pub(crate) fn answered() -> Answer {
    (Some("accepted".into()), Some(5), Some("mail".into()))
}

/// An invitation stored for the message `remote`, answered as `answer_by_mail` answers it.
pub(crate) fn invited_and_answered(store: &Store, remote: &str) {
    let stored = store
        .conn()
        .execute(
            "INSERT INTO invitations (message_id, method, answer, answered_at, answered_by)
             SELECT id, 'request', 'accepted', 5, 'mail' FROM messages WHERE remote_id = ?1",
            [remote],
        )
        .unwrap();
    assert_eq!(stored, 1, "{remote} is stored");
}

fn rows(store: &Store) -> i64 {
    store
        .conn()
        .query_row("SELECT COUNT(*) FROM invitations", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn a_body_with_an_invitation_stores_every_parsed_column() {
    let mut store = one_message();
    store_invitation(&mut store, Some(facts()));
    let expected = (
        "request".to_string(),
        Some("budget@example.com".to_string()),
        2,
        Some(";TZID=Europe/Berlin:20251008T103000".to_string()),
        true,
        Some("sam@example.com".to_string()),
        Some("w@example.com".to_string()),
        Some("Budget sync".to_string()),
        Some("AAMkAD-event".to_string()),
        false,
    );
    assert_eq!(parsed(&store, "m1"), Some(expected));
    assert_eq!(answer(&store, "m1"), Some((None, None, None)));
    assert_eq!(rows(&store), 1, "one row, the message's");
}

#[test]
fn the_body_fetched_again_replaces_the_parsed_columns_and_keeps_the_answer() {
    let mut store = one_message();
    store_invitation(&mut store, Some(facts()));
    answer_by_mail(&store);
    let changed = InvitationFacts {
        ical_uid: Some("budget-2@example.com".into()),
        sequence: 3,
        recurrence_id: Some(";VALUE=DATE:20251009".into()),
        recurring: false,
        organizer: Some("kim@example.com".into()),
        attendees: vec!["ana@example.com".into()],
        summary: None,
        starts: None,
        event_remote: None,
        outdated: true,
        ..InvitationFacts::new(InviteMethod::Cancel)
    };
    store_invitation(&mut store, Some(changed));
    let expected = (
        "cancel".to_string(),
        Some("budget-2@example.com".to_string()),
        3,
        Some(";VALUE=DATE:20251009".to_string()),
        false,
        Some("kim@example.com".to_string()),
        None,
        None,
        None,
        true,
    );
    assert_eq!(parsed(&store, "m1"), Some(expected));
    assert_eq!(answer(&store, "m1"), Some(answered()));
}

#[test]
fn a_body_that_cannot_say_leaves_the_stored_invitation_and_its_answer() {
    let mut store = one_message();
    store_invitation(&mut store, Some(facts()));
    answer_by_mail(&store);
    let before = (parsed(&store, "m1"), times(&store, "m1"));
    assert!(before.0.is_some(), "stored first");
    let unknown = Body {
        text: "Join us".into(),
        invitation_unknown: true,
        ..Body::default()
    };
    store_body(&mut store, unknown);
    assert_eq!((parsed(&store, "m1"), times(&store, "m1")), before);
    assert_eq!(answer(&store, "m1"), Some(answered()));
}

#[test]
fn the_body_fetched_again_without_an_invitation_deletes_the_row() {
    let mut store = one_message();
    store_invitation(&mut store, Some(facts()));
    assert_eq!(rows(&store), 1, "stored first");
    store_invitation(&mut store, None);
    assert_eq!(rows(&store), 0);
}

#[test]
fn deleting_the_message_deletes_its_invitation() {
    let mut store = one_message();
    store_invitation(&mut store, Some(facts()));
    assert_eq!(rows(&store), 1, "stored first");
    let batch = Batch {
        deletes: vec!["m1".into()],
        ..Batch::new(WORK)
    };
    store.apply(&batch, NOW).unwrap();
    assert_eq!(rows(&store), 0);
}

#[test]
fn the_attendee_is_the_accounts_own_address_or_null() {
    let mut store = one_message();
    store_invitation(&mut store, Some(facts()));
    let attendee = |store: &Store| parsed(store, "m1").map(|row| row.6);
    assert_eq!(attendee(&store), Some(Some("w@example.com".into())));
    let others = InvitationFacts {
        attendees: vec!["ana@example.com".into(), "w@example.org".into()],
        ..facts()
    };
    store_invitation(&mut store, Some(others));
    assert_eq!(attendee(&store), Some(None));
}

#[test]
fn each_time_form_fills_its_own_columns_and_clears_the_others() {
    let mut store = one_message();
    let with = |starts| InvitationFacts { starts, ..facts() };
    let day = InviteStart::Date {
        start: date(2025, 10, 8),
        end: date(2025, 10, 9),
    };
    let text = InviteStart::Text {
        text: "2025-10-08 10:30 Mars/Olympus".into(),
    };
    let cases: [(Option<InviteStart>, Times); 4] = [
        (facts().starts, (Some(START), Some(END), None, None, None)),
        (
            Some(day),
            (
                None,
                None,
                Some("2025-10-08".into()),
                Some("2025-10-09".into()),
                None,
            ),
        ),
        (
            Some(text),
            (
                None,
                None,
                None,
                None,
                Some("2025-10-08 10:30 Mars/Olympus".into()),
            ),
        ),
        (None, (None, None, None, None, None)),
    ];
    for (starts, expected) in cases {
        store_invitation(&mut store, Some(with(starts.clone())));
        assert_eq!(times(&store, "m1"), Some(expected), "{starts:?}");
    }
}

#[test]
fn a_body_whose_attachments_are_unknown_still_writes_its_invitation() {
    let mut store = one_message();
    let body = Body {
        text: "Join us".into(),
        attachments_unknown: true,
        invitation: Some(facts()),
        ..Body::default()
    };
    store_body(&mut store, body);
    assert_eq!(rows(&store), 1);
}
