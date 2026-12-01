//! Drawing the calendar screen through mail's own draw code: the header, one body pane, the
//! hint bar, the open modal and the sign-in box over it. It boxes from mail's split threshold,
//! as mail does, so parts drop at the same sizes as mail's.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use super::CalendarScreen;
use super::status::{account_part, calendar_of, summary};
use crate::tui::keys::Action;
use crate::tui::screens::mail::header::{Header, Slot, render_header};
use crate::tui::screens::mail::hints::{Bar, Hint, render_hints};
use crate::tui::screens::mail::{Glyphs, layout};
use crate::tui::text::escape;
use crate::tui::theme::Theme;

/// What the body says before 08 draws the events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    /// The daemon has not sent its statuses yet.
    Loading,
    /// No account has its calendar on.
    NoneOn,
    /// Every calendar that is on waits for its first pass.
    FirstSync,
    /// At least one calendar has synced: the events are 08's.
    Events,
}

impl CalendarScreen {
    pub(super) fn render(&self, frame: &mut Frame, theme: &Theme) {
        let area = frame.area();
        let boxed = layout::bordered(area.width, self.ctx.split_threshold);
        let parts = layout::areas(area, false, boxed, self.ctx.hints);
        let header = self.header(layout::header_boxed(parts.header));
        render_header(frame, parts.header, theme, &header);
        let inside = self.pane(frame, parts.body, theme, boxed);
        self.render_body(frame, inside, theme);
        render_hints(frame, parts.hints, theme, &self.bar(theme), self.ctx.icons);
        if let Some(modal) = &self.modal {
            modal.render(frame, area, theme);
        }
        if let Some(sign_in) = &self.sign_in {
            sign_in.render(frame, area, theme);
        }
    }

    /// `Calendar` on the left (with mail's bar when the header is not boxed), the calendar
    /// summary on the right, no search slot.
    fn header(&self, boxed: bool) -> Header {
        let glyphs = Glyphs::of(self.ctx.icons);
        let bar = if boxed { "" } else { glyphs.bar };
        Header {
            left: format!("{bar}Calendar"),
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

    /// The one pane, boxed and focused where mail boxes its panes and a border fits; its
    /// inside.
    fn pane(&self, frame: &mut Frame, area: Rect, theme: &Theme, boxed: bool) -> Rect {
        if !boxed || !layout::fits_border(area) {
            return area;
        }
        let block = layout::pane_block(theme, self.ctx.icons, true);
        let inside = block.inner(area);
        frame.render_widget(block, area);
        inside
    }

    fn body(&self) -> Body {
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
        } else {
            Body::Events
        }
    }

    fn render_body(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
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
            Body::Events => return,
        };
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
    }

    /// `C mail` first (the way back cannot be guessed), then `? help`; on the right each
    /// account whose calendar is on, in its colour.
    fn bar(&self, theme: &Theme) -> Bar<'_> {
        let glyphs = Glyphs::of(self.ctx.icons);
        let key = |a: Action| self.ctx.keymap.label(a);
        let hints = vec![
            Hint {
                key: key(Action::CalendarSwitch),
                word: "mail".to_string(),
            },
            Hint {
                key: key(Action::GlobalHelp),
                word: "help".to_string(),
            },
        ];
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
            hints,
            show_hints: self.ctx.hints,
            notice: self
                .status
                .notice()
                .map(|t| (t, self.status.notice_is_error())),
            dot: glyphs.account,
            right,
        }
    }
}
