//! An invitation's rows at the head of its open message: what it is and its summary, when it
//! takes place, the stored event an answer goes to when it reads otherwise, who organizes it
//! and whether the receiving server vouched for them, the account's answer (requests only)
//! and, while a request is open, why an answer may not reach the organizer; with the account's
//! calendar off, nothing the calendar stored. Every text in them came from an email or the
//! calendar and is escaped: rows are cut with `fit`, and the stored event, the organizer's
//! address and the unverified warning are wrapped, never cut.

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use rail_core::calendar::invitation::InviteMethod;
use rail_core::ops::{
    AnsweredBy, EventWhen, InvitationAnswer, InvitationStart, InvitationWarning, WriteState,
};
use rail_core::store::invitation_view::InvitationView;
use rail_core::store::view::MessageView;

use super::Reader;
use super::cards::cut;
use super::lines::{LineKind, ReaderLine, State, Tone};
use crate::cmd::calendar::differs::{Sides, differs};
use crate::cmd::calendar::invitations::answered;
use crate::tui::clock::Clock;
use crate::tui::modals::{InvitationForm, RecipientBlock};
use crate::tui::screens::calendar::{DATE, NO_TITLE, when_words};
use crate::tui::text::{escape, fit, wrap};

/// An outdated request's answer: a newer one for the same event arrived.
const REPLACED: &str = "replaced by a newer invitation";
/// No answer and no stored event waiting for one: the user may have answered elsewhere.
const NONE_YET: &str = "none in Rail yet";
const NEEDS_REPLY: &str = "needs reply";
/// After an answer given by mail.
const EMAILED: &str = " (emailed)";
/// After a recurring invitation's time, as the calendar writes it.
const REPEATS: &str = ", repeats";
const NOT_LISTED: &str = "You were invited through a group or another address. Rail can answer \
                          only if Google Calendar has this event.";
const NO_EVENT: &str = "Microsoft 365 has not put this invitation on your calendar. Rail may \
                        not be able to answer it.";
/// A wall clock Rail cannot place, as the store writes it before the zone's name.
const WALL_CLOCK: &str = "%Y-%m-%d %H:%M";
/// `2025-10-08 08:30`.
const WALL_CLOCK_LEN: usize = 16;
/// Leads the row naming the stored event an answer goes to.
const ON_CALENDAR: &str = "On your calendar: ";
/// Between the stored event's time and its summary, as on the command line.
const GAP: &str = "  ";
/// After a recurring stored event's summary, whose time is left out.
const STORED_REPEATS: &str = " (repeats)";
/// Under an organizer the receiving server did not vouch for, on every invitation.
pub(super) const UNVERIFIED: &str = "The organizer's address was not verified by the receiving \
                                     server; check the meeting before answering.";

/// What follows an invitation's waiting answer, in parentheses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerHint {
    /// The first key bound to answer.
    Key(String),
    /// The account's calendar is off, as its pushed status says (unknown counting as off): the
    /// account's label.
    CalendarOff(String),
}

impl AnswerHint {
    /// `y answers`, or `calendar off for work`.
    fn words(&self) -> String {
        match self {
            Self::Key(key) => format!("{key} answers"),
            Self::CalendarOff(label) => format!("calendar off for {label}"),
        }
    }
}

impl Reader {
    /// The reader with `hint` after an invitation's waiting answer; nothing when `None`.
    pub fn with_answer_hint(mut self, hint: Option<AnswerHint>) -> Self {
        self.answer_hint = hint;
        self
    }

    /// `hint` from now on (`with_answer_hint`); the lines are rebuilt only when it changed.
    pub fn set_answer_hint(&mut self, hint: Option<AnswerHint>) {
        if hint != self.answer_hint {
            self.answer_hint = hint;
            self.changed();
        }
    }
}

