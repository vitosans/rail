//! The calendar's sign-in box: while the daemon waits on a sign-in that asks for the calendar
//! permissions, it says which account to sign in as and the address to open if no browser did.
//! It takes every key, so nothing else happens mid-wait: `c` copies the address, `Esc` cancels.

use crossterm::event::{KeyCode, KeyEvent};
use rail_core::ops::PendingId;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::boxed;
use crate::tui::text::{escape, wrap};
use crate::tui::theme::Theme;

/// The box's width, its border included.
pub const SIGN_IN_WIDTH: u16 = 64;
const TITLE: &str = "Turn the calendar on";
const HINT: &str = "c copy address · Esc cancel";
const NONE_OPENED: &str = "If none opened, open this address:";
/// The border's two rows, the blank row above the hint, and the hint.
const CHROME_ROWS: usize = 4;

/// What a key asks of the screen holding the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInKey {
    Copy,
    Cancel,
    Stay,
}

/// One account's sign-in, from `calendar.enable.begin` until `pending.wait` finishes.
pub struct SignIn {
    /// The account's name, as the daemon knows it.
    pub account: String,
    pub id: PendingId,
    /// The sign-in address (raw: escaped when drawn, copied as it is).
    pub url: String,
    /// The account's address (raw).
    address: String,
}

impl SignIn {
    pub fn new(account: String, address: String, id: PendingId, url: String) -> Self {
        Self {
            account,
            id,
            url,
            address,
        }
    }

    pub fn key(key: KeyEvent) -> SignInKey {
        match key.code {
            KeyCode::Char('c') => SignInKey::Copy,
            KeyCode::Esc => SignInKey::Cancel,
            _ => SignInKey::Stay,
        }
    }

    /// The box is as tall as its lines wrapped to its width, at most the screen; the hint is
    /// always its last row inside, and lines that do not fit above it are cut.
    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let cols = usize::from(area.width.min(SIGN_IN_WIDTH).saturating_sub(2)).max(1);
        let rows = self.rows(cols, theme);
        let height = u16::try_from(rows.len() + CHROME_ROWS).unwrap_or(u16::MAX);
        let inner = boxed(frame, area, SIGN_IN_WIDTH, height, TITLE, theme);
        let above = Rect {
            height: inner.height.saturating_sub(1),
            ..inner
        };
        let hint = Rect {
            y: inner.y + above.height,
            height: inner.height.min(1),
            ..inner
        };
        frame.render_widget(Paragraph::new(rows), above);
        frame.render_widget(Paragraph::new(Line::styled(HINT, theme.muted)), hint);
    }

    /// One text whether or not the daemon opened a browser, as the wizard's: the second line
    /// covers the case where none did.
    fn rows(&self, cols: usize, theme: &Theme) -> Vec<Line<'static>> {
        let first = format!(
            "Sign in as {} in the browser that opened.",
            escape(&self.address)
        );
        let mut rows = styled(&first, cols, theme.text);
        rows.push(Line::default());
        rows.extend(styled(NONE_OPENED, cols, theme.muted));
        rows.extend(styled(&escape(&self.url), cols, theme.accent));
        rows
    }
}

fn styled(text: &str, cols: usize, style: Style) -> Vec<Line<'static>> {
    wrap(text, cols)
        .into_iter()
        .map(|row| Line::styled(row, style))
        .collect()
}
