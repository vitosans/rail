//! An invitation read back with its message: every column, each form of start, the answer
//! recorded, and when a newer request makes it outdated.

use jiff::Timestamp;
use jiff::civil::date;

use super::Store;
use super::invitations::{IN_WINDOW, INVITATION_SELECT, InvitationWindow, StoredInvitation};
use crate::calendar::invitation::{InviteMethod, InviteStart};
use crate::calendar::model::Answer;
use crate::config::AccountKind;
use crate::ops::AnsweredBy;
use crate::provider::mock::envelope;
use crate::provider::{FolderKind, RemoteFolder};
use crate::sync::batch::Batch;

pub(crate) const BASE_MS: i64 = 1_760_000_000_000;
const MINUTE_MS: i64 = 60_000;
pub(crate) const NOW: i64 = 1_760_100_000;
pub(crate) const START: i64 = 1_759_912_200;
pub(crate) const END: i64 = 1_759_915_800;
/// The Gmail account.
pub(crate) const WORK: i64 = 1;
/// The Microsoft 365 account.
pub(crate) const CORP: i64 = 2;

/// Account 1, `work` (Gmail, `w@example.com`), with messages `g1` to `g4` in thread `tg`, and
/// account 2, `corp` (Microsoft 365, `me@corp.example`), with `c1` to `c3` in thread `tc`. The
/// nth message of an account arrives n minutes after `BASE_MS`.
pub(crate) fn mailbox() -> Store {
    let mut store = Store::open_in_memory().unwrap();
    let accounts = [
        (
            "work",
            "gmail",
            "w@example.com",
            "tg",
            ["g1", "g2", "g3", "g4"].as_slice(),
        ),
        ("corp", "m365", "me@corp.example", "tc", &["c1", "c2", "c3"]),
    ];
    for (id, (name, kind, address, thread, remotes)) in (1..).zip(accounts) {
        store
            .conn()
            .execute(
                "INSERT INTO accounts (name, kind, address) VALUES (?1, ?2, ?3)",
                [name, kind, address],
            )
            .unwrap();
        deliver(&mut store, id, thread, remotes);
    }
    store
}

/// Store the messages `remotes` of account `account_id` in its inbox and thread `thread`; the
/// nth arrives n minutes after `BASE_MS`.
pub(crate) fn deliver(store: &mut Store, account_id: i64, thread: &str, remotes: &[&str]) {
    let arrivals: Vec<(&str, i64)> = (1..)
        .zip(remotes)
        .map(|(n, remote)| (*remote, BASE_MS + n * MINUTE_MS))
        .collect();
    deliver_at(store, account_id, thread, &arrivals);
}

/// Store the messages `(remote, arrival)` of account `account_id` in its inbox and thread
/// `thread`, each arriving at its Unix milliseconds.
pub(crate) fn deliver_at(
    store: &mut Store,
    account_id: i64,
    thread: &str,
    arrivals: &[(&str, i64)],
) {
    let upserts = (arrivals.iter())
        .map(|(remote, at)| envelope(remote, thread, *at))
        .collect();
    let batch = Batch {
        folders: Some(vec![RemoteFolder {
            parent: None,
            remote_id: "INBOX".into(),
            name: "Inbox".into(),
            kind: FolderKind::Inbox,
        }]),
        upserts,
        ..Batch::new(account_id)
    };
    store.apply(&batch, NOW).unwrap();
}

/// The store id of message `remote`.
pub(crate) fn message_id(store: &Store, remote: &str) -> i64 {
    store
        .conn()
        .query_row(
            "SELECT id FROM messages WHERE remote_id = ?1",
            [remote],
            |r| r.get(0),
        )
        .unwrap()
}

/// The columns of an invitation that a test sets; the rest are NULL.
#[derive(Clone, Copy)]
pub(crate) struct Invite<'a> {
    pub method: &'a str,
    pub uid: Option<&'a str>,
    pub sequence: i32,
    pub recurrence_id: Option<&'a str>,
    pub recurring: bool,
    pub organizer: Option<&'a str>,
    pub attendee: Option<&'a str>,
    pub event_remote: Option<&'a str>,
    pub outdated: bool,
}

/// A Google request for `budget@example.com` that lists the work account.
pub(crate) const REQUEST: Invite = Invite {
    method: "request",
    uid: Some("budget@example.com"),
    sequence: 0,
    recurrence_id: None,
    recurring: false,
    organizer: Some("sam@example.com"),
    attendee: Some("w@example.com"),
    event_remote: None,
    outdated: false,
};