/// The rows of the invitation `m` carries, when it carries one: the label muted and the
/// summary bold, the rest muted. With the account's calendar off, neither the stored event nor
/// the warning: both come from the calendar.
pub(super) fn rows(
    out: &mut Vec<ReaderLine>,
    index: usize,
    m: &MessageView,
    state: &State<'_>,
    width: usize,
) {
    let Some(view) = &m.invitation else {
        return;
    };
    let kind = LineKind::Invitation { message: index };
    let muted = |text: String| ReaderLine::one(kind, text, Tone::Muted);
    let label = match view.method {
        InviteMethod::Request => "Invitation: ",
        InviteMethod::Cancel => "Cancelled: ",
    };
    let title = vec![
        (label.to_string(), Tone::Muted),
        (escape(titled(view.summary.get())), Tone::Strong),
    ];
    out.push(ReaderLine::of(kind, cut(title, width)));
    let when = view.when.as_ref();
    if let Some(words) = when.and_then(|when| when_text(when, view.recurring, state.clock)) {
        out.push(muted(fit(&format!("When: {words}"), width)));
    }
    let off = calendar_off(state.answer_hint);
    if !off {
        out.extend(stored_rows(view, state.clock, width).into_iter().map(muted));
    }
    if let Some(organizer) = &view.organizer {
        let text = format!("Organizer: {}", escape(organizer.get()));
        out.extend(wrap(&text, width).into_iter().map(muted));
    }
    if view.organizer_unverified {
        out.extend(wrap(UNVERIFIED, width).into_iter().map(muted));
    }
    if view.method == InviteMethod::Request {
        let answer = answer_words(view, state.answer_hint);
        out.push(muted(fit(&format!("Your answer: {answer}"), width)));
        if let Some(warning) = view.warning.filter(|_| !view.outdated && !off) {
            out.push(muted(fit(warning_words(warning), width)));
        }
    }
    // A blank row between the rows and the body, still the invitation's for the cursor.
    out.push(ReaderLine::of(kind, Vec::new()));
}

/// The answer box's invitation form for `view`, as `y` in mail's reader opens it on a request
/// still open with the calendar on: the summary, when, `Organizer`, the answer without a hint,
/// the notes (the stored event an answer goes to, the unverified warning), and where an emailed
/// answer goes or the warning. Every text is escaped.
pub fn answer_form(view: &InvitationView, clock: &Clock) -> InvitationForm {
    let when = view.when.as_ref();
    let organizer = view.organizer.as_ref();
    let unverified = view.organizer_unverified.then(|| UNVERIFIED.to_string());
    let block = match (&view.email_to, view.warning) {
        (Some(address), _) => Some(RecipientBlock::Email(escape(address.get()))),
        (None, Some(warning)) => Some(RecipientBlock::Warning(warning_words(warning).into())),
        (None, None) => None,
    };
    InvitationForm {
        summary: escape(titled(view.summary.get())),
        when: when.and_then(|when| when_text(when, view.recurring, clock).map(|w| escape(&w))),
        organizer: organizer.map(|o| format!("Organizer: {}", escape(o.get()))),
        answer: format!("Your answer: {}", answer_words(view, None)),
        notes: stored_line(view, clock)
            .into_iter()
            .chain(unverified)
            .collect(),
        block,
    }
}

/// `stored_line` wrapped to `cols`, so the summary is shown whole however long the time is.
fn stored_rows(view: &InvitationView, clock: &Clock, cols: usize) -> Vec<String> {
    stored_line(view, clock).map_or_else(Vec::new, |line| wrap(&line, cols))
}

/// What an answer to a request still open goes to, when the stored event reads otherwise than
/// the email (`differs`): `On your calendar: <when>  <summary>`, or for a recurring one
/// `On your calendar: <summary> (repeats)`, escaped. Nothing otherwise.
fn stored_line(view: &InvitationView, clock: &Clock) -> Option<String> {
    let stored = view.event_summary.as_ref().map(|s| s.get().as_str())?;
    let sides = Sides {
        email_summary: view.summary.get(),
        stored_summary: Some(stored),
        recurring: view.recurring,
        email_start: view.when.as_ref(),
        stored_start: view.event_starts.as_ref(),
    };
    let open = view.method == InviteMethod::Request && !view.outdated;
    if !open || !differs(&sides, clock.zone()) {
        return None;
    }
    let stored_when = (view.event_starts.as_ref())
        .filter(|_| !view.recurring)
        .and_then(|start| when_text(start, false, clock));
    let lead = match stored_when {
        Some(when) => format!("{ON_CALENDAR}{when}{GAP}"),
        None => ON_CALENDAR.to_string(),
    };
    let tail = if view.recurring { STORED_REPEATS } else { "" };
    Some(escape(&format!("{lead}{}{tail}", titled(stored))))
}

/// `summary`, or the calendar's `(no title)` for one that is empty or only spaces. Only what is
/// drawn changes: `differs` compares the summaries as stored.
fn titled(summary: &str) -> &str {
    if summary.trim().is_empty() {
        NO_TITLE
    } else {
        summary
    }
}

