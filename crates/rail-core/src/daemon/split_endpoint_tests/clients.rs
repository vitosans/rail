use std::time::Duration;

use crate::splits::jev::{JevClient, JevErrorKind, ReqwestTransport};

use super::fixtures::*;

#[tokio::test]
async fn split_endpoint_invalid_origins_are_redacted_and_send_nothing() {
    let server = Fixture::new("127.0.0.1", Reply::Canonical).await;
    let authority = server.base.strip_prefix("http://").unwrap();
    let invalid = [
        format!("http://user:{SECRET}@{authority}"),
        format!("{}?{SECRET}", server.base),
        format!("{}#{SECRET}", server.base),
        format!("{}private/..", server.base),
        server.base.replace("127.0.0.1", "localhost"),
        server.base.replace("http://", "https://"),
    ];
    for base in invalid {
        let error = ReqwestTransport::for_loopback_fixture(&base)
            .err()
            .expect("invalid origin rejected");
        assert_eq!(error.kind, JevErrorKind::InvalidRequest);
        assert!(
            !format!("{error} {error:?}").contains(SECRET),
            "transport error is redacted"
        );
        let error = crate::daemon::splits_verifier::ModelsVerifier::for_loopback_fixture(&base)
            .expect_err("invalid models origin rejected");
        assert!(
            !format!("{error} {error:?}").contains(SECRET),
            "models error is redacted"
        );
    }
    let verifier =
        crate::daemon::splits_verifier::ModelsVerifier::for_loopback_fixture(&server.base).unwrap();
    assert!(
        !format!("{verifier:?}").contains(&server.base),
        "fixture endpoint omitted from Debug"
    );
    assert!(
        server.requests().is_empty(),
        "invalid origins cause no HTTP request"
    );
    server.stop().await;
}

