//! One ordered sequence of timed observations for a single terminal stream.

use super::super::observer::{Fault, Frame, PaintScope, Parser};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(in super::super) enum WriteStep {
    Written(usize),
    WouldBlock,
    Interrupted,
    Closed,
    Failed,
}

struct Probe {
    event: u64,
    target: Frame,
    started: Duration,
    last: Duration,
    length: usize,
    written: usize,
    first_write_call: Option<Duration>,
    write_done: Option<Duration>,
    write_offset: usize,
    first_byte: Option<Duration>,
    matched: Option<Duration>,
    pre_offset: usize,
}

impl Probe {
    fn new(event: u64, target: Frame, length: usize, offset: usize, now: Duration) -> Self {
        Self {
            event,
            target,
            started: now,
            last: now,
            length,
            written: 0,
            first_write_call: None,
            write_done: None,
            write_offset: offset,
            first_byte: None,
            matched: None,
            pre_offset: offset,
        }
    }
}

pub(in super::super) struct Session {
    pub parser: Parser,
    scope: PaintScope,
    stream: String,
    pub offset: usize,
    pub epoch: Instant,
    pub resize_epoch: usize,
    pub active: bool,
    next_event: u64,
    samples: usize,
    broken: Option<Fault>,
    probe: Option<Probe>,
}

