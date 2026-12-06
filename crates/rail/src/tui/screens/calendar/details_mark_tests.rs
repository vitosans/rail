//! The details' answer line with a queued answer's mark: `(queued)`, `(sending)` and `(not
//! sent, see :errors)` for an answer, nothing once sent or for another kind of change; `needs
//! reply` without a mark says which key answers, by the keys in force; and the line stays out
//! for the organizer and for an event with no answer to give. The inspector's snapshots of a
//! queued answer are here too. A new event on its way has its own muted mark after the answer
//! line's place, and its `-row` is read like any other event.

use std::path::Path;
use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::model::{EventStatus, Response, Role};
use rail_core::ops::{EventDetail, EventSummary, RowToken, WriteKind, WriteMark, WriteState};

use super::choice_tests::pass_completes;
use super::details::{DetailLine, Read, Source, detail_lines};
use super::details_tests::{COLS, plain, texts, utc};
use super::fixtures::{Setup, attendee, detail, october};
use super::inspector_fixtures::{
    SIZES, Shot, beside, budget_sync, details, inspector, keys, october_event,
};
use crate::tui::clock::Clock;
use crate::tui::data::FakeCalendar;
use crate::tui::keys::Keymap;

/// `plain()` answered `response`, its newest change `write`.
fn answered(response: Response, write: Option<WriteMark>) -> EventSummary {
    EventSummary {
        my_response: response,
        write,
        ..plain()
    }
}

/// Row 1, a `kind` change in `state`.
fn mark(kind: WriteKind, state: WriteState) -> WriteMark {
    WriteMark {
        row: RowToken {
            row: 1,
            client_token: "t1".into(),
        },
        kind,
        state,
    }
}

/// The answer line of `event` with `key` answering, if it has one.
fn answer_line(event: &EventSummary, key: &str, clock: &Clock) -> Option<String> {
    let lines = texts(&detail_lines(&Source {
        event,
        read: Read::NotAsked,
        calendar: None,
        clock,
        cols: COLS,
        answer_key: key.into(),
    }));
    lines
        .into_iter()
        .find(|line| line.starts_with("Your answer:"))
}

#[test]
fn an_answers_mark_follows_its_word() {
    let cases = [
        (WriteState::Queued, "Your answer: accepted (queued)"),
        (WriteState::Sending, "Your answer: accepted (sending)"),
        (
            WriteState::Failed,
            "Your answer: accepted (not sent, see :errors)",
        ),
        (WriteState::Sent, "Your answer: accepted"),
    ];
    for (state, expected) in cases {
        let event = answered(Response::Accepted, Some(mark(WriteKind::Respond, state)));
        let line = answer_line(&event, "y", &utc());
        assert_eq!(line.as_deref(), Some(expected), "{state:?}");
    }
}

#[test]
fn another_kind_of_change_adds_no_mark() {
    for kind in [WriteKind::Create, WriteKind::Update, WriteKind::Delete] {
        let event = answered(Response::Tentative, Some(mark(kind, WriteState::Queued)));
        let line = answer_line(&event, "y", &utc());
        assert_eq!(line.as_deref(), Some("Your answer: tentative"), "{kind:?}");
    }
}

#[test]
fn needs_reply_without_a_mark_says_which_key_answers() {
    let clock = utc();
    let bare = answered(Response::NeedsAction, None);
    let line = answer_line(&bare, "y", &clock);
    assert_eq!(
        line.as_deref(),
        Some("Your answer: needs reply (y answers)")
    );
    let line = answer_line(&bare, "Y", &clock);
    assert_eq!(
        line.as_deref(),
        Some("Your answer: needs reply (Y answers)")
    );
    let failed = answered(
        Response::NeedsAction,
        Some(mark(WriteKind::Respond, WriteState::Failed)),
    );
    let line = answer_line(&failed, "y", &clock);
    let expected = "Your answer: needs reply (not sent, see :errors)";
    assert_eq!(line.as_deref(), Some(expected));
}

/// A cancelled invitation cannot be answered, so its line names no key.
#[test]
fn a_cancelled_invitation_never_answered_names_no_key() {
    let cancelled = EventSummary {
        status: EventStatus::Cancelled,
        ..answered(Response::NeedsAction, None)
    };
    let line = answer_line(&cancelled, "y", &utc());
    assert_eq!(line.as_deref(), Some("Your answer: needs reply"));
}

#[test]
fn the_organizer_and_an_event_with_nothing_to_answer_have_no_answer_line() {
    for response in [Response::Organizer, Response::None] {
        let queued = Some(mark(WriteKind::Respond, WriteState::Queued));
        let event = answered(response, queued);
        assert_eq!(answer_line(&event, "y", &utc()), None, "{response:?}");
    }
}

/// The default keys with `text`'s `[keys]` over them.
pub(super) fn keymap_from(text: &str) -> Keymap {
    let path = Path::new("/home/me/.config/rail/config.toml");
    let config = rail_core::config::parse(text, path).unwrap();
    Keymap::from_config(&config.keys, config.general.keymap, text, path).unwrap()
}

/// `[keys] "calendar.answer" = "Y"`: the inspector's hint reads the key in force.
#[tokio::test]
async fn the_inspectors_hint_names_the_configured_key() {
    let mut screen = Setup::october().shown().await;
    let keymap = keymap_from("[keys]\n\"calendar.answer\" = \"Y\"\n");
    screen.set_keymap(Arc::new(keymap));
    let wednesday = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Char('J')];
    keys(&mut screen, &wednesday).await;

    let shown = inspector(&screen);

    let line = "Your answer: needs reply (Y answers)";
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

