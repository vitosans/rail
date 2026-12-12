//! The calendar's palette: its keys' actions and the global ones, mail's "Show recent errors",
//! then, per account once the daemon has said which calendars are on, "Turn the calendar on"
//! or "off" for it.

use super::CalendarScreen;
use super::status::calendar_of;
use crate::tui::app::Effect;
use crate::tui::keys::Action;
use crate::tui::modals::{ErrorList, Modal, PaletteEntry, Target};

/// `:errors`, in mail's words.
const SHOW_ERRORS: &str = "Show recent errors";

impl CalendarScreen {
    pub(super) fn palette_entries(&self) -> Vec<PaletteEntry> {
        let views = self.views();
        let mut entries: Vec<PaletteEntry> = Action::ALL
            .iter()
            .filter(|a| a.views().iter().any(|v| views.contains(v)))
            .map(|&a| PaletteEntry {
                text: a.description().to_string(),
                search: format!("{} {}", a.description(), a.id()),
                key: self.ctx.keymap.label(a),
                target: Target::Action(a),
            })
            .collect();
        entries.push(PaletteEntry {
            text: SHOW_ERRORS.to_string(),
            search: format!("errors {SHOW_ERRORS}"),
            key: String::new(),
            target: Target::Errors,
        });
        if self.read {
            entries.extend(self.account_entries());
        }
        entries
    }

    /// One entry per account: off when its calendar is on, on when it is not. The label is
    /// raw, as the palette's entries are; it escapes them when drawn.
    fn account_entries(&self) -> Vec<PaletteEntry> {
        self.accounts
            .iter()
            .map(|a| {
                let account = a.name.clone();
                let (word, id, target) = if calendar_of(&self.status, a).is_some() {
                    ("off", "calendar-off", Target::CalendarOff { account })
                } else {
                    ("on", "calendar-on", Target::CalendarOn { account })
                };
                let text = format!("Turn the calendar {word} for {}", a.label);
                PaletteEntry {
                    search: format!("{id} {text} {} {} {}", a.label, a.name, a.address),
                    text,
                    key: String::new(),
                    target,
                }
            })
            .collect()
    }

    pub(super) fn run_palette(&mut self, target: Target) -> Vec<Effect> {
        match target {
            Target::Action(action) => self.act(action),
            Target::CalendarOn { account } => self.turn_on(account),
            Target::CalendarOff { account } => self.ask_off(account),
            Target::Errors => {
                let rows = self.status.error_rows(&self.ctx.clock);
                self.modal = Some(Modal::Errors(ErrorList::with_retries(rows, self.ctx.icons)));
                Vec::new()
            }
            // Mail's entries: the calendar's palette offers none of them.
            _ => Vec::new(),
        }
    }
}
