//! One-attempt TypeSafe transport and strict, whole-batch Noul validation.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use reqwest::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, HeaderValue, RETRY_AFTER,
};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value, json};

use super::input::{MAX_REQUEST_BYTES, MAX_STATE_BYTES, canonical_json};
use super::mail_evidence;
use super::{EvaluationRequest, SplitId, TokenUsage, ValidatedBatch};
use crate::auth::jev_key::JevApiKey;
use crate::error::ErrorClass;

pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
pub(super) const MODEL: &str = "jev-latest";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JevErrorKind {
    InvalidRequest,
    InvalidResponse,
    AuthFailed,
    RateLimited,
    Unavailable,
    Rejected,
    Transport,
    Timeout,
}

/// Only typed failure and bounded scheduling metadata escape the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JevError {
    pub kind: JevErrorKind,
    pub retry_after: Option<Duration>,
}

impl JevError {
    #[must_use]
    pub const fn new(kind: JevErrorKind) -> Self {
        Self {
            kind,
            retry_after: None,
        }
    }

    #[must_use]
    pub const fn class(self) -> ErrorClass {
        match self.kind {
            JevErrorKind::RateLimited
            | JevErrorKind::Unavailable
            | JevErrorKind::Transport
            | JevErrorKind::Timeout => ErrorClass::Transient,
            JevErrorKind::InvalidRequest
            | JevErrorKind::InvalidResponse
            | JevErrorKind::AuthFailed
            | JevErrorKind::Rejected => ErrorClass::Permanent,
        }
    }
}

impl fmt::Display for JevError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.kind {
            JevErrorKind::InvalidRequest => "invalid Jev evaluation request",
            JevErrorKind::InvalidResponse => "invalid Jev evaluation response",
            JevErrorKind::AuthFailed => "Jev authentication failed",
            JevErrorKind::RateLimited => "Jev request rate limited",
            JevErrorKind::Unavailable => "Jev service unavailable",
            JevErrorKind::Rejected => "Jev rejected the request",
            JevErrorKind::Transport => "Jev connection failed",
            JevErrorKind::Timeout => "Jev request timed out",
        })
    }
}

impl std::error::Error for JevError {}

/// Chunks are decoded application bytes. Implementations must not collect a full body.
#[async_trait]
pub trait JevBody: Send {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, JevError>;
}

pub struct JevResponse {
    pub status: u16,
    pub retry_after: Option<Duration>,
    pub body: Box<dyn JevBody>,
}

impl fmt::Debug for JevResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JevResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

#[async_trait]
pub trait JevTransport: Send + Sync {
    /// Exactly one transport attempt. No backoff, retry loop or credential refresh.
    async fn post(
        &self,
        body: Vec<u8>,
        authorization: HeaderValue,
    ) -> Result<JevResponse, JevError>;
}

pub struct JevClient<T> {
    transport: T,
}

