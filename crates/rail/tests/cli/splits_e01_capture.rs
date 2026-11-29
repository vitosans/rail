//! Synthetic PTY evidence, buffered until successful restoration and privacy checks.
//! Checkpoints are observed byte prefixes, not a render-completion or latency signal.
//! Resize bounds are observations around stty; bytes in that interval are ambiguous.

use std::cell::{Cell as Counter, RefCell};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::observer::{Fault, Frame, PaintScope, Parser};
use super::{MAX_OUTPUT, screen};

#[path = "splits_e01_terminal/session.rs"]
mod session;
pub(super) use session::{Session, WriteStep};

const MAX_ENCODED: usize = 20 * 1024 * 1024;
const MAX_RECORD: usize = 12 * 1024;
const MAX_EVENTS: usize = 256;
static NEXT_STREAM: Mutex<u64> = Mutex::new(1);

pub(super) struct Capture {
    pub id: String,
    events: RefCell<Vec<Value>>,
    sample_slots: Counter<usize>,
    protected_set: RefCell<Option<Vec<String>>>,
    model_receipts: RefCell<Vec<bool>>,
}

impl Capture {
    pub fn for_pty(argv: &[&str], release: bool) -> Self {
        let thread = std::thread::current();
        let binding = association(thread.name().unwrap_or(""), argv, release)
            .expect("known synthetic PTY owner and creation role");
        let capture = Self::new();
        capture.events.borrow_mut()[0]["association"] = binding;
        capture
    }

    pub fn new() -> Self {
        let next = {
            let mut counter = NEXT_STREAM
                .lock()
                .expect("terminal stream counter poisoned");
            let id = *counter;
            *counter = id
                .checked_add(1)
                .expect("terminal stream identity exhausted");
            id
        };
        Self {
            id: format!("{}-{next}", std::process::id()),
            events: RefCell::new(vec![json!({
                "kind":"start","offset":0,"cols":120,"rows":40,
                "initial":"fresh synthetic PTY; product enters alternate screen"
            })]),
            sample_slots: Counter::new(0),
            protected_set: RefCell::new(None),
            model_receipts: RefCell::new(Vec::new()),
        }
    }

    pub fn checkpoint(&self, end: usize, cols: usize, rows: usize, label: &str) {
        assert!(label.len() <= 128, "bounded synthetic checkpoint label");
        assert!((1..=512).contains(&cols) && (1..=256).contains(&rows));
        self.event(json!({"kind":"checkpoint","end":end,
            "cols":cols,"rows":rows,"label":label}));
    }

    pub fn resize(&self, before: usize, after: usize, cols: usize, rows: usize) {
        self.event(json!({"kind":"resize","before":before,"after":after,
            "cols":cols,"rows":rows,"boundary":"observation interval"}));
    }

    fn event(&self, event: Value) {
        let mut events = self.events.borrow_mut();
        assert!(
            events.len() + self.sample_slots.get() + 1 < MAX_EVENTS,
            "bounded capture metadata including final end"
        );
        events.push(event);
    }

    pub fn resize_epoch(&self) -> usize {
        self.events
            .borrow()
            .iter()
            .filter(|event| event["kind"] == "resize")
            .count()
    }

    pub fn observer_start(
        &self,
        origin: usize,
        cols: usize,
        rows: usize,
        secrets: &[String],
        scope: PaintScope,
    ) -> Result<(), Fault> {
        let mut events = self.events.borrow_mut();
        if self.sample_slots.get() != 0 || events.len() + 1 + 220 + 1 > MAX_EVENTS {
            return Err(Fault::Capacity);
        }
        if secrets.iter().any(String::is_empty)
            || secrets.iter().map(String::len).sum::<usize>() > MAX_OUTPUT
        {
            return Err(Fault::Privacy);
        }
        *self.protected_set.borrow_mut() = Some(secrets.to_vec());
        events.push(json!({"kind":"observer_start","origin":origin,"cols":cols,
            "rows":rows,"sample_limit":220,"deadline_ms":2000,
            "endpoint":scope.endpoint()}));
        self.sample_slots.set(220);
        Ok(())
    }

