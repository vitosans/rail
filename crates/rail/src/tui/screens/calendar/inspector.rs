//! The inspector: the cursor's day as a list (`day_list.rs`) over the chosen event's details
//! (`details.rs`), a rule between them. Beside the grid at split widths it is boxed where the
//! frame boxes, its rule joined to the box; below them it opens over the whole body while it has
//! focus. The list takes `INSPECTOR_LIST_PERCENT` of the rows and the details the rest; under
//! `MIN_LIST_ROWS` rows, and in Day and Agenda, whose body is the list, the details show alone.
//! The details scroll by the Event view's keys, a scrollbar on their right, and their muted lines
//! are restyled once the text is drawn. With nothing chosen but an event to choose (in Agenda,
//! any of its days'), the details say how to choose.

use rail_core::ops::EventSummary;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::CalendarScreen;
use super::cell::Look;
use super::day_list::{DayList, day_list};
use super::details::{ChangeKeys, DetailLine, Source, detail_lines};
use super::glyphs::GridGlyphs;
use super::layout::{
    INSPECTOR_LIST_PERCENT, Joins, MIN_LIST_ROWS, box_style, grid_lines, join_box,
};
use super::note_rows::{EventNote, NotesIndex};
use crate::tui::keys::Action;
use crate::tui::theme::Theme;
use crate::tui::widgets::scroll_panel::line_count;

/// The whole of the rows, against which `INSPECTOR_LIST_PERCENT` is a share.
const PERCENT: u32 = 100;
/// Under this many columns the details have no column for text beside their scrollbar, and
/// nothing is drawn.
const MIN_COLS: u16 = 2;
/// The details' scrollbar.
const BAR_COLS: u16 = 1;

impl CalendarScreen {
    /// The inspector alone in `area`, with the shown range's notes indexed for this draw.
    pub(super) fn render_inspector(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        boxed: bool,
    ) {
        self.render_inspector_with(frame, area, theme, boxed, &self.notes_index());
    }

    /// The inspector in `area` with the draw's `notes`, boxed when `boxed` and a border fits;
    /// the box and the rule's joins carry the focus colour while the inspector has focus.
    pub(super) fn render_inspector_with(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        boxed: bool,
        notes: &NotesIndex,
    ) {
        if area.width < MIN_COLS {
            return;
        }
        let focused = self.choice.focused;
        let inside = self.pane(frame, area, theme, boxed, focused);
        let [list, rule, details] = parts(inside, self.nav.list.is_none());
        frame.render_widget(Paragraph::new(self.list_lines(list, theme, notes)), list);
        let rules = grid_lines(self.ctx.icons);
        let across = rules.horizontal.repeat(usize::from(rule.width));
        frame.render_widget(Paragraph::new(Line::styled(across, theme.border)), rule);
        if inside != area && rule.height > 0 {
            let joins = Joins {
                cols: Vec::new(),
                rows: vec![rule.y - inside.y],
            };
            let style = box_style(theme, focused);
            join_box(frame.buffer_mut(), area, &joins, &rules, style);
        }
        self.render_details(frame, details, theme, notes);
    }