/// A Microsoft 365 request that points to the event `AAMk-1`.
pub(crate) const GRAPH_REQUEST: Invite = Invite {
    uid: None,
    attendee: Some("me@corp.example"),
    event_remote: Some("AAMk-1"),
    ..REQUEST
};

/// Store `row` as the invitation message `remote` carries.
pub(crate) fn invite(store: &Store, remote: &str, row: Invite) -> StoredInvitation {
    store
        .conn()
        .execute(
            "INSERT INTO invitations (message_id, method, ical_uid, sequence, recurrence_id,
               recurring, organizer, attendee, event_remote, outdated)
             SELECT id, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 FROM messages WHERE remote_id = ?1",
            rusqlite::params![
                remote,
                row.method,
                row.uid,
                row.sequence,
                row.recurrence_id,
                row.recurring,
                row.organizer,
                row.attendee,
                row.event_remote,
                row.outdated
            ],
        )
        .unwrap();
    read(store, remote)
}

/// The invitation message `remote` carries, read back.
pub(crate) fn read(store: &Store, remote: &str) -> StoredInvitation {
    let id = message_id(store, remote);
    store
        .invitation(id)
        .unwrap()
        .expect("the message carries an invitation")
}

fn outdated(store: &Store, remote: &str) -> bool {
    read(store, remote).outdated
}

#[test]
fn an_invitation_reads_back_with_its_message_and_account() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    store
        .conn()
        .execute_batch(
            "UPDATE messages SET message_id = '<inv@example.com>' WHERE remote_id = 'g1';
             UPDATE invitations SET recurrence_id = ';VALUE=DATE:20251008', recurring = 1,
               sequence = 3, summary = 'Budget sync', starts_at = 1759912200,
               ends_at = 1759915800;",
        )
        .unwrap();

    let read = read(&store, "g1");

    assert_eq!(read.message_id, message_id(&store, "g1"));
    assert_eq!(
        (read.account_id, read.account_kind),
        (WORK, AccountKind::Gmail)
    );
    assert_eq!(read.account_address, "w@example.com");
    assert_eq!(
        (read.message_remote.as_str(), read.thread_remote.as_str()),
        ("g1", "tg")
    );
    assert_eq!(read.invitation_id.as_deref(), Some("<inv@example.com>"));
    assert_eq!(read.subject, "subject g1");
    assert_eq!(read.received_ms, BASE_MS + MINUTE_MS);
    assert_eq!(read.method, InviteMethod::Request);
    assert_eq!(read.ical_uid.as_deref(), Some("budget@example.com"));
    assert_eq!(read.sequence, 3);
    assert_eq!(read.recurrence_id.as_deref(), Some(";VALUE=DATE:20251008"));
    assert!(read.recurring);
    assert_eq!(read.organizer.as_deref(), Some("sam@example.com"));
    assert_eq!(read.attendee.as_deref(), Some("w@example.com"));
    assert_eq!(read.summary.as_deref(), Some("Budget sync"));
    let timed = InviteStart::Instant {
        start: Timestamp::from_second(START).unwrap(),
        end: Timestamp::from_second(END).unwrap(),
    };
    assert_eq!(read.starts, Some(timed));
    assert_eq!(read.event_remote, None);
    assert!(!read.outdated);
    assert_eq!(read.answered, None);
    assert_eq!(read.label(), "Budget sync");
}

#[test]
fn each_form_of_start_reads_back_and_the_subject_stands_in_for_a_summary() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    invite(&store, "g2", REQUEST);
    invite(&store, "g3", REQUEST);
    store
        .conn()
        .execute_batch(
            "UPDATE invitations SET start_date = '2025-10-08', end_date = '2025-10-09'
               WHERE message_id = (SELECT id FROM messages WHERE remote_id = 'g1');
             UPDATE invitations SET start_text = '2025-10-08 09:00 Pacific Standard Time'
               WHERE message_id = (SELECT id FROM messages WHERE remote_id = 'g2');",
        )
        .unwrap();

    let all_day = InviteStart::Date {
        start: date(2025, 10, 8),
        end: date(2025, 10, 9),
    };
    assert_eq!(read(&store, "g1").starts, Some(all_day));
    let text = InviteStart::Text {
        text: "2025-10-08 09:00 Pacific Standard Time".into(),
    };
    assert_eq!(read(&store, "g2").starts, Some(text));
    let none = read(&store, "g3");
    assert_eq!(none.starts, None);
    assert_eq!(none.label(), "subject g3");
}

#[test]
fn a_message_without_an_invitation_reads_as_none() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    let other = message_id(&store, "g2");
    assert_eq!(store.invitation(other).unwrap(), None);
    assert_eq!(store.invitation(9_999).unwrap(), None);
}