    pub fn sample(&self, sample: Value, parser: &Parser, secrets: &[String]) -> Result<(), Fault> {
        let slots = self.sample_slots.get();
        if slots == 0 || self.events.borrow().len() + 1 >= MAX_EVENTS {
            return Err(Fault::Capacity);
        }
        self.sample_slots.set(slots - 1);
        let valid = self.protected_set.borrow().as_deref() == Some(secrets)
            && sample["event_id"].as_u64() == Some((self.model_receipts.borrow().len() + 1) as u64)
            && sample["end"].as_u64() == Some(parser.offset() as u64)
            && sample["cols"].as_u64() == Some(parser.frame.cols as u64)
            && sample["rows"].as_u64() == Some(parser.frame.rows as u64)
            && parser.complete()
            && parser.frame.private(secrets).is_ok();
        self.model_receipts.borrow_mut().push(valid);
        self.events.borrow_mut().push(sample);
        if valid { Ok(()) } else { Err(Fault::Privacy) }
    }

    pub fn matched_latencies(&self) -> Vec<u64> {
        self.events
            .borrow()
            .iter()
            .filter(|e| e["kind"] == "sample")
            .map(|e| {
                assert_eq!(e["status"], "matched");
                e["matched_ns"]
                    .as_u64()
                    .unwrap()
                    .checked_sub(e["first_write_call_ns"].as_u64().unwrap())
                    .unwrap()
            })
            .collect()
    }

    pub fn records(&self, raw: &[u8], secrets: &[String]) -> Result<Vec<String>, &'static str> {
        if self.model_receipts.borrow().iter().any(|valid| !valid)
            || self
                .protected_set
                .borrow()
                .as_deref()
                .is_some_and(|bound| bound != secrets)
        {
            return Err("finite observer privacy receipt rejected");
        }
        check(raw, secrets)?;
        let events = self.events.borrow();
        for event in events
            .iter()
            .filter(|event| event["kind"] == "checkpoint" || event["kind"] == "sample")
        {
            let end = event["end"].as_u64().ok_or("checkpoint offset")? as usize;
            let cols = event["cols"].as_u64().ok_or("checkpoint columns")? as usize;
            let rows = event["rows"].as_u64().ok_or("checkpoint rows")? as usize;
            let prefix = raw.get(..end).ok_or("checkpoint outside stream")?;
            check_text(&screen(prefix, cols, rows), secrets)?;
        }
        let mut records = vec![self.record(events[0].clone())];
        for (offset, hex) in chunks(raw, 0)? {
            records.push(self.record(json!({"kind":"bytes","offset":offset,"hex":hex})));
        }
        // The start event is already the first record; retain every remaining event.
        records.extend(events[1..].iter().cloned().map(|event| self.record(event)));
        records.push(self.record(json!({"kind":"end","end":raw.len()})));
        if records.iter().any(|record| record.len() + 1 > MAX_RECORD)
            || records.iter().map(|record| record.len() + 1).sum::<usize>() > MAX_ENCODED
        {
            return Err("encoded capture exceeds budget");
        }
        Ok(records)
    }

    fn record(&self, event: Value) -> String {
        json!({"stream":self.id,"event":event}).to_string()
    }
}

