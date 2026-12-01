//! The date cursor and the view. The calendar keys move the cursor by a day, a week, a month or
//! week, to the first or last day, to today or to a typed date, or switch between Month and
//! Week; the grid always shows the month or week holding the cursor.

use jiff::civil::Date;

use super::CalendarScreen;
use super::dates::{GridView, Step, step};
use crate::tui::app::Effect;
use crate::tui::keys::Action;
use crate::tui::modals::prompt::{Check, Make};
use crate::tui::modals::{Command, Modal, TextPrompt};
use crate::tui::snooze::{TRY_DAY, parse_day};

/// The go-to prompt's title, label and hint: its `Enter` goes rather than saves.
const GO_TO_TITLE: &str = "Go to a date";
const GO_TO_LABEL: &str = "Date: ";
const GO_TO_HINT: &str = "Enter go · Esc cancel";

/// Where the cursor is and which grid shows it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Nav {
    /// Set to today on the first showing, then kept across switches.
    pub(super) cursor: Option<Date>,
    pub(super) view: GridView,
}

impl Nav {
    /// The cursor's day move `action` stands for, or `None` when it is not one.
    fn step_of(action: Action) -> Option<Step> {
        match action {
            Action::CalendarLeft => Some(Step::Left),
            Action::CalendarRight => Some(Step::Right),
            Action::CalendarUp => Some(Step::Up),
            Action::CalendarDown => Some(Step::Down),
            Action::CalendarPrevPeriod => Some(Step::PrevPeriod),
            Action::CalendarNextPeriod => Some(Step::NextPeriod),
            Action::CalendarFirst => Some(Step::First),
            Action::CalendarLast => Some(Step::Last),
            _ => None,
        }
    }
}

/// Whether `action` is one of the grid's keys: they act only while the grid is shown.
pub(super) fn is_grid_key(action: Action) -> bool {
    Nav::step_of(action).is_some()
        || matches!(
            action,
            Action::CalendarToday
                | Action::CalendarGoTo
                | Action::CalendarMonth
                | Action::CalendarWeek
        )
}

impl CalendarScreen {
    /// The cursor's day: today until the first showing sets it.
    pub(super) fn cursor(&self) -> Option<Date> {
        self.nav.cursor.or_else(|| self.ctx.clock.today())
    }

    /// Put the cursor on today, as the first showing does.
    pub(super) fn cursor_to_today(&mut self) {
        self.nav.cursor = self.ctx.clock.today();
    }

    /// One of the grid's keys.
    pub(super) fn navigate(&mut self, action: Action) -> Vec<Effect> {
        if action == Action::CalendarGoTo {
            return self.ask_day();
        }
        let Some(cursor) = self.cursor() else {
            return Vec::new();
        };
        let moved = match action {
            Action::CalendarToday => self.ctx.clock.today(),
            Action::CalendarMonth => {
                self.nav.view = GridView::Month;
                Some(cursor)
            }
            Action::CalendarWeek => {
                self.nav.view = GridView::Week;
                Some(cursor)
            }
            _ => Nav::step_of(action).and_then(|s| step(cursor, s, self.nav.view)),
        };
        self.go_to(moved)
    }

    /// Move the cursor to `day` (a step past the dates jiff handles stays put); another day
    /// clears the chosen event, and a new month or week is read.
    pub(super) fn go_to(&mut self, day: Option<Date>) -> Vec<Effect> {
        if let Some(day) = day {
            if self.cursor() != Some(day) {
                self.unchoose();
            }
            self.nav.cursor = Some(day);
        }
        self.range_moved()
    }

    /// `g d`: mail's text prompt, asking for a day in a snooze's day words. `Enter` refuses
    /// text it cannot read in place, showing examples, as the snooze chooser does.
    fn ask_day(&mut self) -> Vec<Effect> {
        let clock = self.ctx.clock.clone();
        let check: Check = Box::new(move |text: &str| {
            let day = clock.today().and_then(|today| parse_day(text, today));
            day.map(|_| ()).ok_or_else(|| TRY_DAY.to_string())
        });
        let make: Make = Box::new(|text| Command::CalendarGoTo { text });
        let prompt = TextPrompt::new(GO_TO_TITLE, GO_TO_LABEL, "", check, make);
        self.modal = Some(Modal::Prompt(prompt.with_hint(GO_TO_HINT)));
        Vec::new()
    }

    /// The day the go-to prompt's `text` names, read against today as `Enter` was pressed.
    pub(super) fn go_to_typed(&mut self, text: &str) -> Vec<Effect> {
        let today = self.ctx.clock.today();
        self.go_to(today.and_then(|today| parse_day(text, today)))
    }
}
