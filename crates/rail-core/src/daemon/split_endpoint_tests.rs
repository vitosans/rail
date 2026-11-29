//! Real HTTP qualification for the explicitly gated runtime fixture constructors.

use reqwest::header::HeaderValue;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::splits_verifier::{ModelsVerifier, SplitCredentialVerifier};
use crate::auth::jev_key::JevApiKey;
use crate::splits::jev::{JevErrorKind, JevTransport, ReqwestTransport};

mod clients;
mod fixtures;

#[test]
fn split_debug_endpoint_rejects_normalization_and_authority_escapes() {
    for base in [
        "http://localhost/",
        "http://192.0.2.1/",
        "https://127.0.0.1/",
        "http://@127.0.0.1/",
        "http://user@127.0.0.1/",
        "http://127.0.0.1/?",
        "http://127.0.0.1/#",
        "http://127.0.0.1/private/..",
        "http://127.1/",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://127.0.0.1\\",
        " http://127.0.0.1/",
        "http://127.0.0.1/\n",
        "http://[::]/",
        "",
    ] {
        let error = ReqwestTransport::for_loopback_fixture(base).err().unwrap();
        assert_eq!(error.kind, JevErrorKind::InvalidRequest);
        assert_eq!(error.to_string(), "invalid Jev evaluation request");
        assert!(ModelsVerifier::for_loopback_fixture(base).is_err());
    }
}

#[tokio::test]
async fn split_debug_endpoint_runtime_constructors_use_fixed_routes_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let base = format!("{}/", server.uri());
    ModelsVerifier::for_loopback_fixture(&base)
        .unwrap()
        .verify(&JevApiKey::new("synthetic-fixture-secret").unwrap())
        .await
        .unwrap();
    let response = ReqwestTransport::for_loopback_fixture(&base)
        .unwrap()
        .post(
            b"{}".to_vec(),
            HeaderValue::from_static("Bearer synthetic-fixture-secret"),
        )
        .await
        .unwrap();
    assert_eq!(response.status, 503);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert!(
            request.headers["accept-encoding"] == "identity",
            "identity encoding"
        );
        assert!(
            request.headers["authorization"] == "Bearer synthetic-fixture-secret",
            "the fixture receives the expected authorization"
        );
    }
    assert!(
        requests
            .iter()
            .find(|request| request.method == "GET")
            .unwrap()
            .body
            .is_empty()
    );
}

#[tokio::test]
async fn split_debug_endpoint_redirects_do_not_reach_the_target() {
    let trap = MockServer::start().await;
    let source = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", trap.uri()))
        .mount(&source)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", trap.uri()))
        .mount(&source)
        .await;
    let base = format!("{}/", source.uri());
    let error = ModelsVerifier::for_loopback_fixture(&base)
        .unwrap()
        .verify(&JevApiKey::new("synthetic-fixture-secret").unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.kind, JevErrorKind::Rejected);
    let response = ReqwestTransport::for_loopback_fixture(&base)
        .unwrap()
        .post(
            b"{}".to_vec(),
            HeaderValue::from_static("Bearer synthetic-fixture-secret"),
        )
        .await
        .unwrap();
    assert_eq!(response.status, 307);
    assert_eq!(source.received_requests().await.unwrap().len(), 2);
    assert!(trap.received_requests().await.unwrap().is_empty());
}