impl<T: JevTransport> JevClient<T> {
    #[must_use]
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    pub async fn evaluate(
        &self,
        request: &EvaluationRequest,
        key: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError> {
        let (body, asked_evidence) = request_bytes(request)?;
        let attempt = async {
            let mut response = self
                .transport
                .post(body, key.authorization_header())
                .await?;
            if let Some(kind) = status_error(response.status) {
                return Err(JevError {
                    kind,
                    retry_after: response
                        .retry_after
                        .map(|delay| delay.min(Duration::from_secs(86400))),
                });
            }
            let bytes = read_response(response.body.as_mut()).await?;
            decode_response(&bytes, request, asked_evidence)
        };
        match tokio::time::timeout(REQUEST_TIMEOUT, attempt).await {
            Ok(result) => result,
            Err(_) => Err(JevError::new(JevErrorKind::Timeout)),
        }
    }
}

fn status_error(status: u16) -> Option<JevErrorKind> {
    match status {
        200..=299 => None,
        401 | 403 => Some(JevErrorKind::AuthFailed),
        408 => Some(JevErrorKind::Timeout),
        429 => Some(JevErrorKind::RateLimited),
        500 | 502 | 503 | 504 | 529 => Some(JevErrorKind::Unavailable),
        _ => Some(JevErrorKind::Rejected),
    }
}

async fn read_response(body: &mut dyn JevBody) -> Result<Vec<u8>, JevError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = body.chunk().await? {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
            return invalid_response();
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Base provider request, before opportunistically adding the mail-evidence question.
pub(crate) fn evaluation_payload(request: &EvaluationRequest) -> Value {
    let questions: Map<String, Value> = request
        .questions
        .iter()
        .map(|(id, question)| {
            (
                id.clone(),
                json!({"type": "noul", "instructions": question.instructions}),
            )
        })
        .collect();
    json!({"model": MODEL, "state": request.state, "questions": questions})
}

fn request_bytes(request: &EvaluationRequest) -> Result<(Vec<u8>, bool), JevError> {
    if request.questions.is_empty() || request.questions.len() > 20 || !request.state.is_object() {
        return Err(JevError::new(JevErrorKind::InvalidRequest));
    }
    for id in request.questions.keys() {
        requested_split(id)?;
    }
    let state =
        canonical_json(&request.state).map_err(|_| JevError::new(JevErrorKind::InvalidRequest))?;
    if state.len() > MAX_STATE_BYTES {
        return Err(JevError::new(JevErrorKind::InvalidRequest));
    }
    let mut value = evaluation_payload(request);
    if request.collect_mail_evidence && request.questions.len() < 20 {
        let questions = value["questions"]
            .as_object_mut()
            .ok_or(JevError::new(JevErrorKind::InvalidRequest))?;
        questions.insert(
            mail_evidence::QUESTION_ID.to_owned(),
            mail_evidence::question(),
        );
        let augmented =
            canonical_json(&value).map_err(|_| JevError::new(JevErrorKind::InvalidRequest))?;
        if augmented.len() <= MAX_REQUEST_BYTES {
            return Ok((augmented, true));
        }
        value["questions"]
            .as_object_mut()
            .ok_or(JevError::new(JevErrorKind::InvalidRequest))?
            .remove(mail_evidence::QUESTION_ID);
    }
    let bytes = canonical_json(&value).map_err(|_| JevError::new(JevErrorKind::InvalidRequest))?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(JevError::new(JevErrorKind::InvalidRequest));
    }
    Ok((bytes, false))
}

fn requested_split(id: &str) -> Result<SplitId, JevError> {
    let split = id
        .strip_prefix("split_")
        .and_then(|suffix| suffix.parse::<SplitId>().ok())
        .filter(|split| split.question_id() == id);
    split.ok_or(JevError::new(JevErrorKind::InvalidRequest))
}

fn invalid_response<T>() -> Result<T, JevError> {
    Err(JevError::new(JevErrorKind::InvalidResponse))
}

/// Reject duplicates at the raw JSON boundary, before a map can overwrite them.
pub fn validate_response(
    bytes: &[u8],
    request: &EvaluationRequest,
) -> Result<ValidatedBatch, JevError> {
    let (_, asked_evidence) = request_bytes(request)?;
    decode_response(bytes, request, asked_evidence)
}

fn decode_response(
    bytes: &[u8],
    request: &EvaluationRequest,
    asked_evidence: bool,
) -> Result<ValidatedBatch, JevError> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return invalid_response();
    }
    let StrictJson(value) = serde_json::from_slice::<StrictJson>(bytes)
        .map_err(|_| JevError::new(JevErrorKind::InvalidResponse))?;
    let object = value
        .as_object()
        .ok_or(JevError::new(JevErrorKind::InvalidResponse))?;
    // The provider returns the resolved name, which can differ from the requested alias.
    if object
        .get("model")
        .and_then(Value::as_str)
        .is_none_or(|name| name.trim().is_empty())
    {
        return invalid_response();
    }
    let raw_answers = object
        .get("answers")
        .and_then(Value::as_object)
        .ok_or(JevError::new(JevErrorKind::InvalidResponse))?;
    let optional = asked_evidence && raw_answers.contains_key(mail_evidence::QUESTION_ID);
    if raw_answers.len() != request.questions.len() + usize::from(optional) {
        return invalid_response();
    }
    let mut answers = BTreeMap::new();
    let mut evidence = None;
    for (id, answer) in raw_answers {
        if optional && id == mail_evidence::QUESTION_ID {
            evidence = mail_evidence::answer(answer);
            continue;
        }
        if !request.questions.contains_key(id) {
            return invalid_response();
        }
        answers.insert(requested_split(id)?, probability(answer)?);
    }
    let usage = object
        .get("usage")
        .map(|value| serde_json::from_value::<TokenUsage>(value.clone()))
        .transpose()
        .map_err(|_| JevError::new(JevErrorKind::InvalidResponse))?;
    Ok(ValidatedBatch {
        mail_evidence: evidence,
        answers,
        usage,
    })
}

fn probability(answer: &Value) -> Result<f64, JevError> {
    let Some(object) = answer.as_object() else {
        return invalid_response();
    };
    if object.len() != 2 || object.get("type").and_then(Value::as_str) != Some("noul") {
        return invalid_response();
    }
    let value = object
        .get("noul")
        .and_then(Value::as_f64)
        .filter(|probability| probability.is_finite() && (0.0..=1.0).contains(probability));
    value.ok_or(JevError::new(JevErrorKind::InvalidResponse))
}

struct StrictJson(Value);

impl<'de> Deserialize<'de> for StrictJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueJson).map(Self)
    }
}

struct UniqueJson;

impl<'de> Visitor<'de> for UniqueJson {
    type Value = Value;
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON with unique object keys")
    }
    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }
    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }
    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("nonfinite JSON number"))
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.into()))
    }
    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut sequence: S) -> Result<Value, S::Error> {
        let mut values = Vec::new();
        while let Some(StrictJson(value)) = sequence.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }
    fn visit_map<M: MapAccess<'de>>(self, mut object: M) -> Result<Value, M::Error> {
        let mut values = Map::new();
        while let Some(key) = object.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(de::Error::custom("duplicate JSON key"));
            }
            let StrictJson(value) = object.next_value()?;
            values.insert(key, value);
        }
        Ok(Value::Object(values))
    }
}

