//! The calendar's changes waiting to be sent, as the screen follows them. Each account's queue
//! comes with its statuses: the hint bar counts it, the off question says how much turning off
//! drops, and a change in it reads the grid again. A failure that may not be listed yet owes
//! a `calendar.writes` for every account, sent on the next status (one at a time, shown or
//! hidden) until one answers; each failed change in an answer is listed once in `:errors`,
//! with `Enter` sending it again, and shown as the notice. A retry lets the change be listed
//! again if it fails again: no answer lists it while the retry is out, nor the answer to a read
//! that was out when the retry answered, since the daemon may have read the queue before the
//! retry; its answer owes a fresh read. The screen never takes a failed change back: that is
//! `rail calendar undo`.

use std::collections::{BTreeMap, HashMap, HashSet};

use rail_core::calendar::change::CREATE_GONE;
use rail_core::config::AccountKind;
use rail_core::error::ErrorClass;
use rail_core::ops::{
    CalendarQueueDepth, CalendarRetryResponse, CalendarWritesResponse, ErrorCode, OpError,
    OutboxId, QueuedWrite, RowToken, WriteKind, WriteState, doubt_line,
};

use super::CalendarScreen;
use super::details::NO_TITLE;
use super::status::calendar_of;
use crate::tui::app::Effect;
use crate::tui::modals::Check;
use crate::tui::screens::mail::status::error_line;
use crate::tui::text::escape;

/// What a retry the daemon took says, as mail's does.
const SENDING_AGAIN: &str = "sending again";
/// What a retry of a change no longer failed says.
const NOT_WAITING: &str = "That change is no longer waiting for a retry.";
/// Rail's words for a stored failure that holds only the provider's text.
const REFUSED: &str = "the change was refused";

/// The queue as the screen last saw it, and what it has asked and listed.
#[derive(Default)]
pub(super) struct Writes {
    /// Each account's queue as last seen; an account not seen yet has nothing waiting. A lost
    /// daemon keeps it.
    seen: BTreeMap<String, CalendarQueueDepth>,
    /// A failed change may not be listed yet: a `calendar.writes` is owed.
    owed: bool,
    /// A `calendar.writes` is out.
    asking: bool,
    /// A failure rose while one was out: its answer may not hold it, so it leaves `owed` set.
    owed_again: bool,
    /// The failed changes listed in `:errors`. A reconnect keeps them.
    listed: HashSet<OutboxId>,
    /// The changes sent again whose `calendar.retry` has not answered, and what each checks.
    retrying: HashMap<OutboxId, Option<Check>>,
    /// The changes whose retry answered while a `calendar.writes` was out: that read may
    /// predate the retry, so its answer does not list them.
    skip_next: HashSet<OutboxId>,
}

impl Writes {
    fn owe(&mut self) {
        self.owed_again |= self.asking;
        self.owed = true;
    }
}

impl CalendarScreen {
    /// Each account's queue from the statuses just taken: a failure that rose, or any at a
    /// connect, owes a `calendar.writes`. True when some account's queue changed.
    pub(super) fn writes_seen(&mut self, connected: bool) -> bool {
        let mut changed = false;
        for account in &self.accounts {
            let Some(calendar) = calendar_of(&self.status, account) else {
                continue;
            };
            let now = calendar.writes;
            let seen = self.writes.seen.insert(account.name.clone(), now);
            let before = seen.unwrap_or_default();
            changed |= before != now;
            if now.failed > before.failed || (connected && now.failed > 0) {
                self.writes.owe();
            }
        }
        changed
    }

    /// The owed `calendar.writes`, unless one is out.
    pub(super) fn ask_writes(&mut self) -> Option<Effect> {
        if !self.writes.owed || self.writes.asking {
            return None;
        }
        self.writes.asking = true;
        Some(self.ctx.link.writes())
    }

