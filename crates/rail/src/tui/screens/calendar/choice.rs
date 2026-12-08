//! The chosen event and where focus is. `J` and `K` choose within the cursor's day, in the order
//! `calendar.events` gives (`place.rs`), and stop at its ends; with nothing chosen `J` takes the
//! first and `K` the last. In Agenda they choose across its days, and the cursor's day follows
//! (`list_keys.rs`). `Enter` chooses the first when none is (in Agenda the row `j` would), then
//! focuses the inspector; `Tab` moves focus between the grid and the inspector, and `q` or `Esc`
//! in the inspector go back. A move to another day clears the choice, `m`, `w`, `d` and `A` keep
//! it, and `Esc` in the grid clears it. A range re-read that no longer has the event on the day
//! clears it without a notice.

use std::cell::Cell;

use rail_core::ops::{ErrorCode, EventDetail, EventSummary, OpError};

use super::CalendarScreen;
use super::details::Read;
use super::frame::Body;
use super::layout::beside;
use super::list_keys::Move;
use super::nav::ListView;
use super::note_read::Subject;
use super::place::by_day;
use crate::tui::app::Effect;
use crate::tui::keys::{Action, View};
use crate::tui::screens::mail::status::error_line;
use crate::tui::widgets::scroll_panel::{Scroll, ScrollPanel};

/// The keys while the grid has focus, its own view's first.
const GRID_VIEWS: [View; 2] = [View::Calendar, View::Global];
/// The keys while the inspector has focus.
const EVENT_VIEWS: [View; 2] = [View::Event, View::Global];

/// One event of the cursor's day, chosen, and whether the inspector has focus.
#[derive(Debug, Default)]
pub(super) struct Choice {
    /// The chosen event's id, on the cursor's day.
    pub(super) id: Option<i64>,
    /// The inspector has focus: the keys read the Event view.
    pub(super) focused: bool,
    /// How far the details are scrolled; back at the top for each new choice.
    pub(super) scroll: ScrollPanel,
    /// The chosen event's `calendar.event` read.
    pub(super) detail: Detail,
    /// The terminal's width in the last frame drawn or the last resize: whether the inspector
    /// sits beside the grid.
    pub(super) width: Cell<u16>,
    /// The details' wrapped rows and their height in the last frame drawn: how far the scroll
    /// keys move.
    pub(super) extent: Cell<(u16, u16)>,
}

/// `calendar.event` for the chosen event: the newest request and the answer held.
#[derive(Debug, Default)]
pub(super) struct Detail {
    /// The last request number given: its own counter, as the range reads have theirs.
    next: u64,
    /// The newest request, while unanswered: an answer to another is stale.
    asked: Option<u64>,
    /// The chosen event was asked for since it was chosen and since the last pass.
    current: bool,
    /// The chosen event's answer.
    pub(super) held: Option<EventDetail>,
    /// The last read failed; an answer held from before stays.
    pub(super) failed: bool,
}

impl Detail {
    /// A new choice: nothing asked for or held yet. The counter goes on.
    fn forget(&mut self) {
        *self = Self {
            next: self.next,
            ..Self::default()
        };
    }

    /// Where the read stands for the details: an answer held first, then a request out, then
    /// a failure; else nothing was asked, as while the daemon is away.
    pub(super) fn read(&self) -> Read<'_> {
        match (&self.held, self.asked, self.failed) {
            (Some(held), _, _) => Read::Held(held),
            (None, Some(_), _) => Read::Pending,
            (None, None, true) => Read::Failed,
            (None, None, false) => Read::NotAsked,
        }
    }
}

/// Whether `action` is one of the choice's keys: like the grid's, they act only over the grid.
pub(super) fn is_choice_key(action: Action) -> bool {
    matches!(
        action,
        Action::CalendarNextEvent
            | Action::CalendarPrevEvent
            | Action::CalendarOpen
            | Action::CalendarFocus
            | Action::CalendarUnchoose
            | Action::EventBack
    ) || scroll_step(action).is_some()
}

/// The details' scroll step an Event view key takes.
fn scroll_step(action: Action) -> Option<Scroll> {
    match action {
        Action::EventDown => Some(Scroll::Down),
        Action::EventUp => Some(Scroll::Up),
        Action::EventPageDown => Some(Scroll::PageDown),
        Action::EventPageUp => Some(Scroll::PageUp),
        Action::EventTop => Some(Scroll::Top),
        Action::EventBottom => Some(Scroll::Bottom),
        _ => None,
    }
}

impl CalendarScreen {
    /// The keys read now: the Event view's while the inspector has focus over the grid, else
    /// the calendar's.
    pub(super) fn views(&self) -> [View; 2] {
        if self.choice.focused && self.body() == Body::Events {
            EVENT_VIEWS
        } else {
            GRID_VIEWS
        }
    }

    /// The cursor's day's events, in the order `calendar.events` gives.
    pub(super) fn day_events(&self) -> Vec<&EventSummary> {
        let Some(cursor) = self.cursor() else {
            return Vec::new();
        };
        let mut days = by_day(self.drawn_events(), self.ctx.clock.zone(), cursor, 1);
        let day = days.pop().unwrap_or_default();
        day.into_iter().map(|placed| placed.event).collect()
    }

    /// The chosen event as the details show it and `g j` joins it: on the cursor's day, or,
    /// while a new range is read and the day lists nothing, as its held answer gave it.
    pub(super) fn chosen_event(&self) -> Option<&EventSummary> {
        let id = self.choice.id?;
        let held = (self.choice.detail.held.as_ref()).map(|held| &held.event);
        let on_day = self.day_events().into_iter().find(|event| event.id == id);
        on_day.or(held.filter(|event| event.id == id))
    }

