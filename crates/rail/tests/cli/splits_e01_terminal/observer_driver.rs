//! Calibrate the observed PTY and drive navigation against its expected frames.

use super::super::evidence::{self, Session, WriteStep};
use super::super::{POLL, Terminal};
use super::{Fault, Frame, PaintScope, Parser};
use std::io::{ErrorKind, Write};
use std::time::{Duration, Instant};

pub enum NavigationKey {
    Up,
    Down,
    PageUp,
    PageDown,
}

impl NavigationKey {
    pub fn bytes(&self) -> &'static [u8] {
        match self {
            Self::Up => b"\x1b[A",
            Self::Down => b"\x1b[B",
            Self::PageUp => b"\x1b[5~",
            Self::PageDown => b"\x1b[6~",
        }
    }
}

impl Terminal {
    pub fn matched_latencies(&self) -> Vec<u64> {
        self.evidence.matched_latencies()
    }

    /// Untimed calibration. Require a complete private grid with the intended selection
    /// to remain unchanged for two polling intervals after the last captured byte.
    pub async fn calibration_frame(
        &mut self,
        oracle: impl Fn(&Frame) -> bool,
    ) -> Result<Frame, Fault> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut parser = Parser::new(self.cols, self.rows)?;
        let mut changed = Instant::now();
        loop {
            self.observer_bytes(deadline)?;
            let offset = parser.offset();
            if self.output.len() > offset {
                parser.feed(&self.output[offset..])?;
                changed = Instant::now();
            }
            if parser.complete() && changed.elapsed() >= 2 * POLL && oracle(&parser.frame) {
                evidence::check(&self.output, &self.redactions).map_err(|_| Fault::Privacy)?;
                parser.frame.validate()?;
                parser.frame.private(&self.redactions)?;
                return Ok(parser.frame);
            }
            if self.child.try_wait().map_err(|_| Fault::Read)?.is_some() {
                return Err(Fault::Exit);
            }
            if Instant::now() >= deadline {
                return Err(Fault::Timeout);
            }
            tokio::time::sleep(POLL.min(deadline.saturating_duration_since(Instant::now()))).await;
        }
    }

    /// Explicit opt-in for one cohort in a fresh, fixed120x40 PTY. Any resize
    /// invalidates it, even resize-back. A differently sized stream needs its
    /// own externally qualified initialization; old geometry is never replayed.
    pub fn initialize_observer(&mut self, scope: PaintScope) -> Result<(), Fault> {
        if self.observer.is_some()
            || self.evidence.resize_epoch() != 0
            || (self.cols, self.rows) != (120, 40)
        {
            return Err(Fault::Geometry);
        }
        self.observer_bytes(Instant::now() + Duration::from_secs(2))?;
        evidence::check(&self.output, &self.redactions).map_err(|_| Fault::Privacy)?;
        let mut session = Session::new(&self.evidence.id, self.cols, self.rows, scope)?;
        session.sync(&self.evidence.id, 0, &self.output)?;
        if !session.parser.complete() {
            return Err(Fault::Incomplete);
        }
        self.evidence
            .observer_start(0, self.cols, self.rows, &self.redactions, scope)?;
        self.observer = Some(session);
        Ok(())
    }

    /// Metadata stays buffered behind the existing final privacy/restoration gate.
    pub async fn observe_key(
        &mut self,
        event: u64,
        pre: Frame,
        target: Frame,
        key: NavigationKey,
    ) -> Result<(), Fault> {
        let mut session = self.observer.take().ok_or(Fault::State)?;
        let mut result = self
            .observer_run(&mut session, event, pre, target, key.bytes())
            .await;
        if let Err(error) = result {
            session.fail(error);
        }
        if session.active {
            let record = session.finish(result, session.epoch.elapsed());
            if record["status"] != "matched" && result.is_ok() {
                result = Err(Fault::State);
            }
            if let Err(error) = self
                .evidence
                .sample(record, &session.parser, &self.redactions)
            {
                session.fail(error);
                result = Err(error);
            }
        }
        self.observer = Some(session);
        result
    }

    async fn observer_run(
        &mut self,
        session: &mut Session,
        event: u64,
        pre: Frame,
        target: Frame,
        key: &[u8],
    ) -> Result<(), Fault> {
        if session.resize_epoch != self.evidence.resize_epoch()
            || (session.parser.frame.cols, session.parser.frame.rows) != (self.cols, self.rows)
        {
            return Err(Fault::Geometry);
        }
        self.observer_bytes(Instant::now() + Duration::from_secs(2))?;
        evidence::check(&self.output, &self.redactions).map_err(|_| Fault::Privacy)?;
        session.sync(
            &self.evidence.id,
            session.offset,
            &self.output[session.offset..],
        )?;
        let began = Instant::now();
        session.begin(
            event,
            pre,
            target,
            key.len(),
            began.duration_since(session.epoch),
        )?;
        let deadline = began + Duration::from_secs(2);
        self.observer_write(session, event, key, deadline).await?;
        self.observer_wait(session, event, deadline).await
    }

    async fn observer_write(
        &mut self,
        session: &mut Session,
        event: u64,
        key: &[u8],
        deadline: Instant,
    ) -> Result<(), Fault> {
        let mut sent = 0;
        while sent < key.len() {
            if Instant::now() >= deadline {
                return Err(Fault::Timeout);
            }
            if self.child.try_wait().map_err(|_| Fault::Read)?.is_some() {
                return Err(Fault::Exit);
            }
            let input = self.keys.as_mut().ok_or(Fault::Write)?;
            session.before_write_call(event)?;
            let step = match input.write(&key[sent..]) {
                Ok(0) => WriteStep::Closed,
                Ok(count) => WriteStep::Written(count),
                Err(error) if error.kind() == ErrorKind::WouldBlock => WriteStep::WouldBlock,
                Err(error) if error.kind() == ErrorKind::Interrupted => WriteStep::Interrupted,
                Err(_) => WriteStep::Failed,
            };
            session.written(event, step, session.epoch.elapsed())?;
            match step {
                WriteStep::Written(count) => sent += count,
                WriteStep::WouldBlock => {
                    tokio::time::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())))
                        .await
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn observer_wait(
        &mut self,
        session: &mut Session,
        event: u64,
        deadline: Instant,
    ) -> Result<(), Fault> {
        loop {
            let first = self.observer_bytes(deadline)?;
            let observed = first
                .unwrap_or_else(Instant::now)
                .duration_since(session.epoch);
            let epoch = session.epoch;
            let mut first_clock = Some(observed);
            session.ingest(
                &self.evidence.id,
                event,
                session.offset,
                &self.output[session.offset..],
                || first_clock.take().unwrap_or_else(|| epoch.elapsed()),
            )?;
            let alive = self.child.try_wait().map_err(|_| Fault::Read)?.is_none();
            if session.matches(event, session.epoch.elapsed(), alive)? {
                session.confirm_match(event, session.epoch.elapsed())?;
                return Ok(());
            }
            tokio::time::sleep(POLL.min(deadline.saturating_duration_since(Instant::now()))).await;
        }
    }

    fn observer_bytes(&mut self, deadline: Instant) -> Result<Option<Instant>, Fault> {
        evidence::read_available(&self.capture, &mut self.output, deadline)
    }
}