fn association(owner: &str, argv: &[&str], release: bool) -> Result<Value, Fault> {
    if owner.len() > 180
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
        || !(owner.starts_with("splits::") || owner.starts_with("splits_endpoint_qualification::"))
        || !owner
            .rsplit("::")
            .next()
            .is_some_and(|name| name.starts_with("split_"))
    {
        return Err(Fault::Identity);
    }
    let role = match argv {
        ["/bin/sh", "-c", _, "qa-hash", _] => "fingerprint",
        [_, "daemon", "run"] => "context_qualification",
        ["/usr/bin/env", "RAIL_TEST_LINGER_SECS=120", _] => "lingering_scenario",
        ["/bin/sh", "-c", _] if owner.contains("::split_e01_terminal_cleanup_") => {
            "cleanup_fixture"
        }
        [_] if release => "release_feature_off",
        [_] => "scenario",
        _ => return Err(Fault::Identity),
    };
    Ok(json!({"test_owner":owner,"owner_source":"libtest_thread_name","creation_role":role}))
}

fn check_text(text: &str, secrets: &[String]) -> Result<(), &'static str> {
    if secrets
        .iter()
        .any(|secret| secret.is_empty() || text.contains(secret))
    {
        return Err("protected synthetic secret in capture");
    }
    Ok(())
}

pub(super) fn check(raw: &[u8], secrets: &[String]) -> Result<(), &'static str> {
    if raw.len() > MAX_OUTPUT {
        return Err("raw capture exceeds budget");
    }
    let text = String::from_utf8_lossy(raw);
    check_text(&text, secrets)?;
    check_text(&without_controls(&text), secrets)
}

// Check printed history as well as raw bytes: SGR/CSI/OSC cannot hide a canary.
// Captured screen states are checked separately; this is not a full VT emulator.
fn without_controls(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut printed = String::new();
    while let Some(character) = chars.next() {
        if character != '\x1b' {
            if !character.is_control() {
                printed.push(character);
            }
        } else if chars.next_if_eq(&'[').is_some() {
            for character in chars.by_ref() {
                if ('@'..='~').contains(&character) {
                    break;
                }
            }
        } else if chars.next_if_eq(&']').is_some() {
            while let Some(character) = chars.next() {
                if character == '\x07' || (character == '\x1b' && chars.next_if_eq(&'\\').is_some())
                {
                    break;
                }
            }
        } else {
            chars.next();
        }
    }
    printed
}

fn chunks(raw: &[u8], start: usize) -> Result<Vec<(usize, String)>, &'static str> {
    if raw.len() > MAX_OUTPUT || start > raw.len() {
        return Err("raw capture bounds");
    }
    Ok(raw[start..]
        .chunks(4096)
        .enumerate()
        .map(|(index, bytes)| {
            let hex = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            (start + index * 4096, hex)
        })
        .collect())
}

pub(super) fn ansi_chunks(raw: &[u8], secrets: &[String], start: usize) -> Vec<(usize, String)> {
    check(raw, secrets).expect("private synthetic capture");
    chunks(raw, start).expect("bounded synthetic capture")
}

#[test]
fn split_pty_capture_preserves_style_and_rejects_raw_secrets() {
    assert_eq!(
        chunks(b"\x1b[31mred\x1b[0m", 0).unwrap(),
        [(0, "1b5b33316d7265641b5b306d".into())]
    );
    let secrets = vec!["qa-capture-key-08".to_owned()];
    for raw in [
        b"qa-capture-key-08".as_slice(),
        b"qa-cap\x1b[31mture-key-08\x1b[2J",
    ] {
        let Err(error) = Capture::new().records(raw, &secrets) else {
            panic!("protected capture must be rejected");
        };
        assert!(!error.contains(&secrets[0]));
    }
    assert!(Capture::new().records(b"safe", &[String::new()]).is_err());
}

#[test]
fn split_pty_capture_bounds_and_orders_stream_chunks() {
    let mut raw: Vec<u8> = b"0123456789abc"
        .iter()
        .copied()
        .cycle()
        .take(4095)
        .collect();
    raw.extend_from_slice("é\x1b[31m請求\x1b[0m".as_bytes());
    let parts = chunks(&raw, 0).unwrap();
    assert_eq!(parts[0].1.len(), 8192);
    assert_eq!(parts[1].0, 4096);
    assert_eq!(decode(parts.iter().map(|(_, hex)| hex.as_str())), raw);
    let parts = chunks(&raw, 4096).unwrap();
    assert_eq!(
        decode(parts.iter().map(|(_, hex)| hex.as_str())),
        raw[4096..]
    );
    assert!(chunks(&raw, raw.len()).unwrap().is_empty());
    assert!(chunks(&raw, raw.len() + 1).is_err());
    assert!(chunks(&vec![0; MAX_OUTPUT + 1], 0).is_err());
}

