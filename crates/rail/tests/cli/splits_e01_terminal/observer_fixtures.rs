//! Expected frames, scripted writes and privacy assertions for the observer tests.

use super::{Fault, Frame, FullFrame, Session, WriteStep};
use std::time::Duration;

pub(super) fn at(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

pub(super) fn letter(value: &str) -> Frame {
    let mut frame = Frame::blank(6, 2).unwrap();
    frame.cells[0].text = value.into();
    frame.cursor.col = 1;
    frame
}

pub(super) fn started(key_length: usize) -> Session {
    let mut session = Session::new("synthetic-1", 6, 2, FullFrame).unwrap();
    session.sync("synthetic-1", 0, b"A").unwrap();
    session
        .begin(1, letter("A"), letter("B"), key_length, at(10))
        .unwrap();
    session
}

pub(super) fn written() -> Session {
    let mut session = started(1);
    session.written(1, WriteStep::Written(1), at(11)).unwrap();
    session
}

pub(super) fn private_probe(secret: &str) -> Session {
    let mut pre = Frame::blank(80, 2).unwrap();
    for (index, character) in secret.chars().enumerate() {
        pre.cells[index].text = character.to_string();
    }
    pre.cursor.col = secret.len();
    let mut target = pre.clone();
    target.cursor.visible = false;
    let mut session = Session::new("synthetic-private", 80, 2, FullFrame).unwrap();
    session
        .sync("synthetic-private", 0, secret.as_bytes())
        .unwrap();
    session.begin(1, pre, target, 1, at(10)).unwrap();
    session
}

pub(super) fn fail_private(
    session: &mut Session,
    offset: usize,
    failure: Fault,
) -> Result<(), Fault> {
    if failure == Fault::Write {
        return session.written(1, WriteStep::Failed, at(11));
    }
    session.written(1, WriteStep::Written(1), at(11)).unwrap();
    let bytes = if failure == Fault::Unicode {
        &[0xff][..]
    } else {
        &b""[..]
    };
    let now = if failure == Fault::Timeout {
        at(2010)
    } else {
        at(12)
    };
    session
        .observe(
            "synthetic-private",
            1,
            offset,
            bytes,
            now,
            failure != Fault::Exit,
        )
        .map(|_| ())
}

pub(super) fn private_scalar_record(record: &serde_json::Value, secret: &str) {
    let fields = [
        "kind",
        "event_id",
        "status",
        "before_write_ns",
        "first_write_call_ns",
        "write_done_ns",
        "first_byte_ns",
        "matched_ns",
        "finished_ns",
        "pre_offset",
        "end",
        "cols",
        "rows",
    ];
    assert!(record.as_object().unwrap().iter().all(|(key, value)| {
        fields.contains(&key.as_str()) && !value.is_array() && !value.is_object()
    }));
    assert!(
        !record.to_string().contains(secret),
        "scalar metadata cannot disclose state"
    );
}
