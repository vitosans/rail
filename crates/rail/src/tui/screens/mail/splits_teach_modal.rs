//! Size a Teach dialog from the same cell-safe rows it will paint.

use ratatui::layout::Margin;

use super::*;

pub(super) struct TeachModal {
    screen: Rect,
    pub(super) title: &'static str,
    pub(super) compact: bool,
    pub(super) width: usize,
    pub(super) height: u16,
}

impl TeachModal {
    pub(super) fn new(screen: Rect, title: &'static str) -> Self {
        let compact = screen.width <= COMPACT_COLUMNS || screen.height <= COMPACT_ROWS;
        let (width, height) = if compact {
            (screen.width, screen.height)
        } else {
            // Keep one cell outside the box and one column of padding inside each border.
            let max_box_width = MODAL_WIDTH.min(screen.width.saturating_sub(2));
            let max_box_height = MODAL_HEIGHT.min(screen.height.saturating_sub(2));
            (
                max_box_width.saturating_sub(4),
                max_box_height.saturating_sub(2),
            )
        };
        Self {
            screen,
            title,
            compact,
            width: usize::from(width),
            height,
        }
    }

    pub(super) fn fit<'a>(
        &self,
        frame: &mut Frame,
        theme: &Theme,
        rows: impl Iterator<Item = &'a Row>,
    ) -> Rect {
        if self.compact {
            frame.render_widget(Clear, self.screen);
            modals::paint_background(frame, self.screen, theme);
            return self.screen;
        }
        let (width, height) = rows
            .fold((text::width(self.title), 0usize), |(width, height), row| {
                (width.max(row.width()), height + 1)
            });
        let width = width.min(self.width) as u16;
        let height = height.min(usize::from(self.height)) as u16;
        modals::boxed(frame, self.screen, width + 4, height + 2, self.title, theme)
            .inner(Margin::new(1, 0))
    }

    pub(super) fn draw(&self, frame: &mut Frame, theme: &Theme, rows: Vec<Row>) {
        let area = self.fit(frame, theme, rows.iter());
        draw_rows(frame, area, rows);
    }
}
