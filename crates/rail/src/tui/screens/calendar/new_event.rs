//! `n` (`calendar.new`): the calendars that take new events, a picker when there are several,
//! and the new event's file, written from the template on the cursor's date and opened in the
//! editor.

use std::time::SystemTime;

use rail_core::ops::CalendarInfo;

use super::CalendarScreen;
use super::editing::Opened;
use crate::tui::app::Effect;
use crate::tui::event_file::disk::{self, EventFile};
use crate::tui::event_file::template::{NEW_EVENT_MINUTES, default_start, template};
use crate::tui::event_file::{FileContext, FileMode};
use crate::tui::keys::Action;
use crate::tui::modals::{Modal, Picker, PickerItem, PickerKind};
use crate::tui::text::escape;

const NO_CALENDAR: &str = "No calendar here takes new events: turn the calendar on for an \
    account with a calendar you can write to.";
const UNREAD: &str = "Rail is still reading your calendars; try again in a moment.";

impl CalendarScreen {
    /// The first key `calendar.new` has, as hints name it; `None` while it has none.
    pub(super) fn new_key(&self) -> Option<String> {
        let keys = self.ctx.keymap.bindings(Action::CalendarNew);
        keys.first().map(ToString::to_string)
    }

    /// `n`: the calendars `calendar.list` gave that take new events, of the accounts Rail has,
    /// in its order; none gives the notice, one opens the editor, several the picker. Before
    /// the list has answered, `n` says so.
    pub(super) fn new_event(&mut self) -> Vec<Effect> {
        if let Some(asked) = self.calendars_unread() {
            self.status.notify(UNREAD, self.tick);
            return asked;
        }
        let accounts = &self.accounts;
        let choices: Vec<CalendarInfo> = (self.calendars().iter())
            .filter(|calendar| calendar.can_write)
            .filter(|calendar| accounts.iter().any(|a| a.name == calendar.account))
            .cloned()
            .collect();
        match choices.as_slice() {
            [] => self.status.notify(NO_CALENDAR, self.tick),
            [only] => return self.open_new(only.clone()),
            _ => self.pick_calendar(choices),
        }
        Vec::new()
    }

    /// The picker: `<name> · <account label>` per calendar, the first row highlighted.
    fn pick_calendar(&mut self, choices: Vec<CalendarInfo>) {
        let items = choices.iter().enumerate().map(|(index, calendar)| {
            let entry = self.accounts.iter().find(|a| a.name == calendar.account);
            let label = entry.map_or(calendar.account.as_str(), |a| a.label.as_str());
            PickerItem {
                id: i64::try_from(index).unwrap_or(i64::MAX),
                name: format!("{} · {label}", calendar.name.get()),
                checked: false,
                swatch: Vec::new(),
            }
        });
        let picker = Picker::new(PickerKind::Calendar, items.collect());
        self.modal = Some(Modal::Picker(picker));
        self.editing.choices = choices;
    }

    /// The picker's answer: the calendar at `index` among those it listed.
    pub(super) fn new_event_in(&mut self, index: usize) -> Vec<Effect> {
        let choices = std::mem::take(&mut self.editing.choices);
        match choices.into_iter().nth(index) {
            Some(calendar) => self.open_new(calendar),
            None => Vec::new(),
        }
    }

    /// The template for `calendar` on the cursor's date, written after the old files are
    /// swept, and the editor on it. `n` acts only over the grid, which needs the zone's name
    /// and a day: without them there is nothing to write.
    fn open_new(&mut self, calendar: CalendarInfo) -> Vec<Effect> {
        let account = self.accounts.iter().find(|a| a.name == calendar.account);
        let now = self.ctx.clock.zoned(self.ctx.clock.now());
        let (Some(account), Some(zone), Some(date), Some(now)) =
            (account, self.zone_name(), self.cursor(), now)
        else {
            return Vec::new();
        };
        let context = FileContext {
            mode: FileMode::Create,
            zone,
            own_address: account.address.clone(),
            offer_meeting: calendar.can_meet == Some(true),
            provider: account.kind,
        };
        let start = default_start(date, &now);
        let template = template(date, start, NEW_EVENT_MINUTES, calendar.can_meet);
        let dir = self.ctx.paths.events_dir();
        disk::sweep(&dir, SystemTime::now());
        let key = format!("new-{}-{}", calendar.id, std::process::id());
        match EventFile::create(&dir, &key, &template) {
            Ok(file) => self.run_editor(Box::new(Opened {
                calendar,
                context,
                file,
                template,
            })),
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not write an event file");
                let text = format!(
                    "Could not write the event file: {}",
                    escape(&error.to_string())
                );
                self.status.error(text, self.ctx.clock.now(), self.tick);
                Vec::new()
            }
        }
    }
}