#[test]
fn the_answer_recorded_reads_back_with_how_it_was_given() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    store
        .conn()
        .execute(
            "UPDATE invitations SET answer = 'declined', answered_at = 5, answered_by = 'mail'",
            [],
        )
        .unwrap();
    assert_eq!(
        read(&store, "g1").answered,
        Some((Answer::Declined, AnsweredBy::Mail))
    );
}

#[test]
fn microsoft_365s_own_flag_makes_an_invitation_outdated() {
    let store = mailbox();
    let flagged = Invite {
        outdated: true,
        ..GRAPH_REQUEST
    };
    let read = invite(&store, "c1", flagged);
    assert_eq!(read.account_kind, AccountKind::M365);
    assert!(read.outdated);
}

#[test]
fn a_request_with_a_higher_sequence_for_the_same_uid_outdates_the_older_one() {
    let store = mailbox();
    let later = Invite {
        sequence: 2,
        ..REQUEST
    };
    invite(&store, "g2", later);
    let earlier_arrival_higher_sequence = Invite {
        sequence: 3,
        ..REQUEST
    };
    invite(&store, "g1", earlier_arrival_higher_sequence);
    assert!(outdated(&store, "g2"), "sequence 2 under sequence 3");
    assert!(!outdated(&store, "g1"), "the highest sequence stands");
}

/// Anyone can send an email carrying a meeting's UID: only the same organizer's request is
/// newer.
#[test]
fn a_newer_request_with_the_same_uid_from_another_organizer_leaves_the_invitation_current() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    let spoofed = Invite {
        sequence: 9,
        organizer: Some("mallory@example.net"),
        ..REQUEST
    };
    invite(&store, "g2", spoofed);

    let outdated = outdated(&store, "g1");

    assert!(!outdated, "another organizer's request outdates nothing");
}

#[test]
fn at_the_same_sequence_the_later_arrival_outdates_the_earlier() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    invite(&store, "g2", REQUEST);
    assert!(outdated(&store, "g1"));
    assert!(!outdated(&store, "g2"));
}

#[test]
fn a_newer_request_for_the_same_event_outdates_a_microsoft_365_invitation() {
    let store = mailbox();
    invite(&store, "c1", GRAPH_REQUEST);
    invite(&store, "c2", GRAPH_REQUEST);
    let elsewhere = Invite {
        event_remote: Some("AAMk-2"),
        ..GRAPH_REQUEST
    };
    invite(&store, "c3", elsewhere);
    assert!(outdated(&store, "c1"));
    assert!(!outdated(&store, "c2"));
    assert!(!outdated(&store, "c3"), "another event");
}

/// Another account's request, a cancel, another occurrence's update and an invitation that
/// names no event leave an invitation standing.
#[test]
fn nothing_but_a_newer_request_for_the_same_event_outdates_an_invitation() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    let other_account = Invite {
        uid: Some("budget@example.com"),
        sequence: 1,
        ..GRAPH_REQUEST
    };
    invite(&store, "c1", other_account);
    let cancel = Invite {
        method: "cancel",
        ..REQUEST
    };
    invite(&store, "g2", cancel);
    let one_occurrence = Invite {
        recurrence_id: Some(";VALUE=DATE:20251008"),
        sequence: 1,
        ..REQUEST
    };
    invite(&store, "g3", one_occurrence);
    let nameless = Invite {
        uid: None,
        event_remote: None,
        ..GRAPH_REQUEST
    };
    invite(&store, "c2", nameless);
    invite(&store, "c3", nameless);
    assert!(!outdated(&store, "g1"), "{:?}", read(&store, "g1"));
    assert!(!outdated(&store, "c2"), "no event named, so none in common");
}

/// The other way round: a newer Google request that names the same UID and event leaves a
/// Microsoft 365 invitation standing.
#[test]
fn a_newer_request_in_another_account_leaves_a_microsoft_365_invitation_standing() {
    let store = mailbox();
    let with_uid = Invite {
        uid: Some("budget@example.com"),
        ..GRAPH_REQUEST
    };
    invite(&store, "c1", with_uid);
    let newer_elsewhere = Invite {
        sequence: 1,
        event_remote: Some("AAMk-1"),
        ..REQUEST
    };
    invite(&store, "g1", newer_elsewhere);
    assert!(!outdated(&store, "c1"), "{:?}", read(&store, "c1"));
}

