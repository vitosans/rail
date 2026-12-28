//! `Connector::stop` against a daemon that takes the stop request and never answers it.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::connect::{BUILD, Connector, SpawnFn, VERSION};
use super::wire::{Message, PROTOCOL_VERSION, Response, encode_frame, parse_message, read_frame};
use crate::error::ErrorClass;
use crate::ops::{ErrorCode, names};
use crate::paths::{Paths, create_private_dir};

/// Answer the hello and nothing else, on every connection, for as long as the test runs.
async fn daemon_deaf_to_stop(paths: Paths) {
    create_private_dir(&paths.runtime_dir).unwrap();
    let listener = UnixListener::bind(paths.socket_file()).unwrap();
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let paths = paths.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            while let Ok(Some(frame)) = read_frame(&mut reader).await {
                let Ok(Message::Request(request)) = parse_message(&frame) else {
                    continue;
                };
                if request.method != names::HELLO {
                    continue;
                }
                let hello = json!({
                    "protocol": PROTOCOL_VERSION, "version": VERSION, "pid": 1, "build": BUILD,
                    "config_dir": paths.config_dir, "data_dir": paths.data_dir,
                    "state_dir": paths.state_dir,
                });
                let frame = encode_frame(&Response::ok(request.id, hello)).unwrap();
                let _ = write.write_all(&frame).await;
            }
        });
    }
}

#[tokio::test]
async fn stop_gives_up_when_the_daemon_never_answers_the_stop_request() {
    // Arrange
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let daemon = tokio::spawn(daemon_deaf_to_stop(paths.clone()));
    let spawn: SpawnFn = Arc::new(|| Ok(()));
    let connector = Connector::new(paths, spawn).with_exit_timeout(Duration::from_millis(300));
    let client = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(client) = connector.connect_existing().await.unwrap() {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fake daemon answers the hello");

    // Act
    let outcome = tokio::time::timeout(Duration::from_secs(5), connector.stop(client)).await;

    // Assert
    let error = outcome
        .expect("stop is bounded by the exit timeout, request included")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Daemon);
    assert_eq!(error.class, ErrorClass::Transient);
    assert!(error.message.contains("did not stop"), "{}", error.message);
    daemon.abort();
}
