//! Answers from the store and the daemon: the debounced re-read after a change, the list and
//! sidebar answers, the daemon's status events (a permanent sync error kept in `:errors`), and a
//! job that panicked.

use rail_core::error::ErrorClass;
use rail_core::ops::AccountSyncStatus;
use rail_core::store::view::PageAt;

use crate::tui::app::Effect;
use crate::tui::data::{
    DaemonEvent, ListOutcome, MailEvent, REQUERY_DEBOUNCE, ReadError, Timer, timer,
};
use crate::tui::screens::reader::Reader;
use crate::tui::text::{escape, outside};

use super::{MailScreen, Place, StoreState, error_line};

impl MailScreen {
    pub(super) fn initial_inbox(&mut self) -> Effect {
        self.navigating = Some((PageAt::First, Place::Top));
        let list = self.list_request(PageAt::First, Place::Top);
        self.latest_sidebar = self.next_seq();
        self.ctx.store.initial_list(list, self.latest_sidebar)
    }

    /// Start background encodings for the pictures measured in the last frame.
    pub(super) fn encode_visible_pictures(&mut self) -> impl Iterator<Item = Effect> {
        self.reader
            .iter_mut()
            .flat_map(|reader| reader.picture_encodings())
            .map(|work| work.job())
    }

    /// The store changed: re-read the visible window and the sidebar once things settle, and
    /// after the refresh in flight, if any, has answered.
    pub(crate) fn dirty(&mut self) -> Vec<Effect> {
        self.mail_requery_due = true;
        self.schedule_requery()
    }

    pub(super) fn schedule_requery(&mut self) -> Vec<Effect> {
        if self.refreshing.is_some() {
            self.dirty_again = true;
            return Vec::new();
        }
        if self.requery_pending {
            return Vec::new();
        }
        self.requery_pending = true;
        self.requery_token += 1;
        vec![timer(REQUERY_DEBOUNCE, self.requery_token, Timer::Requery)]
    }

    pub(super) fn requery(&mut self) -> Vec<Effect> {
        self.requery_pending = false;
        if self.refreshing.is_some() {
            return self.dirty();
        }
        self.mail_requery_due = false;
        self.list.cancel_loading();
        let mut effects = self.refresh_split_snapshot();
        if self.in_drafts() {
            effects.extend([self.read_sidebar(), self.read_drafts_pane()]);
            return effects;
        }
        let (at, place) = self
            .navigating
            .unwrap_or_else(|| (self.list.requery_at(self.drawn_top.get()), Place::Keep));
        let list = self.list_request(at, place);
        let sidebar_seq = self.next_seq();
        self.latest_sidebar = sidebar_seq;
        let thread = self.reader.as_ref().map(Reader::thread_id).map(|id| {
            let seq = self.next_seq();
            self.latest_thread = seq;
            (seq, id)
        });
        let end = self.next_seq();
        self.refreshing = Some(end);
        effects.push(self.ctx.store.refresh(list, sidebar_seq, thread, end));
        effects
    }

    /// The refresh in flight gave its last answer: run the next one if the store changed.
    pub(super) fn refreshed(&mut self) -> Vec<Effect> {
        self.refreshing = None;
        if std::mem::take(&mut self.dirty_again) {
            return self.schedule_requery();
        }
        Vec::new()
    }

    pub(super) fn mail_event(&mut self, event: MailEvent) -> Vec<Effect> {
        match event {
            MailEvent::Split(event) => self.split_event(*event),
            MailEvent::RefreshEnded { seq } if Some(seq) == self.refreshing => self.refreshed(),
            MailEvent::Listed { seq, result } => self.listed(seq, result),
            MailEvent::Sidebar { seq, result } => self.sidebar_counted(seq, result),
            MailEvent::Thread {
                seq,
                thread_id,
                result,
            } if seq == self.latest_thread => self.thread_read(thread_id, result),
            MailEvent::Bodies { thread_id, result } => {
                let mut effects = self.bodies_answered(thread_id, result);
                effects.extend(self.body_for_reply(thread_id));
                effects
            }
            MailEvent::Html { message_id, result } => self.html_read(message_id, result),
            MailEvent::RichHtml { message_id, result } => self.rich_read(message_id, result),
            MailEvent::Picture {
                message_id,
                source,
                request,
                image,
            } => self.picture_read(message_id, source, &request, image),
            MailEvent::PictureEncoded(answer) => {
                if let Some(reader) = &mut self.reader {
                    reader.picture_encoded(*answer);
                }
                Vec::new()
            }
            event @ (MailEvent::AttachmentSaved { .. } | MailEvent::AttachmentOpened { .. }) => {
                self.attachment_event(event)
            }
            MailEvent::Daemon(event) => self.on_daemon(event),
            MailEvent::Timer { token, kind } => self.mail_timer(token, kind),
            MailEvent::Snoozes { seq, result } => self.snoozes_read(seq, result),
            MailEvent::Unsnoozed {
                seq,
                threads,
                result,
            } => self.unsnoozed(seq, &threads, result),
            MailEvent::WokeRead { count, subject } => self.woke_read(count, subject),
            MailEvent::SavedSearchesChanged { result, renamed } => {
                self.saved_searches_changed(result, renamed)
            }
            other => self.action_event(other),
        }
    }

