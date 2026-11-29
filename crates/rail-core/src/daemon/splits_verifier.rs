//! Authentication-only models probe. No conversation or evaluation budget enters this leaf.

use std::fmt;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use reqwest::header::{ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, RETRY_AFTER};

use crate::auth::jev_key::JevApiKey;
use crate::ops::OpError;
use crate::splits::jev::{
    JevError, JevErrorKind, MAX_RESPONSE_BYTES, REQUEST_TIMEOUT, retry_after,
};

const MODELS_URL: &str = "https://api.typesafe.ai/v1/models";

/// Verify credentials without sending mail, checking model membership or reserving budget.
#[async_trait]
pub trait SplitCredentialVerifier: Send + Sync {
    /// One attempt, with a bounded response and a deadline covering headers and body.
    /// Failures contain only the existing sanitized Jev error categories.
    async fn verify(&self, key: &JevApiKey) -> Result<(), JevError>;
}

pub(crate) struct ModelsVerifier {
    client: reqwest::Client,
    #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
    test_endpoint: Option<reqwest::Url>,
}

impl fmt::Debug for ModelsVerifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ModelsVerifier")
            .finish_non_exhaustive()
    }
}

impl ModelsVerifier {
    pub(crate) fn new() -> Result<Self, OpError> {
        Ok(Self {
            client: client_builder().build().map_err(client_error)?,
            #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
            test_endpoint: None,
        })
    }

    fn request(&self, key: &JevApiKey) -> reqwest::RequestBuilder {
        let endpoint = MODELS_URL;
        #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
        let endpoint = self
            .test_endpoint
            .as_ref()
            .map_or(endpoint, reqwest::Url::as_str);
        self.client
            .get(endpoint)
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .header(AUTHORIZATION, key.authorization_header())
            .timeout(REQUEST_TIMEOUT)
    }

    async fn verify_once(&self, key: &JevApiKey) -> Result<(), JevError> {
        let response = self.request(key).send().await.map_err(transport_error)?;
        if let Some(kind) = status_error(response.status().as_u16()) {
            return Err(JevError {
                kind,
                retry_after: response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|header| header.to_str().ok())
                    .and_then(|header| retry_after(header, SystemTime::now())),
            });
        }
        read_json(response).await
    }

    /// The runtime fixture shares the evaluator's literal loopback-origin validation.
    #[cfg(all(debug_assertions, feature = "test-gates"))]
    pub(crate) fn for_loopback_fixture(base: &str) -> Result<Self, OpError> {
        let endpoint = crate::splits::jev::fixture_endpoint(base, "/v1/models")
            .map_err(|_| OpError::invalid_input("invalid split fixture endpoint"))?;
        Ok(Self {
            client: client_builder()
                .https_only(false)
                .build()
                .map_err(client_error)?,
            test_endpoint: Some(endpoint),
        })
    }

    /// Private unit-test seam; absent even from release builds with test-gates enabled.
    #[cfg(test)]
    fn for_test(base: &str) -> Result<Self, OpError> {
        let invalid = || OpError::invalid_input("invalid credential verifier fixture endpoint");
        let mut endpoint = reqwest::Url::parse(base).map_err(|_| invalid())?;
        let loopback = match endpoint.host() {
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            _ => false,
        };
        if !loopback
            || endpoint.scheme() != "http"
            || endpoint.path() != "/"
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(invalid());
        }
        endpoint.set_path("/v1/models");
        Ok(Self {
            client: client_builder()
                .https_only(false)
                .build()
                .map_err(client_error)?,
            test_endpoint: Some(endpoint),
        })
    }
}

#[async_trait]
impl SplitCredentialVerifier for ModelsVerifier {
    async fn verify(&self, key: &JevApiKey) -> Result<(), JevError> {
        match tokio::time::timeout(REQUEST_TIMEOUT, self.verify_once(key)).await {
            Ok(result) => result,
            Err(_) => Err(JevError::new(JevErrorKind::Timeout)),
        }
    }
}

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(10))
        .timeout(REQUEST_TIMEOUT)
}

fn client_error(_: reqwest::Error) -> OpError {
    OpError::internal("cannot initialize split credential verification")
}

fn transport_error(error: reqwest::Error) -> JevError {
    JevError::new(if error.is_timeout() {
        JevErrorKind::Timeout
    } else {
        JevErrorKind::Transport
    })
}

fn status_error(status: u16) -> Option<JevErrorKind> {
    match status {
        200..=299 => None,
        401 | 403 => Some(JevErrorKind::AuthFailed),
        408 => Some(JevErrorKind::Timeout),
        429 => Some(JevErrorKind::RateLimited),
        500..=599 => Some(JevErrorKind::Unavailable),
        _ => Some(JevErrorKind::Rejected),
    }
}

fn validate_headers(response: &reqwest::Response) -> Result<(), JevError> {
    for value in response.headers().get_all(CONTENT_ENCODING) {
        if !value
            .to_str()
            .is_ok_and(|value| value.trim().eq_ignore_ascii_case("identity"))
        {
            return Err(JevError::new(JevErrorKind::InvalidResponse));
        }
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(JevError::new(JevErrorKind::InvalidResponse));
    }
    Ok(())
}

