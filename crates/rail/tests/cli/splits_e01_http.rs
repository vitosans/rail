//! A bounded loopback HTTP fixture. Held replies cross the real daemon transport.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

pub(super) const SECRET: &str = "e01-synthetic-key-never-use-outside-loopback";
pub(super) const PRIVATE_BODY: &str = "qa-e02-mail-body-08";
pub(super) const PRIVATE_SENDER: &str = "qa-e02-sender-08@example.test";
pub(super) const PRIVATE_QUESTION: &str = "Does this concern qa-e02-criteria-08?";
const DEADLINE: Duration = Duration::from_secs(15);
const MAX_REQUEST: usize = 1024 * 1024;

pub(super) struct IncomingMail {
    server: wiremock::MockServer,
    entered: Arc<tokio::sync::Notify>,
    gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl IncomingMail {
    pub async fn start() -> Self {
        use wiremock::{Mock, ResponseTemplate, matchers::path};

        let server = crate::sync::gmail().await;
        assert!(server.address().ip().is_loopback());
        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let signal = entered.clone();
        let response = gate.clone();
        let parsed = AtomicUsize::new(0);
        let now = rail_core::auth::unix_now();
        Mock::given(path(format!("{}/messages/m1", crate::sync::API)))
            .respond_with(move |_: &wiremock::Request| {
                assert!(
                    parsed.fetch_add(1, Ordering::SeqCst) < 4,
                    "synthetic fetch budget exhausted"
                );
                signal.notify_one();
                let locked = response.0.lock().unwrap();
                let (released, _) = response
                    .1
                    .wait_timeout_while(locked, Duration::from_secs(30), |v| !*v)
                    .unwrap();
                assert!(*released, "synthetic fetch exceeded its release deadline");
                ResponseTemplate::new(200).set_body_json(json!({
                    "id":"m1","threadId":"t-m1","labelIds":["INBOX","UNREAD"],"historyId":"10",
                    "internalDate":(now*1000).to_string(),"payload":{"mimeType":"text/plain",
                    "headers":[{"name":"Subject","value":"Incoming mixed witness"},
                               {"name":"From","value":"Fiction <arrival@example.test>"}],
                    "body":{"size":5,"data":"aGVsbG8"}}
                }))
            })
            .with_priority(1)
            .mount(&server)
            .await;
        Self {
            server,
            entered,
            gate,
        }
    }

    pub fn url(&self) -> String {
        format!("{}{}/", self.server.uri(), crate::sync::API)
    }

    pub async fn first_poll(&self) {
        tokio::time::timeout(DEADLINE, self.entered.notified())
            .await
            .expect("the linked daemon requested a genuine fake Gmail message");
    }

    pub fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }

    pub async fn requests(&self) -> (usize, usize) {
        let all = self.server.received_requests().await.unwrap();
        let incoming = all
            .iter()
            .filter(|r| r.url.path() == format!("{}/messages/m1", crate::sync::API))
            .count();
        (all.len(), incoming)
    }
}

impl Drop for IncomingMail {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Counts {
    pub models: usize,
    pub evaluations: usize,
}

pub(super) struct Evaluation {
    body: Value,
    response: oneshot::Sender<Value>,
}

impl Evaluation {
    pub fn assert_private_stimulus(&self) {
        let message = &self.body["state"]["messages"][0];
        assert!(message["body_text"] == PRIVATE_BODY, "body canary received");
        assert!(message["from"] == PRIVATE_SENDER, "sender canary received");
        let questions = self.body["questions"].as_object().unwrap();
        assert!(
            questions
                .values()
                .any(|question| { question["instructions"]["criterion"] == PRIVATE_QUESTION }),
            "criterion canary received"
        );
    }

    pub fn subject(&self) -> &str {
        self.body["state"]["messages"][0]["subject"]
            .as_str()
            .expect("synthetic conversation subject")
    }

