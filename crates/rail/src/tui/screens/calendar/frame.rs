//! Drawing the calendar screen through mail's own draw code: the header, one body pane, the
//! hint bar, the open modal, a new event's review box and the sign-in box over them. It boxes
//! from mail's split threshold,
//! as mail does, so parts drop at the same sizes as mail's. Over the grid, or Day's or Agenda's
//! list in its place, the header names the shown month, week, day or days and the hint bar gives
//! the grid's keys; at split widths the inspector (`inspector.rs`) takes the columns on the right.

use jiff::civil::Date;
use rail_core::ops::EventSummary;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use super::CalendarScreen;
use super::cell::Look;
use super::dates::{GridView, agenda_title, day_title, title};
use super::glyphs::GridGlyphs;
use super::layout::{self as grid_layout, Drawn, box_style, grid_lines, join_box};
use super::month::{GridDays, month_grid};
use super::nav::ListView;
use super::note_rows::NotesIndex;
use super::status::{account_part, calendar_of, summary};
use super::week::week_grid;
use crate::tui::keys::{Action, View};
use crate::tui::screens::mail::header::{Header, Slot, render_header};
use crate::tui::screens::mail::hints::{Bar, Hint, render_hints};
use crate::tui::screens::mail::{Glyphs, layout};
use crate::tui::text::escape;
use crate::tui::theme::Theme;

/// What goes between the header's parts, as mail's header joins its own.
const TITLE_SEP: &str = " · ";
/// The body when the clock's zone has no IANA name, and how to give it one.
pub(super) const NO_ZONE_NAME: &str = "Rail can't tell your time zone's name.";
const START_WITH_TZ: &str = "Start it with `TZ` set, for example `TZ=Europe/Berlin`.";

/// What the body shows: one of the states without a grid, or the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Body {
    /// The daemon has not sent its statuses yet.
    Loading,
    /// No account has its calendar on.
    NoneOn,
    /// Every calendar that is on waits for its first pass.
    FirstSync,
    /// A calendar has synced, but the clock's zone has no IANA name, which `calendar.events`
    /// needs: nothing is read, and the body says how to start Rail.
    NoZoneName,
    /// At least one calendar has synced: the grid.
    Events,
}

impl CalendarScreen {
    pub(super) fn render(&self, frame: &mut Frame, theme: &Theme) {
        let area = frame.area();
        self.choice.width.set(area.width);
        let boxed = layout::bordered(area.width, self.ctx.split_threshold);
        let parts = layout::areas(area, false, boxed, self.ctx.hints);
        let body = self.body();
        let header = self.header(layout::header_boxed(parts.header), body);
        render_header(frame, parts.header, theme, &header);
        self.render_body(frame, parts.body, theme, boxed);
        render_hints(
            frame,
            parts.hints,
            theme,
            &self.bar(theme, body),
            self.ctx.icons,
        );
        if let Some(modal) = &self.modal {
            modal.render(frame, area, theme);
        }
        if let Some(review) = self.editing.review() {
            review.render(frame, area, theme);
        }
        if let Some(sign_in) = &self.sign_in {
            sign_in.render(frame, area, theme);
        }
    }

    /// `Calendar` on the left (with mail's bar when the header is not boxed), over the grid or a
    /// list followed by its title and the read's note; the calendar summary on the right, no
    /// search slot.
    fn header(&self, boxed: bool, body: Body) -> Header {
        let glyphs = Glyphs::of(self.ctx.icons);
        let bar = if boxed { "" } else { glyphs.bar };
        let mut left = format!("{bar}Calendar");
        if let (Body::Events, Some(cursor)) = (body, self.cursor()) {
            left.push_str(TITLE_SEP);
            left.push_str(&self.shown_title(cursor));
            for note in self.title_notes() {
                left.push_str(TITLE_SEP);
                left.push_str(note);
            }
        }
        Header {
            left,
            selected: None,
            more: false,
            slot: Slot::None,
            right: summary(
                &self.status,
                &self.accounts,
                &glyphs,
                &self.ctx.keymap,
                &self.ctx.clock,
            ),
            clock: self
                .ctx
                .show_clock
                .then(|| self.ctx.clock.short(self.ctx.clock.now())),
            icons: self.ctx.icons,
        }
    }

