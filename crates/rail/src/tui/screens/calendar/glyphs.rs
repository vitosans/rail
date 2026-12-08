//! The grid's glyphs, one column each in both sets: an event's slot, which says the account's
//! answer, and the cursor's day. The dot and the cursor are mail's `account` and `marked`. The
//! ASCII set avoids `~` (syncing), `!` (a problem) and the rule characters `|`, `-` and `+`.

use rail_core::calendar::model::{EventStatus, Response};
use rail_core::config::Icons;
use rail_core::ops::EventSummary;
use ratatui::style::Color;

use crate::tui::screens::mail::Glyphs;
use crate::tui::theme::choice::ColorDepth;
use crate::tui::theme::scheme::Rgb;

/// The glyphs of one `general.icons` choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GridGlyphs {
    /// Accepted, organizer, or nothing to answer.
    pub(super) dot: &'static str,
    pub(super) needs_reply: &'static str,
    pub(super) tentative: &'static str,
    /// Declined, or the event is cancelled.
    pub(super) declined: &'static str,
    pub(super) cursor: &'static str,
    /// A note on the day or on one of its events: mail's draft glyph in Unicode.
    pub(super) note: &'static str,
}

impl GridGlyphs {
    pub(super) fn of(icons: Icons) -> Self {
        let mail = Glyphs::of(icons);
        let (needs_reply, tentative, declined, note) = match icons {
            Icons::Unicode => ("?", "◐", "✗", "✎"),
            Icons::Ascii => ("?", "/", "x", "="),
        };
        Self {
            dot: mail.account,
            needs_reply,
            tentative,
            declined,
            cursor: mail.marked,
            note,
        }
    }

    /// An event's slot. The answer decides it, in this order: needs reply, tentative, then
    /// declined; a cancelled event takes the declined glyph unless an earlier one applies.
    pub(super) fn slot(&self, event: &EventSummary) -> &'static str {
        match (event.my_response, event.status) {
            (Response::NeedsAction, _) => self.needs_reply,
            (Response::Tentative, _) => self.tentative,
            (Response::Declined, _) | (_, EventStatus::Cancelled) => self.declined,
            _ => self.dot,
        }
    }
}

/// The slot's colour, a data colour like mail's account dot: the calendar's own `#rrggbb` when
/// the terminal shows 24-bit colour; otherwise, or when the colour is missing or malformed, the
/// account's.
pub(super) fn slot_color(calendar: Option<&str>, depth: ColorDepth, account: Color) -> Color {
    match (depth, calendar.and_then(Rgb::parse)) {
        (ColorDepth::TrueColor, Some(rgb)) => rgb.color(),
        _ => account,
    }
}