/// Fixed-origin production transport. Only test transports may choose a destination.
pub struct ReqwestTransport {
    client: reqwest::Client,
    #[cfg(all(debug_assertions, feature = "test-gates"))]
    fixture_endpoint: Option<reqwest::Url>,
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, JevError> {
        let client = transport_builder()
            .build()
            .map_err(|_| JevError::new(JevErrorKind::InvalidRequest))?;
        Ok(Self {
            client,
            #[cfg(all(debug_assertions, feature = "test-gates"))]
            fixture_endpoint: None,
        })
    }

    /// Select a numeric loopback HTTP fixture in an explicitly enabled debug build.
    ///
    /// # Errors
    /// Returns a static invalid-request error for an invalid base or client setup.
    #[cfg(all(debug_assertions, feature = "test-gates"))]
    pub fn for_loopback_fixture(base: &str) -> Result<Self, JevError> {
        let endpoint = fixture_endpoint(base, "/v1/systemone")?;
        let client = transport_builder()
            .https_only(false)
            .build()
            .map_err(|_| JevError::new(JevErrorKind::InvalidRequest))?;
        Ok(Self {
            client,
            fixture_endpoint: Some(endpoint),
        })
    }

    fn request(&self, body: Vec<u8>, mut authorization: HeaderValue) -> reqwest::RequestBuilder {
        authorization.set_sensitive(true);
        let endpoint = ENDPOINT;
        #[cfg(all(debug_assertions, feature = "test-gates"))]
        let endpoint = self
            .fixture_endpoint
            .as_ref()
            .map_or(endpoint, reqwest::Url::as_str);
        self.client
            .post(endpoint)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .header(AUTHORIZATION, authorization)
            .timeout(REQUEST_TIMEOUT)
            .body(body)
    }
}

fn transport_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(REQUEST_TIMEOUT)
}

/// Validate the literal authority before URL normalization can hide userinfo or dot paths.
#[cfg(all(debug_assertions, feature = "test-gates"))]
pub(crate) fn fixture_endpoint(base: &str, path: &str) -> Result<reqwest::Url, JevError> {
    let invalid = || JevError::new(JevErrorKind::InvalidRequest);
    let rest = base.strip_prefix("http://").ok_or_else(invalid)?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || authority.contains(['/', '\\', '@', '?', '#'])
    {
        return Err(invalid());
    }
    let literal = if let Some(ipv6) = authority.strip_prefix('[') {
        ipv6.split_once(']').map(|(host, _)| host)
    } else {
        Some(
            authority
                .split_once(':')
                .map_or(authority, |(host, _)| host),
        )
    };
    let ip = literal.and_then(|host| host.parse::<std::net::IpAddr>().ok());
    if !ip.is_some_and(|ip| ip.is_loopback()) {
        return Err(invalid());
    }
    let mut endpoint = reqwest::Url::parse(base).map_err(|_| invalid())?;
    if endpoint.path() != "/"
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(invalid());
    }
    endpoint.set_path(path);
    Ok(endpoint)
}

#[async_trait]
impl JevTransport for ReqwestTransport {
    async fn post(
        &self,
        body: Vec<u8>,
        authorization: HeaderValue,
    ) -> Result<JevResponse, JevError> {
        if body.len() > MAX_REQUEST_BYTES {
            return Err(JevError::new(JevErrorKind::InvalidRequest));
        }
        let response = self
            .request(body, authorization)
            .send()
            .await
            .map_err(transport_error)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| retry_after(value, SystemTime::now()));
        // Error bodies are never consumed, including compressed or oversized ones.
        if status_error(status).is_none() {
            validate_encoding(&response)?;
        }
        Ok(JevResponse {
            status,
            retry_after,
            body: Box::new(ReqwestBody(response)),
        })
    }
}

fn validate_encoding(response: &reqwest::Response) -> Result<(), JevError> {
    for value in response.headers().get_all(CONTENT_ENCODING) {
        if !value
            .to_str()
            .is_ok_and(|encoding| encoding.trim().eq_ignore_ascii_case("identity"))
        {
            return invalid_response();
        }
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return invalid_response();
    }
    Ok(())
}

struct ReqwestBody(reqwest::Response);

#[async_trait]
impl JevBody for ReqwestBody {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, JevError> {
        match self.0.chunk().await.map_err(transport_error)? {
            Some(chunk) if chunk.len() > MAX_RESPONSE_BYTES => invalid_response(),
            Some(chunk) => Ok(Some(chunk.to_vec())),
            None => Ok(None),
        }
    }
}

fn transport_error(error: reqwest::Error) -> JevError {
    JevError::new(if error.is_timeout() {
        JevErrorKind::Timeout
    } else {
        JevErrorKind::Transport
    })
}

/// Sanitized scheduling metadata only. The service takes max(backoff, Retry-After).
#[must_use]
pub fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    crate::provider::http::parse_retry_after(value, now)
        .map(|delay| delay.min(Duration::from_secs(86400)))
}

#[cfg(test)]
pub(crate) use transport_tests::fixture_request;

#[cfg(test)]
#[path = "jev_transport_tests.rs"]
mod transport_tests;
