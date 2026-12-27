//! A scripted IMAP server for tests: it answers each command with what a closure says and
//! records the commands it was sent, so a test can assert both what Rail asked and what it
//! made of the answers. Nothing here touches the network; the "connection" is an in-memory
//! pipe.

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::client::{ImapStream, classify_imap_error};

/// A logged-in session over an in-memory pipe, and the server's end of the pipe.
pub(super) async fn session() -> (async_imap::Session<ImapStream>, DuplexStream) {
    let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
    let mut client = async_imap::Client::new(ImapStream::Mock(client_io));
    server_io.write_all(b"* OK ready\r\n").await.unwrap();
    client.read_response().await.unwrap();
    let login = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];
        let n = server_io.read(&mut buf).await.unwrap();
        let line = String::from_utf8_lossy(&buf[..n]).to_string();
        let tag = line.split_whitespace().next().unwrap_or("a0");
        let answer = format!("{tag} OK LOGIN completed\r\n");
        server_io.write_all(answer.as_bytes()).await.unwrap();
        server_io
    });
    let (session, _) = client
        .login_with_capabilities("user", "pass")
        .await
        .map_err(|(e, _)| classify_imap_error(&e))
        .unwrap();
    (session, login.await.unwrap())
}

/// Answer every command until the client hangs up; return the commands, without their tags.
/// `answer` gets the command and returns the reply with `{tag}` where the tag goes. An
/// `APPEND` has its literal read first: `answer` gets it after the command line.
pub(super) async fn serve(
    mut io: DuplexStream,
    mut answer: impl FnMut(&str) -> String + Send,
) -> Vec<String> {
    let mut seen = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = io.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            return seen;
        }
        let raw = String::from_utf8_lossy(&buf[..n]).trim().to_string();
        let (tag, command) = raw.split_once(' ').unwrap_or((raw.as_str(), ""));
        let mut command = command.to_string();
        if command.starts_with("APPEND") {
            io.write_all(b"+ go\r\n").await.unwrap();
            let n = io.read(&mut buf).await.unwrap();
            command = format!("{command}\r\n{}", String::from_utf8_lossy(&buf[..n]));
        }
        let reply = answer(&command).replace("{tag}", tag);
        seen.push(command);
        let (reply, hang_up) = match reply.strip_suffix(HANG_UP) {
            Some(rest) => (rest, true),
            None => (reply.as_str(), false),
        };
        io.write_all(reply.as_bytes()).await.unwrap();
        if hang_up {
            return seen;
        }
    }
}

/// At the end of a reply: the server hangs up as soon as it has written the rest.
pub(super) const HANG_UP: &str = "{hang up}";

/// The reply to `SELECT` or `EXAMINE` of a mailbox with this UIDVALIDITY.
pub(super) fn selected(uidvalidity: u32) -> String {
    format!("* 1 EXISTS\r\n* OK [UIDVALIDITY {uidvalidity}] valid\r\n{{tag}} OK done\r\n")
}

/// A bare tagged `OK`.
pub(super) fn ok() -> String {
    "{tag} OK done\r\n".to_string()
}

/// A tagged `NO`.
pub(super) fn no() -> String {
    "{tag} NO refused\r\n".to_string()
}

/// A tagged `BAD`.
pub(super) fn bad() -> String {
    "{tag} BAD refused\r\n".to_string()
}

/// What `work` makes of a server that answers `refusal` to every command containing `what`
/// and `otherwise` to the rest; and the commands the server saw.
pub(super) async fn refused<T>(
    what: &'static str,
    refusal: fn() -> String,
    mut otherwise: impl FnMut(&str) -> String + Send + 'static,
    work: impl AsyncFnOnce(&mut async_imap::Session<ImapStream>) -> T,
) -> (T, Vec<String>) {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, move |command| {
        if command.contains(what) {
            refusal()
        } else {
            otherwise(command)
        }
    }));
    let result = within(work(&mut session)).await;
    drop(session);
    (result, server.await.unwrap())
}

/// True for the error a tagged `NO` or `BAD` gives: Rail's words in the message, the
/// server's only in the detail.
pub(super) fn is_refusal<T>(result: &Result<T, crate::provider::ProviderError>) -> bool {
    let Err(error @ crate::provider::ProviderError::Permanent { .. }) = result else {
        return false;
    };
    error.to_string() == "the IMAP server refused the command"
        && error.detail().is_some_and(|d| d.contains("refused"))
}

/// `NO` and `BAD`, the two ways a server refuses a command.
pub(super) const REFUSALS: [fn() -> String; 2] = [no, bad];

/// A `UID SEARCH` reply naming `uids`.
pub(super) fn found(uids: &[u32]) -> String {
    let list: String = uids.iter().map(|uid| format!(" {uid}")).collect();
    format!("* SEARCH{list}\r\n{{tag}} OK done\r\n")
}

/// One untagged `FETCH` record with the items an envelope fetch asks for. Before it comes a
/// flag update for the same UID, which a server may send at any time and is not the answer.
pub(super) fn envelope_record(uid: u32) -> String {
    let header = format!(
        "From: a@example.com\r\nSubject: mail {uid}\r\nMessage-ID: <m{uid}@example.com>\r\n\r\n"
    );
    format!(
        "* {uid} FETCH (UID {uid} FLAGS (\\Seen))\r\n* {uid} FETCH (UID {uid} INTERNALDATE \"01-Jan-2026 10:00:00 +0000\" RFC822.SIZE 100 FLAGS (\\Seen) BODY[HEADER] {{{}}}\r\n{header})\r\n",
        header.len()
    )
}

/// Run `work` with a time limit, so a server that never answers fails the test.
pub(super) async fn within<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), work)
        .await
        .expect("the IMAP exchange finishes")
}
