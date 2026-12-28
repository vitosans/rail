use super::sync::*;
use super::test_server::{
    HANG_UP, REFUSALS, envelope_record, found, is_refusal, no, ok, refused, selected, serve,
    session, within,
};
use crate::provider::{ChangeSet, SyncCursor};

#[test]
fn test_sync_cursor_parse_and_format() {
    let cursor = ImapSyncCursor::new("INBOX", 42, 100);
    let serialized = cursor.to_sync_cursor();
    assert_eq!(serialized.0, "INBOX:42:100");

    let parsed = ImapSyncCursor::parse(&serialized).unwrap();
    assert_eq!(parsed, cursor);
}

#[test]
fn test_sync_cursor_with_colons_in_mailbox() {
    let cursor = ImapSyncCursor::new("Archive:2024:Important", 12345, 999);
    let serialized = cursor.to_sync_cursor();
    assert_eq!(serialized.0, "Archive:2024:Important:12345:999");

    let parsed = ImapSyncCursor::parse(&serialized).unwrap();
    assert_eq!(parsed, cursor);
}

#[test]
fn test_sync_cursor_parse_invalid() {
    assert!(ImapSyncCursor::parse(&SyncCursor("".into())).is_none());
    assert!(ImapSyncCursor::parse(&SyncCursor("INBOX".into())).is_none());
    assert!(ImapSyncCursor::parse(&SyncCursor("INBOX:abc:100".into())).is_none());
    assert!(ImapSyncCursor::parse(&SyncCursor("INBOX:100:xyz".into())).is_none());
    assert!(ImapSyncCursor::parse(&SyncCursor(":100:200".into())).is_none());
}

/// One delta pass from `INBOX:100:4` with pages of `page_size`: the server lists `listed` as
/// new and its envelope fetch returns records for `fetched` only.
async fn pass(listed: &'static [u32], fetched: &'static [u32], page_size: usize) -> ChangeSet {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, move |command| {
        if command.starts_with("EXAMINE") {
            selected(100)
        } else if command.starts_with("UID SEARCH") {
            found(listed)
        } else if command.contains("BODY.PEEK[HEADER.FIELDS") {
            let records: String = fetched.iter().map(|uid| envelope_record(*uid)).collect();
            format!("{records}{}", ok())
        } else {
            ok()
        }
    }));
    let cursor = SyncCursor("INBOX:100:4".into());
    let changes = within(sync_changes(&mut session, &cursor, page_size))
        .await
        .unwrap();
    drop(session);
    server.await.unwrap();
    changes
}

fn added(changes: &ChangeSet) -> Vec<&str> {
    changes.added.iter().map(|e| e.remote_id.as_str()).collect()
}

#[tokio::test]
async fn a_full_page_moves_the_cursor_to_its_last_uid() {
    let changes = pass(&[5, 6, 7], &[5, 6, 7], 10).await;
    assert_eq!(changes.cursor.0, "INBOX:100:7");
    assert_eq!(
        added(&changes),
        ["INBOX:100:5", "INBOX:100:6", "INBOX:100:7"]
    );
    assert!(!changes.more);
}

/// Second review, must fix 7: UID 6 was asked for and did not arrive. The cursor stops at 5,
/// so 6 is asked for again; moving to 7 would skip it for good.
#[tokio::test]
async fn a_hole_in_a_page_stops_the_cursor_before_it() {
    let changes = pass(&[5, 6, 7], &[5, 7], 10).await;
    assert_eq!(changes.cursor.0, "INBOX:100:5");
    assert_eq!(added(&changes), ["INBOX:100:5", "INBOX:100:7"]);
    assert!(changes.more, "the rest of the page is still owed");
}

/// Nothing arrived from the front of the page: the cursor stays, and the pass does not ask
/// for "more" at once, or a server that never sends that message would be asked in a loop.
#[tokio::test]
async fn a_page_whose_first_message_is_missing_leaves_the_cursor_and_waits() {
    let changes = pass(&[5, 6, 7], &[6, 7], 2).await;
    assert_eq!(changes.cursor.0, "INBOX:100:4");
    assert!(!changes.more);

    let nothing = pass(&[5, 6, 7], &[], 10).await;
    assert_eq!(nothing.cursor.0, "INBOX:100:4");
    assert!(!nothing.more);
}

#[tokio::test]
async fn a_truncated_page_asks_for_more_from_its_last_uid() {
    let changes = pass(&[5, 6, 7], &[5, 6], 2).await;
    assert_eq!(changes.cursor.0, "INBOX:100:6");
    assert!(changes.more);
}

#[tokio::test]
async fn a_mailbox_the_server_will_not_open_is_an_error_and_a_reset_expires_the_cursor() {
    for (answer, expired) in [(no(), false), (selected(101), true)] {
        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, move |_| answer.clone()));
        let cursor = SyncCursor("INBOX:100:4".into());
        let error = within(sync_changes(&mut session, &cursor, 10))
            .await
            .unwrap_err();
        drop(session);
        assert_eq!(
            matches!(error, crate::provider::ProviderError::CursorExpired),
            expired,
            "{error:?}"
        );
        assert_eq!(server.await.unwrap(), ["EXAMINE \"INBOX\""]);
    }
}