impl Session {
    pub fn new(stream: &str, cols: usize, rows: usize, scope: PaintScope) -> Result<Self, Fault> {
        if stream.is_empty()
            || stream.len() > 80
            || !stream
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(Fault::Identity);
        }
        Ok(Self {
            parser: Parser::new(cols, rows)?,
            scope,
            stream: stream.into(),
            offset: 0,
            epoch: Instant::now(),
            resize_epoch: 0,
            active: false,
            next_event: 1,
            samples: 0,
            broken: None,
            probe: None,
        })
    }

    fn reject<T>(&mut self, error: Fault) -> Result<T, Fault> {
        self.broken = Some(error);
        Err(error)
    }

    pub fn fail(&mut self, error: Fault) {
        self.broken = Some(error);
    }

    pub fn sync(&mut self, stream: &str, offset: usize, bytes: &[u8]) -> Result<(), Fault> {
        if self.active || self.broken.is_some() {
            return self.reject(Fault::State);
        }
        if stream != self.stream {
            return self.reject(Fault::Identity);
        }
        if offset != self.offset {
            return self.reject(Fault::Offset);
        }
        if let Err(error) = self.parser.feed(bytes) {
            return self.reject(error);
        }
        self.offset += bytes.len();
        Ok(())
    }

    pub fn begin(
        &mut self,
        event: u64,
        pre: Frame,
        target: Frame,
        length: usize,
        now: Duration,
    ) -> Result<(), Fault> {
        if self.active {
            return self.reject(Fault::Busy);
        }
        if self.broken.is_some() {
            return Err(Fault::Poisoned);
        }
        if self.samples >= 220 {
            return self.reject(Fault::Capacity);
        }
        self.active = true;
        self.probe = Some(Probe::new(event, target, length, self.offset, now));
        if event != self.next_event {
            return self.reject(Fault::Identity);
        }
        self.next_event = self.next_event.checked_add(1).ok_or(Fault::Capacity)?;
        let target = &self.probe.as_ref().ok_or(Fault::State)?.target;
        if pre.validate().is_err()
            || target.validate().is_err()
            || length == 0
            || length > 64
            || !self.parser.complete()
            || !self.scope.matches(&self.parser.frame, &pre)
            || self.scope.matches(target, &pre)
            || (target.cols, target.rows) != (pre.cols, pre.rows)
        {
            return self.reject(Fault::State);
        }
        Ok(())
    }

    fn guard(&mut self, event: u64, now: Duration) -> Result<(), Fault> {
        if let Some(error) = self.broken {
            return Err(error);
        }
        let probe = self.probe.as_mut().ok_or(Fault::State)?;
        let error = if event != probe.event {
            Some(Fault::Identity)
        } else if now < probe.last {
            Some(Fault::State)
        } else if now >= probe.started + Duration::from_secs(2) {
            Some(Fault::Timeout)
        } else {
            None
        };
        if let Some(error) = error {
            return self.reject(error);
        }
        probe.last = now;
        Ok(())
    }

    pub fn before_write_call(&mut self, event: u64) -> Result<(), Fault> {
        let now = self.epoch.elapsed();
        self.guard(event, now)?;
        self.probe
            .as_mut()
            .ok_or(Fault::State)?
            .first_write_call
            .get_or_insert(now);
        Ok(())
    }

    pub fn written(&mut self, event: u64, step: WriteStep, now: Duration) -> Result<(), Fault> {
        self.guard(event, now)?;
        let probe = self.probe.as_mut().ok_or(Fault::State)?;
        match step {
            WriteStep::Written(count) if count > 0 && count <= probe.length - probe.written => {
                probe.written += count;
                if probe.written == probe.length {
                    probe.write_done = Some(now);
                    probe.write_offset = self.offset;
                }
            }
            WriteStep::WouldBlock | WriteStep::Interrupted if probe.write_done.is_none() => {}
            _ => return self.reject(Fault::Write),
        }
        Ok(())
    }

    pub fn ingest(
        &mut self,
        stream: &str,
        event: u64,
        offset: usize,
        bytes: &[u8],
        mut clock: impl FnMut() -> Duration,
    ) -> Result<(), Fault> {
        let observed = clock();
        self.guard(event, observed)?;
        if stream != self.stream {
            return self.reject(Fault::Identity);
        }
        if offset != self.offset {
            return self.reject(Fault::Offset);
        }
        let probe = self.probe.as_mut().ok_or(Fault::State)?;
        probe.matched = None;
        if !bytes.is_empty() && probe.first_byte.is_none() {
            probe.first_byte = Some(observed);
        }
        // Cooperative bound: at most16 finite parser operations between checks.
        // Partial parsing leaves the committed offset unchanged, blocking export.
        for chunk in bytes.chunks(16) {
            self.guard(event, clock())?;
            if let Err(error) = self.parser.feed(chunk) {
                return self.reject(error);
            }
            self.guard(event, clock())?;
        }
        self.offset += bytes.len();
        Ok(())
    }

    pub fn matches(&mut self, event: u64, now: Duration, alive: bool) -> Result<bool, Fault> {
        self.guard(event, now)?;
        if !alive {
            return self.reject(Fault::Exit);
        }
        let probe = self.probe.as_mut().ok_or(Fault::State)?;
        let matched = probe.write_done.is_some()
            && self.offset > probe.write_offset
            && self.parser.complete()
            && self.scope.matches(&self.parser.frame, &probe.target);
        if matched {
            probe.matched = Some(now);
        }
        Ok(matched)
    }

    pub fn observe(
        &mut self,
        stream: &str,
        event: u64,
        offset: usize,
        bytes: &[u8],
        now: Duration,
        alive: bool,
    ) -> Result<bool, Fault> {
        self.ingest(stream, event, offset, bytes, || now)?;
        self.matches(event, now, alive)
    }

    pub fn confirm_match(&mut self, event: u64, now: Duration) -> Result<(), Fault> {
        self.guard(event, now)?;
        let probe = self.probe.as_mut().ok_or(Fault::State)?;
        if probe.matched.is_none() {
            return self.reject(Fault::State);
        }
        probe.matched = Some(now);
        Ok(())
    }

    pub fn finish(&mut self, result: Result<(), Fault>, now: Duration) -> Value {
        let probe = self.probe.take().expect("owned observation record");
        let error = self.broken.or(result.err()).or_else(|| {
            if now >= probe.started + Duration::from_secs(2) {
                Some(Fault::Timeout)
            } else {
                (probe.matched.is_none() || now < probe.last).then_some(Fault::State)
            }
        });
        self.broken = error;
        self.active = false;
        self.samples += 1;
        let nanos =
            |value: Duration| u64::try_from(value.as_nanos()).expect("bounded monotonic clock");
        json!({"kind":"sample","event_id":probe.event,
            "status":error.map_or_else(|| "matched".into(), |error| format!("{error:?}")),
            "before_write_ns":nanos(probe.started),"first_write_call_ns":probe.first_write_call.map(nanos),
            "write_done_ns":probe.write_done.map(nanos),
            "first_byte_ns":probe.first_byte.map(nanos),"matched_ns":probe.matched.map(nanos),
            "finished_ns":nanos(now),"pre_offset":probe.pre_offset,"end":self.offset,
            "cols":self.parser.frame.cols,"rows":self.parser.frame.rows})
    }
}