    /// The header's title for what is shown: the month or week, the day, or Agenda's days.
    fn shown_title(&self, cursor: Date) -> String {
        match self.nav.list {
            None => title(cursor, self.nav.view),
            Some(ListView::Day) => day_title(cursor, self.ctx.clock.today() == Some(cursor)),
            Some(ListView::Agenda(anchor)) => agenda_title(anchor),
        }
    }

    /// A pane, boxed where mail boxes its panes and a border fits, in the focus colour when
    /// `focused`; its inside.
    pub(super) fn pane(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        boxed: bool,
        focused: bool,
    ) -> Rect {
        if !boxed || !layout::fits_border(area) {
            return area;
        }
        let block = layout::pane_block(theme, self.ctx.icons, focused);
        let inside = block.inner(area);
        frame.render_widget(block, area);
        inside
    }

    pub(super) fn body(&self) -> Body {
        if !self.read {
            return Body::Loading;
        }
        let on: Vec<_> = self
            .accounts
            .iter()
            .filter_map(|a| calendar_of(&self.status, a))
            .collect();
        if on.is_empty() {
            Body::NoneOn
        } else if on.iter().all(|c| c.last_success_at.is_none()) {
            Body::FirstSync
        } else if self.ctx.clock.zone().iana_name().is_none() {
            Body::NoZoneName
        } else {
            Body::Events
        }
    }

