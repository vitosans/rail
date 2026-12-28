//! A connection to the daemon. Requests on one connection run concurrently: each carries an
//! id and its response is matched back to the caller. Notifications go to every subscriber.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

use super::wire::{
    Message, Notification, PROTOCOL_VERSION, Request, Response, encode_frame, parse_message,
    read_frame,
};
use crate::error::ErrorClass;
use crate::ops::op::{Hello, Operation};
use crate::ops::{BrowserEnv, ErrorCode, HelloRequest, HelloResponse, OpError};

/// How many notifications a slow subscriber may fall behind before it misses some.
const NOTIFICATION_BUFFER: usize = 64;

/// A handshaken connection. Cheap to clone; the connection closes when the last clone drops.
#[derive(Clone)]
pub struct DaemonClient {
    inner: Arc<Inner>,
    hello: Arc<HelloResponse>,
}

#[derive(Default)]
struct Waiting {
    closed: bool,
    /// Why the connection ended, when it ended on an error rather than a clean close.
    failure: Option<OpError>,
    calls: HashMap<u64, oneshot::Sender<Response>>,
}

struct Inner {
    frames: mpsc::UnboundedSender<Vec<u8>>,
    waiting: Arc<Mutex<Waiting>>,
    next_id: AtomicU64,
    notifications: broadcast::Sender<Notification>,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Inner {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The daemon's answer did not fit the type we expected. Our words in `message`, serde's text
/// (which can quote what the daemon sent) in `detail`.
fn unparsable(what: &str, error: &serde_json::Error) -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Permanent,
        format!("the daemon's answer to {what} did not parse"),
    )
    .with_detail(error.to_string())
}

/// Distinguishes an application-level RPC failure from a closed transport so callers
/// (`Connector::call`) never mistake a legitimate error followed by a socket close for a
/// dropped connection.
pub(super) enum CallError {
    App(OpError),
    Closed(OpError),
}

impl CallError {
    fn into_op(self) -> OpError {
        match self {
            Self::App(error) | Self::Closed(error) => error,
        }
    }
}

/// Removes a pending call entry if the future awaiting it is dropped/cancelled before a
/// response arrives.
struct CallGuard<'a> {
    waiting: &'a Mutex<Waiting>,
    id: u64,
    active: bool,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            state(self.waiting).calls.remove(&self.id);
        }
    }
}

impl DaemonClient {
    /// Start reading and writing on `stream` and say hello with `version` and this process's
    /// display and browser.
    pub async fn handshake(stream: UnixStream, version: &str) -> Result<Self, OpError> {
        Self::handshake_with(stream, version, BrowserEnv::from_process()).await
    }

    /// `handshake`, naming the display and browser explicitly (tests).
    pub async fn handshake_with(
        stream: UnixStream,
        version: &str,
        browser: BrowserEnv,
    ) -> Result<Self, OpError> {
        let inner = Arc::new(start(stream));
        let hello = HelloRequest {
            protocol: PROTOCOL_VERSION,
            version: version.to_string(),
            browser,
        };
        let params = serde_json::to_value(&hello).map_err(|e| OpError::internal(e.to_string()))?;
        let answer = call_raw(&inner, Hello::NAME, params)
            .await
            .map_err(CallError::into_op)?;
        let hello: HelloResponse =
            serde_json::from_value(answer).map_err(|e| unparsable(Hello::NAME, &e))?;
        Ok(Self {
            inner,
            hello: Arc::new(hello),
        })
    }

    /// True once the connection has ended: every call on it fails.
    pub fn is_closed(&self) -> bool {
        state(&self.inner.waiting).closed
    }

    /// What the daemon said in the handshake.
    pub fn daemon(&self) -> &HelloResponse {
        &self.hello
    }

    /// Run operation `O` in the daemon.
    pub async fn call<O: Operation>(&self, request: &O::Request) -> Result<O::Response, OpError> {
        self.call_checked::<O>(request)
            .await
            .map_err(CallError::into_op)
    }

