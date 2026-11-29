//! Deterministic, bounded plain-text evidence and versioned semantic hashes.

use std::collections::{BTreeMap, BTreeSet};

use mail_parser::{DateTime, MessageParser};
use serde_json::{Value, json};

#[path = "question_template.rs"]
mod question_template;

pub use question_template::{
    ACTIVE_QUESTION_TEMPLATE, BASELINE_QUESTION_TEMPLATE, QuestionTemplate,
};

use super::{
    CanonicalInput, DefinitionHash, EvaluationRequest, InputCompleteness, InputHash, NoulQuestion,
    PartialReason, QuestionHash, RawConversation, RawMessage, SplitDefinition, normalize_sender,
};

pub const MAX_STATE_BYTES: usize = 24 * 1024;
pub const MAX_REQUEST_BYTES: usize = 60 * 1024;
const MAX_MESSAGES: usize = 24;
pub(crate) const MAX_BODY_BYTES: usize = 2048;
const MAX_HEADER_BYTES: usize = 512;
const MAX_RECIPIENTS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InputError {
    #[error("no usable conversation evidence")]
    InputLimited,
    #[error("invalid conversation input")]
    InvalidInput,
    #[error("invalid split evaluation definition")]
    InvalidDefinition,
    #[error("split evaluation request exceeds its byte limit")]
    RequestTooLarge,
}

impl InputError {
    #[must_use]
    pub const fn class(self) -> crate::error::ErrorClass {
        crate::error::ErrorClass::Permanent
    }
}

/// Canonicalize recursively sorted keys, original array order and compact UTF-8 JSON.
/// `Value` can represent only finite JSON numbers. Definition floats are checked before
/// conversion to `Value`, because serde otherwise turns a nonfinite float into null.
pub fn canonical_json(value: &Value) -> Result<Vec<u8>, InputError> {
    Ok(canonical_bytes(value))
}

enum Part<'a> {
    Value(&'a Value),
    String(&'a str),
    Byte(u8),
}

fn canonical_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut pending = vec![Part::Value(value)];
    while let Some(part) = pending.pop() {
        match part {
            Part::Byte(byte) => bytes.push(byte),
            Part::String(text) => encode_string(text, &mut bytes),
            Part::Value(Value::Null) => bytes.extend_from_slice(b"null"),
            Part::Value(Value::Bool(value)) => {
                bytes.extend_from_slice(if *value { b"true" } else { b"false" })
            }
            Part::Value(Value::Number(number)) => {
                bytes.extend_from_slice(number.to_string().as_bytes())
            }
            Part::Value(Value::String(text)) => encode_string(text, &mut bytes),
            Part::Value(Value::Array(values)) => {
                bytes.push(b'[');
                pending.push(Part::Byte(b']'));
                for (index, value) in values.iter().enumerate().rev() {
                    pending.push(Part::Value(value));
                    if index > 0 {
                        pending.push(Part::Byte(b','));
                    }
                }
            }
            Part::Value(Value::Object(values)) => {
                bytes.push(b'{');
                pending.push(Part::Byte(b'}'));
                let sorted: BTreeMap<_, _> = values.iter().collect();
                for (index, (key, value)) in sorted.iter().enumerate().rev() {
                    pending.push(Part::Value(value));
                    pending.push(Part::Byte(b':'));
                    pending.push(Part::String(key));
                    if index > 0 {
                        pending.push(Part::Byte(b','));
                    }
                }
            }
        }
    }
    bytes
}

