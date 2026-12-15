use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use reqwest::header::HeaderValue;
use serde_json::{Value, json};

use super::classifier::*;
use super::*;
use crate::auth::classifier_key::ClassifierApiKey;
use crate::error::ErrorClass;

fn request() -> EvaluationRequest {
    fixture_request()
}

fn response() -> Vec<u8> {
    include_bytes!("fixtures/response.json").to_vec()
}

#[test]
fn split_mail_evidence_is_optional_and_cannot_replace_a_split_answer() {
    use super::MailEvidence;

    let mut request = request();
    request.collect_mail_evidence = true;
    let mut result: Value = serde_json::from_slice(&response()).unwrap();
    let answers = result["answers"].as_object_mut().unwrap();
    let probabilities: serde_json::Map<_, _> = MailEvidence::ALL
        .iter()
        .map(|kind| {
            (
                kind.key().to_owned(),
                json!(if *kind == MailEvidence::Drill { 1 } else { 0 }),
            )
        })
        .collect();
    answers.insert(
        "rail_mail_evidence_v1".into(),
        json!({
            "type":"choice", "choice":"drill", "confidence":1.0, "probabilities":probabilities
        }),
    );
    let actual = validate_response(&serde_json::to_vec(&result).unwrap(), &request).unwrap();
    assert_eq!(actual.mail_evidence, Some(MailEvidence::Drill));
    assert_eq!(actual.answers.len(), request.questions.len());
    let split = request.questions.keys().next().unwrap();
    result["answers"].as_object_mut().unwrap().remove(split);
    assert!(validate_response(&serde_json::to_vec(&result).unwrap(), &request).is_err());
    let omitted = validate_response(&response(), &request).unwrap();
    assert_eq!(omitted.mail_evidence, None);
}

fn key() -> ClassifierApiKey {
    ClassifierApiKey::new("synthetic-only-key").unwrap()
}

fn invalid(value: Value) {
    let error = validate_response(&serde_json::to_vec(&value).unwrap(), &request()).unwrap_err();
    assert_eq!(error.kind, ClassifierErrorKind::InvalidResponse);
    assert_eq!(error.class(), ErrorClass::Permanent);
}

#[test]
fn split_j01_response_fixture_preserves_two_independent_probabilities() {
    let batch = validate_response(&response(), &request()).unwrap();
    assert_eq!(batch.answers.len(), 2);
    assert_eq!(
        batch.answers[&"10000000-0000-4000-8000-000000000001".parse().unwrap()],
        0.95
    );
    assert_eq!(
        batch.answers[&"10000000-0000-4000-8000-000000000002".parse().unwrap()],
        0.91
    );
    assert_eq!(
        batch.usage,
        Some(TokenUsage {
            input_tokens: 280,
            output_tokens: 20
        })
    );
}

#[test]
fn split_j02_rejects_missing_unknown_and_malformed_answers_atomically() {
    let good: Value = serde_json::from_slice(&response()).unwrap();
    let id = request().questions.keys().next().unwrap().clone();
    let mut missing = good.clone();
    missing["answers"].as_object_mut().unwrap().remove(&id);
    invalid(missing);
    let mut extra = good.clone();
    extra["answers"]["unknown"] = json!({"type":"noul","noul":0.9});
    invalid(extra);
    for probability in [
        json!(null),
        json!("0.9"),
        json!(true),
        json!(-0.1),
        json!(1.01),
        json!([]),
    ] {
        let mut value = good.clone();
        value["answers"][&id]["noul"] = probability;
        invalid(value);
    }
    for kind in [json!("choice"), json!(null), json!(7)] {
        let mut value = good.clone();
        value["answers"][&id]["type"] = kind;
        invalid(value);
    }
    let mut no_type = good.clone();
    no_type["answers"][&id]
        .as_object_mut()
        .unwrap()
        .remove("type");
    invalid(no_type);
    invalid(json!([]));
    invalid(json!(null));
}

#[test]
fn split_j02_rejects_duplicate_raw_json_keys_at_every_depth() {
    let text = String::from_utf8(response()).unwrap();
    let cases = [
        text.replacen("\"model\":", "\"model\":\"jev-1.14.0\",\"model\":", 1),
        text.replacen("\"answers\": {", "\"answers\": {}, \"answers\": {", 1),
        text.replacen("\"noul\": 0.95", "\"noul\": 0.95, \"noul\": 0.1", 1),
        text.replacen("\"input_tokens\": 280", "\"input_tokens\": 280, \"input_tokens\": 1", 1),
        text.replacen("\"split_10000000000040008000000000000001\":", "\"split_10000000000040008000000000000001\":{\"type\":\"noul\",\"noul\":0.2},\"split_10000000000040008000000000000001\":", 1),
    ];
    for raw in cases {
        assert_eq!(
            validate_response(raw.as_bytes(), &request())
                .unwrap_err()
                .kind,
            ClassifierErrorKind::InvalidResponse
        );
    }
    for raw in [
        text.replace("0.95", "1e999"),
        text.replace("0.95", "NaN"),
        text + " {}",
    ] {
        assert!(validate_response(raw.as_bytes(), &request()).is_err());
    }
}

