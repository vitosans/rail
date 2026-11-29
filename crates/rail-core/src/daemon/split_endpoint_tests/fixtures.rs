//! Bounded local HTTP fixtures. Captured requests deliberately have no Debug implementation.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::auth::jev_key::JevApiKey;
use crate::daemon::splits_verifier::{ModelsVerifier, SplitCredentialVerifier};
use crate::splits::jev::{JevClient, JevError, ReqwestTransport};
use crate::splits::{EvaluationRequest, ValidatedBatch};

pub(super) const SECRET: &str = "endpoint-qualification-secret-marker";
pub(super) const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Route {
    Models,
    Evaluate,
}

pub(super) fn request() -> EvaluationRequest {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/jev-split-inboxes/fixtures/request.json"
    )))
    .expect("static request fixture")
}

pub(super) fn response_body(route: Route) -> Vec<u8> {
    match route {
        Route::Models => br#"{"models":[]}"#.to_vec(),
        Route::Evaluate => include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/jev-split-inboxes/fixtures/response.json"
        ))
        .to_vec(),
    }
}

pub(super) fn key() -> JevApiKey {
    JevApiKey::new(SECRET).expect("synthetic key")
}

pub(super) async fn attempt(base: &str, route: Route) -> Result<Option<ValidatedBatch>, JevError> {
    match route {
        Route::Models => ModelsVerifier::for_loopback_fixture(base)
            .expect("valid local fixture")
            .verify(&key())
            .await
            .map(|()| None),
        Route::Evaluate => JevClient::new(ReqwestTransport::for_loopback_fixture(base)?)
            .evaluate(&request(), &key())
            .await
            .map(Some),
    }
}

#[derive(Clone)]
pub(super) struct Captured {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
    headers: String,
}

impl Captured {
    pub fn header_is(&self, name: &str, expected: &str) -> bool {
        self.headers.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(key, value)| {
                key.eq_ignore_ascii_case(name) && value.trim() == expected
            })
        })
    }
}

pub(super) enum Reply {
    Canonical,
    Bytes { bytes: Vec<u8>, hold: bool },
    Disconnect,
}

impl Reply {
    fn bytes(&self, request: &Captured) -> (Option<Vec<u8>>, bool) {
        match self {
            Self::Canonical => {
                let route = if request.method == "GET" {
                    Route::Models
                } else {
                    Route::Evaluate
                };
                (Some(http(200, &response_body(route), "")), false)
            }
            Self::Bytes { bytes, hold } => (Some(bytes.clone()), *hold),
            Self::Disconnect => (None, false),
        }
    }
}

pub(super) fn http(status: u16, body: &[u8], headers: &str) -> Vec<u8> {
    let mut bytes = format!(
        "HTTP/1.1 {status} fixture\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

pub(super) fn chunked(chunks: &[&[u8]], terminal: bool) -> Vec<u8> {
    let mut bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    for chunk in chunks {
        bytes.extend_from_slice(format!("{:X}\r\n", chunk.len()).as_bytes());
        bytes.extend_from_slice(chunk);
        bytes.extend_from_slice(b"\r\n");
    }
    if terminal {
        bytes.extend_from_slice(b"0\r\n\r\n");
    }
    bytes
}

pub(super) struct Fixture {
    pub base: String,
    requests: Arc<Mutex<Vec<Captured>>>,
    ready: Arc<Notify>,
    task: Option<JoinHandle<()>>,
}

impl Fixture {
    pub async fn new(ip: &str, reply: Reply) -> Self {
        let listener = TcpListener::bind((ip, 0))
            .await
            .expect("bind local fixture");
        let base = format!(
            "http://{}/",
            listener.local_addr().expect("fixture address")
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let ready = Arc::new(Notify::new());
        let task = tokio::spawn(serve(listener, reply, requests.clone(), ready.clone()));
        Self {
            base,
            requests,
            ready,
            task: Some(task),
        }
    }

    pub fn requests(&self) -> Vec<Captured> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn ready(&self) {
        tokio::time::timeout(Duration::from_secs(3), self.ready.notified())
            .await
            .expect("fixture receives and answers within bound");
    }

    pub async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn serve(
    listener: TcpListener,
    reply: Reply,
    requests: Arc<Mutex<Vec<Captured>>>,
    ready: Arc<Notify>,
) {
    while let Ok((mut socket, _)) = listener.accept().await {
        let read = tokio::time::timeout(Duration::from_secs(3), read_request(&mut socket)).await;
        let Ok(Some(request)) = read else { continue };
        let (bytes, hold) = reply.bytes(&request);
        requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        if let Some(bytes) = bytes {
            let _ = socket.write_all(&bytes).await;
            let _ = socket.flush().await;
        }
        ready.notify_one();
        if hold {
            std::future::pending::<()>().await;
        }
    }
}

async fn read_request(socket: &mut TcpStream) -> Option<Captured> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let header_end = loop {
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
        if bytes.len() > 8192 {
            return None;
        }
        let count = socket.read(&mut buffer).await.ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&buffer[..count]);
    };
    let headers = std::str::from_utf8(&bytes[..header_end]).ok()?.to_owned();
    let length = content_length(&headers)?;
    if length > crate::splits::input::MAX_REQUEST_BYTES {
        return None;
    }
    while bytes.len() < header_end + length {
        let count = socket.read(&mut buffer).await.ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let mut parts = headers.lines().next()?.split_whitespace();
    Some(Captured {
        method: parts.next()?.to_owned(),
        path: parts.next()?.to_owned(),
        body: bytes[header_end..header_end + length].to_vec(),
        headers,
    })
}

fn content_length(headers: &str) -> Option<usize> {
    for line in headers.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            return value.trim().parse().ok();
        }
    }
    Some(0)
}