async fn read_json(mut response: reqwest::Response) -> Result<(), JevError> {
    validate_headers(&response)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
            return Err(JevError::new(JevErrorKind::InvalidResponse));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .map(|_| ())
        .map_err(|_| JevError::new(JevErrorKind::InvalidResponse))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use reqwest::header::{ACCEPT, ACCEPT_ENCODING, AUTHORIZATION};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::auth::jev_key::JevApiKey;
    use crate::splits::jev::JevErrorKind;

    const SECRET: &str = "split-verifier-private-test-marker";
    const LIMIT: usize = 64 * 1024;

    fn key() -> JevApiKey {
        JevApiKey::new(SECRET).unwrap()
    }

    async fn fixture(template: ResponseTemplate) -> (MockServer, ModelsVerifier) {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(template)
            .mount(&server)
            .await;
        let verifier = ModelsVerifier::for_test(&server.uri()).unwrap();
        (server, verifier)
    }

    #[test]
    fn split_verifier_fixed_get_has_sensitive_auth_and_no_mail_body() {
        let verifier = ModelsVerifier::new().unwrap();
        let request = verifier.request(&key()).build().unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(request.url().as_str(), "https://api.typesafe.ai/v1/models");
        assert_eq!(request.headers()[ACCEPT], "application/json");
        assert_eq!(request.headers()[ACCEPT_ENCODING], "identity");
        assert!(request.headers()[AUTHORIZATION].is_sensitive());
        assert_eq!(request.timeout(), Some(&Duration::from_secs(30)));
        assert!(request.body().is_none());
        for name in [
            "cookie",
            "typesafe-danger-zone-images",
            "typesafe-danger-zone-long-context",
        ] {
            assert!(!request.headers().contains_key(name));
        }
        assert!(!format!("{request:?} {verifier:?}").contains(SECRET));
    }

    #[tokio::test]
    async fn split_verifier_alias_only_and_empty_catalogs_authenticate_once() {
        for body in [
            r#"{"models":[{"name":"jev-latest","description":"Alias","release_date":"2026-10-14"}]}"#,
            r#"{"models":[]}"#,
        ] {
            let (server, verifier) =
                fixture(ResponseTemplate::new(200).set_body_string(body)).await;
            verifier.verify(&key()).await.unwrap();
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].body.is_empty());
            assert!(
                requests[0].headers[AUTHORIZATION]
                    .to_str()
                    .unwrap()
                    .ends_with(SECRET)
            );
        }
    }

    #[tokio::test]
    async fn split_verifier_accepts_exact_response_byte_cap() {
        let mut bytes = br#"{"models":[]}"#.to_vec();
        bytes.resize(LIMIT, b' ');
        let (_server, verifier) = fixture(ResponseTemplate::new(200).set_body_bytes(bytes)).await;
        verifier.verify(&key()).await.unwrap();
    }

    #[tokio::test]
    async fn split_verifier_invalid_and_oversized_json_is_sanitized() {
        let mut cases = vec![
            Vec::new(),
            SECRET.as_bytes().to_vec(),
            vec![0xff],
            b"{}{}".to_vec(),
        ];
        let mut oversized = br#"{"models":[]}"#.to_vec();
        oversized.resize(LIMIT + 1, b' ');
        cases.push(oversized);
        for bytes in cases {
            let (_server, verifier) =
                fixture(ResponseTemplate::new(200).set_body_bytes(bytes)).await;
            let error = verifier.verify(&key()).await.unwrap_err();
            assert_eq!(error.kind, JevErrorKind::InvalidResponse);
            assert!(!format!("{error} {error:?} {verifier:?}").contains(SECRET));
        }
    }

    #[tokio::test]
    async fn split_verifier_rejects_every_unsupported_content_encoding() {
        for encoding in ["gzip", "br", "deflate", "zstd", "identity, gzip"] {
            let (_server, verifier) = fixture(
                ResponseTemplate::new(200)
                    .insert_header("Content-Encoding", encoding)
                    .set_body_string(r#"{"models":[]}"#),
            )
            .await;
            assert_eq!(
                verifier.verify(&key()).await.unwrap_err().kind,
                JevErrorKind::InvalidResponse
            );
        }
    }

    #[tokio::test]
    async fn split_verifier_http_errors_are_typed_without_retries_or_response_text() {
        for (status, kind) in [
            (401, JevErrorKind::AuthFailed),
            (403, JevErrorKind::AuthFailed),
            (400, JevErrorKind::Rejected),
            (404, JevErrorKind::Rejected),
            (408, JevErrorKind::Timeout),
            (429, JevErrorKind::RateLimited),
            (500, JevErrorKind::Unavailable),
            (501, JevErrorKind::Unavailable),
            (502, JevErrorKind::Unavailable),
            (503, JevErrorKind::Unavailable),
            (504, JevErrorKind::Unavailable),
            (599, JevErrorKind::Unavailable),
        ] {
            let (server, verifier) =
                fixture(ResponseTemplate::new(status).set_body_string(SECRET)).await;
            let error = verifier.verify(&key()).await.unwrap_err();
            assert_eq!(error.kind, kind, "status {status}");
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
            assert!(!format!("{error} {error:?}").contains(SECRET));
        }
    }

    #[tokio::test]
    async fn split_verifier_redirect_never_sends_credentials_to_second_origin() {
        let destination = MockServer::start().await;
        let (server, verifier) = fixture(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/other", destination.uri())),
        )
        .await;
        assert_eq!(
            verifier.verify(&key()).await.unwrap_err().kind,
            JevErrorKind::Rejected
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert!(destination.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn split_verifier_network_failure_is_typed_and_redacted() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let verifier = ModelsVerifier::for_test(&format!("http://{address}")).unwrap();
        let error = verifier.verify(&key()).await.unwrap_err();
        assert_eq!(error.kind, JevErrorKind::Transport);
        assert!(!format!("{error:?} {error}").contains(SECRET));
    }

    #[test]
    fn split_verifier_test_seam_refuses_remote_or_credential_urls() {
        for url in [
            "http://example.test",
            "https://127.0.0.1",
            "http://127.0.0.1/other",
            "http://127.0.0.1/?query=private",
            "http://127.0.0.1/#private",
            "http://user:split-verifier-private-test-marker@127.0.0.1",
        ] {
            let error = ModelsVerifier::for_test(url).unwrap_err();
            assert!(!format!("{error:?} {error}").contains(SECRET));
        }
    }

    struct RawServer {
        task: JoinHandle<()>,
        ready: Option<oneshot::Receiver<()>>,
        requests: Arc<AtomicUsize>,
    }

    impl RawServer {
        async fn ready(&mut self) {
            tokio::time::timeout(Duration::from_secs(3), self.ready.take().unwrap())
                .await
                .unwrap()
                .unwrap();
        }

        async fn close(mut self) {
            self.task.abort();
            let _ = (&mut self.task).await;
        }
    }

    impl Drop for RawServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn read_request(socket: &mut TcpStream) {
        let mut request = Vec::new();
        let mut buffer = [0; 1024];
        while !request.windows(4).any(|part| part == b"\r\n\r\n") {
            let count = socket.read(&mut buffer).await.unwrap();
            assert!(count > 0 && request.len() + count <= 8192);
            request.extend_from_slice(&buffer[..count]);
        }
        assert!(request.starts_with(b"GET /v1/models HTTP/1.1\r\n"));
    }

    async fn raw_server(response: Vec<u8>) -> (ModelsVerifier, RawServer) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let verifier =
            ModelsVerifier::for_test(&format!("http://{}", listener.local_addr().unwrap()))
                .unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let (sent, ready) = oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            count.fetch_add(1, Ordering::SeqCst);
            socket.write_all(&response).await.unwrap();
            socket.flush().await.unwrap();
            let _ = sent.send(());
            std::future::pending::<()>().await;
        });
        (
            verifier,
            RawServer {
                task,
                ready: Some(ready),
                requests,
            },
        )
    }

    fn chunked(chunks: &[&[u8]], terminal: bool) -> Vec<u8> {
        let mut response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for chunk in chunks {
            response.extend_from_slice(format!("{:X}\r\n", chunk.len()).as_bytes());
            response.extend_from_slice(chunk);
            response.extend_from_slice(b"\r\n");
        }
        if terminal {
            response.extend_from_slice(b"0\r\n\r\n");
        }
        response
    }

    #[tokio::test]
    async fn split_verifier_chunked_json_reassembles_utf8_boundaries() {
        let body = "{\"models\":[],\"description\":\"é\"}".as_bytes();
        let chunks: Vec<_> = body.chunks(1).collect();
        let (verifier, server) = raw_server(chunked(&chunks, true)).await;
        verifier.verify(&key()).await.unwrap();
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        server.close().await;
    }

    #[tokio::test]
    async fn split_verifier_oversized_chunked_body_aborts_before_stream_end() {
        let large = vec![b' '; LIMIT];
        let (verifier, server) = raw_server(chunked(&[&large, b" "], false)).await;
        let error = tokio::time::timeout(Duration::from_secs(3), verifier.verify(&key()))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind, JevErrorKind::InvalidResponse);
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        server.close().await;
    }

    #[tokio::test]
    async fn split_verifier_total_timeout_includes_body_read() {
        let (verifier, mut server) =
            raw_server(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec()).await;
        let pending = tokio::spawn(async move { verifier.verify(&key()).await });
        server.ready().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(29)).await;
        tokio::task::yield_now().await;
        assert!(!pending.is_finished());
        tokio::time::advance(Duration::from_secs(2)).await;
        let error = pending.await.unwrap().unwrap_err();
        assert_eq!(error.kind, JevErrorKind::Timeout);
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        server.close().await;
    }

    #[tokio::test]
    async fn split_verifier_auth_error_never_waits_for_body() {
        let (verifier, server) =
            raw_server(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 100\r\n\r\n".to_vec()).await;
        let error = tokio::time::timeout(Duration::from_secs(3), verifier.verify(&key()))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind, JevErrorKind::AuthFailed);
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        server.close().await;
    }
}
