//! Review round 2 of #289, H2: one deadline for a whole command. Time is paused in these tests,
//! so each wait is the budget itself; the outer limit turns "waits for ever" into a failure.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, sleep, timeout};

use std::sync::Mutex;

use super::actions::apply_change;
use super::checked::uid_search;
use super::client::{IMAP_COMMAND_BUDGET, ImapCapabilities, ImapStream};
use super::drafts::{delete_draft, find_draft};
use super::folders::DiscoveredFolders;
use super::read::{fetch_body, fetch_envelopes, search_messages};
use super::removals::{RemovalChecks, removed};
use super::sync::{ImapSyncCursor, sync_changes};
use super::test_server::{found, selected, serve, session, within};
use crate::provider::{Change, FolderKind, ProviderError, SyncCursor, TargetMessage, ThreadTarget};

const STOPPED: &str = "the IMAP server stopped answering";

/// A busy mailbox reports new mail once a minute while the search itself never ends. Before,
/// each of those lines started the wait again.
#[tokio::test(start_paused = true)]
async fn a_stuck_search_times_out_whatever_else_the_server_says() {
    let (mut session, mut io) = session().await;
    let server = tokio::spawn(async move {
        let _ = io.read(&mut [0u8; 1024]).await;
        let mut count = 1;
        while io
            .write_all(format!("* {count} EXISTS\r\n").as_bytes())
            .await
            .is_ok()
        {
            count += 1;
            sleep(Duration::from_secs(60)).await;
        }
    });
    let started = Instant::now();
    let search = timeout(IMAP_COMMAND_BUDGET * 3, uid_search(&mut session, "ALL")).await;
    let error = search.expect("the search gives up").unwrap_err();
    assert_eq!(error.to_string(), STOPPED);
    assert_eq!(error.class(), crate::error::ErrorClass::Transient);
    assert_eq!(started.elapsed(), IMAP_COMMAND_BUDGET);
    drop(session);
    server.await.unwrap();
}

/// A peer that never reads: the command (longer than the pipe holds) cannot be written.
/// Before, the write was under no limit at all.
#[tokio::test(start_paused = true)]
async fn a_command_the_server_does_not_read_times_out() {
    let (mut session, io) = session().await;
    let criteria = "X".repeat(128 * 1024);
    let started = Instant::now();
    let search = timeout(IMAP_COMMAND_BUDGET * 3, uid_search(&mut session, &criteria)).await;
    let error = search.expect("the write gives up").unwrap_err();
    assert_eq!(error.to_string(), STOPPED);
    assert_eq!(started.elapsed(), IMAP_COMMAND_BUDGET);
    drop(io);
}

/// 4 MiB at 10 KiB a second takes longer than the fixed budget, and bytes arrive all the
/// while. The body fetch is given time for the size Rail has just read. Before, it failed.
#[tokio::test(start_paused = true)]
async fn a_large_body_on_a_slow_link_is_given_time_for_its_size() {
    const SIZE: usize = 4 * 1024 * 1024;
    const PER_SECOND: usize = 10 * 1024;
    let head = "Subject: big\r\n\r\n";
    let raw = format!("{head}{}", "a".repeat(SIZE - head.len()));
    let (mut session, mut io) = session().await;
    let server = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];
        loop {
            let n = io.read(&mut buf).await.unwrap_or(0);
            let line = String::from_utf8_lossy(&buf[..n]).to_string();
            let Some((tag, command)) = line.split_once(' ') else {
                return;
            };
            let done = format!("{tag} OK done\r\n");
            let reply = if command.starts_with("EXAMINE") {
                selected(100).replace("{tag}", tag)
            } else if command.contains("RFC822.SIZE") {
                format!("* 1 FETCH (UID 7 RFC822.SIZE {SIZE})\r\n{done}")
            } else {
                let start = format!("* 1 FETCH (UID 7 BODY[] {{{SIZE}}}\r\n");
                io.write_all(start.as_bytes()).await.unwrap();
                for second in raw.as_bytes().chunks(PER_SECOND) {
                    io.write_all(second).await.unwrap();
                    sleep(Duration::from_secs(1)).await;
                }
                format!(")\r\n{done}")
            };
            io.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let started = Instant::now();
    let body = fetch_body(&mut session, &"INBOX:100:7".to_string()).await;
    assert!(
        started.elapsed() > IMAP_COMMAND_BUDGET,
        "slower than the fixed budget"
    );
    assert!(body.unwrap().text.starts_with("aaaa"));
    drop(session);
    server.await.unwrap();
}

/// What `work` makes of a server that takes every command and answers none, and how long
/// that took.
async fn stalled<T: std::fmt::Debug>(
    work: impl AsyncFnOnce(&mut async_imap::Session<ImapStream>) -> Result<T, ProviderError>,
) -> (ProviderError, Duration) {
    let (mut session, mut io) = session().await;
    let server = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];
        while io.read(&mut buf).await.unwrap_or(0) > 0 {}
    });
    let started = Instant::now();
    let answer = timeout(IMAP_COMMAND_BUDGET * 3, work(&mut session)).await;
    let error = answer.expect("the command gives up").unwrap_err();
    let took = started.elapsed();
    drop(session);
    server.await.unwrap();
    (error, took)
}