    /// Run operation `O`, keeping transport closure distinct from an application error.
    pub(super) async fn call_checked<O: Operation>(
        &self,
        request: &O::Request,
    ) -> Result<O::Response, CallError> {
        let params = serde_json::to_value(request)
            .map_err(|e| CallError::App(OpError::internal(e.to_string())))?;
        let result = call_raw(&self.inner, O::NAME, params).await?;
        serde_json::from_value(result).map_err(|e| CallError::App(unparsable(O::NAME, &e)))
    }

    /// Every notification the daemon sends on this connection from now on.
    pub fn notifications(&self) -> broadcast::Receiver<Notification> {
        self.inner.notifications.subscribe()
    }
}

fn start(stream: UnixStream) -> Inner {
    let (read, write) = stream.into_split();
    let (frames, outgoing) = mpsc::unbounded_channel();
    let waiting = Arc::new(Mutex::new(Waiting::default()));
    let (notifications, _) = broadcast::channel(NOTIFICATION_BUFFER);
    let reader = tokio::spawn(read_loop(read, waiting.clone(), notifications.clone()));
    let writer = tokio::spawn(write_loop(write, outgoing, waiting.clone()));
    Inner {
        frames,
        waiting,
        next_id: AtomicU64::new(1),
        notifications,
        tasks: [reader, writer],
    }
}

fn disconnected() -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Transient,
        "the daemon closed the connection",
    )
}

/// The waiting calls, usable even if a panicking thread poisoned the lock.
fn state(waiting: &Mutex<Waiting>) -> MutexGuard<'_, Waiting> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why calls on a closed connection fail: the error that ended it, else a plain close.
fn closed_error(waiting: &Mutex<Waiting>) -> OpError {
    state(waiting).failure.clone().unwrap_or_else(disconnected)
}

async fn call_raw(inner: &Inner, method: &str, params: Value) -> Result<Value, CallError> {
    let id = inner.next_id.fetch_add(1, Ordering::Relaxed);
    let frame = encode_frame(&Request::new(id, method, params))
        .map_err(|e| CallError::App(OpError::from(e)))?;
    let (tx, rx) = oneshot::channel();
    {
        let mut waiting = state(&inner.waiting);
        if waiting.closed {
            return Err(CallError::Closed(
                waiting.failure.clone().unwrap_or_else(disconnected),
            ));
        }
        waiting.calls.insert(id, tx);
    }
    let mut guard = CallGuard {
        waiting: &inner.waiting,
        id,
        active: true,
    };
    if inner.frames.send(frame).is_err() {
        return Err(CallError::Closed(closed_error(&inner.waiting)));
    }
    let answer = rx.await;
    guard.active = false;
    match answer {
        Ok(response) => response.into_result().map_err(CallError::App),
        Err(_) => Err(CallError::Closed(closed_error(&inner.waiting))),
    }
}

async fn read_loop(
    read: OwnedReadHalf,
    waiting: Arc<Mutex<Waiting>>,
    notifications: broadcast::Sender<Notification>,
) {
    let mut reader = BufReader::new(read);
    let failure = loop {
        let frame = match read_frame(&mut reader).await {
            Ok(Some(frame)) => frame,
            Ok(None) => break None,
            Err(error) => {
                tracing::warn!(%error, "the daemon connection failed while reading");
                break Some(OpError::from(error));
            }
        };
        match parse_message(&frame) {
            Ok(Message::Response(response)) => {
                let caller = response.id.and_then(|id| state(&waiting).calls.remove(&id));
                if let Some(caller) = caller {
                    let _ = caller.send(response);
                }
            }
            Ok(Message::Notification(notification)) => {
                // No subscriber is fine: nobody asked to hear about it.
                let _ = notifications.send(notification);
            }
            Ok(Message::Request(_)) | Err(_) => {
                tracing::debug!("ignoring an unexpected message from the daemon");
            }
        }
    };
    let mut waiting = state(&waiting);
    waiting.closed = true;
    waiting.failure = failure;
    // Dropping the senders wakes every caller still waiting; they read `failure`.
    waiting.calls.clear();
}