fn encode_string(text: &str, bytes: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes.push(b'"');
    for character in text.chars() {
        match character {
            '"' => bytes.extend_from_slice(b"\\\""),
            '\\' => bytes.extend_from_slice(b"\\\\"),
            '\n' => bytes.extend_from_slice(b"\\n"),
            '\r' => bytes.extend_from_slice(b"\\r"),
            '\t' => bytes.extend_from_slice(b"\\t"),
            '\u{0008}' => bytes.extend_from_slice(b"\\b"),
            '\u{000c}' => bytes.extend_from_slice(b"\\f"),
            control if control <= '\u{001f}' => {
                let value = control as usize;
                bytes.extend_from_slice(&[
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[value >> 4],
                    HEX[value & 15],
                ]);
            }
            other => {
                bytes.extend_from_slice(other.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }
    bytes.push(b'"');
}

#[must_use]
pub fn compile_question(question: &str) -> NoulQuestion {
    ACTIVE_QUESTION_TEMPLATE.compile(question)
}

/// Preserve the v1 encoding of the saved criterion and model, so a wording-only
/// release can reuse existing probabilities, corrections and prepared work.
#[must_use]
pub fn question_hash(split: &SplitDefinition, model: &str) -> QuestionHash {
    let question = BASELINE_QUESTION_TEMPLATE.compile(&split.question);
    let envelope = json!({"question_compiler_version":1, "model":model,
        "instructions":question.instructions});
    QuestionHash::from_bytes(&canonical_bytes(&envelope))
}

pub fn definition_hash(split: &SplitDefinition, model: &str) -> Result<DefinitionHash, InputError> {
    if !split.lower.is_finite()
        || !split.upper.is_finite()
        || !(0.0..=1.0).contains(&split.lower)
        || !(0.0..=1.0).contains(&split.upper)
        || split.lower >= split.upper
    {
        return Err(InputError::InvalidDefinition);
    }
    Ok(DefinitionHash::from_bytes(&canonical_bytes(&json!({
        "question_hash":question_hash(split, model), "filter":split.filter,
        "lower":split.lower, "upper":split.upper, "enabled":split.enabled,
        "remove_from_unsorted":split.remove_from_unsorted,
    }))))
}

pub(crate) fn pinned_model(model: &str) -> bool {
    let Some(version) = model.strip_prefix("jev-") else {
        return false;
    };
    let parts: Vec<_> = version.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Pack the first sorted pending questions. The caller first removes manual, filtered-out
/// and cached decisions; the returned map identifies the batch, leaving its tail queued.
pub fn evaluation_request(
    input: &CanonicalInput,
    splits: &[SplitDefinition],
    model: &str,
) -> Result<EvaluationRequest, InputError> {
    evaluation_request_with_template(input, splits, model, &ACTIVE_QUESTION_TEMPLATE)
}

/// Pack the same wire request for a fixed study template without dispatching it.
pub fn evaluation_request_with_template(
    input: &CanonicalInput,
    splits: &[SplitDefinition],
    model: &str,
    template: &QuestionTemplate,
) -> Result<EvaluationRequest, InputError> {
    if !pinned_model(model)
        || splits.len() > 20
        || canonical_bytes(&input.state).len() > MAX_STATE_BYTES
    {
        return Err(InputError::InvalidDefinition);
    }
    let mut request = EvaluationRequest {
        collect_mail_evidence: false,
        model: model.into(),
        state: input.state.clone(),
        questions: BTreeMap::new(),
    };
    let mut ordered: Vec<_> = splits.iter().filter(|split| split.enabled).collect();
    ordered.sort_by_key(|split| split.id);
    let mut previous = None;
    for split in ordered {
        if previous == Some(split.id) || split.question.trim().len() > 2000 {
            return Err(InputError::InvalidDefinition);
        }
        previous = Some(split.id);
        if split.is_filter_only() {
            if !crate::config::splits::valid_local_filter(&split.filter) {
                return Err(InputError::InvalidDefinition);
            }
            continue;
        }
        let id = split.id.question_id();
        request
            .questions
            .insert(id.clone(), template.compile(&split.question));
        let value = serde_json::to_value(&request).map_err(|_| InputError::InvalidDefinition)?;
        if canonical_bytes(&value).len() > MAX_REQUEST_BYTES {
            request.questions.remove(&id);
            break;
        }
    }
    if request.questions.is_empty() {
        return Err(InputError::InputLimited);
    }
    Ok(request)
}

struct EvidenceMessage {
    remote_id: String,
    timestamp: i64,
    value: Value,
    reasons: BTreeSet<PartialReason>,
}

/// Compile one immutable repository snapshot. No clock, network, body fetch or display
/// truncation participates in this function, and local CAS identity is excluded from hashes.
pub fn canonical_input(raw: &RawConversation) -> Result<CanonicalInput, InputError> {
    let owner = normalize_sender(&raw.owner)
        .map_err(|_| InputError::InvalidInput)?
        .address;
    let account = normalize_sender(&raw.thread.account_address)
        .map_err(|_| InputError::InvalidInput)?
        .address;
    if owner != account {
        return Err(InputError::InvalidInput);
    }
    let mut reasons = BTreeSet::new();
    let mut selected = select_messages(raw, &owner, &mut reasons);
    if selected.is_empty() {
        return Err(InputError::InputLimited);
    }
    let (state, completeness) = fit_state(&owner, &mut selected, &mut reasons)?;
    let identities: Vec<_> = selected
        .iter()
        .map(|message| {
            json!({
                "remote_message_id":message.remote_id, "source_timestamp":message.timestamp,
            })
        })
        .collect();
    let envelope = json!({"input_schema_version":1, "account_address":account,
        "remote_thread_id":raw.thread.remote_thread_id, "messages":identities, "state":state});
    Ok(CanonicalInput {
        hash: InputHash::from_bytes(&canonical_bytes(&envelope)),
        state,
        completeness,
    })
}

fn select_messages(
    raw: &RawConversation,
    owner: &str,
    reasons: &mut BTreeSet<PartialReason>,
) -> Vec<EvidenceMessage> {
    let mut usable: Vec<_> = raw
        .messages
        .iter()
        .filter(|message| !message.is_draft)
        .filter_map(|message| match source_timestamp(message) {
            Some(timestamp) => Some((message, timestamp)),
            None => {
                reasons.insert(PartialReason::HeadersTruncated);
                None
            }
        })
        .collect();
    usable.sort_by_key(|(message, timestamp)| (*timestamp, message.local_id));
    let skip = usable.len().saturating_sub(MAX_MESSAGES);
    if skip > 0 {
        reasons.insert(PartialReason::OlderMessagesOmitted);
    }
    usable
        .into_iter()
        .skip(skip)
        .map(|(message, timestamp)| compile_message(message, timestamp, owner))
        .collect()
}

fn valid_timestamp(timestamp: i64) -> bool {
    (-62_135_596_800..=253_402_300_799).contains(&timestamp)
}

fn source_timestamp(message: &RawMessage) -> Option<i64> {
    message
        .date
        .filter(|timestamp| valid_timestamp(*timestamp))
        .or_else(|| {
            Some(message.internal_date.div_euclid(1000))
                .filter(|timestamp| valid_timestamp(*timestamp))
        })
}

fn compile_message(message: &RawMessage, timestamp: i64, owner: &str) -> EvidenceMessage {
    let mut reasons = BTreeSet::new();
    let sender = normalize_sender(&message.from_raw)
        .ok()
        .map(|sender| sender.address);
    if sender.is_none() || message.date.is_some_and(|date| !valid_timestamp(date)) {
        reasons.insert(PartialReason::HeadersTruncated);
    }
    let to = recipients(&message.to_raw, &mut reasons);
    let cc = recipients(&message.cc_raw, &mut reasons);
    let subject = bounded(
        &message.subject,
        MAX_HEADER_BYTES,
        PartialReason::HeadersTruncated,
        &mut reasons,
    );
    let snippet = bounded(
        message.snippet.as_deref().unwrap_or_default(),
        MAX_HEADER_BYTES,
        PartialReason::HeadersTruncated,
        &mut reasons,
    );
    let body = match (message.body_fetched, message.body_text.as_deref()) {
        (true, Some(body)) if body != crate::sync::UNREADABLE_BODY => {
            Some(compile_body(body, &mut reasons))
        }
        _ => {
            reasons.insert(PartialReason::BodyMissing);
            None
        }
    };
    let direction = if sender.as_deref() == Some(owner) {
        "sent"
    } else {
        "received"
    };
    EvidenceMessage {
        remote_id: message.remote_id.clone(),
        timestamp,
        reasons,
        value: json!({
            "direction":direction, "from":sender, "to":to, "cc":cc, "subject":subject,
            "sent_at":DateTime::from_timestamp(timestamp).to_rfc3339(), "snippet":snippet, "body_text":body,
        }),
    }
}

fn recipients(raw: &str, reasons: &mut BTreeSet<PartialReason>) -> Vec<String> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    if raw.len() > 64 * 1024 || raw.chars().any(char::is_control) {
        reasons.insert(PartialReason::HeadersTruncated);
        return Vec::new();
    }
    let header = format!("To: {raw}\r\n\r\n");
    let parsed = MessageParser::default().parse(header.as_bytes());
    let Some(addresses) = parsed.as_ref().and_then(|message| message.to()) else {
        reasons.insert(PartialReason::HeadersTruncated);
        return Vec::new();
    };
    let mut result = Vec::new();
    for (index, address) in addresses.iter().enumerate() {
        if index >= MAX_RECIPIENTS {
            reasons.insert(PartialReason::HeadersTruncated);
            break;
        }
        match address
            .address
            .as_deref()
            .and_then(|value| normalize_sender(value).ok())
        {
            Some(sender) => result.push(sender.address),
            None => {
                reasons.insert(PartialReason::HeadersTruncated);
            }
        }
    }
    if result.is_empty() {
        reasons.insert(PartialReason::HeadersTruncated);
    }
    result
}

fn prefix(text: &str, maximum: usize) -> &str {
    let mut end = maximum.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn suffix(text: &str, maximum: usize) -> &str {
    let mut start = text.len().saturating_sub(maximum);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn compile_body(body: &str, reasons: &mut BTreeSet<PartialReason>) -> String {
    use crate::provider::gmail::TRUNCATED_MARKER;

    if let Some(visible) = body.strip_suffix(TRUNCATED_MARKER) {
        reasons.insert(PartialReason::BodyTruncated);
        let mut excerpt = body_excerpt(visible, MAX_BODY_BYTES - TRUNCATED_MARKER.len());
        excerpt.push_str(TRUNCATED_MARKER);
        return excerpt;
    }
    if body.len() > MAX_BODY_BYTES {
        reasons.insert(PartialReason::BodyTruncated);
    }
    body_excerpt(body, MAX_BODY_BYTES)
}

// Only recognize a contiguous trailer of explicitly quoted lines. Leave forwards,
// attributions, inline replies and ordinary short messages as supplied by the cache.
fn before_quoted_trailer(window: &str) -> Option<&str> {
    let mut end = window.len();
    let mut quoted = false;
    for line in window.split_inclusive('\n').rev() {
        let content = line.trim();
        if content.starts_with('>') {
            quoted = true;
        } else if !content.is_empty() {
            break;
        }
        end -= line.len();
    }
    quoted.then(|| &window[..end])
}

fn body_excerpt(text: &str, maximum: usize) -> String {
    const GAP: &str = "\n[…]\n";
    if text.len() <= maximum {
        return text.to_owned();
    }
    if maximum < 2 * GAP.len() {
        return if maximum >= GAP.len() {
            GAP.into()
        } else {
            String::new()
        };
    }
    // Limit both probes even for a full RawMessage. The SQLite snapshot supplies the
    // same windows without materializing the middle of a multi-megabyte cached body.
    let head = prefix(text, MAX_BODY_BYTES);
    let tail = suffix(text, MAX_BODY_BYTES);
    let mut recent = tail;
    let mut trailing_gap = "";
    if let Some(authored) = before_quoted_trailer(tail) {
        let opening = before_quoted_trailer(head);
        // The first line of the tail may start mid-quote. If both windows show
        // the quote and no subsequent authored line, retain the reply above it.
        let fragment = authored.trim_end().lines().count() <= 1
            && !text[..text.len() - tail.len()].ends_with('\n');
        if let Some(opening) = opening.filter(|s| !s.trim().is_empty())
            && (authored.trim().is_empty() || fragment)
        {
            return format!("{}{GAP}", prefix(opening, maximum - GAP.len()));
        }
        if !authored.trim().is_empty() {
            recent = authored;
            trailing_gap = GAP;
            let end = text.len() - (tail.len() - recent.len());
            if end <= maximum - GAP.len() {
                return format!("{}{GAP}", &text[..end]);
            }
        }
    }
    let budget = maximum - GAP.len() - trailing_gap.len();
    let ending = suffix(recent, budget / 2);
    let opening = prefix(head, budget - ending.len());
    format!("{opening}{GAP}{ending}{trailing_gap}")
}

fn bounded(
    text: &str,
    maximum: usize,
    reason: PartialReason,
    reasons: &mut BTreeSet<PartialReason>,
) -> String {
    if text.len() > maximum {
        reasons.insert(reason);
    }
    prefix(text, maximum).into()
}

fn state_value(
    owner: &str,
    messages: &[EvidenceMessage],
    global: &BTreeSet<PartialReason>,
) -> (Value, InputCompleteness) {
    let mut reasons = global.clone();
    for message in messages {
        reasons.extend(&message.reasons);
    }
    let completeness = InputCompleteness::partial(reasons);
    let messages: Vec<_> = messages
        .iter()
        .enumerate()
        .map(|(position, message)| {
            let mut value = message.value.clone();
            value["position"] = json!(position);
            value
        })
        .collect();
    (
        json!({"schema_version":1, "account_owner":owner, "completeness":completeness,
        "messages":messages}),
        completeness,
    )
}

fn fit_state(
    owner: &str,
    messages: &mut Vec<EvidenceMessage>,
    reasons: &mut BTreeSet<PartialReason>,
) -> Result<(Value, InputCompleteness), InputError> {
    loop {
        let (state, completeness) = state_value(owner, messages, reasons);
        let length = canonical_bytes(&state).len();
        if length <= MAX_STATE_BYTES {
            return Ok((state, completeness));
        }
        reasons.insert(PartialReason::StateLimited);
        if messages.len() > 1 {
            messages.remove(0);
            reasons.insert(PartialReason::OlderMessagesOmitted);
        } else if let Some(newest) = messages.first_mut() {
            if !shrink_message(newest, length - MAX_STATE_BYTES) {
                return Err(InputError::InputLimited);
            }
        } else {
            return Err(InputError::InputLimited);
        }
    }
}

fn shrink_message(message: &mut EvidenceMessage, excess: usize) -> bool {
    for field in ["body_text", "snippet", "subject"] {
        let Some(text) = message.value[field]
            .as_str()
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        let maximum = text.len().saturating_sub(excess.max(1));
        let shorter = if field == "body_text" {
            body_excerpt(text, maximum)
        } else {
            prefix(text, maximum).to_owned()
        };
        message.value[field] = Value::String(shorter);
        message.reasons.insert(if field == "body_text" {
            PartialReason::BodyTruncated
        } else {
            PartialReason::HeadersTruncated
        });
        return true;
    }
    false
}