#[test]
fn split_pty_capture_buffers_cross_capture_and_earlier_secrets() {
    let capture = Capture::new();
    let mut raw = vec![b'x'; 4090];
    raw.extend_from_slice(b"qa-cap");
    capture.checkpoint(raw.len(), 120, 40, "partial synthetic input");
    // checkpoint stores metadata only: no raw records exist until the terminal finishes.
    assert_eq!(capture.events.borrow().len(), 2);
    raw.extend_from_slice(b"ture-key-08");
    capture.checkpoint(raw.len(), 120, 40, "later prefix");
    assert!(
        capture
            .records(&raw, &["qa-capture-key-08".into()])
            .is_err()
    );
    let capture = Capture::new();
    capture.checkpoint(raw.len(), 120, 40, "after secret");
    assert!(
        capture
            .records(&raw, &["qa-capture-key-08".into()])
            .is_err()
    );
}

#[test]
fn split_pty_capture_checks_rendered_history_before_export() {
    let capture = Capture::new();
    let secret = "qa-capture-key-08".to_owned();
    let mut raw = b"qa-capXXXXXXXXXX\x1b[1;7Hture-key-08".to_vec();
    assert!(!String::from_utf8_lossy(&raw).contains(&secret));
    assert!(screen(&raw, 120, 40).contains(&secret));
    capture.checkpoint(raw.len(), 120, 40, "rendered canary");
    raw.extend_from_slice(b"\x1b[2J\x1b[Hsafe final frame");
    assert!(!screen(&raw, 120, 40).contains(&secret));
    let Err(error) = capture.records(&raw, std::slice::from_ref(&secret)) else {
        panic!("rendered secret must be rejected");
    };
    assert!(!error.contains(&secret));
}

#[test]
fn split_pty_capture_refuses_earlier_secret_and_encoded_overflow() {
    let raw = b"qa-capture-key-08 safe suffix";
    let secrets = vec!["qa-capture-key-08".to_owned()];
    let rejected = std::panic::catch_unwind(|| ansi_chunks(raw, &secrets, 17));
    assert!(rejected.is_err());
    let capture = Capture::new();
    capture.event(json!({"kind":"synthetic oversized event","text":"x".repeat(MAX_RECORD)}));
    let Err(error) = capture.records(b"safe", &[]) else {
        panic!("encoded capture must be rejected");
    };
    assert_eq!(error, "encoded capture exceeds budget");
}

#[test]
fn split_pty_capture_preserves_a_control_sequence_split_between_chunks() {
    let mut raw = vec![b'x'; 4094];
    raw.extend_from_slice("\x1b[31mé\x1b[0m".as_bytes());
    let parts = chunks(&raw, 0).unwrap();
    assert!(parts[0].1.ends_with("1b5b"));
    assert!(parts[1].1.starts_with("33316d"));
    assert_eq!(decode(parts.iter().map(|(_, hex)| hex.as_str())), raw);
}