    pub fn high(self) -> bool {
        self.response.send(high(&self.body)).is_ok()
    }
}

pub(super) struct Http {
    pub endpoint: String,
    hold: Arc<AtomicBool>,
    calls: mpsc::UnboundedReceiver<Evaluation>,
    counts: watch::Receiver<Counts>,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
    connections: Arc<AtomicUsize>,
}

impl Http {
    pub async fn start() -> Self {
        Self::start_with_shutdown_gate(None).await
    }

    async fn start_with_shutdown_gate(shutdown_gate: Option<oneshot::Receiver<()>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let hold = Arc::new(AtomicBool::new(false));
        let (send, calls) = mpsc::unbounded_channel();
        let (counts_send, counts) = watch::channel(Counts::default());
        let (stop, stopped) = watch::channel(false);
        let connections = Arc::new(AtomicUsize::new(0));
        let task = tokio::spawn(serve(
            listener,
            hold.clone(),
            send,
            counts_send,
            stopped,
            connections.clone(),
            shutdown_gate,
        ));
        Self {
            endpoint,
            hold,
            calls,
            counts,
            stop,
            task: Some(task),
            connections,
        }
    }

    pub fn counts(&self) -> Counts {
        *self.counts.borrow()
    }

    pub fn hold(&self) {
        self.hold.store(true, Ordering::SeqCst);
    }

    pub fn automatic(&self) {
        self.hold.store(false, Ordering::SeqCst);
    }

    pub async fn next_held(&mut self) -> Evaluation {
        tokio::time::timeout(DEADLINE, self.calls.recv())
            .await
            .expect("bounded real evaluation admission")
            .expect("HTTP fixture remains available")
    }

    pub async fn wait(&mut self, predicate: impl Fn(Counts) -> bool) {
        tokio::time::timeout(DEADLINE, async {
            loop {
                if predicate(*self.counts.borrow_and_update()) {
                    return;
                }
                self.counts
                    .changed()
                    .await
                    .expect("HTTP counter stream alive");
            }
        })
        .await
        .expect("bounded HTTP request observation");
    }

