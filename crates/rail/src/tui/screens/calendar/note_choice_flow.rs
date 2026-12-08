//! `a` with nothing chosen, on a day that has notes kept from events no longer in Rail: the
//! chooser asks which note to write. Its first row is the day's own note, then one row per kept
//! note in the list's order. `Enter` reads the chosen row's note afresh, a kept note by its own
//! id, and opens the editor as `a` does; `Esc` reads nothing.
//!
//! The rows and their subjects are fixed when the chooser opens: a notes reply that comes while it
//! is open changes neither, so the row `Enter` chose is the row that was drawn.

use jiff::civil::Date;
use rail_core::ops::{EventNoteLine, NoteWhen};

use super::CalendarScreen;
use super::day_list::ALL_DAY;
use super::details::title;
use super::notes::Stage;
use crate::tui::app::Effect;
use crate::tui::clock::Clock;
use crate::tui::modals::{DayRow, KeptRow, Modal, NoteChoice};
use crate::tui::note_file::When;

/// The chooser's title, before the day's words.
const TITLE: &str = "Notes on";

/// A row the chooser offered: whose note, and the words that name it in notices and boxes.
pub(super) struct Offer {
    pub(super) subject: When,
    pub(super) label: String,
}

impl CalendarScreen {
    /// Whether the shown range's notes hold a note kept from an event no longer in Rail on `day`.
    pub(super) fn has_kept(&self, day: Date) -> bool {
        !self.notes_index().day(day).kept.is_empty()
    }

    /// The chooser over `day`'s notes, opened on the day's own note; nothing is read yet.
    pub(super) fn offer_notes(&mut self, day: Date) -> Vec<Effect> {
        let label = self.day_words(day);
        let (first, kept) = {
            let index = self.notes_index();
            let notes = index.day(day);
            let first = match notes.day {
                Some(line) => DayRow::Note {
                    first: line.first_line.clone(),
                    more: line.more,
                },
                None if notes.not_read => DayRow::NotRead,
                None => DayRow::NoneYet,
            };
            let kept: Vec<(Offer, KeptRow)> = (notes.kept.iter())
                .map(|note| kept_offer(note, &self.ctx.clock))
                .collect();
            (first, kept)
        };
        let title = format!("{TITLE} {label}");
        let mut offers = vec![Offer {
            subject: When::Day(day),
            label,
        }];
        let (kept_offers, rows): (Vec<Offer>, Vec<KeptRow>) = kept.into_iter().unzip();
        offers.extend(kept_offers);
        self.modal = Some(Modal::NoteChoice(NoteChoice::new(title, first, rows)));
        self.note_flow.stage = Stage::Choosing(offers);
        Vec::new()
    }

    /// The chooser's `Enter` on `row`: that row's note read afresh. With no chooser waiting, or a
    /// row it did not offer, nothing happens.
    pub(super) fn note_chosen(&mut self, row: usize) -> Vec<Effect> {
        let offers = match std::mem::take(&mut self.note_flow.stage) {
            Stage::Choosing(offers) => offers,
            other => {
                self.note_flow.stage = other;
                return Vec::new();
            }
        };
        match offers.into_iter().nth(row) {
            Some(offer) => self.read_note_afresh(offer.subject, offer.label),
            None => Vec::new(),
        }
    }
}

/// A kept note's offer, named by its event's title, and its row: the start in the clock's zone
/// and format, or `all day`.
fn kept_offer(note: &EventNoteLine, clock: &Clock) -> (Offer, KeptRow) {
    let when = match note.when {
        NoteWhen::Timed { starts_at } => clock.compact_time(starts_at).trim_start().to_string(),
        NoteWhen::AllDay { .. } => ALL_DAY.to_string(),
    };
    let label = title(&note.summary);
    let row = KeptRow {
        when,
        title: label.clone(),
    };
    let offer = Offer {
        subject: When::Note(note.note_id),
        label,
    };
    (offer, row)
}