#[test]
fn split_j02_validates_optional_usage_without_using_it_for_routing() {
    let good: Value = serde_json::from_slice(&response()).unwrap();
    let mut absent = good.clone();
    absent.as_object_mut().unwrap().remove("usage");
    absent["future_metadata"] = json!({"a":1});
    let batch = validate_response(&serde_json::to_vec(&absent).unwrap(), &request()).unwrap();
    assert_eq!(batch.usage, None);
    assert_eq!(batch.answers.len(), 2);
    for usage in [
        json!(null),
        json!({}),
        json!({"input_tokens":-1,"output_tokens":1}),
        json!({"input_tokens":1.5,"output_tokens":1}),
        json!({"input_tokens":"1","output_tokens":1}),
    ] {
        let mut value = good.clone();
        value["usage"] = usage;
        invalid(value);
    }
}

#[test]
fn split_j07_response_accepts_resolved_model_names_and_rejects_malformed_metadata() {
    let mut value: Value = serde_json::from_slice(&response()).unwrap();
    for name in ["jev-latest", "resolved-release"] {
        value["model"] = json!(name);
        assert!(validate_response(&serde_json::to_vec(&value).unwrap(), &request()).is_ok());
    }
    for malformed in [json!(null), json!(23), json!("  ")] {
        value["model"] = malformed;
        invalid(value.clone());
    }
    value.as_object_mut().unwrap().remove("model");
    invalid(value);
}

#[test]
fn split_j02_probability_boundaries_are_preserved_without_rounding() {
    for probability in [0.0, 0.2999, 0.3, 0.5, 0.7, 0.7001, 1.0] {
        let mut value: Value = serde_json::from_slice(&response()).unwrap();
        for answer in value["answers"].as_object_mut().unwrap().values_mut() {
            answer["noul"] = json!(probability);
        }
        let batch = validate_response(&serde_json::to_vec(&value).unwrap(), &request()).unwrap();
        assert!(batch.answers.values().all(|value| *value == probability));
    }
}

struct Chunks {
    bytes: VecDeque<Vec<u8>>,
    reads: Arc<AtomicUsize>,
    pending: bool,
}

#[async_trait]
impl ClassifierBody for Chunks {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, ClassifierError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.pending {
            std::future::pending::<()>().await;
        }
        Ok(self.bytes.pop_front())
    }
}

struct Scripted {
    sends: Arc<AtomicUsize>,
    reads: Arc<AtomicUsize>,
    status: u16,
    bytes: Vec<Vec<u8>>,
    pending: bool,
    failure: Option<ClassifierErrorKind>,
}

impl Scripted {
    fn new(status: u16, bytes: Vec<Vec<u8>>) -> Self {
        Self {
            sends: Arc::new(AtomicUsize::new(0)),
            reads: Arc::new(AtomicUsize::new(0)),
            status,
            bytes,
            pending: false,
            failure: None,
        }
    }
}

#[async_trait]
impl ClassifierTransport for Scripted {
    async fn post(
        &self,
        body: Vec<u8>,
        authorization: HeaderValue,
    ) -> Result<ClassifierResponse, ClassifierError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        assert!(authorization.is_sensitive());
        assert!(body.len() <= 60 * 1024);
        if let Some(kind) = self.failure {
            return Err(ClassifierError::new(kind));
        }
        Ok(ClassifierResponse {
            status: self.status,
            retry_after: Some(Duration::from_secs(10)),
            body: Box::new(Chunks {
                bytes: self.bytes.clone().into(),
                reads: self.reads.clone(),
                pending: self.pending,
            }),
        })
    }
}

