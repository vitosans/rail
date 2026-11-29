//! Cell-safe modal rows shared by management, editing, and routing dialogs.

use rail_core::config::Icons;
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

use super::super::creation::{CreationChoices, caption};
use super::super::{Editor, EditorField};
use crate::tui::{text, theme::Theme, widgets::text_input::TextInput};

pub(super) struct Row {
    text: String,
    style: Style,
    focused: bool,
    cursor: Option<usize>,
}

impl Row {
    pub(super) fn width(&self) -> usize {
        text::width(&self.text)
    }

    pub(super) fn fits(&self, width: usize) -> bool {
        self.width() <= width
    }
}

pub(super) fn plain(rows: &mut Vec<Row>, value: &str, style: Style) {
    rows.push(Row {
        text: text::escape(value),
        style,
        focused: false,
        cursor: None,
    });
}

pub(super) fn wrapped(rows: &mut Vec<Row>, value: &str, width: usize, style: Style) {
    for line in text::wrap(&text::escape(value), width) {
        plain(rows, &line, style);
    }
}

fn marker(icons: Icons) -> &'static str {
    match icons {
        Icons::Ascii | Icons::Unicode => "> ",
    }
}

pub(super) fn control(
    rows: &mut Vec<Row>,
    value: &str,
    focused: bool,
    enabled: bool,
    theme: &Theme,
    icons: Icons,
) {
    rows.push(Row {
        text: format!(
            "{}{}{}",
            if focused { marker(icons) } else { "  " },
            text::escape(value),
            if enabled { "" } else { " (unavailable)" }
        ),
        style: if focused {
            theme.selected
        } else if enabled {
            theme.text
        } else {
            theme.muted
        },
        focused,
        cursor: None,
    });
}

pub(super) fn input_rows(
    rows: &mut Vec<Row>,
    label: &str,
    input: &TextInput,
    focused: bool,
    width: usize,
    theme: &Theme,
    icons: Icons,
) {
    plain(rows, label, theme.muted);
    let before = input
        .value()
        .chars()
        .take(input.cursor())
        .collect::<String>();
    let cursor_line = before
        .chars()
        .filter(|character| *character == '\n')
        .count();
    let cursor = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count();
    for (index, line) in input.value().split('\n').enumerate() {
        let active = focused && index == cursor_line;
        let (value, column) = text::input_row(
            if active { marker(icons) } else { "  " },
            line,
            if active { cursor } else { 0 },
            width,
        );
        rows.push(Row {
            text: value,
            style: if active { theme.selected } else { theme.text },
            focused: active,
            cursor: active.then_some(column),
        });
    }
}

pub(super) fn field_error(
    rows: &mut Vec<Row>,
    editor: &Editor,
    field: EditorField,
    width: usize,
    theme: &Theme,
) {
    if let Some((invalid, message)) = editor.error
        && invalid == field
    {
        wrapped(rows, message, width, theme.error);
    }
}

pub(super) fn creation_rows(
    rows: &mut Vec<Row>,
    creation: Option<&CreationChoices>,
    theme: &Theme,
    icons: Icons,
) {
    let Some(CreationChoices::Ready { choices, focus }) = creation else {
        plain(rows, "Reading the selected message…", theme.muted);
        return;
    };
    for (index, choice) in choices.iter().enumerate() {
        control(rows, &caption(choice), *focus == index, true, theme, icons);
    }
    control(
        rows,
        "From scratch",
        *focus == choices.len(),
        true,
        theme,
        icons,
    );
    plain(
        rows,
        "Up/Down Select   Enter Continue   Esc Cancel",
        theme.muted,
    );
}

pub(super) fn criterion_rows(
    rows: &mut Vec<Row>,
    editor: &Editor,
    width: usize,
    theme: &Theme,
    icons: Icons,
) {
    if let Some(rule) = editor.local_rule() {
        wrapped(rows, &rule, width, theme.text);
        plain(rows, "Matched locally", theme.muted);
        return;
    }
    input_rows(
        rows,
        "What belongs here?",
        &editor.question,
        editor.focus == EditorField::Question,
        width,
        theme,
        icons,
    );
    field_error(rows, editor, EditorField::Question, width, theme);
    wrapped(
        rows,
        "Jev reads the current conversation, including sent replies. Cached text may be partial. Relative dates are not periodically reevaluated.",
        width,
        theme.muted,
    );
}

pub(super) fn draw_rows(frame: &mut Frame, area: Rect, rows: Vec<Row>) {
    let height = area.height as usize;
    let focused = rows.iter().position(|row| row.focused).unwrap_or(0);
    let start = focused
        .saturating_sub(height.saturating_sub(3))
        .min(rows.len().saturating_sub(height));
    for (offset, row) in rows.into_iter().skip(start).take(height).enumerate() {
        let y = area.y + offset as u16;
        let line = Line::from(Span::styled(
            text::fit(&row.text, area.width as usize),
            row.style,
        ));
        frame.render_widget(
            Paragraph::new(line).style(row.style),
            Rect::new(area.x, y, area.width, 1),
        );
        if let Some(cursor) = row.cursor {
            frame.set_cursor_position((area.x + (cursor as u16).min(area.width - 1), y));
        }
    }
}