    pub async fn finish(mut self) {
        self.stop.send(true).unwrap();
        // Keep ownership in self across every await so cancelling this future
        // still lets Drop abort the listener and its owned connection tasks.
        match tokio::time::timeout(DEADLINE, self.task.as_mut().unwrap()).await {
            Ok(result) => {
                self.task = None;
                result.expect("HTTP fixture and connection tasks succeeded");
            }
            Err(_) => {
                self.task.as_mut().unwrap().abort();
                let _ = self.task.as_mut().unwrap().await;
                self.task = None;
                panic!("HTTP fixture did not join within deadline");
            }
        }
        assert_eq!(
            self.connections.load(Ordering::SeqCst),
            0,
            "all HTTP connection tasks joined"
        );
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn serve(
    listener: TcpListener,
    hold: Arc<AtomicBool>,
    calls: mpsc::UnboundedSender<Evaluation>,
    counts: watch::Sender<Counts>,
    mut stop: watch::Receiver<bool>,
    connections: Arc<AtomicUsize>,
    shutdown_gate: Option<oneshot::Receiver<()>>,
) {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            completed = tasks.join_next(), if !tasks.is_empty() => {
                completed.unwrap().expect("HTTP connection task succeeded");
            }
            accepted = listener.accept() => {
                let (socket, _) = accepted.unwrap();
                connections.fetch_add(1, Ordering::SeqCst);
                let guard = ConnectionGuard(connections.clone());
                let hold = hold.clone();
                let calls = calls.clone();
                let counts = counts.clone();
                tasks.spawn(async move {
                    let _guard = guard;
                    connection(socket, hold, calls, counts).await;
                });
            }
        }
    }
    // A held response is deliberately unresolved on a failed E01 assertion.
    // Cancel and join every connection before the listener task may finish.
    // Only the cancellation regression installs this deliberately stalled cleanup.
    if let Some(gate) = shutdown_gate {
        let _ = gate.await;
    }
    tasks.abort_all();
    while let Some(completed) = tasks.join_next().await {
        if let Err(error) = completed {
            assert!(error.is_cancelled(), "HTTP connection cleanup failed");
        }
    }
}

struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn connection(
    mut socket: TcpStream,
    hold: Arc<AtomicBool>,
    calls: mpsc::UnboundedSender<Evaluation>,
    counts: watch::Sender<Counts>,
) {
    let (request, body) = tokio::time::timeout(DEADLINE, read_request(&mut socket))
        .await
        .expect("bounded HTTP request read");
    let reply = match request.as_str() {
        "GET /v1/models HTTP/1.1" => {
            assert!(body.is_empty(), "models verification contains no mail body");
            counts.send_modify(|count| count.models += 1);
            json!({"models":[{"name":"jev-latest"}]})
        }
        "POST /v1/systemone HTTP/1.1" => {
            let body = checked_evaluation(&body);
            counts.send_modify(|count| count.evaluations += 1);
            if hold.load(Ordering::SeqCst) {
                let (response, receive) = oneshot::channel();
                assert!(calls.send(Evaluation { body, response }).is_ok());
                let Ok(reply) = receive.await else { return };
                reply
            } else {
                high(&body)
            }
        }
        _ => panic!("unexpected route at isolated HTTP fixture"),
    };
    let body = serde_json::to_vec(&reply).unwrap();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    // A deliberately stale generation may have cancelled its socket before release.
    if socket.write_all(header.as_bytes()).await.is_ok() {
        let _ = socket.write_all(&body).await;
        let _ = socket.shutdown().await;
    }
}

fn checked_evaluation(bytes: &[u8]) -> Value {
    let body: Value = serde_json::from_slice(bytes).expect("canonical evaluation JSON");
    assert_eq!(body["model"], "jev-latest", "use the hosted model alias");
    assert!(
        body["state"]["account_owner"] == "reader@example.test",
        "only the explicitly consented synthetic account is evaluated"
    );
    let questions = body["questions"].as_object().expect("question map");
    assert!(!questions.is_empty() && questions.len() <= 20);
    assert!(questions.iter().all(|(id, question)| {
        id.starts_with("split_")
            || (id == "rail_mail_evidence_v1"
                && question["type"] == "choice"
                && question["criteria"].as_object().is_some_and(|criteria| {
                    criteria.len() == 8 && criteria.contains_key("unknown")
                }))
    }));
    body
}

fn high(request: &Value) -> Value {
    let answers: BTreeMap<_, _> = request["questions"]
        .as_object()
        .expect("question map")
        .iter()
        .map(|(id, question)| {
            let answer = if id == "rail_mail_evidence_v1" {
                let probabilities: BTreeMap<_, _> = question["criteria"].as_object().unwrap().keys()
                    .map(|key| (key, u8::from(key == "unknown"))).collect();
                json!({"type":"choice","choice":"unknown","confidence":1.0,"probabilities":probabilities})
            } else {
                json!({"type":"noul","noul":0.95})
            };
            (id, answer)
        })
        .collect();
    json!({"model":"jev-1.14.0","answers":answers,
        "usage":{"input_tokens":40,"output_tokens":4}})
}

async fn read_request(socket: &mut TcpStream) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let boundary = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        assert!(bytes.len() <= 16 * 1024, "bounded HTTP headers");
        let length = socket.read(&mut chunk).await.unwrap();
        assert!(length > 0, "complete HTTP headers");
        bytes.extend_from_slice(&chunk[..length]);
    };
    let headers = std::str::from_utf8(&bytes[..boundary]).expect("ASCII HTTP headers");
    let mut lines = headers.lines();
    let request = lines.next().unwrap().to_owned();
    let mut length = 0;
    let mut authorized = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value
                    .trim()
                    .parse::<usize>()
                    .expect("bounded request length");
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim() == format!("Bearer {SECRET}");
            }
            assert!(!name.eq_ignore_ascii_case("transfer-encoding"));
        }
    }
    assert!(
        authorized,
        "expected synthetic credential, without diagnostic values"
    );
    assert!(length <= MAX_REQUEST, "bounded HTTP request body");
    while bytes.len() - boundary < length {
        let count = socket.read(&mut chunk).await.unwrap();
        assert!(count > 0, "complete HTTP request body");
        bytes.extend_from_slice(&chunk[..count]);
    }
    assert_eq!(bytes.len() - boundary, length);
    (request, bytes.split_off(boundary))
}