/// Budget sync accepted, the answer still waiting to be sent.
fn queued(event: EventSummary) -> EventSummary {
    EventSummary {
        my_response: Response::Accepted,
        write: Some(mark(WriteKind::Respond, WriteState::Queued)),
        ..event
    }
}

fn queued_budget_sync(fake: &FakeCalendar) {
    let detail = budget_sync();
    let event = queued(detail.event.clone());
    fake.set_event(EventDetail { event, ..detail });
}

#[tokio::test]
async fn calendar_inspector_queued_snapshots() {
    let events = october().into_iter();
    let events = events.map(|e| if e.id == 5 { queued(e) } else { e });
    let wednesday = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Enter];
    for (width, height) in SIZES {
        let setup = Setup {
            events: events.clone().collect(),
            ..Setup::october()
        };
        let shot = Shot {
            prepare: queued_budget_sync,
            ..Shot::new(setup, &wednesday)
        };
        insta::assert_snapshot!(
            format!("calendar_inspector_queued_{width}x{height}"),
            shot.drawn(width, height).await
        );
    }
}

/// The id the new event of outbox row 1 goes by until a read stores it.
const NEW_ROW: i64 = -1;

/// `event` as a new event the daemon holds draws it: `-1`, organized by the account, its
/// newest change the create in `state`.
fn new_event(event: EventSummary, state: WriteState) -> EventSummary {
    EventSummary {
        id: NEW_ROW,
        my_response: Response::Organizer,
        write: Some(mark(WriteKind::Create, state)),
        ..event
    }
}

/// `event`'s details before any read: its summary lines alone.
fn summary_of(event: &EventSummary) -> Vec<DetailLine> {
    detail_lines(&Source {
        event,
        read: Read::NotAsked,
        calendar: None,
        clock: &utc(),
        cols: COLS,
        answer_key: "y".into(),
    })
}

#[test]
fn a_new_events_mark_follows_the_organizer_muted_until_it_is_sent() {
    let cases = [
        (WriteState::Queued, Some("New event: queued")),
        (WriteState::Sending, Some("New event: sending")),
        (WriteState::Sent, None),
        (WriteState::Failed, None),
    ];
    for (state, expected) in cases {
        let lines = summary_of(&new_event(plain(), state));
        let at = lines
            .iter()
            .position(|line| line.text.starts_with("New event:"));
        assert_eq!(at.map(|at| lines[at].text.as_str()), expected, "{state:?}");
        if let Some(at) = at {
            assert_eq!(lines[at - 1].text, "Organizer: you", "{state:?}");
            assert!(lines[at].muted, "{state:?}");
        }
    }
}

/// The mark shows whatever answer the event carries, after the answer line's own words.
#[test]
fn a_new_events_mark_follows_any_answer_line() {
    let event = EventSummary {
        my_response: Response::Accepted,
        ..new_event(plain(), WriteState::Queued)
    };
    let lines = texts(&summary_of(&event));
    let at = lines.iter().position(|line| line == "New event: queued");
    let before = at.and_then(|at| lines.get(at.checked_sub(1)?));
    assert_eq!(before.map(String::as_str), Some("Your answer: accepted"));
}

/// The mark keeps the answer line's place, so a join link comes after it, as the docs list them.
#[test]
fn a_new_events_mark_comes_before_its_join_link() {
    let event = EventSummary {
        join_url: Some("https://meet.example.com/abc-defg".into()),
        ..new_event(plain(), WriteState::Queued)
    };
    let lines = texts(&summary_of(&event));
    let at = lines.iter().position(|line| line == "New event: queued");
    let after = at.and_then(|at| lines.get(at + 1));
    assert_eq!(
        after.map(String::as_str),
        Some("Join: https://meet.example.com/abc-defg"),
        "{lines:#?}"
    );
}

/// The inspector reads `-1` as it reads any event: the description and guests typed, and the
/// mark; once the daemon no longer has it, the choice clears with nothing said.
#[tokio::test]
async fn a_new_event_is_read_like_any_other_until_the_daemon_no_longer_has_it() {
    let new = new_event(october_event(5), WriteState::Queued);
    let events = october().into_iter();
    let events = events.map(|e| if e.id == 5 { new.clone() } else { e });
    let setup = Setup {
        events: events.collect(),
        ..Setup::october()
    };
    let (mut screen, fake) = beside(setup).await;
    let kim = attendee(
        "kim@example.com",
        Some("Kim Park"),
        Response::NeedsAction,
        Role::Required,
    );
    fake.set_event(detail(new, Some("Agenda to follow."), vec![kim]));
    let wednesday = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Char('J')];
    keys(&mut screen, &wednesday).await;
    assert_eq!(screen.choice.id, Some(NEW_ROW));
    let shown = details(&inspector(&screen));
    for line in [
        "New event: queued",
        "needs reply Kim Park",
        "Agenda to follow.",
    ] {
        assert!(shown.iter().any(|row| row == line), "{line}: {shown:#?}");
    }

    fake.missing_event();
    pass_completes(&mut screen, 2).await;

    assert_eq!(screen.choice.id, None);
    assert_eq!(screen.status.notice(), None);
    assert_eq!(screen.status.errors().count(), 0);
}
