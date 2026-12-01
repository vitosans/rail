//! What the calendar screen reads from the mail screen: the display settings `:hints`,
//! `:clock` and `:time` change, so both screens look the same.

use super::MailScreen;
use crate::tui::screens::calendar::Presentation;

impl MailScreen {
    /// The key hints, the clock and the time format as the mail screen has them now.
    pub(in crate::tui::screens) fn presentation(&self) -> Presentation {
        Presentation {
            hints: self.hints,
            show_clock: self.show_clock,
            time: self.ctx.clock.format(),
        }
    }
}