async fn write_loop(
    mut write: OwnedWriteHalf,
    mut frames: mpsc::UnboundedReceiver<Vec<u8>>,
    waiting: Arc<Mutex<Waiting>>,
) {
    while let Some(frame) = frames.recv().await {
        if write.write_all(&frame).await.is_err() {
            // No new call may start, but the waiting ones are left to the reader: the daemon
            // may have answered some of them before it closed, and those replies are still in
            // the socket. The reader hands them out, then fails the rest when it reaches the
            // end of the stream, which the shutdown below makes the daemon send if it has not.
            state(&waiting).closed = true;
            break;
        }
    }
    let _ = write.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::wire::Response;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn cancelled_call_removes_its_entry_from_waiting_calls() {
        let (client_stream, _server_stream) = UnixStream::pair().unwrap();
        let inner = Arc::new(start(client_stream));
        let timed_out = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            call_raw(&inner, "slow", Value::Null),
        )
        .await;
        assert!(timed_out.is_err());
        assert!(
            state(&inner.waiting).calls.is_empty(),
            "dropping the future must clean up waiting.calls"
        );
    }

    #[tokio::test]
    async fn app_error_followed_by_immediate_close_is_not_classified_as_closed() {
        let (client_stream, server_stream) = UnixStream::pair().unwrap();
        let inner = Arc::new(start(client_stream));
        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let req: Request = serde_json::from_str(&line).unwrap();
            let err = crate::daemon::wire::RpcError::from_op(&OpError::invalid_input("bad input"));
            let frame = encode_frame(&Response::err(Some(req.id), err)).unwrap();
            let mut stream = reader.into_inner();
            stream.write_all(&frame).await.unwrap();
            // Immediately close socket after sending the error response.
            drop(stream);
        });
        let outcome = call_raw(&inner, "test.op", Value::Null).await;
        server.await.unwrap();
        assert!(
            matches!(outcome, Err(CallError::App(ref e)) if e.code == ErrorCode::InvalidInput),
            "expected CallError::App(InvalidInput)"
        );
    }

    /// The daemon answered call 1 and closed; call 2's frame then fails to write. The reply
    /// to call 1 is already in the socket and must still reach its caller.
    #[tokio::test]
    async fn a_failed_write_does_not_discard_a_reply_waiting_to_be_read() {
        // Arrange
        let (client_stream, mut server_stream) = UnixStream::pair().unwrap();
        let (read, write) = client_stream.into_split();
        let waiting = Arc::new(Mutex::new(Waiting::default()));
        let (answered, first) = oneshot::channel();
        let (unsent, second) = oneshot::channel();
        state(&waiting).calls.insert(1, answered);
        state(&waiting).calls.insert(2, unsent);
        let reply = encode_frame(&Response::ok(1, serde_json::json!({"n": 1}))).unwrap();
        server_stream.write_all(&reply).await.unwrap();
        drop(server_stream);
        let (frames, outgoing) = mpsc::unbounded_channel();
        frames.send(b"{}\n".to_vec()).unwrap();
        let (notifications, _) = broadcast::channel(NOTIFICATION_BUFFER);

        // Act: the write fails first, then the reader gets to the buffered reply.
        write_loop(write, outgoing, waiting.clone()).await;
        let closed_by_writer = state(&waiting).closed;
        read_loop(read, waiting.clone(), notifications).await;

        // Assert
        assert!(closed_by_writer, "a failed write closes the connection");
        let response = first.await.expect("the buffered reply reaches its caller");
        assert_eq!(response.into_result().unwrap()["n"], 1);
        assert!(second.await.is_err(), "the unsent call fails as closed");
        assert!(state(&waiting).calls.is_empty());
    }
}