    /// `calendar.writes` answered: its failed changes not listed yet are listed. A failure
    /// says so and leaves the read owed. Either way the next read follows every retry answered
    /// so far.
    pub(super) fn writes_read(&mut self, result: Result<CalendarWritesResponse, OpError>) {
        self.writes.asking = false;
        let again = std::mem::take(&mut self.writes.owed_again);
        match result {
            Ok(answer) => {
                self.writes.owed = again;
                self.list_failed(&answer);
                self.writes.skip_next.clear();
            }
            Err(error) => {
                self.writes.skip_next.clear();
                tracing::warn!(code = ?error.code, "the calendar's waiting changes could not be read");
                let text = format!(
                    "Could not read the calendar's waiting changes: {}",
                    error_line(&error)
                );
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }

    /// Each failed change, in row order, not listed, not offered for a retry already and not
    /// being retried, goes to `:errors` with its retry: `e` too for a change the daemon opens
    /// again, and a check first for a new event Rail could not confirm. A whole answer forgets
    /// the listed changes it no longer holds as failed; a cut one cannot tell.
    fn list_failed(&mut self, answer: &CalendarWritesResponse) {
        let (now, tick) = (self.ctx.clock.now(), self.tick);
        let failed: Vec<&QueuedWrite> = (answer.writes.iter())
            .filter(|w| w.state == WriteState::Failed)
            .collect();
        for write in &failed {
            let id = write.row.row;
            let writes = &self.writes;
            let held = writes.listed.contains(&id)
                || writes.retrying.contains_key(&id)
                || writes.skip_next.contains(&id);
            if held || self.status.offers_retry(id) {
                continue;
            }
            let kind = (self.accounts.iter()).find(|a| a.name == write.account);
            let (text, row) = (not_sent(write, kind.map(|a| a.kind)), write.row.clone());
            match check_for(write) {
                _ if write.editable => self.status.error_with_edit(text, now, tick, row),
                Some(check) => self.status.error_with_check(text, now, tick, row, check),
                None => self.status.error_with_retry(text, now, tick, row),
            }
            self.writes.listed.insert(id);
        }
        if !answer.truncated {
            let still: HashSet<OutboxId> = failed.iter().map(|w| w.row.row).collect();
            self.writes.listed.retain(|id| still.contains(id));
        }
    }

    /// `Enter` on a failed change in `:errors`: no entry offers it again, no answer lists it
    /// until the retry answers, and the daemon sends it again.
    pub(super) fn retry_write(&mut self, row: RowToken) -> Vec<Effect> {
        let check = self.status.check_of(row.row);
        self.status.retried(row.row);
        self.writes.listed.remove(&row.row);
        self.writes.retrying.insert(row.row, check);
        vec![self.ctx.link.retry(row)]
    }

    /// `calendar.retry` answered for the change `row`: a read sent from now on may list it
    /// again, so one is owed; a read already out may predate the retry and does not.
    pub(super) fn retry_answered(
        &mut self,
        row: OutboxId,
        result: Result<CalendarRetryResponse, OpError>,
    ) {
        let sent = match self.writes.retrying.remove(&row).flatten() {
            Some(Check::Again) => "checking again",
            Some(Check::SendsAgain) => "looking for it, then sending again",
            None => SENDING_AGAIN,
        };
        if self.writes.asking {
            self.writes.skip_next.insert(row);
        }
        self.writes.owe();
        match result {
            Ok(answer) if answer.retried => self.status.notify(sent, self.tick),
            Ok(_) => self.status.notify(NOT_WAITING, self.tick),
            Err(error) => {
                tracing::warn!(row, code = ?error.code, "a calendar change could not be sent again");
                let text = format!("Could not retry: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }

    /// The off question's line on the account's changes not sent yet, which turning off
    /// drops; `None` when none were seen.
    pub(super) fn drop_forecast(&self, account: &str) -> Option<String> {
        let depth = self.writes.seen.get(account)?;
        match depth.queued + depth.sending + depth.failed {
            0 => None,
            1 => Some("1 change not sent yet is dropped.".to_string()),
            waiting => Some(format!("{waiting} changes not sent yet are dropped.")),
        }
    }
}

/// What the retry of a failed new event Rail could not confirm checks first: one deleted or
/// moved since is looked for again, any other before it is sent again.
fn check_for(write: &QueuedWrite) -> Option<Check> {
    let gone = (write.last_error.as_ref()).is_some_and(|error| error.get() == CREATE_GONE);
    match (write.kind, write.editable) {
        (WriteKind::Create, false) if gone => Some(Check::Again),
        (WriteKind::Create, false) => Some(Check::SendsAgain),
        _ => None,
    }
}

/// `Not sent: {what} "{label}". {error}`: the label escaped, and `(no title)` unquoted for a
/// blank one; without an error it ends after the label. A new event Rail could not confirm
/// adds what Rail could not tell, in the words of `kind`, its account's provider.
fn not_sent(write: &QueuedWrite, kind: Option<AccountKind>) -> String {
    let what = match write.kind {
        WriteKind::Respond => "your answer to",
        WriteKind::Create => "the new event",
        WriteKind::Update => "your changes to",
        WriteKind::Delete => "the deletion of",
    };
    let label = write.label.get();
    let title = if label.trim().is_empty() {
        NO_TITLE.to_string()
    } else {
        format!("\"{}\"", escape(label))
    };
    match &write.last_error {
        Some(error) => {
            let line = error_line(&stored_error(error.get()));
            let line = match kind.filter(|_| check_for(write).is_some()) {
                Some(kind) => doubt_line(&line, kind),
                None => line,
            };
            format!("Not sent: {what} {title}. {line}")
        }
        None => format!("Not sent: {what} {title}."),
    }
}

/// A stored failure as an error: Rail's words, then (after the first `": "`) the provider's
/// text as its detail, as the mail outbox keeps its own.
fn stored_error(text: &str) -> OpError {
    let (words, detail) = match text.split_once(": ") {
        Some((words, detail)) => (words, Some(detail)),
        None => (text, None),
    };
    let words = if words.is_empty() { REFUSED } else { words };
    let error = OpError::new(ErrorCode::Provider, ErrorClass::Permanent, words);
    match detail {
        Some(detail) => error.with_detail(detail),
        None => error,
    }
}