#[test]
fn split_pty_capture_demultiplexes_and_bounds_encoded_records() {
    let first = Capture::new();
    let second = Capture::new();
    first.checkpoint(5, 120, 40, "same label");
    second.resize(0, 5, 80, 24);
    second.checkpoint(5, 80, 24, "same label");
    let left = first.records(b"alpha", &[]).unwrap();
    let right = second.records(b"bravo", &[]).unwrap();
    let mut mixed = Vec::new();
    for index in 0..left.len().max(right.len()) {
        mixed.extend(left.get(index));
        mixed.extend(right.get(index));
    }
    for (capture, expected) in [(&first, b"alpha"), (&second, b"bravo")] {
        let records: Vec<Value> = mixed
            .iter()
            .map(|raw| serde_json::from_str(raw).unwrap())
            .filter(|record: &Value| record["stream"] == capture.id)
            .collect();
        let hex = records
            .iter()
            .filter_map(|record| record["event"]["hex"].as_str());
        assert_eq!(decode(hex), expected);
        assert!(
            records
                .iter()
                .any(|record| record["event"]["kind"] == "start")
        );
        assert_eq!(records.last().unwrap()["event"]["end"], 5);
    }
    let records = first.records(&vec![b'x'; MAX_OUTPUT], &[]).unwrap();
    assert!(records.iter().all(|record| record.len() < MAX_RECORD));
    assert!(records.iter().map(|record| record.len() + 1).sum::<usize>() <= MAX_ENCODED);
    let binding = association("splits::e01::split_example", &["rail"], false).unwrap();
    assert_eq!(binding["creation_role"], "scenario");
    assert_eq!(binding["test_owner"], "splits::e01::split_example");
    assert!(association("tokio-runtime-worker", &["rail"], false).is_err());
    assert!(association("splits::e01::split_example", &["unknown", "args"], false).is_err());
}

fn decode<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<u8> {
    parts
        .flat_map(|hex| {
            (0..hex.len())
                .step_by(2)
                .map(move |index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        })
        .collect()
}

pub(super) fn complete_event(session: &mut Session, event: u64) {
    let at = Duration::from_millis;
    let letter = |value: &str| {
        let mut frame = Frame::blank(6, 2).unwrap();
        frame.cells[0].text = value.into();
        frame.cursor.col = 1;
        frame
    };
    let (before, after) = if event % 2 == 1 {
        ("A", "B")
    } else {
        ("B", "A")
    };
    session
        .begin(event, letter(before), letter(after), 1, at(event * 10))
        .unwrap();
    session
        .written(event, WriteStep::Written(1), at(event * 10 + 1))
        .unwrap();
    let bytes = format!("\r{after}");
    let offset = 1 + (usize::try_from(event).unwrap() - 1) * 2;
    assert!(
        session
            .observe(
                "synthetic-1",
                event,
                offset,
                bytes.as_bytes(),
                at(event * 10 + 2),
                true
            )
            .unwrap()
    );
    assert_eq!(
        session.finish(Ok(()), at(event * 10 + 3))["event_id"],
        event
    );
}

pub(super) fn read_available(
    capture: &File,
    output: &mut Vec<u8>,
    deadline: Instant,
) -> Result<Option<Instant>, Fault> {
    drain_available(
        output,
        deadline,
        || {
            usize::try_from(capture.metadata().map_err(|_| Fault::Read)?.len())
                .map_err(|_| Fault::Capacity)
        },
        |buffer, offset| {
            capture
                .read_at(buffer, offset as u64)
                .map_err(|_| Fault::Read)
        },
    )
}

pub(super) fn drain_available(
    output: &mut Vec<u8>,
    deadline: Instant,
    mut length: impl FnMut() -> Result<usize, Fault>,
    mut read: impl FnMut(&mut [u8], usize) -> Result<usize, Fault>,
) -> Result<Option<Instant>, Fault> {
    let mut first = None;
    let mut buffer = [0; 4096];
    loop {
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        let end = length()?;
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        if end > MAX_OUTPUT || end < output.len() {
            return Err(Fault::Capacity);
        }
        if end == output.len() {
            return Ok(first);
        }
        let available = (end - output.len()).min(buffer.len());
        let count = read(&mut buffer[..available], output.len())?;
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        if count == 0 || count > available {
            return Err(Fault::Read);
        }
        first.get_or_insert_with(Instant::now);
        output.extend_from_slice(&buffer[..count]);
    }
}
