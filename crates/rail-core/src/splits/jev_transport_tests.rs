use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

#[test]
fn split_j07_production_request_has_fixed_origin_and_sensitive_auth() {
    let transport = ReqwestTransport::new().unwrap();
    let request = transport
        .request(
            b"{}".to_vec(),
            HeaderValue::from_static("Bearer synthetic-key"),
        )
        .build()
        .unwrap();
    assert_eq!(request.method(), reqwest::Method::POST);
    assert_eq!(
        request.url().as_str(),
        "https://api.typesafe.ai/v1/systemone"
    );
    assert_eq!(request.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(request.headers()[ACCEPT_ENCODING], "identity");
    assert!(request.headers()[AUTHORIZATION].is_sensitive());
    for forbidden in [
        "cookie",
        "typesafe-danger-zone-images",
        "typesafe-danger-zone-long-context",
    ] {
        assert!(!request.headers().contains_key(forbidden));
    }
    assert_eq!(request.timeout(), Some(&REQUEST_TIMEOUT));
    assert!(!format!("{request:?}").contains("synthetic-key"));
}

async fn local_response(template: ResponseTemplate) -> (MockServer, reqwest::Response) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(template)
        .expect(1)
        .mount(&server)
        .await;
    // Exercise the real response adapter on an isolated HTTP fixture, without an
    // authenticated request or changing the production transport's fixed origin.
    let response = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .build()
        .unwrap()
        .get(server.uri())
        .send()
        .await
        .unwrap();
    (server, response)
}

#[tokio::test]
async fn split_j04_real_reqwest_body_accepts_exact_cap_and_rejects_compression() {
    let mut bytes =
        include_bytes!("../../../../docs/jev-split-inboxes/fixtures/response.json").to_vec();
    bytes.resize(MAX_RESPONSE_BYTES, b' ');
    let (_server, response) =
        local_response(ResponseTemplate::new(200).set_body_bytes(bytes)).await;
    validate_encoding(&response).unwrap();
    let bytes = read_response(&mut ReqwestBody(response)).await.unwrap();
    assert_eq!(bytes.len(), MAX_RESPONSE_BYTES);
    let request = serde_json::from_str(include_str!(
        "../../../../docs/jev-split-inboxes/fixtures/request.json"
    ))
    .unwrap();
    assert_eq!(
        validate_response(&bytes, &request).unwrap().answers.len(),
        2
    );
    let (_compressed_server, compressed) = local_response(
        ResponseTemplate::new(200)
            .insert_header("Content-Encoding", "gzip")
            .set_body_string("not decoded"),
    )
    .await;
    assert_eq!(
        validate_encoding(&compressed).unwrap_err().kind,
        JevErrorKind::InvalidResponse
    );
}

#[tokio::test]
async fn split_j04_real_reqwest_body_rejects_oversized_content_length() {
    let (_server, response) = local_response(
        ResponseTemplate::new(200).set_body_bytes(vec![b' '; MAX_RESPONSE_BYTES + 1]),
    )
    .await;
    assert_eq!(
        validate_encoding(&response).unwrap_err().kind,
        JevErrorKind::InvalidResponse
    );
}

#[test]
fn split_mail_evidence_packs_one_question_without_displacing_user_splits() {
    use crate::splits::EvaluationRequest;
    let mut request: EvaluationRequest = serde_json::from_str(include_str!(
        "../../../../docs/jev-split-inboxes/fixtures/request.json"
    ))
    .unwrap();
    request.collect_mail_evidence = true;
    let (bytes, asked) = request_bytes(&request).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(asked);
    let questions = body["questions"].as_object().unwrap();
    assert_eq!(questions.len(), request.questions.len() + 1);
    assert_eq!(questions[mail_evidence::QUESTION_ID]["type"], "choice");
    assert_eq!(
        questions[mail_evidence::QUESTION_ID]["criteria"]
            .as_object()
            .unwrap()
            .len(),
        8
    );
    assert!(body.get("collect_mail_evidence").is_none());
    let split = request.questions.values().next().unwrap().clone();
    request.questions = (0..20)
        .map(|_| (SplitId::new().question_id(), split.clone()))
        .collect();
    let (bytes, asked) = request_bytes(&request).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!asked);
    assert_eq!(body["questions"].as_object().unwrap().len(), 20);
    assert!(body["questions"].get(mail_evidence::QUESTION_ID).is_none());
}

#[test]
fn split_mail_evidence_yields_to_the_exact_wire_byte_limit() {
    let mut request: EvaluationRequest = serde_json::from_str(include_str!(
        "../../../../docs/jev-split-inboxes/fixtures/request.json"
    ))
    .unwrap();
    let (base, _) = request_bytes(&request).unwrap();
    request
        .questions
        .values_mut()
        .next()
        .unwrap()
        .instructions
        .task
        .push_str(&"x".repeat(MAX_REQUEST_BYTES - base.len()));
    let (at_limit, _) = request_bytes(&request).unwrap();
    assert_eq!(at_limit.len(), MAX_REQUEST_BYTES);
    request.collect_mail_evidence = true;
    assert_eq!(request_bytes(&request).unwrap(), (at_limit, false));
    request
        .questions
        .values_mut()
        .next()
        .unwrap()
        .instructions
        .task
        .push('x');
    assert_eq!(
        request_bytes(&request).unwrap_err().kind,
        JevErrorKind::InvalidRequest
    );
}
