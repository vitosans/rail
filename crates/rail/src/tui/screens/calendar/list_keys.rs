//! Day's and Agenda's keys: the grid's cursor keys act on the list. In Day `h`/`l` and the period
//! keys move a day, `j`/`k` do what `J`/`K` do within it, and the first and last keys choose its
//! first and last events. In Agenda the rows are the window's events, one per event and day, and
//! the keys choose among them: `j`/`k` (and `J`/`K`) the next or previous row across days, `h`/`l`
//! the first row of the day before or after that has events, and the first and last keys the
//! window's ends; each stops at the window's ends, as lists do. The cursor's day follows the
//! chosen row, so that the pair picks one row of an event over several days and the other views
//! open on that day. With nothing chosen the forward keys take the first row on or after the
//! cursor's day and the backward keys the last before it, else the nearest the other way. The
//! period keys move the window by `AGENDA_DAYS`, and `t` and `g d` start it on the day they go
//! to, the cursor on its first day.

use jiff::ToSpan;
use jiff::civil::Date;

use super::CalendarScreen;
use super::dates::{AGENDA_DAYS, Step};
use super::nav::ListView;
use super::place::by_day;
use crate::tui::app::Effect;

/// Where an Agenda key takes the choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Move {
    Next,
    Prev,
    NextDay,
    PrevDay,
    First,
    Last,
}

impl Move {
    /// The keys that go forward, which with nothing chosen look on or after the cursor's day.
    fn forward(self) -> bool {
        matches!(self, Self::Next | Self::NextDay)
    }
}

impl CalendarScreen {
    /// One of the grid's cursor keys in Day or Agenda.
    pub(super) fn list_step(&mut self, list: ListView, step: Step, cursor: Date) -> Vec<Effect> {
        match (list, agenda_move_of(step)) {
            (ListView::Day, _) => match step {
                Step::Left | Step::PrevPeriod => return self.go_to(cursor.yesterday().ok()),
                Step::Right | Step::NextPeriod => return self.go_to(cursor.tomorrow().ok()),
                Step::Up | Step::Down => self.step_choice(step == Step::Down),
                Step::First | Step::Last => self.choose_day_end(step == Step::Last),
            },
            (ListView::Agenda(_), Some(to)) => self.agenda_move(to),
            (ListView::Agenda(anchor), None) => {
                let days = i64::try_from(AGENDA_DAYS).unwrap_or_default();
                let days = if step == Step::NextPeriod {
                    days
                } else {
                    -days
                };
                return self.move_window(anchor.checked_add(days.days()).ok());
            }
        }
        self.read_event_if_due()
    }

    /// Day's first or `last` event chosen; while a new range is read the day lists nothing, and
    /// the choice stays.
    fn choose_day_end(&mut self, last: bool) {
        let ids: Vec<i64> = self.day_events().iter().map(|event| event.id).collect();
        let end = if last { ids.last() } else { ids.first() };
        if let Some(&id) = end {
            self.set_choice(Some(id));
        }
    }

    /// `t` or `g d` to `day`: in Agenda its window starts there.
    pub(super) fn go_to_day(&mut self, day: Option<Date>) -> Vec<Effect> {
        if matches!(self.nav.list, Some(ListView::Agenda(_))) {
            return self.move_window(day);
        }
        self.go_to(day)
    }

    /// Agenda's window starts on `day`, the cursor there too; another day clears the choice.
    fn move_window(&mut self, day: Option<Date>) -> Vec<Effect> {
        if let Some(day) = day {
            self.nav.list = Some(ListView::Agenda(day));
        }
        self.go_to(day)
    }

    /// Whether a move key has an event to choose: in Agenda one of its days', else one of the
    /// cursor's day's.
    pub(super) fn can_choose(&self) -> bool {
        if matches!(self.nav.list, Some(ListView::Agenda(_))) {
            return !self.agenda_rows().is_empty();
        }
        !self.day_events().is_empty()
    }

    /// Choose the row `to` takes Agenda to, the cursor's day following it.
    pub(super) fn agenda_move(&mut self, to: Move) {
        let rows = self.agenda_rows();
        let Some(cursor) = self.cursor() else {
            return;
        };
        let chosen =
            (self.choice.id).and_then(|id| rows.iter().position(|&row| row == (cursor, id)));
        let target = agenda_target(&rows, chosen, cursor, to).and_then(|at| rows.get(at));
        if let Some(&(day, id)) = target {
            self.nav.cursor = Some(day);
            self.set_choice(Some(id));
        }
    }

    /// Agenda's rows, `(day, event id)`, in its order: by day, then in the order `calendar.events`
    /// gives.
    fn agenda_rows(&self) -> Vec<(Date, i64)> {
        let Some(ListView::Agenda(anchor)) = self.nav.list else {
            return Vec::new();
        };
        let days = by_day(
            self.drawn_events(),
            self.ctx.clock.zone(),
            anchor,
            AGENDA_DAYS,
        );
        let rows = anchor
            .series(1.day())
            .zip(days)
            .flat_map(|(day, placed)| placed.into_iter().map(move |placed| (day, placed.event.id)));
        rows.collect()
    }
}

/// The Agenda move of one of the grid's cursor keys; the period keys move the window instead.
fn agenda_move_of(step: Step) -> Option<Move> {
    match step {
        Step::Down => Some(Move::Next),
        Step::Up => Some(Move::Prev),
        Step::Right => Some(Move::NextDay),
        Step::Left => Some(Move::PrevDay),
        Step::First => Some(Move::First),
        Step::Last => Some(Move::Last),
        Step::PrevPeriod | Step::NextPeriod => None,
    }
}

/// The row of `rows` (sorted by day) that `to` takes the choice to from the `chosen` row, or with
/// nothing chosen from the `cursor`'s day. `None` only when there are no rows.
fn agenda_target(
    rows: &[(Date, i64)],
    chosen: Option<usize>,
    cursor: Date,
    to: Move,
) -> Option<usize> {
    let last = rows.len().checked_sub(1)?;
    let day_of = |at: usize| rows.get(at).map(|&(day, _)| day);
    match (to, chosen) {
        (Move::First, _) => Some(0),
        (Move::Last, _) => Some(last),
        (_, None) => {
            let on_or_after = rows.iter().position(|&(day, _)| day >= cursor);
            let before = rows.iter().rposition(|&(day, _)| day < cursor);
            if to.forward() {
                on_or_after.or(before)
            } else {
                before.or(on_or_after)
            }
        }
        (Move::Next, Some(at)) => Some((at + 1).min(last)),
        (Move::Prev, Some(at)) => Some(at.saturating_sub(1)),
        (Move::NextDay, Some(at)) => {
            let after = day_of(at).and_then(|day| rows.iter().position(|&(next, _)| next > day));
            after.or(Some(at))
        }
        (Move::PrevDay, Some(at)) => {
            let earlier = day_of(at).and_then(|day| rows.iter().rposition(|&(prev, _)| prev < day));
            let first_of = earlier
                .and_then(day_of)
                .and_then(|prev| rows.iter().position(|&(d, _)| d == prev));
            first_of.or(Some(at))
        }
    }
}
