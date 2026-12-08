//! Turning an account's calendar on (the sign-in box, waited on until the daemon says how it
//! ended) and off (a question first), and the daemon's answers to each, which the calendar's
//! other answers pass through on their way to the reads and the waiting changes.

use crossterm::event::KeyEvent;
use rail_core::ops::{BeginResponse, OpError, PendingState, WaitResponse};

use super::CalendarScreen;
use crate::cmd::calendar::queue::dropped_line;
use crate::tui::app::Effect;
use crate::tui::data::CalendarEvent;
use crate::tui::modals::{Command, Confirm, Modal, SignIn, SignInKey};
use crate::tui::screens::mail::status::error_line;
use crate::tui::text::escape;

/// The off question's one line.
const OFF_LINE: &str = "Its stored calendars and events leave Rail; your notes stay.";
const CANCELLED: &str = "Sign-in cancelled.";
/// The clipboard escape cannot confirm delivery, so the notice says where else to look.
const COPIED: &str = "Sent via OSC 52. If not copied, select the address on screen";

impl CalendarScreen {
    pub(super) fn turn_on(&mut self, account: String) -> Vec<Effect> {
        vec![self.ctx.link.enable(account)]
    }

    /// The off question; it says how many changes not sent yet turning off drops.
    pub(super) fn ask_off(&mut self, account: String) -> Vec<Effect> {
        let title = format!("Turn the calendar off for {}?", self.label_of(&account));
        let mut lines = vec![OFF_LINE.to_string()];
        lines.extend(self.drop_forecast(&account));
        let yes = Command::CalendarOff { account };
        let confirm = Confirm::new(&title, lines, yes);
        self.modal = Some(Modal::Confirm(confirm));
        Vec::new()
    }

    pub(super) fn turn_off(&mut self, account: String) -> Vec<Effect> {
        vec![self.ctx.link.disable(account)]
    }

    /// The open sign-in box takes the key: `c` copies the address, `Esc` closes the box and
    /// cancels the sign-in, whose wait then says it was cancelled.
    pub(super) fn sign_in_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(sign_in) = &self.sign_in else {
            return Vec::new();
        };
        match SignIn::key(key) {
            SignInKey::Copy => vec![Effect::Copy(sign_in.url.clone())],
            SignInKey::Cancel => {
                let id = sign_in.id.clone();
                self.sign_in = None;
                vec![self.ctx.link.cancel(id)]
            }
            SignInKey::Stay => Vec::new(),
        }
    }

    pub(super) fn calendar_event(&mut self, event: CalendarEvent) -> Vec<Effect> {
        match event {
            CalendarEvent::Begun { account, result } => match result {
                Ok(begun) => return self.begun(account, begun),
                Err(error) => self.failed(&error),
            },
            CalendarEvent::Waited { account, result } => self.waited(&account, result),
            // The wait reports how the cancelled sign-in ended.
            CalendarEvent::Cancelled { result: Ok(_) } => {}
            CalendarEvent::Cancelled { result: Err(error) } => self.failed(&error),
            CalendarEvent::Disabled { account, result } => match result {
                Ok(answer) => {
                    let label = self.label_of(&account);
                    let text = match answer.dropped {
                        0 => format!("Calendar off for {label}."),
                        dropped => format!("Calendar off for {label}; {}", dropped_line(dropped)),
                    };
                    self.status.notify(text, self.tick);
                }
                Err(error) => self.failed(&error),
            },
            CalendarEvent::Listed { id, result } => self.listed(id, result),
            CalendarEvent::Events { id, range, result } => {
                self.events_read(id, range, result);
                return self.read_note_if_due();
            }
            CalendarEvent::Event { id, result } => {
                self.event_read(id, result.map(|got| *got));
                return self.read_note_if_due();
            }
            CalendarEvent::Writes { result } => self.writes_read(result),
            CalendarEvent::Retried { row, result } => self.retry_answered(row, result),
            CalendarEvent::Responded { seq, sent, result } => {
                return self.responded(seq, sent, result);
            }
            CalendarEvent::Undone { result } => self.undone(result),
            CalendarEvent::EventWrite(answer) => return self.event_written(answer),
            CalendarEvent::Notes(event) => return self.note_event(event),
        }
        Vec::new()
    }

    /// What `Effect::Copy` reported.
    pub(super) fn copied(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.status.notify(COPIED, self.tick),
            Err(reason) => {
                let text = format!(
                    "Could not copy: {}; the address is on screen",
                    escape(&reason)
                );
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }

    fn begun(&mut self, account: String, begun: BeginResponse) -> Vec<Effect> {
        let address = (self.accounts.iter().find(|a| a.name == account))
            .map(|a| a.address.clone())
            .unwrap_or_default();
        let wait = self.ctx.link.wait(account.clone(), begun.id.clone());
        let sign_in = SignIn::new(account, address, begun.id, begun.url);
        self.sign_in = Some(sign_in);
        vec![wait]
    }

    /// A sign-in ended: its box closes (a newer sign-in's box stays), and the outcome shows.
    fn waited(&mut self, account: &str, result: Result<WaitResponse, OpError>) {
        let ours = self.sign_in.as_ref().is_some_and(|s| match &result {
            Ok(answer) => s.id == answer.id,
            Err(_) => s.account == account,
        });
        if ours {
            self.sign_in = None;
        }
        match result.map(|answer| answer.state) {
            Ok(PendingState::Done { .. }) => {
                let text = format!(
                    "Calendar on for {}; its calendars appear after the next sync.",
                    self.label_of(account)
                );
                self.status.notify(text, self.tick);
            }
            Ok(PendingState::Failed { error }) | Err(error) => self.failed(&error),
            Ok(PendingState::Cancelled) => self.status.notify(CANCELLED, self.tick),
            // The wait asks again until the state is final.
            Ok(PendingState::Waiting | PendingState::Saving) => {}
        }
    }

    fn failed(&mut self, error: &OpError) {
        let text = error_line(error);
        self.status.error(text, self.ctx.clock.now(), self.tick);
    }

    /// The account's label, escaped; its name when it is not in the config.
    fn label_of(&self, account: &str) -> String {
        let entry = self.accounts.iter().find(|a| a.name == account);
        escape(entry.map_or(account, |a| a.label.as_str()))
    }
}