    /// The cursor's day's list in `area`, with its `notes`.
    fn list_lines(&self, area: Rect, theme: &Theme, notes: &NotesIndex) -> Vec<Line<'static>> {
        let Some(day) = self.cursor() else {
            return Vec::new();
        };
        let events = self.day_events();
        let color_of = |event: &EventSummary| self.slot_of(event, theme);
        let look = Look {
            theme,
            glyphs: GridGlyphs::of(self.ctx.icons),
            clock: &self.ctx.clock,
            color_of: &color_of,
            view: self.nav.view,
        };
        let list = DayList {
            day,
            today: self.ctx.clock.today() == Some(day),
            synced: self.day_is_synced(day),
            events: &events,
            read: self.range_read(),
            chosen: self.choice.id,
            focused: self.choice.focused,
            new_key: self.new_key(),
            notes: notes.day(day),
        };
        day_list(&list, area.width, area.height, &look)
    }

    /// The details in `area`, with the shown range's `notes`, scrolled, their scrollbar in its
    /// last column. The wrapped rows and the height are kept for the scroll keys.
    fn render_details(&self, frame: &mut Frame, area: Rect, theme: &Theme, notes: &NotesIndex) {
        let text_cols = area.width.saturating_sub(BAR_COLS);
        let lines = self.details_now(usize::from(text_cols), notes);
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        let text = texts.join("\n");
        (self.choice.extent).set((line_count(&text, text_cols), area.height));
        let scroll = self.choice.scroll;
        frame.render_widget(scroll.widget(&text, theme).icons(self.ctx.icons), area);
        let text_area = Rect {
            width: text_cols,
            ..area
        };
        let buf = frame.buffer_mut();
        mute(buf, text_area, &lines, scroll.offset(), theme.muted);
    }

    /// The chosen event's details; with nothing chosen, the cursor day's notes, then how to
    /// choose while there is an event to choose. An event that left the day while a new range is
    /// read keeps the details its answer gave.
    fn details_now(&self, cols: usize, notes: &NotesIndex) -> Vec<DetailLine> {
        if self.choice.id.is_none() {
            let mut lines = self.day_note_lines(notes);
            lines.extend(self.can_choose().then(|| self.choose_hint()));
            return lines;
        }
        let Some(event) = self.chosen_event() else {
            return Vec::new();
        };
        let keys = &self.ctx.keymap;
        let first = |action| keys.bindings(action).first().map(ToString::to_string);
        detail_lines(&Source {
            event,
            read: self.choice.detail.read(),
            calendar: self.calendar_info(event.calendar_id),
            clock: &self.ctx.clock,
            cols,
            answer_key: self.ctx.keymap.label(Action::CalendarAnswer),
            change_keys: ChangeKeys {
                edit: first(Action::CalendarEdit),
                delete: first(Action::CalendarDelete),
            },
            note: (self.detail_note()).map(|note| EventNote {
                note,
                key: self.note_key(),
            }),
        })
    }

    /// `J or K chooses an event`, and with the grid focused `; Enter opens it`, by the keys in
    /// force.
    fn choose_hint(&self) -> DetailLine {
        let keys = &self.ctx.keymap;
        let next = keys.label(Action::CalendarNextEvent);
        let prev = keys.label(Action::CalendarPrevEvent);
        let text = if self.choice.focused {
            format!("{next} or {prev} chooses an event.")
        } else {
            let open = keys.label(Action::CalendarOpen);
            format!("{next} or {prev} chooses an event; {open} opens it.")
        };
        DetailLine::muted(&text)
    }
}

/// The list's, the rule's and the details' rectangles in `area`, top to bottom. The list takes
/// `INSPECTOR_LIST_PERCENT` of the rows and the rule one; without the list, as in Day and Agenda
/// whose body is the list, or under `MIN_LIST_ROWS` rows, neither shows and the details take
/// them all.
fn parts(area: Rect, with_list: bool) -> [Rect; 3] {
    let share = u32::from(area.height) * INSPECTOR_LIST_PERCENT / PERCENT;
    let list_rows = if !with_list || area.height < MIN_LIST_ROWS {
        0
    } else {
        u16::try_from(share).unwrap_or(area.height)
    };
    let rule_rows = u16::from(list_rows > 0);
    let list = Rect {
        height: list_rows,
        ..area
    };
    let rule = Rect {
        y: area.y + list_rows,
        height: rule_rows,
        ..area
    };
    let details = Rect {
        y: rule.y + rule_rows,
        height: area.height - list_rows - rule_rows,
        ..area
    };
    [list, rule, details]
}

/// Give `style` to the rows of the muted `lines` that show in `area`, the text scrolled by
/// `offset` wrapped rows. A line takes the rows `line_count` gives it, a blank line one.
fn mute(buf: &mut Buffer, area: Rect, lines: &[DetailLine], offset: u16, style: Style) {
    let bottom = offset.saturating_add(area.height);
    let mut top: u16 = 0;
    for line in lines {
        let rows = line_count(&line.text, area.width).max(1);
        let (from, to) = (top.max(offset), top.saturating_add(rows).min(bottom));
        if line.muted && from < to {
            let shown = Rect {
                y: area.y + (from - offset),
                height: to - from,
                ..area
            };
            buf.set_style(shown, style);
        }
        top = top.saturating_add(rows);
    }
}