    fn mail_timer(&mut self, token: u64, kind: Timer) -> Vec<Effect> {
        match kind {
            Timer::Requery if token == self.requery_token && self.requery_pending => {
                if self.mail_requery_due {
                    self.requery()
                } else {
                    self.requery_pending = false;
                    self.refresh_split_snapshot()
                }
            }
            Timer::Filter if token == self.filter_token => self.apply_filter(),
            _ => self.action_event(MailEvent::Timer { token, kind }),
        }
    }

    pub(super) fn listed(
        &mut self,
        seq: u64,
        result: Result<ListOutcome, ReadError>,
    ) -> Vec<Effect> {
        if seq != self.latest_list {
            return Vec::new();
        }
        self.navigating = None;
        match result {
            Ok(outcome) => {
                self.account_ids = outcome.account_ids;
                self.store_state = StoreState::Ready;
                let height = self.height();
                self.list
                    .apply(outcome.page, outcome.at, self.place, height);
                self.actions.selection.refresh(self.list.rows());
                self.place = Place::Keep;
            }
            Err(error) => {
                self.list.cancel_loading();
                self.read_failed(error);
            }
        }
        Vec::new()
    }

    pub(super) fn read_failed(&mut self, error: ReadError) {
        match error {
            ReadError::NotSetUp => self.store_state = StoreState::NotSetUp,
            // Only an older read is skipped, and an older answer is dropped before this.
            ReadError::Stale => {}
            ReadError::Failed(error) => {
                tracing::warn!(code = ?error.code, "a mail screen read failed");
                let text = format!("The store could not be read: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
                self.store_state = StoreState::Failed(error);
            }
        }
    }

    pub(super) fn on_daemon(&mut self, event: DaemonEvent) -> Vec<Effect> {
        match event {
            DaemonEvent::Connected(statuses) => {
                self.status.connected(statuses);
                self.split_reconnected()
            }
            DaemonEvent::Progress(status) => {
                self.keep_standing_error(&status);
                self.status.progress(*status);
                self.dirty()
            }
            DaemonEvent::Lost(error) => {
                tracing::warn!(code = ?error.code, "the daemon link was lost");
                self.status.lost(&error, self.ctx.clock.now(), self.tick);
                self.queuing_lost(&error);
                self.split_disconnected();
                // A fetch that outlives the connection must not stay at "fetching…".
                if let Some(reader) = self.reader.as_mut() {
                    reader.fetch_failed(&error);
                }
                self.pending_open = None;
                Vec::new()
            }
            DaemonEvent::Refreshed(Ok(())) => Vec::new(),
            DaemonEvent::Woke(woke) => self.snooze_woke(woke),
            DaemonEvent::SplitChanged(notice) => self.split_changed(notice),
            DaemonEvent::SplitStatus(notice) => self.split_status_changed(notice),
            DaemonEvent::SplitTraining(active) => {
                self.status.training_changed(active, self.tick);
                Vec::new()
            }
            DaemonEvent::Refreshed(Err(error)) => {
                // The watch may be live: only `Lost` says the link is gone.
                tracing::warn!(code = ?error.code, "sync.now failed");
                let text = format!("Could not sync now: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
                Vec::new()
            }
        }
    }

    /// A failed pass's permanent error joins `:errors` once while `:errors` still holds it
    /// (the header already ranks the failed pass), with its outside detail labelled and escaped
    /// as `error_line` writes it; a Microsoft 365 folder Rail gave up on is one, named there.
    /// Transient failures stay out: the next pass retries them.
    fn keep_standing_error(&mut self, status: &AccountSyncStatus) {
        let Some(error) = status
            .last_error
            .as_ref()
            .filter(|e| status.last_pass_failed && e.class == Some(ErrorClass::Permanent))
        else {
            return;
        };
        let mut text = format!("{}: {}", escape(&status.name), escape(&error.message));
        if let Some(detail) = &error.detail {
            text.push_str(&format!(" ({})", outside(detail.get())));
        }
        if self.status.errors().any(|e| e.text == text) {
            return;
        }
        self.status.error(text, self.ctx.clock.now(), self.tick);
    }

    /// A job panicked: the status bar shows the message escaped; the log gets only its length,
    /// since a panic message can quote mail text. A refresh is ended by its own
    /// `RefreshEnded`, which its job sends even when it panics.
    pub(super) fn job_panicked(&mut self, message: &str) -> Vec<Effect> {
        tracing::error!(message_bytes = message.len(), "a mail screen job panicked");
        let text = format!("internal error: {}; see rail.log", escape(message));
        self.status.error(text, self.ctx.clock.now(), self.tick);
        Vec::new()
    }
}
