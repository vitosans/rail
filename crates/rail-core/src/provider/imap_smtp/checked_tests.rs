//! Review round 2 of #289, H2: one deadline for a whole command. Time is paused in these tests,
//! so each wait is the budget itself; the outer limit turns "waits for ever" into a failure.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, sleep, timeout};

use super::checked::uid_search;
use super::client::IMAP_COMMAND_BUDGET;
use super::read::fetch_body;
use super::test_server::{selected, session};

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