#[tokio::test]
async fn split_endpoint_canonical_success_ipv4_and_ipv6() {
    for ip in ["127.0.0.1", "::1"] {
        let server = Fixture::new(ip, Reply::Canonical).await;
        assert!(
            attempt(&server.base, Route::Models).await.is_ok(),
            "models authentication"
        );
        let batch = attempt(&server.base, Route::Evaluate)
            .await
            .unwrap()
            .unwrap();
        assert!(batch.model == request().model, "pinned model identity");
        assert_eq!(batch.answers.len(), 2);
        assert_eq!(
            batch.answers[&"10000000-0000-4000-8000-000000000001".parse().unwrap()],
            0.95
        );
        assert_eq!(
            batch.answers[&"10000000-0000-4000-8000-000000000002".parse().unwrap()],
            0.91
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].method == "GET" && requests[0].path == "/v1/models");
        assert!(requests[0].body.is_empty());
        assert!(requests[1].method == "POST" && requests[1].path == "/v1/systemone");
        let expected =
            crate::splits::input::canonical_json(&serde_json::to_value(request()).unwrap())
                .unwrap();
        assert!(requests[1].body == expected, "canonical request bytes");
        for request in requests {
            assert!(
                request.header_is("authorization", &format!("Bearer {SECRET}")),
                "fixture authorization"
            );
            assert!(
                request.header_is("accept-encoding", "identity"),
                "identity encoding"
            );
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn split_endpoint_request_validation_sends_nothing() {
    let server = Fixture::new("127.0.0.1", Reply::Canonical).await;
    let client = JevClient::new(ReqwestTransport::for_loopback_fixture(&server.base).unwrap());
    let mut invalid = request();
    invalid.model = "wrong-model".into();
    assert_eq!(
        client.evaluate(&invalid, &key()).await.unwrap_err().kind,
        JevErrorKind::InvalidRequest
    );
    invalid = request();
    invalid.state =
        serde_json::json!({"body": "x".repeat(crate::splits::input::MAX_STATE_BYTES + 1)});
    assert_eq!(
        client.evaluate(&invalid, &key()).await.unwrap_err().kind,
        JevErrorKind::InvalidRequest
    );
    assert!(
        server.requests().is_empty(),
        "invalid request cannot reach transport"
    );
    server.stop().await;
}

#[tokio::test]
async fn split_endpoint_status_errors_are_one_attempt_and_redacted() {
    for route in [Route::Models, Route::Evaluate] {
        for (status, kind) in [
            (401, JevErrorKind::AuthFailed),
            (403, JevErrorKind::AuthFailed),
            (408, JevErrorKind::Timeout),
            (429, JevErrorKind::RateLimited),
            (500, JevErrorKind::Unavailable),
            (502, JevErrorKind::Unavailable),
            (503, JevErrorKind::Unavailable),
            (504, JevErrorKind::Unavailable),
        ] {
            let server = Fixture::new(
                "127.0.0.1",
                Reply::Bytes {
                    bytes: http(status, SECRET.as_bytes(), "Retry-After: 2\r\n"),
                    hold: false,
                },
            )
            .await;
            let error = attempt(&server.base, route).await.unwrap_err();
            assert_eq!(error.kind, kind);
            assert_eq!(error.retry_after, Some(Duration::from_secs(2)));
            assert!(
                !format!("{error} {error:?}").contains(SECRET),
                "redacted provider error"
            );
            assert_eq!(server.requests().len(), 1);
            server.stop().await;
        }
    }
}

#[tokio::test]
async fn split_endpoint_disconnect_and_auth_header_only_do_not_replay() {
    for route in [Route::Models, Route::Evaluate] {
        let server = Fixture::new("127.0.0.1", Reply::Disconnect).await;
        let error = attempt(&server.base, route).await.unwrap_err();
        assert_eq!(error.kind, JevErrorKind::Transport);
        assert_eq!(server.requests().len(), 1);
        server.stop().await;
        let server = Fixture::new(
            "127.0.0.1",
            Reply::Bytes {
                bytes: b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 100\r\n\r\n".to_vec(),
                hold: true,
            },
        )
        .await;
        let error = tokio::time::timeout(Duration::from_secs(3), attempt(&server.base, route))
            .await
            .expect("authentication failure does not wait for body")
            .unwrap_err();
        assert_eq!(error.kind, JevErrorKind::AuthFailed);
        assert_eq!(server.requests().len(), 1);
        server.stop().await;
    }
}

#[tokio::test]
async fn split_endpoint_body_boundaries_and_invalid_json() {
    for route in [Route::Models, Route::Evaluate] {
        let mut exact = response_body(route);
        exact.resize(LIMIT, b' ');
        let server = Fixture::new(
            "127.0.0.1",
            Reply::Bytes {
                bytes: http(200, &exact, ""),
                hold: false,
            },
        )
        .await;
        assert!(
            attempt(&server.base, route).await.is_ok(),
            "exact byte cap is accepted"
        );
        assert_eq!(server.requests().len(), 1);
        server.stop().await;
        exact.push(b' ');
        for body in [
            exact,
            SECRET.as_bytes().to_vec(),
            vec![0xff],
            b"{}{}".to_vec(),
        ] {
            let server = Fixture::new(
                "127.0.0.1",
                Reply::Bytes {
                    bytes: http(200, &body, ""),
                    hold: false,
                },
            )
            .await;
            let error = attempt(&server.base, route).await.unwrap_err();
            assert_eq!(error.kind, JevErrorKind::InvalidResponse);
            assert!(
                !format!("{error} {error:?}").contains(SECRET),
                "redacted invalid body"
            );
            assert_eq!(server.requests().len(), 1);
            server.stop().await;
        }
    }
}

#[tokio::test]
async fn split_endpoint_compression_is_rejected_without_decoding() {
    for route in [Route::Models, Route::Evaluate] {
        for encoding in ["gzip", "br", "deflate", "zstd", "identity, gzip"] {
            let headers = format!("Content-Encoding: {encoding}\r\n");
            let server = Fixture::new(
                "127.0.0.1",
                Reply::Bytes {
                    bytes: http(200, &response_body(route), &headers),
                    hold: false,
                },
            )
            .await;
            assert_eq!(
                attempt(&server.base, route).await.unwrap_err().kind,
                JevErrorKind::InvalidResponse
            );
            assert_eq!(server.requests().len(), 1);
            server.stop().await;
        }
    }
}

#[tokio::test]
async fn split_endpoint_chunked_utf8_and_unfinished_overflow() {
    for route in [Route::Models, Route::Evaluate] {
        let mut value: serde_json::Value = serde_json::from_slice(&response_body(route)).unwrap();
        value["description"] = serde_json::json!("é");
        let body = serde_json::to_vec(&value).unwrap();
        let chunks: Vec<_> = body.chunks(1).collect();
        let server = Fixture::new(
            "127.0.0.1",
            Reply::Bytes {
                bytes: chunked(&chunks, true),
                hold: false,
            },
        )
        .await;
        assert!(
            attempt(&server.base, route).await.is_ok(),
            "split UTF-8 chunks decode"
        );
        server.stop().await;
        let large = vec![b' '; LIMIT];
        let server = Fixture::new(
            "127.0.0.1",
            Reply::Bytes {
                bytes: chunked(&[&large, b" "], false),
                hold: true,
            },
        )
        .await;
        let error = tokio::time::timeout(Duration::from_secs(3), attempt(&server.base, route))
            .await
            .expect("overflow fails before end-of-stream")
            .unwrap_err();
        assert_eq!(error.kind, JevErrorKind::InvalidResponse);
        assert_eq!(server.requests().len(), 1);
        server.stop().await;
    }
}

#[tokio::test]
async fn split_endpoint_total_deadline_includes_stalled_body() {
    for route in [Route::Models, Route::Evaluate] {
        let server = Fixture::new(
            "127.0.0.1",
            Reply::Bytes {
                bytes: b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec(),
                hold: true,
            },
        )
        .await;
        let base = server.base.clone();
        let pending = tokio::spawn(async move { attempt(&base, route).await });
        server.ready().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(29)).await;
        tokio::task::yield_now().await;
        assert!(
            !pending.is_finished(),
            "body attempt remains live before deadline"
        );
        tokio::time::advance(Duration::from_secs(2)).await;
        let error = pending.await.unwrap().unwrap_err();
        tokio::time::resume();
        assert_eq!(error.kind, JevErrorKind::Timeout);
        assert_eq!(server.requests().len(), 1);
        server.stop().await;
    }
}
