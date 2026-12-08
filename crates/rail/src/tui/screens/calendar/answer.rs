//! `y` (`calendar.answer`): the answer box for the chosen event, the note prompt after `A`, `T`
//! or `D`, `calendar.respond` with grace, and its answer's notice. The refusals are the
//! daemon's own (`respond_refusal`), and so is the note's check (`checked_note`), so the screen
//! and the daemon cannot drift. The notice names what was sent, which the answer carries back,
//! so a choice moved while the request is out does not change it.

use rail_core::calendar::model::Answer;
use rail_core::ops::{
    CalendarRespondRequest, EventSummary, OpError, RespondOutcome, RespondTarget, checked_note,
    client_token, respond_refusal,
};

use super::CalendarScreen;
use super::details::{calendar_line, title, when_line, word};
use super::undo::{LastWrite, UndoRecord};
use crate::tui::app::Effect;
use crate::tui::data::SentAnswer;
use crate::tui::keys::Action;
use crate::tui::modals::prompt::{Check, Make};
use crate::tui::modals::{AnswerBox, Command, Modal, TextPrompt};
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;

const NOTE_TITLE: &str = "Note to the organizer";
const NOTE_LABEL: &str = "Note: ";
const NOTE_HINT: &str = "Enter send · Esc cancel";

/// The event the open answer box, or the note prompt after it, answers, the newest write or
/// note save `z` can take back, and the newest answer still waiting for its reply.
#[derive(Default)]
pub(super) struct Answers {
    target: Option<i64>,
    pub(super) last: Option<UndoRecord>,
    /// How many answers were sent: the newest one's number.
    sent: u64,
    /// The number of the newest answer sent, until its reply comes back.
    pub(super) waiting: Option<u64>,
    /// `z` came while `waiting`: that answer, once queued, is taken back at once.
    pub(super) undo_wanted: bool,
}

impl CalendarScreen {
    /// `y`: with nothing chosen, how to choose; for an event the account cannot answer, the
    /// daemon's reason; else the answer box. A chosen event not in hand while a new range is
    /// read gives nothing, as `g j` does.
    pub(super) fn answer(&mut self) {
        if self.choice.id.is_none() {
            let text = self.choose_first();
            self.status.notify(text, self.tick);
            return;
        }
        let Some(event) = self.chosen_event() else {
            return;
        };
        let opened = match respond_refusal(event, false) {
            Some(refusal) => Err(refusal),
            None => Ok((event.id, self.answer_box(event))),
        };
        match opened {
            Ok((id, answer_box)) => {
                self.answers.target = Some(id);
                self.modal = Some(Modal::Answer(answer_box));
            }
            Err(refusal) => self.status.notify(refusal, self.tick),
        }
    }

    /// The box's rows: the summary, when, the calendar (left out when `calendar.list` did not
    /// give it) and the account's answer, the inspector's words for each.
    fn answer_box(&self, event: &EventSummary) -> AnswerBox {
        let calendar = self.calendar_info(event.calendar_id).map(calendar_line);
        let answered = format!("Your answer: {}", word(event.my_response));
        let when = when_line(event, &self.ctx.clock);
        let details = [when, calendar, Some(answered)].into_iter().flatten();
        AnswerBox::new(title(&event.summary), details.collect(), event.recurring)
    }

    /// `A`, `T` or `D` in the box: the note prompt.
    pub(super) fn ask_note(&mut self, answer: Answer, series: bool) {
        self.modal = Some(note_prompt(answer, series));
    }

    /// The box's or the prompt's answer: `calendar.respond`, with grace, for the event the box
    /// was opened on. It becomes the newest answer waiting for its reply; a `z` that came
    /// before it was not for it.
    pub(super) fn send_answer(
        &mut self,
        answer: Answer,
        series: bool,
        note: Option<String>,
    ) -> Vec<Effect> {
        let Some(id) = self.answers.target.take() else {
            return Vec::new();
        };
        let request = CalendarRespondRequest {
            target: RespondTarget::Event { id, series },
            answer,
            note,
            grace: true,
            client_token: client_token(),
        };
        self.answers.sent += 1;
        self.answers.waiting = Some(self.answers.sent);
        self.answers.undo_wanted = false;
        vec![self.ctx.link.respond(request, self.answers.sent)]
    }

    /// `calendar.respond` number `seq` answered. Only the newest answer's reply, once queued,
    /// becomes the one `z` takes back, at once when `z` came while it was out; an older one's
    /// reply only says what it did. The marks follow from the re-read the new queue depth
    /// brings.
    pub(super) fn responded(
        &mut self,
        seq: u64,
        sent: SentAnswer,
        result: Result<RespondOutcome, OpError>,
    ) -> Vec<Effect> {
        let newest = self.answers.waiting == Some(seq);
        // A wanted undo is for the newest answer: an answer not queued drops it, and its own
        // notice explains.
        let undo_wanted = newest && std::mem::take(&mut self.answers.undo_wanted);
        if newest {
            self.answers.waiting = None;
        }
        match result {
            Ok(RespondOutcome::Queued { row, occurrence }) => {
                if newest {
                    self.answers
                        .set_write(LastWrite::new(row, occurrence, self.tick));
                }
                if undo_wanted {
                    return self.take_back();
                }
                let key = self.ctx.keymap.label(Action::GlobalUndo);
                let text = format!("{} · {key} undoes", done(sent));
                self.status.notify_for(text, self.tick, UNDO_TICKS);
            }
            Ok(RespondOutcome::Already) => {
                let text = format!("You already {}.", verb(sent.answer));
                self.status.notify(text, self.tick);
            }
            Err(error) => {
                tracing::warn!(code = ?error.code, "an answer request failed");
                let text = format!("Could not answer: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
        Vec::new()
    }
}

/// The prompt after the answer box's `A`, `T` or `D`, here and in mail's reader: its `Enter`
/// gives the answer with the note, or with none when it is blank.
pub(in crate::tui::screens) fn note_prompt(answer: Answer, series: bool) -> Modal {
    let check: Check =
        Box::new(|text: &str| checked_note(Some(text)).map(|_| ()).map_err(str::to_string));
    let make: Make = Box::new(move |text: String| Command::Answer {
        answer,
        series,
        note: checked_note(Some(&text)).ok().flatten(),
    });
    let prompt = TextPrompt::new(NOTE_TITLE, NOTE_LABEL, "", check, make);
    Modal::Prompt(prompt.with_hint(NOTE_HINT))
}

/// `accepted`, `answered tentative` or `declined`.
pub(in crate::tui::screens) fn verb(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "accepted",
        Answer::Tentative => "answered tentative",
        Answer::Declined => "declined",
    }
}

/// What a queued answer did: `declined for the series with a note`.
pub(in crate::tui::screens) fn done(sent: SentAnswer) -> String {
    let series = if sent.series { " for the series" } else { "" };
    let note = if sent.noted { " with a note" } else { "" };
    format!("{}{series}{note}", verb(sent.answer))
}