/// An update of the same occurrence outdates the older one: the occurrence is compared as
/// written.
#[test]
fn a_newer_update_of_the_same_occurrence_outdates_the_older_one() {
    let store = mailbox();
    let occurrence = Invite {
        recurrence_id: Some(";VALUE=DATE:20251008"),
        ..REQUEST
    };
    invite(&store, "g1", occurrence);
    invite(&store, "g2", occurrence);
    assert!(outdated(&store, "g1"));
    assert!(!outdated(&store, "g2"));
}

#[test]
fn an_invitations_debug_holds_no_text_from_the_email() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    store
        .conn()
        .execute("UPDATE invitations SET summary = 'Budget sync'", [])
        .unwrap();
    let shown = format!("{:?}", read(&store, "g1"));
    for secret in [
        "budget@example.com",
        "sam@example.com",
        "w@example.com",
        "Budget sync",
        "subject g1",
    ] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
}

/// The plan lines SQLite gives `sql` inside its correlated subqueries.
fn subquery_plan(store: &Store, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
    let mut stmt = store
        .conn()
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap();
    let steps: Vec<(i64, i64, String)> = stmt
        .query_map(params, |r| Ok((r.get(0)?, r.get(1)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    // A step comes after its parent, so one pass finds every step under a subquery.
    let mut inside: Vec<i64> = (steps.iter())
        .filter(|(_, _, detail)| detail.contains("SUBQUERY"))
        .map(|(id, _, _)| *id)
        .collect();
    let mut lines = Vec::new();
    for (id, parent, detail) in steps {
        if inside.contains(&parent) {
            inside.push(id);
            lines.push(detail);
        }
    }
    lines
}

/// Whether a newer request outdates an invitation is looked up through the UID and the event
/// indexes, in both reads, never by walking the account's mail by date.
#[test]
fn a_newer_request_is_looked_up_by_uid_and_by_event_not_through_the_accounts_mail() {
    let store = mailbox();
    invite(&store, "g1", REQUEST);
    let one = subquery_plan(
        &store,
        &format!("{INVITATION_SELECT} WHERE i.message_id = ?1"),
        [1],
    );
    let window = subquery_plan(
        &store,
        &format!("{INVITATION_SELECT} {IN_WINDOW}"),
        rusqlite::params!["[1, 2]", 0, 0, "2025-10-08", None::<i64>, 10],
    );
    let uses = |plan: &[String]| {
        let any = |index: &str| plan.iter().any(|step| step.contains(index));
        let by_index = (any("invitations_by_uid"), any("invitations_by_event"));
        (by_index, any("messages_by_account_date"))
    };
    let expected = ((true, true), false);
    assert_eq!(
        (uses(&one), uses(&window)),
        (expected, expected),
        "{one:#?}\n{window:#?}"
    );
}

/// The vouched domains column of a message whose receiving server vouched for `example.com`.
pub(crate) const EXAMPLE_COM: &str = r#"["example.com"]"#;

/// Give message `remote` the vouched domains `json` (a JSON array), or none for `None`.
fn vouch(store: &Store, remote: &str, json: Option<&str>) {
    store
        .conn()
        .execute(
            "UPDATE messages SET vouched_domains = ?2 WHERE remote_id = ?1",
            rusqlite::params![remote, json],
        )
        .unwrap();
}

/// A Gmail invitation's organizer stands verified only at a domain the receiving server
/// vouched for, or below one: another domain, one that merely ends in the same letters, and
/// a message with no vouched domains leave it unverified.
#[test]
fn a_gmail_organizer_is_unverified_unless_its_domain_was_vouched_for() {
    let mut store = mailbox();
    deliver(&mut store, WORK, "tg", &["g5", "g6"]);
    let cases = [
        ("g1", Some(EXAMPLE_COM), "sam@example.com", false),
        ("g2", Some(EXAMPLE_COM), "sam@eu.example.com", false),
        ("g3", Some(EXAMPLE_COM), "sam@example.org", true),
        ("g4", Some(EXAMPLE_COM), "sam@badexample.com", true),
        ("g5", None, "sam@example.com", true),
        ("g6", Some("[]"), "sam@example.com", true),
    ];
    let mut seen = Vec::new();
    for (remote, vouched, organizer, _) in cases {
        vouch(&store, remote, vouched);
        let row = Invite {
            organizer: Some(organizer),
            ..REQUEST
        };
        seen.push((remote, invite(&store, remote, row).organizer_unverified()));
    }

    let expected: Vec<_> = (cases.iter())
        .map(|(remote, _, _, unverified)| (*remote, *unverified))
        .collect();
    assert_eq!(seen, expected);
}

/// Microsoft 365 links the message to its event itself, and an invitation that names no
/// organizer claims none: neither is marked, even with nothing vouched for.
#[test]
fn neither_microsoft_365_nor_an_invitation_without_an_organizer_is_marked() {
    let store = mailbox();
    let anonymous = Invite {
        organizer: None,
        ..REQUEST
    };

    let graph = invite(&store, "c1", GRAPH_REQUEST).organizer_unverified();
    let nobody = invite(&store, "g1", anonymous).organizer_unverified();

    assert_eq!((graph, nobody), (false, false));
}

/// A window every invitation of these tests is in.
const EVERY_INVITATION: InvitationWindow = InvitationWindow {
    received_since_ms: 0,
    now: 0,
    today: date(2025, 1, 1),
};

/// An email can copy a meeting's UID and organizer and claim a higher sequence: a request
/// whose organizer the receiving server did not vouch for outdates no invitation whose
/// organizer it did, in one invitation's read or in a list.
#[test]
fn a_newer_unverified_request_leaves_a_verified_invitation_current() {
    let store = mailbox();
    vouch(&store, "g1", Some(EXAMPLE_COM));
    invite(&store, "g1", REQUEST);
    let forged = Invite {
        sequence: 1,
        ..REQUEST
    };
    invite(&store, "g2", forged);

    let one = outdated(&store, "g1");
    let listed = store.invitations_in(&[WORK], EVERY_INVITATION, None, 10);

    let marks = |i: &StoredInvitation| {
        let remote = i.message_remote.clone();
        (remote, i.organizer_unverified(), i.outdated)
    };
    let listed: Vec<_> = listed.unwrap().iter().map(marks).collect();
    let expected = vec![("g2".into(), true, false), ("g1".into(), false, false)];
    assert_eq!((one, listed), (false, expected));
}

/// The vouched domains of a message whose receiving server vouched for `example.org` only.
const EXAMPLE_ORG: &str = r#"["example.org"]"#;

/// A newer request at the same sequence outdates an older one when its organizer stands
/// verified, or when the older one's does not either; verified is what `organizer_unverified`
/// says, so a vouch for a parent domain counts and an unreadable column vouches for nothing.
#[test]
fn a_newer_request_outdates_an_older_one_unless_only_the_older_is_verified() {
    let (sam, eu) = ("sam@example.com", "sam@eu.example.com");
    let (com, org, unreadable) = (Some(EXAMPLE_COM), Some(EXAMPLE_ORG), Some("not a list"));
    let cases = [
        (sam, com, None, false),
        (sam, com, com, true),
        (sam, None, None, true),
        (sam, None, com, true),
        (eu, com, com, true),
        (eu, com, org, false),
        (sam, com, unreadable, false),
    ];
    let mut seen = Vec::new();
    for (organizer, older, newer, _) in cases {
        let store = mailbox();
        vouch(&store, "g1", older);
        vouch(&store, "g2", newer);
        let row = Invite {
            organizer: Some(organizer),
            ..REQUEST
        };
        invite(&store, "g1", row);
        invite(&store, "g2", row);
        seen.push((organizer, older, newer, outdated(&store, "g1")));
    }

    assert_eq!(seen, cases);
}

/// Any newer request whose organizer stands verified outdates a verified invitation, however
/// many unverified ones came between or after; unverified ones alone outdate none.
#[test]
fn any_verified_newer_request_outdates_a_verified_invitation_and_unverified_ones_none() {
    let mixed = mailbox();
    let lone = mailbox();
    vouch(&mixed, "g1", Some(EXAMPLE_COM));
    vouch(&mixed, "g3", Some(EXAMPLE_COM));
    vouch(&lone, "g1", Some(EXAMPLE_COM));
    let remotes = ["g1", "g2", "g3", "g4"];
    for remote in remotes {
        invite(&mixed, remote, REQUEST);
        invite(&lone, remote, REQUEST);
    }

    let seen = |store: &Store| remotes.map(|remote| outdated(store, remote));

    let mixed_expected = [true, true, false, false];
    let lone_expected = [false, true, true, false];
    assert_eq!((seen(&mixed), seen(&lone)), (mixed_expected, lone_expected));
}

/// Microsoft 365 links the message to its event itself, so a vouch changes nothing there: a
/// newer request with the same UID outdates the older whatever was vouched for.
#[test]
fn on_microsoft_365_a_newer_request_outdates_whatever_was_vouched_for() {
    let store = mailbox();
    vouch(&store, "c1", Some(r#"["corp.example"]"#));
    let by_uid = Invite {
        uid: Some("budget@example.com"),
        organizer: Some("sam@corp.example"),
        event_remote: None,
        ..GRAPH_REQUEST
    };
    invite(&store, "c1", by_uid);
    invite(&store, "c2", by_uid);

    assert!(outdated(&store, "c1"));
}