    /// One of the choice's keys.
    pub(super) fn choose(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::CalendarNextEvent => self.step_choice(true),
            Action::CalendarPrevEvent => self.step_choice(false),
            Action::CalendarOpen => {
                if self.choice.id.is_none() {
                    self.choose_on_open();
                }
                self.choice.focused = true;
            }
            Action::CalendarFocus => self.choice.focused = !self.choice.focused,
            Action::CalendarUnchoose => self.unchoose(),
            Action::EventBack => self.choice.focused = false,
            scroll => {
                if let Some(step) = scroll_step(scroll) {
                    let (rows, page) = self.choice.extent.get();
                    self.choice.scroll.scroll(step, rows, page);
                }
            }
        }
        self.read_event_if_due()
    }

    /// `Enter` with nothing chosen: the day's first event, or in Agenda the row `j` would take.
    fn choose_on_open(&mut self) {
        if matches!(self.nav.list, Some(ListView::Agenda(_))) {
            return self.agenda_move(Move::Next);
        }
        let first = self.day_events().first().map(|event| event.id);
        self.set_choice(first);
    }

    /// `J` (`forward`) or `K`: the next or previous event of the day, stopping at its ends; from
    /// nothing, the first or the last. In Agenda, the next or previous row across days
    /// (`list_keys.rs`). While a new range is read the day lists nothing, and the choice stays.
    pub(super) fn step_choice(&mut self, forward: bool) {
        if matches!(self.nav.list, Some(ListView::Agenda(_))) {
            return self.agenda_move(if forward { Move::Next } else { Move::Prev });
        }
        let ids: Vec<i64> = self.day_events().iter().map(|event| event.id).collect();
        if ids.is_empty() {
            return;
        }
        let at = self
            .choice
            .id
            .and_then(|id| ids.iter().position(|&i| i == id));
        let next = match (at, forward) {
            (None, true) => ids.first(),
            (None, false) => ids.last(),
            (Some(i), true) => ids.get(i + 1).or(ids.get(i)),
            (Some(i), false) => ids.get(i.saturating_sub(1)),
        };
        self.set_choice(next.copied());
    }

    /// Choose `id`; a new choice shows its details from the top, and an answer to a request for
    /// the one before is stale.
    pub(super) fn set_choice(&mut self, id: Option<i64>) {
        if id != self.choice.id {
            self.choice.id = id;
            self.choice.scroll = ScrollPanel::default();
            self.choice.detail.forget();
            self.drop_read();
        }
    }

    /// Nothing chosen; focus stays where it is.
    pub(super) fn unchoose(&mut self) {
        self.set_choice(None);
    }

    /// After a move: a details' subject other than `before`, the one before it, shows from the top,
    /// and a note read for `before` is dropped.
    pub(super) fn subject_moved(&mut self, before: Option<Subject>) {
        if self.note_subject() != before {
            self.choice.scroll = ScrollPanel::default();
            self.drop_note_read();
        }
    }

    /// After a range read: a choice no longer on the cursor's day is cleared, without a notice.
    pub(super) fn keep_choice(&mut self) {
        let Some(id) = self.choice.id else {
            return;
        };
        let gone = !self.day_events().iter().any(|event| event.id == id);
        if gone {
            self.unchoose();
        }
    }

    /// The terminal is `width` columns wide now: the details may have come beside the grid.
    pub(super) fn resized(&mut self, width: u16) -> Vec<Effect> {
        self.choice.width.set(width);
        self.read_event_if_due()
    }

    /// Whether the details show: beside the grid at split widths, else while the inspector
    /// has focus, over the whole body.
    pub(super) fn details_show(&self) -> bool {
        self.choice.focused || beside(self.choice.width.get(), self.ctx.split_threshold)
    }

    /// `calendar.event` for the chosen event, when its details show over a shown grid and it
    /// was not asked for since it was chosen or since the last range read; then the details'
    /// note, when it is due (`note_read.rs`).
    pub(super) fn read_event_if_due(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        let due = !self.choice.detail.current && self.details_show() && self.grid_shown();
        if let Some(event) = self.choice.id.filter(|_| due) {
            let detail = &mut self.choice.detail;
            detail.next += 1;
            detail.asked = Some(detail.next);
            detail.current = true;
            effects.push(self.ctx.link.event(detail.next, event));
        }
        effects.extend(self.read_note_if_due());
        effects
    }

    /// The range is read again, so the chosen event and the details' note are too.
    pub(super) fn reread_event(&mut self) -> Vec<Effect> {
        self.choice.detail.current = false;
        self.note_stale();
        self.read_event_if_due()
    }

    /// `calendar.event`'s answer, unless a newer request is out. An event the daemon no longer
    /// has clears the choice without a notice, as a range re-read does.
    pub(super) fn event_read(&mut self, id: u64, result: Result<EventDetail, OpError>) {
        if self.choice.detail.asked != Some(id) {
            return;
        }
        self.choice.detail.asked = None;
        match result {
            Ok(detail) => {
                self.choice.detail.held = Some(detail);
                self.choice.detail.failed = false;
            }
            Err(error) if error.code == ErrorCode::NotFound => self.unchoose(),
            Err(error) => {
                tracing::warn!(code = ?error.code, "a calendar event read failed");
                let text = format!("Could not read the event: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
                self.choice.detail.failed = true;
            }
        }
    }
}