/// Brief 2, F7: an original left behind by a failed copy-then-delete sits at a UID the
/// cursor has already passed. A later pass does not list it as new (`UID 43:*` names the
/// last message whatever its UID, and that is filtered out), so it does not come back.
#[tokio::test]
async fn a_message_below_the_cursor_is_not_fetched_again() {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |command| {
        if command.starts_with("EXAMINE") {
            selected(100)
        } else if command.starts_with("UID SEARCH") {
            found(&[42])
        } else {
            ok()
        }
    }));
    let cursor = SyncCursor("INBOX:100:42".into());
    let changes = within(sync_changes(&mut session, &cursor, 10))
        .await
        .unwrap();
    drop(session);
    let seen = server.await.unwrap();
    assert!(changes.added.is_empty());
    assert_eq!(changes.cursor.0, "INBOX:100:42");
    assert!(!seen.iter().any(|c| c.contains("BODY.PEEK")), "{seen:?}");
}

/// A mailbox at UIDVALIDITY 100 where UID 5 is new and UID 4, already synced, is read.
fn inbox(command: &str) -> String {
    if command.starts_with("EXAMINE") {
        selected(100)
    } else if command.starts_with("UID SEARCH") {
        found(&[5])
    } else if command.contains("BODY.PEEK[HEADER.FIELDS") {
        format!("{}{}", envelope_record(5), ok())
    } else {
        format!("* 4 FETCH (UID 4 FLAGS (\\Seen))\r\n{}", ok())
    }
}

#[tokio::test]
async fn a_delta_pass_reads_new_mail_and_the_flags_below_the_cursor() {
    let cursor = SyncCursor("INBOX:100:4".into());
    let (changes, seen) = refused("nothing", no, inbox, async |session| {
        sync_changes(session, &cursor, 10).await.unwrap()
    })
    .await;
    assert_eq!(changes.cursor.0, "INBOX:100:5");
    let new = &changes.added[0];
    assert_eq!(new.remote_id, "INBOX:100:5");
    assert_eq!(new.internal_date, 1_767_261_600_000, "01-Jan-2026 10:00");
    assert!(new.is_read);
    assert_eq!(changes.relabeled[0].remote_id, "INBOX:100:4");
    assert_eq!(changes.relabeled[0].read, Some(true));
    assert_eq!(changes.relabeled[0].starred, Some(false));
    assert_eq!(seen.last().unwrap(), "UID FETCH 1:4 (FLAGS)");
}

/// #289: a `NO` or `BAD` to any read of a delta pass fails the pass. No change set comes
/// back, so the cursor stays where it was and nothing reaches the store. Before, a refused
/// search read as "nothing new" and a refused fetch as "no such messages".
#[tokio::test]
async fn a_refused_read_fails_the_delta_pass() {
    let cursor = SyncCursor("INBOX:100:4".into());
    for what in ["UID SEARCH", "BODY.PEEK[HEADER.FIELDS", "(FLAGS)"] {
        for refusal in REFUSALS {
            let (pass, _) = refused(what, refusal, inbox, async |session| {
                sync_changes(session, &cursor, 10).await
            })
            .await;
            assert!(is_refusal(&pass), "{what}: {pass:?}");
        }
    }
}

/// A server that hangs up in the middle of an answer is an error too, not a short answer.
#[tokio::test]
async fn a_connection_lost_before_the_tagged_reply_fails_the_pass() {
    let error = cut_short(&format!("* SEARCH 5\r\n{HANG_UP}")).await;
    assert_eq!(error.to_string(), "IMAP connection lost");
}

/// A delta pass whose search is answered with `partial` and no tagged reply: its error,
/// which is always one to try again.
async fn cut_short(partial: &str) -> crate::provider::ProviderError {
    let (mut session, io) = session().await;
    let partial = partial.to_string();
    let server = tokio::spawn(serve(io, move |command| {
        if command.starts_with("EXAMINE") {
            selected(100)
        } else {
            partial.clone()
        }
    }));
    let cursor = SyncCursor("INBOX:100:4".into());
    let error = sync_changes(&mut session, &cursor, 10).await.unwrap_err();
    drop(session);
    server.await.unwrap();
    assert_eq!(
        error.class(),
        crate::error::ErrorClass::Transient,
        "{error:?}"
    );
    error
}

/// Review of #289, F3: a read does not wait forever. A server that sends part of an answer
/// and then nothing, says `BYE`, or asks for more of a command that has no more, fails the
/// read for now. (Paused time: the wait is the limit itself, not a real one.)
#[tokio::test(start_paused = true)]
async fn a_read_the_server_never_finishes_fails_for_now() {
    let started = tokio::time::Instant::now();
    let stalled = cut_short("* SEARCH 5\r\n").await;
    assert_eq!(stalled.to_string(), "the IMAP server stopped answering");
    assert_eq!(started.elapsed(), super::client::IMAP_COMMAND_BUDGET);
    let bye = cut_short("* BYE shutting down\r\n").await;
    assert_eq!(bye.to_string(), "the IMAP server closed the connection");
    assert!(bye.detail().is_some_and(|d| d.contains("shutting down")));
    let more = cut_short("+ go on\r\n").await;
    assert_eq!(
        more.to_string(),
        "the IMAP server gave an answer Rail did not ask for"
    );
}