async fn held_request(mut http: Http) -> (Http, TcpStream, Evaluation) {
    http.hold();
    let address = http
        .endpoint
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/');
    let mut socket = TcpStream::connect(address).await.unwrap();
    let body = serde_json::to_vec(&json!({
        "model":"jev-latest",
        "state":{"account_owner":"reader@example.test","messages":[{"subject":"held cleanup"}]},
        "questions":{"split_cleanup":"A synthetic question?"}
    }))
    .unwrap();
    let header = format!(
        "POST /v1/systemone HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {SECRET}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(&body).await.unwrap();
    let held = http.next_held().await;
    (http, socket, held)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_http_shutdown_cancels_unreleased_response_and_joins_connections() {
    let (http, mut socket, held) = held_request(Http::start().await).await;
    let connections = http.connections.clone();
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    let endpoint = http.endpoint.clone();
    tokio::time::timeout(Duration::from_secs(2), http.finish())
        .await
        .expect("held-response cancellation joins promptly");
    assert_eq!(connections.load(Ordering::SeqCst), 0);
    assert!(
        !held.high(),
        "cancelled HTTP receiver no longer accepts a reply"
    );
    let mut byte = [0];
    let end = tokio::time::timeout(Duration::from_secs(2), socket.read(&mut byte))
        .await
        .expect("cancelled connection closed");
    assert!(
        matches!(end, Ok(0)) || end.is_err(),
        "held connection returned no response body"
    );
    assert!(
        TcpStream::connect(
            endpoint
                .strip_prefix("http://")
                .unwrap()
                .trim_end_matches('/')
        )
        .await
        .is_err(),
        "listener closed after server join"
    );
}

async fn cancel_pending_finish(http: Http) {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    let mut finish = Box::pin(http.finish());
    // The single-thread executor cannot run the server between this first poll
    // and dropping the pending finish future. The gate keeps a detached server live.
    poll_fn(|context| {
        assert!(
            finish.as_mut().poll(context).is_pending(),
            "finish awaits owned server"
        );
        Poll::Ready(())
    })
    .await;
    drop(finish);
}

async fn wait_for_server_cleanup(
    server: &tokio::task::AbortHandle,
    connections: &AtomicUsize,
) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !server.is_finished() || connections.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
}

#[tokio::test]
async fn split_e01_http_cancelled_finish_aborts_server_and_held_connection() {
    let (_release, gate) = oneshot::channel();
    let (http, mut socket, held) =
        held_request(Http::start_with_shutdown_gate(Some(gate)).await).await;
    let server = http.task.as_ref().unwrap().abort_handle();
    let connections = http.connections.clone();
    let endpoint = http.endpoint.clone();
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    cancel_pending_finish(http).await;
    let stopped = wait_for_server_cleanup(&server, &connections).await;
    // Keep the negative regression itself bounded when run against the old owner.
    if stopped.is_err() {
        server.abort();
        wait_for_server_cleanup(&server, &connections)
            .await
            .expect("negative control fallback also stops every task");
    }
    assert!(
        stopped.is_ok(),
        "cancelled finish retains ownership and stops server and connections"
    );
    assert!(
        !held.high(),
        "cancelled receiver cannot accept a delayed reply"
    );
    let mut byte = [0];
    let end = tokio::time::timeout(Duration::from_secs(2), socket.read(&mut byte))
        .await
        .expect("cancelled socket closes");
    assert!(
        matches!(end, Ok(0)) || end.is_err(),
        "cancelled socket returns no body"
    );
    assert!(
        TcpStream::connect(
            endpoint
                .strip_prefix("http://")
                .unwrap()
                .trim_end_matches('/')
        )
        .await
        .is_err(),
        "cancelled server releases listener"
    );
}