fn assert_stopped((error, took): (ProviderError, Duration)) {
    assert_eq!(error.to_string(), STOPPED);
    assert_eq!(error.class(), crate::error::ErrorClass::Transient);
    assert_eq!(took, IMAP_COMMAND_BUDGET);
}

const CAPS: ImapCapabilities = ImapCapabilities {
    move_support: true,
    uidplus_support: true,
    idle_support: false,
    starttls_support: false,
};

/// One unread INBOX message with this id, as an action names it.
fn target(id: &str) -> ThreadTarget {
    ThreadTarget {
        thread_id: "thread".to_string(),
        messages: vec![TargetMessage {
            id: id.to_string(),
            folder: Some(FolderKind::Inbox),
            folder_remote: Some("INBOX".to_string()),
            unread: true,
            ..Default::default()
        }],
    }
}

/// #334: `SELECT` had no limit, so a server that stopped answering it held the outbox worker.
#[tokio::test(start_paused = true)]
async fn a_select_the_server_does_not_answer_times_out() {
    let target = target("INBOX:100:42");
    let folders = DiscoveredFolders::new(Vec::new());
    let change = Change::Read { on: true };
    assert_stopped(
        stalled(async |s| {
            apply_change(s, &CAPS, &folders, &[target], &change)
                .await
                .result
        })
        .await,
    );
    assert_stopped(stalled(async |s| delete_draft(s, &CAPS, "Drafts", "Drafts:100:7").await).await);
}

/// #334: `EXAMINE` had no limit either, so one could hold a sync pass or a read.
#[tokio::test(start_paused = true)]
async fn an_examine_the_server_does_not_answer_times_out() {
    let cursor = SyncCursor("INBOX:100:4".into());
    assert_stopped(stalled(async |s| sync_changes(s, &cursor, 50).await).await);
    let checks = Mutex::new(RemovalChecks::default());
    let parsed = ImapSyncCursor::new("INBOX", 100, 4);
    let held = ["INBOX:100:3".to_string()];
    assert_stopped(stalled(async |s| removed(s, &checks, &parsed, &held).await).await);
    assert_stopped(stalled(async |s| find_draft(s, "Drafts", "<a@example.com>").await).await);
    let id = "INBOX:100:7".to_string();
    assert_stopped(stalled(async |s| fetch_body(s, &id).await).await);
    assert_stopped(stalled(async |s| fetch_envelopes(s, std::slice::from_ref(&id)).await).await);
    assert_stopped(stalled(async |s| search_messages(s, "INBOX", "x", 10).await).await);
}

/// Asserts that `work` fails, having sent nothing after opening the mailbox, on a server whose
/// `SELECT` and `EXAMINE` answers carry no UIDVALIDITY. Every search there finds UID 7.
async fn assert_needs_uidvalidity<T: std::fmt::Debug>(
    work: impl AsyncFnOnce(&mut async_imap::Session<ImapStream>) -> Result<T, ProviderError>,
) {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |command| {
        let opens = command.starts_with("SELECT") || command.starts_with("EXAMINE");
        match (opens, command.starts_with("UID SEARCH")) {
            (true, _) => "* 1 EXISTS\r\n{tag} OK done\r\n".to_string(),
            (false, true) => found(&[7]),
            (false, false) => "{tag} OK done\r\n".to_string(),
        }
    }));
    let error = within(work(&mut session)).await.unwrap_err();
    drop(session);
    let seen = server.await.unwrap();
    assert_eq!(
        error.to_string(),
        "the IMAP server gave no UIDVALIDITY for this mailbox"
    );
    assert_eq!(error.class(), crate::error::ErrorClass::Permanent);
    assert_eq!(
        seen.len(),
        1,
        "nothing after the mailbox was opened: {seen:?}"
    );
}

/// #334: a missing UIDVALIDITY was read as 0, which an id or a cursor that says 0 matches.
/// A UID means nothing without one, so nothing is done with it.
#[tokio::test]
async fn an_action_on_a_mailbox_without_uidvalidity_is_refused() {
    let target = target("INBOX:0:42");
    let folders = DiscoveredFolders::new(Vec::new());
    let change = Change::Read { on: true };
    assert_needs_uidvalidity(async |s| {
        let applied = apply_change(s, &CAPS, &folders, &[target], &change).await;
        applied.result
    })
    .await;
    assert_needs_uidvalidity(async |s| delete_draft(s, &CAPS, "Drafts", "Drafts:0:7").await).await;
}

#[tokio::test]
async fn a_read_of_a_mailbox_without_uidvalidity_is_refused() {
    let cursor = SyncCursor("INBOX:0:4".into());
    assert_needs_uidvalidity(async |s| sync_changes(s, &cursor, 50).await).await;
    let checks = Mutex::new(RemovalChecks::default());
    let parsed = ImapSyncCursor::new("INBOX", 0, 4);
    let held = ["INBOX:0:3".to_string()];
    assert_needs_uidvalidity(async |s| removed(s, &checks, &parsed, &held).await).await;
    assert_needs_uidvalidity(async |s| find_draft(s, "Drafts", "<a@example.com>").await).await;
    let id = "INBOX:0:7".to_string();
    assert_needs_uidvalidity(async |s| fetch_body(s, &id).await).await;
    assert_needs_uidvalidity(async |s| fetch_envelopes(s, std::slice::from_ref(&id)).await).await;
    assert_needs_uidvalidity(async |s| search_messages(s, "INBOX", "x", 10).await).await;
}