#[tokio::test]
async fn split_j01_streamed_response_reassembles_utf8_and_json_boundaries() {
    let bytes = response();
    let transport = Scripted::new(200, bytes.chunks(7).map(<[u8]>::to_vec).collect());
    let sends = transport.sends.clone();
    let batch = ClassifierClient::new(transport)
        .evaluate(&request(), &key())
        .await
        .unwrap();
    assert_eq!(batch.answers.len(), 2);
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn split_j04_bounded_stream_aborts_before_reading_remaining_chunks() {
    let transport = Scripted::new(200, vec![vec![b' '; 64 * 1024], vec![b' '; 1], response()]);
    let reads = transport.reads.clone();
    let sends = transport.sends.clone();
    let error = ClassifierClient::new(transport)
        .evaluate(&request(), &key())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ClassifierErrorKind::InvalidResponse);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn split_j04_invalid_or_oversized_requests_never_reach_transport() {
    let transport = Scripted::new(200, vec![response()]);
    let sends = transport.sends.clone();
    let client = ClassifierClient::new(transport);
    let mut oversized = request();
    oversized.state = json!({"large":"x".repeat(60 * 1024)});
    assert!(client.evaluate(&oversized, &key()).await.is_err());
    let mut empty = request();
    empty.questions.clear();
    assert!(client.evaluate(&empty, &key()).await.is_err());
    let mut unknown = request();
    unknown.questions.insert(
        "unknown".into(),
        unknown.questions.values().next().unwrap().clone(),
    );
    assert!(client.evaluate(&unknown, &key()).await.is_err());
    let mut expanded = request();
    let question = expanded.questions.values().next().unwrap().clone();
    expanded.questions = (1..=21)
        .map(|id| {
            (
                SplitId::from_uuid(uuid::Uuid::from_u128(id)).question_id(),
                question.clone(),
            )
        })
        .collect();
    assert!(client.evaluate(&expanded, &key()).await.is_err());
    expanded.questions.pop_last();
    for question in expanded.questions.values_mut() {
        question.instructions.criterion = "\u{0001}".repeat(2000);
    }
    assert_eq!(expanded.questions.len(), 20);
    assert!(serde_json::to_vec(&expanded.state).unwrap().len() < 24 * 1024);
    assert!(serde_json::to_vec(&expanded).unwrap().len() > 60 * 1024);
    assert!(client.evaluate(&expanded, &key()).await.is_err());
    assert_eq!(sends.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn split_j07_status_classification_is_one_attempt_and_discards_error_bodies() {
    for (status, kind, transient) in [
        (401, ClassifierErrorKind::AuthFailed, false),
        (403, ClassifierErrorKind::AuthFailed, false),
        (408, ClassifierErrorKind::Timeout, true),
        (429, ClassifierErrorKind::RateLimited, true),
        (500, ClassifierErrorKind::Unavailable, true),
        (502, ClassifierErrorKind::Unavailable, true),
        (503, ClassifierErrorKind::Unavailable, true),
        (504, ClassifierErrorKind::Unavailable, true),
        (529, ClassifierErrorKind::Unavailable, true),
        (400, ClassifierErrorKind::Rejected, false),
        (404, ClassifierErrorKind::Rejected, false),
        (413, ClassifierErrorKind::Rejected, false),
        (422, ClassifierErrorKind::Rejected, false),
        (501, ClassifierErrorKind::Rejected, false),
        (302, ClassifierErrorKind::Rejected, false),
    ] {
        let transport = Scripted::new(status, vec![b"PRIVATE_SERVER_BODY".to_vec()]);
        let sends = transport.sends.clone();
        let reads = transport.reads.clone();
        let error = ClassifierClient::new(transport)
            .evaluate(&request(), &key())
            .await
            .unwrap_err();
        assert_eq!(error.kind, kind, "status {status}");
        assert_eq!(error.class() == ErrorClass::Transient, transient);
        assert_eq!(sends.load(Ordering::SeqCst), 1);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert!(!format!("{error} {error:?}").contains("PRIVATE_SERVER_BODY"));
        if transient {
            assert_eq!(error.retry_after, Some(Duration::from_secs(10)));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn split_j07_total_timeout_includes_body_read_without_inner_retry() {
    let mut transport = Scripted::new(200, vec![response()]);
    transport.pending = true;
    let sends = transport.sends.clone();
    let start = tokio::time::Instant::now();
    let error = ClassifierClient::new(transport)
        .evaluate(&request(), &key())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ClassifierErrorKind::Timeout);
    assert_eq!(start.elapsed(), Duration::from_secs(30));
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn split_j07_transport_failure_is_retryable_without_retrying_in_adapter() {
    let mut transport = Scripted::new(200, vec![]);
    transport.failure = Some(ClassifierErrorKind::Transport);
    let sends = transport.sends.clone();
    let error = ClassifierClient::new(transport)
        .evaluate(&request(), &key())
        .await
        .unwrap_err();
    assert_eq!(error.class(), ErrorClass::Transient);
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

#[test]
fn split_j07_retry_after_parses_delta_date_and_clamps_to_one_day() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(retry_after("12", now), Some(Duration::from_secs(12)));
    assert_eq!(
        retry_after("9999999999999999999999999", now),
        Some(Duration::from_secs(86400))
    );
    assert_eq!(
        retry_after("Tue, 14 Nov 2023 22:14:20 GMT", now),
        Some(Duration::from_secs(60))
    );
    for invalid in ["-1", "1.5", "tomorrow", ""] {
        assert_eq!(retry_after(invalid, now), None);
    }
}

#[test]
fn split_j06_malformed_secret_like_response_is_redacted() {
    let error = validate_response(b"PRIVATE_API_RESPONSE_MARKER", &request()).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("PRIVATE_API_RESPONSE_MARKER"));
    assert!(!format!("{:?}", request()).contains("billing@example.test"));
}
