//! Screen lifecycle kept separate from mail state and action routing.

use crossterm::event::KeyEvent;
use ratatui::Frame;

use super::{COMPOSE_STALE_AFTER, MailScreen, themes};
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::classic_kitty::Placement;
use crate::tui::data::MailEvent;
use crate::tui::keys::Resolved;
use crate::tui::open::{older_than, sweep_dir};
use crate::tui::screen::Screen;
use crate::tui::screens::compose::Composer;
use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

impl Screen for MailScreen {
    fn start(&mut self) -> Vec<Effect> {
        match self.open_files.sweep(std::time::SystemTime::now()) {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "removed message files a previous session left"),
            Err(error) => {
                tracing::warn!(error = %error, "could not clean the opened-messages directory");
            }
        }
        let cutoff = older_than(std::time::SystemTime::now(), COMPOSE_STALE_AFTER);
        match sweep_dir(&self.ctx.paths.compose_dir(), cutoff, Some("eml")) {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "removed compose files a previous session left"),
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not clean the compose directory");
            }
        }
        if self.ctx.depth == ColorDepth::Ansi && self.themes.current.scheme.is_some() {
            self.status.notify(themes::NEEDS_TRUECOLOR, self.tick);
        }
        self.load_last_snooze();
        let mut effects = vec![self.ctx.link.watch(), self.initial_inbox()];
        effects.extend(self.read_split_snapshot());
        effects
    }

    fn update(&mut self, msg: Msg) -> Vec<Effect> {
        let focus = self.focus;
        let mut effects = match msg {
            Msg::Key(key) => self.on_key(key),
            Msg::Paste(text) if self.split_overlay_open() => self.split_paste(text.as_str()),
            Msg::Paste(text) => self.paste(text.as_str()),
            Msg::Tick => {
                self.tick = self.tick.wrapping_add(1);
                self.status.tick(self.tick);
                self.opened_attachments.expire(self.tick);
                let mut effects = self.keymap_trial_tick();
                effects.extend(self.split_tick());
                effects
            }
            Msg::Resize(width, height) => {
                if let Some((_, manager)) = &self.split.manager {
                    manager.begin_bulk_frame(ratatui::layout::Rect::new(0, 0, width, height));
                }
                Vec::new()
            }
            Msg::Task(TaskResult::Mail(event)) => self.mail_event(event),
            Msg::Task(TaskResult::EditorDone(result)) => {
                self.mail_event(MailEvent::EditorDone(result))
            }
            Msg::Task(TaskResult::JobPanicked(message)) => self.job_panicked(&message),
            Msg::Task(_) => Vec::new(),
        };
        self.yield_split_capture_to_ui();
        effects.extend(self.apply_status_after_capture());
        effects.extend(self.encode_visible_pictures());
        if self.focus != focus {
            // A chord's first key belongs to the view it was typed in.
            self.chord.clear();
        }
        effects
    }

    fn view(&self, frame: &mut Frame, theme: &Theme) {
        self.render(frame, theme);
    }

    fn classic_placements(&self) -> Vec<Placement> {
        // The composer replaces the reader. A modal or split overlay may cover any
        // picture row, so leave the text frame in sole control until it closes.
        if self.compose.is_some() || self.modal.is_some() || self.split_overlay_open() {
            return Vec::new();
        }
        self.reader
            .as_ref()
            .map(|reader| reader.classic_placements())
            .unwrap_or_default()
    }

    fn captures_text(&self) -> bool {
        if self.split_overlay_open() {
            return true;
        }
        match &self.modal {
            Some(modal) => modal.captures_text(),
            None => self.compose.as_ref().is_some_and(Composer::captures_text),
        }
    }

    fn bracketed_paste(&self) -> bool {
        self.split_overlay_open() || self.takes_paste()
    }

    /// The active view's own keys and a waiting chord are the screen's; the global quit key
    /// is the shell's unless the view binds it (`q` closes the reader).
    fn claims_key(&self, key: KeyEvent) -> bool {
        if self.modal.is_some() || self.chord.is_pending() || self.captures_text() {
            return true;
        }
        let mut chord = self.chord;
        let [view, _] = self.views();
        !matches!(
            self.ctx.keymap.resolve(&[view], &mut chord, key),
            Resolved::Unbound
        )
    }
}