/// When the invitation's event takes place, in the calendar's words; a wall clock Rail cannot
/// place keeps its zone's name. `None` for dates or times jiff cannot read.
fn when_text(when: &InvitationStart, recurring: bool, clock: &Clock) -> Option<String> {
    let when = match when {
        InvitationStart::Timed { starts_at, ends_at } => EventWhen::Timed {
            starts_at: *starts_at,
            ends_at: *ends_at,
            time_zone: None,
        },
        InvitationStart::AllDay {
            start_date,
            end_date,
        } => EventWhen::AllDay {
            start_date: start_date.clone(),
            end_date: end_date.clone(),
        },
        InvitationStart::Text { text } => {
            let words = wall_clock(text.get(), clock).unwrap_or_else(|| text.get().clone());
            let repeats = if recurring { REPEATS } else { "" };
            return Some(format!("{words}{repeats}"));
        }
    };
    when_words(&when, recurring, clock)
}

/// `Wed 8 Oct 2025, 08:30 (Pacific Standard Time)` from the store's
/// `2025-10-08 08:30 Pacific Standard Time`, or without the parenthesis when no zone is named;
/// a zone's name that opens with its own parenthesis, like `(UTC-05:00) Eastern Time`, follows
/// as it is. `None` for text of another form.
fn wall_clock(text: &str, clock: &Clock) -> Option<String> {
    let at = DateTime::strptime(WALL_CLOCK, text.get(..WALL_CLOCK_LEN)?).ok()?;
    // `hhmm` prints only the wall clock's fields, so any zone serves to carry them.
    let time = clock.hhmm(&at.to_zoned_datetime(TimeZone::UTC).ok()?);
    let day = at.date().strftime(DATE);
    match text.get(WALL_CLOCK_LEN..)? {
        "" => Some(format!("{day}, {time}")),
        rest => rest.strip_prefix(' ').map(|zone| {
            if zone.starts_with('(') {
                format!("{day}, {time} {zone}")
            } else {
                format!("{day}, {time} ({zone})")
            }
        }),
    }
}

/// The answer's words: one still wanted carries `hint` in parentheses; one given carries the
/// mark of an answer not sent yet, or `(emailed)`; an outdated request was replaced. With the
/// calendar off only a recorded answer stays: a queued one and a stored event's reply wanted
/// read as none in Rail yet.
fn answer_words(view: &InvitationView, hint: Option<&AnswerHint>) -> String {
    if view.outdated {
        return REPLACED.to_string();
    }
    let off = calendar_off(hint);
    let hint = hint.map(AnswerHint::words);
    let wanted =
        |word: &str| (hint.as_ref()).map_or_else(|| word.to_string(), |h| format!("{word} ({h})"));
    match &view.answer {
        InvitationAnswer::Answered { answer, by } => match by {
            AnsweredBy::Mail => format!("{}{EMAILED}", answered(*answer)),
            AnsweredBy::Calendar => answered(*answer).to_string(),
        },
        _ if off => wanted(NONE_YET),
        InvitationAnswer::NotRecorded => wanted(NONE_YET),
        InvitationAnswer::NeedsReply => wanted(NEEDS_REPLY),
        InvitationAnswer::Outbox { answer, write } => {
            format!("{}{}", answered(*answer), mark(write.state))
        }
    }
}

/// True when `hint` says the account's calendar is off: the rows then show nothing the
/// calendar stored.
fn calendar_off(hint: Option<&AnswerHint>) -> bool {
    matches!(hint, Some(AnswerHint::CalendarOff(_)))
}

/// The mark of an answer still on its way, or of one the provider refused.
fn mark(state: WriteState) -> &'static str {
    match state {
        WriteState::Queued => " (queued)",
        WriteState::Sending => " (sending)",
        WriteState::Failed => " (not sent, see :errors in the calendar)",
        WriteState::Sent => "",
    }
}

fn warning_words(warning: InvitationWarning) -> &'static str {
    match warning {
        InvitationWarning::NotListed => NOT_LISTED,
        InvitationWarning::NoEvent => NO_EVENT,
    }
}

#[cfg(test)]
#[path = "invitation_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "invitation_stored_tests.rs"]
mod stored_tests;

#[cfg(test)]
#[path = "invitation_off_tests.rs"]
mod off_tests;

#[cfg(test)]
#[path = "invitation_when_tests.rs"]
mod when_tests;
