//! Transparent local transport fault: lose the real successful setup commit reply.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rail_core::daemon::wire::{Message, parse_message, read_frame};
use rail_core::daemon::{DaemonClient, VERSION};
use rail_core::ops::BrowserEnv;
use rail_core::ops::splits::{SplitApplyState, SplitSetupCommitResponse};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

pub(crate) struct CutConnection {
    pub client: DaemonClient,
    pub committed: Arc<Notify>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl CutConnection {
    pub async fn connect(socket: &Path) -> Self {
        let upstream = UnixStream::connect(socket).await.unwrap();
        let (stream, downstream) = UnixStream::pair().unwrap();
        let (server_read, server_write) = upstream.into_split();
        let (client_read, client_write) = downstream.into_split();
        let commit_id = Arc::new(AtomicU64::new(0));
        let committed = Arc::new(Notify::new());
        let observed = committed.clone();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = stopped => {}
                _ = proxy_requests(client_read, server_write, commit_id.clone()) => {}
                _ = proxy_responses(server_read, client_write, commit_id, observed) => {}
            }
        });
        let client = DaemonClient::handshake_with(stream, VERSION, BrowserEnv::default())
            .await
            .unwrap();
        Self {
            client,
            committed,
            stop: Some(stop),
            task,
        }
    }

    pub async fn cut(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), &mut self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

impl Drop for CutConnection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn proxy_requests(read: OwnedReadHalf, mut write: OwnedWriteHalf, id: Arc<AtomicU64>) {
    let mut read = BufReader::new(read);
    while let Some(frame) = read_frame(&mut read).await.unwrap() {
        if let Message::Request(request) = parse_message(&frame).unwrap()
            && request.method == "split.setup.commit"
        {
            id.store(request.id, Ordering::SeqCst);
        }
        write.write_all(&frame).await.unwrap();
        write.write_all(b"\n").await.unwrap();
    }
}

async fn proxy_responses(
    read: OwnedReadHalf,
    mut write: OwnedWriteHalf,
    id: Arc<AtomicU64>,
    committed: Arc<Notify>,
) {
    let mut read = BufReader::new(read);
    while let Some(frame) = read_frame(&mut read).await.unwrap() {
        if let Message::Response(response) = parse_message(&frame).unwrap()
            && response.id == Some(id.load(Ordering::SeqCst))
        {
            assert!(response.error.is_none());
            let response: SplitSetupCommitResponse =
                serde_json::from_value(response.result.unwrap()).unwrap();
            assert!(matches!(
                response.state,
                SplitApplyState::Applied | SplitApplyState::SavedPendingReconcile
            ));
            committed.notify_one();
            // Withhold the actual successful response before forwarding any of its bytes.
            // Cutting the bridge drops the transport, without substituting a result or handler.
            std::future::pending::<()>().await;
        }
        write.write_all(&frame).await.unwrap();
        write.write_all(b"\n").await.unwrap();
    }
}