    fn render_body(&self, frame: &mut Frame, area: Rect, theme: &Theme, boxed: bool) {
        let lines = match self.body() {
            Body::Loading => vec![Line::styled("Loading…", theme.muted)],
            Body::NoneOn => {
                let palette = self.ctx.keymap.label(Action::GlobalPalette);
                vec![
                    Line::styled("No account has the calendar on.", theme.muted),
                    Line::styled(
                        format!(
                            "Press {palette} and choose Turn the calendar on, or run \
                             `rail calendar enable <account>`."
                        ),
                        theme.muted,
                    ),
                ]
            }
            Body::FirstSync => vec![Line::styled(
                "Waiting for the first calendar sync…",
                theme.muted,
            )],
            Body::NoZoneName => vec![
                Line::styled(NO_ZONE_NAME, theme.error),
                Line::styled(START_WITH_TZ, theme.error),
            ],
            Body::Events => return self.render_grid(frame, area, theme, boxed),
        };
        let inside = self.pane(frame, area, theme, boxed, true);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inside);
    }

    /// The grid in its rectangle, boxed where the frame boxes, its rules joined to the box, and
    /// the inspector on its right at split widths; the focused pane's box and joins carry the
    /// focus colour. Below the split the inspector, while it has focus, takes the whole body.
    fn render_grid(&self, frame: &mut Frame, area: Rect, theme: &Theme, boxed: bool) {
        let (grid, inspector) = grid_layout::split(area, self.ctx.split_threshold);
        let focused = !self.choice.focused;
        if inspector.is_none() && !focused {
            self.render_inspector(frame, area, theme, boxed);
            return;
        }
        let notes = self.notes_index();
        let inside = self.pane(frame, grid, theme, boxed, focused);
        let drawn = self.grid(inside, theme, &notes);
        let filled = drawn.lines.len() == usize::from(inside.height);
        frame.render_widget(Paragraph::new(drawn.lines), inside);
        if inside != grid && filled {
            let rules = grid_lines(self.ctx.icons);
            let style = box_style(theme, focused);
            join_box(frame.buffer_mut(), grid, &drawn.joins, &rules, style);
        }
        if let Some(inspector) = inspector {
            self.render_inspector_with(frame, inspector, theme, boxed, &notes);
        }
    }

    /// The month or week holding the cursor in `area`, the read events placed on it, or Day's or
    /// Agenda's list in its place, with the draw's `notes`.
    fn grid(&self, area: Rect, theme: &Theme, notes: &NotesIndex<'_>) -> Drawn {
        let (Some(cursor), Some(today)) = (self.cursor(), self.ctx.clock.today()) else {
            return Drawn::default();
        };
        let color_of = |event: &EventSummary| self.slot_of(event, theme);
        let synced = |day: Date| self.day_is_synced(day);
        let look = Look {
            theme,
            glyphs: GridGlyphs::of(self.ctx.icons),
            clock: &self.ctx.clock,
            color_of: &color_of,
            view: self.nav.view,
        };
        if let Some(list) = self.nav.list {
            let (cols, rows) = (area.width, area.height);
            let lines = match list {
                ListView::Day => self.day_lines(cursor, cols, rows, notes, &look),
                ListView::Agenda(anchor) => self.agenda_lines(anchor, cols, rows, notes, &look),
            };
            return Drawn {
                lines,
                ..Drawn::default()
            };
        }
        let days = GridDays {
            cursor,
            today,
            events: self.drawn_events(),
            zone: self.ctx.clock.zone(),
            synced: &synced,
            rules: grid_lines(self.ctx.icons),
            chosen: self.choice.id,
            marked: &|day| notes.marked(day),
        };
        match self.nav.view {
            GridView::Month => month_grid(&days, area.width, area.height, &look),
            GridView::Week => week_grid(&days, area.width, area.height, &look),
        }
    }

    /// The focused pane's hints, then each account whose calendar is on, in its colour, on the
    /// right.
    fn bar(&self, theme: &Theme, body: Body) -> Bar<'_> {
        let glyphs = Glyphs::of(self.ctx.icons);
        let right = self
            .accounts
            .iter()
            .enumerate()
            .filter_map(|(i, account)| {
                let calendar = calendar_of(&self.status, account)?;
                let color = account.color.unwrap_or_else(|| theme.account_color(i));
                Some((
                    color,
                    account_part(&escape(&account.label), calendar, &glyphs),
                ))
            })
            .collect();
        Bar {
            hints: self.hints(body),
            show_hints: self.ctx.hints,
            notice: self
                .status
                .notice()
                .map(|t| (t, self.status.notice_is_error())),
            dot: glyphs.account,
            right,
            training: false,
        }
    }

    /// `? help` last. While the inspector has focus the Event view's keys, `a note` after the
    /// event pair; else `C mail` first (the way back cannot be guessed), and over the grid or a
    /// list `Enter open`, `n new`, `a note`, the other view (`w week` over Month, else
    /// `m month`), today and the go-to prompt.
    fn hints(&self, body: Body) -> Vec<Hint> {
        let keys = &self.ctx.keymap;
        let word = |key: String, word: &str| Hint {
            key,
            word: word.to_string(),
        };
        let hint = |action: Action, text: &str| word(keys.label(action), text);
        let mut hints = if self.views()[0] == View::Event {
            // `J/K`, as mail's hints pair two keys.
            let (next, prev) = (Action::CalendarNextEvent, Action::CalendarPrevEvent);
            let pair = format!("{}/{}", keys.label(next), keys.label(prev));
            vec![
                word(pair, "event"),
                hint(Action::CalendarNote, "note"),
                hint(Action::CalendarJoin, "join"),
                hint(Action::EventBack, "back"),
            ]
        } else if body == Body::Events {
            let other = match (self.nav.view, self.nav.list) {
                (GridView::Month, None) => hint(Action::CalendarWeek, "week"),
                _ => hint(Action::CalendarMonth, "month"),
            };
            vec![
                hint(Action::CalendarSwitch, "mail"),
                hint(Action::CalendarOpen, "open"),
                hint(Action::CalendarNew, "new"),
                hint(Action::CalendarNote, "note"),
                other,
                hint(Action::CalendarToday, "today"),
                hint(Action::CalendarGoTo, "go to"),
            ]
        } else {
            vec![hint(Action::CalendarSwitch, "mail")]
        };
        hints.push(hint(Action::GlobalHelp, "help"));
        hints
    }
}
