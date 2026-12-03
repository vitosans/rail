//! `y` on the chosen event: nothing chosen gives the notice; an event the account cannot
//! answer gives the daemon's own words and sends nothing; the box's keys send
//! `calendar.respond` with grace, for this occurrence or the series, with or without a note;
//! the note prompt refuses what the daemon would and takes a paste as one line; `Esc` sends
//! nothing; `y` waits for the grid and for the chosen event; and the answer's notice names
//! what was sent, even after the choice moved, and the undo key in force. The box's snapshots
//! are here too.

use crossterm::event::KeyCode;
use rail_core::calendar::model::{Answer, EventStatus, Response};
use rail_core::ops::{
    CalendarRespondRequest, EventSummary, OpError, RespondOutcome, RespondTarget, checked_note,
    respond_refusal,
};

use std::sync::Arc;

use super::CalendarScreen;
use super::details_mark_tests::keymap_from;
use super::fixtures::{Setup, october, press, rows};
use super::inspector_fixtures::{SIZES, Shot, keys};
use crate::tui::app::Msg;
use crate::tui::data::FakeCalendar;
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::{calendar_ctx, key, settle, work_and_home};

/// Budget sync, on Wednesday 8 October: `needs reply`.
const BUDGET_SYNC: i64 = 5;
/// Today's standup, which `J` chooses first: `accepted`.
const STANDUP: i64 = 20;
/// Wednesday's standup, after Budget sync that day: `accepted`.
const WEDNESDAY_STANDUP: i64 = 18;
/// From today, Friday, to Wednesday, and Budget sync chosen.
const WEDNESDAY: [KeyCode; 3] = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Char('J')];
/// What `client_token` makes.
const TOKEN_CHARS: usize = 24;

/// October with Budget sync repeating, as an occurrence of a series is.
fn repeating() -> Setup {
    let events = october()
        .into_iter()
        .map(|event| match event.id {
            BUDGET_SYNC => EventSummary {
                recurring: true,
                ..event
            },
            _ => event,
        })
        .collect();
    Setup {
        events,
        ..Setup::october()
    }
}

/// October with today's standup changed by `change`.
fn standup_as(change: impl Fn(EventSummary) -> EventSummary) -> Setup {
    let events = october()
        .into_iter()
        .map(|event| match event.id {
            STANDUP => change(event),
            _ => event,
        })
        .collect();
    Setup {
        events,
        ..Setup::october()
    }
}

/// `setup` shown, Budget sync chosen, and the box opened.
async fn boxed(setup: Setup) -> (CalendarScreen, std::sync::Arc<FakeCalendar>) {
    let (mut screen, fake) = setup.shown_with_fake().await;
    keys(&mut screen, &WEDNESDAY).await;
    press(&mut screen, KeyCode::Char('y')).await;
    (screen, fake)
}

async fn typed(screen: &mut CalendarScreen, text: &str) {
    for c in text.chars() {
        press(screen, KeyCode::Char(c)).await;
    }
}

/// The `calendar.respond` requests the fake got, in order.
fn sent(fake: &FakeCalendar) -> Vec<CalendarRespondRequest> {
    fake.respond_requests()
}

fn only_sent(fake: &FakeCalendar) -> CalendarRespondRequest {
    let mut requests = sent(fake);
    assert_eq!(requests.len(), 1, "{requests:?}");
    requests.remove(0)
}

fn is_answer_box(screen: &CalendarScreen) -> bool {
    matches!(screen.modal, Some(Modal::Answer(_)))
}

#[tokio::test]
async fn y_with_nothing_chosen_says_to_choose_an_event_first() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;

    press(&mut screen, KeyCode::Char('y')).await;

    assert_eq!(
        screen.status.notice(),
        Some("Choose an event first: J or K")
    );
    assert!(screen.modal.is_none());
    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
}

#[tokio::test]
async fn an_event_the_account_cannot_answer_gives_the_daemons_words_and_no_box() {
    let organizer = |event| EventSummary {
        my_response: Response::Organizer,
        ..event
    };
    let not_a_guest = |event| EventSummary {
        my_response: Response::None,
        ..event
    };
    let cancelled = |event| EventSummary {
        status: EventStatus::Cancelled,
        ..event
    };
    let changes: [&dyn Fn(EventSummary) -> EventSummary; 3] =
        [&organizer, &not_a_guest, &cancelled];
    for change in changes {
        let setup = standup_as(change);
        let event = setup
            .events
            .iter()
            .find(|e| e.id == STANDUP)
            .cloned()
            .unwrap();
        let words = respond_refusal(&event, false).expect("refused");
        let (mut screen, fake) = setup.shown_with_fake().await;

        keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Char('y')]).await;

        assert_eq!(screen.status.notice(), Some(words));
        assert!(screen.modal.is_none(), "{words}");
        assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new(), "{words}");
    }
}

#[tokio::test]
async fn a_accepts_this_occurrence_with_grace_and_a_fresh_token() {
    let (mut screen, fake) = boxed(repeating()).await;
    assert!(is_answer_box(&screen));

    press(&mut screen, KeyCode::Char('a')).await;

    let request = only_sent(&fake);
    let target = RespondTarget::Event {
        id: BUDGET_SYNC,
        series: false,
    };
    assert_eq!(request.target, target);
    assert_eq!(request.answer, Answer::Accepted);
    assert_eq!(request.note, None);
    assert!(request.grace);
    assert_eq!(request.client_token.len(), TOKEN_CHARS);
    assert!(
        request
            .client_token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric())
    );
    assert!(screen.modal.is_none());
}

#[tokio::test]
async fn s_then_d_declines_the_whole_series() {
    let (mut screen, fake) = boxed(repeating()).await;

    keys(&mut screen, &[KeyCode::Char('s'), KeyCode::Char('d')]).await;

    let request = only_sent(&fake);
    let target = RespondTarget::Event {
        id: BUDGET_SYNC,
        series: true,
    };
    assert_eq!((request.target, request.answer), (target, Answer::Declined));
}

#[tokio::test]
async fn y_answers_from_the_inspector_too() {
    let (mut screen, fake) = repeating().shown_with_fake().await;
    keys(&mut screen, &WEDNESDAY).await;
    keys(&mut screen, &[KeyCode::Enter, KeyCode::Char('y')]).await;
    assert!(is_answer_box(&screen));

    press(&mut screen, KeyCode::Char('t')).await;

    assert_eq!(only_sent(&fake).answer, Answer::Tentative);
}

#[tokio::test]
async fn capital_a_asks_for_a_note_and_enter_sends_it_trimmed() {
    let (mut screen, fake) = boxed(repeating()).await;

    press(&mut screen, KeyCode::Char('A')).await;
    assert!(matches!(screen.modal, Some(Modal::Prompt(_))));
    assert_eq!(
        sent(&fake),
        Vec::<CalendarRespondRequest>::new(),
        "nothing goes out before Enter"
    );
    typed(&mut screen, " Running late ").await;
    press(&mut screen, KeyCode::Enter).await;

    let request = only_sent(&fake);
    assert_eq!(request.answer, Answer::Accepted);
    assert_eq!(request.note.as_deref(), Some("Running late"));
    assert!(screen.modal.is_none());
}

#[tokio::test]
async fn a_blank_note_sends_the_answer_without_one() {
    let (mut screen, fake) = boxed(repeating()).await;

    keys(&mut screen, &[KeyCode::Char('s'), KeyCode::Char('T')]).await;
    typed(&mut screen, "   ").await;
    press(&mut screen, KeyCode::Enter).await;

    let request = only_sent(&fake);
    let target = RespondTarget::Event {
        id: BUDGET_SYNC,
        series: true,
    };
    assert_eq!(
        (request.target, request.answer),
        (target, Answer::Tentative)
    );
    assert_eq!(request.note, None);
}

#[tokio::test]
async fn a_note_over_the_limit_is_refused_in_place_with_the_daemons_words() {
    let (mut screen, fake) = boxed(repeating()).await;
    let long = "x".repeat(501);
    let words = checked_note(Some(&long)).expect_err("too long");

    press(&mut screen, KeyCode::Char('D')).await;
    typed(&mut screen, &long).await;
    press(&mut screen, KeyCode::Enter).await;

    let Some(Modal::Prompt(prompt)) = &screen.modal else {
        panic!("the prompt stays open");
    };
    assert_eq!(prompt.refusal(), Some(words));
    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
}

#[tokio::test]
async fn esc_in_the_box_or_in_the_note_prompt_sends_nothing() {
    let (mut screen, fake) = boxed(repeating()).await;
    assert!(is_answer_box(&screen), "the box is open");
    press(&mut screen, KeyCode::Esc).await;
    assert!(screen.modal.is_none());

    press(&mut screen, KeyCode::Char('y')).await;
    assert!(is_answer_box(&screen), "the box is open again");
    press(&mut screen, KeyCode::Char('A')).await;
    typed(&mut screen, "never sent").await;
    let prompt = matches!(screen.modal, Some(Modal::Prompt(_)));
    assert!(prompt, "the note prompt is open");
    press(&mut screen, KeyCode::Esc).await;

    assert!(screen.modal.is_none());
    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
}

/// The terminal's paste comes as one paste while the note prompt is open: its line breaks
/// become one space, and nothing is sent until `Enter`.
#[tokio::test]
async fn a_two_line_paste_into_the_note_prompt_becomes_one_line_and_sends_nothing() {
    let (mut screen, fake) = boxed(repeating()).await;
    press(&mut screen, KeyCode::Char('A')).await;
    assert!(screen.bracketed_paste(), "the prompt takes a paste");

    let pasted = "line one\r\n\nline two".to_owned();
    let out = screen.update(Msg::Paste(pasted.into()));
    settle(&mut screen, out).await;

    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
    assert!(matches!(screen.modal, Some(Modal::Prompt(_))));
    let drawn = rows(&screen, 90, 24);
    let line = "Note: line one line two";
    assert!(drawn.iter().any(|row| row.contains(line)), "{drawn:#?}");
    press(&mut screen, KeyCode::Enter).await;
    assert_eq!(only_sent(&fake).note.as_deref(), Some("line one line two"));
}

/// Over the grid and in the answer box, which take no text, the terminal does not paste,
/// and a paste that comes anyway does nothing.
#[tokio::test]
async fn a_paste_with_no_prompt_open_does_nothing() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    keys(&mut screen, &WEDNESDAY).await;
    assert!(!screen.bracketed_paste());
    let out = screen.update(Msg::Paste("y".to_owned().into()));
    settle(&mut screen, out).await;
    assert!(screen.modal.is_none());

    press(&mut screen, KeyCode::Char('y')).await;
    assert!(!screen.bracketed_paste());
    let out = screen.update(Msg::Paste("a".to_owned().into()));
    settle(&mut screen, out).await;

    assert!(is_answer_box(&screen));
    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
}

#[tokio::test]
async fn a_queued_answer_says_what_was_sent_and_that_z_undoes_it() {
    let cases: [(&[KeyCode], &str); 4] = [
        (&[KeyCode::Char('a')], "accepted · z undoes"),
        (
            &[KeyCode::Char('s'), KeyCode::Char('d')],
            "declined for the series · z undoes",
        ),
        (
            &[KeyCode::Char('T'), KeyCode::Char('x'), KeyCode::Enter],
            "answered tentative with a note · z undoes",
        ),
        (
            &[
                KeyCode::Char('s'),
                KeyCode::Char('A'),
                KeyCode::Char('x'),
                KeyCode::Enter,
            ],
            "accepted for the series with a note · z undoes",
        ),
    ];
    for (codes, notice) in cases {
        let (mut screen, _fake) = boxed(repeating()).await;

        keys(&mut screen, codes).await;

        assert_eq!(screen.status.notice(), Some(notice));
        assert!(!screen.status.notice_is_error());
    }
}

#[tokio::test]
async fn an_answer_already_given_says_so() {
    let cases = [
        ('a', "You already accepted."),
        ('t', "You already answered tentative."),
        ('d', "You already declined."),
    ];
    for (c, notice) in cases {
        let (mut screen, fake) = boxed(repeating()).await;
        fake.respond_answer(Ok(RespondOutcome::Already));

        press(&mut screen, KeyCode::Char(c)).await;

        assert_eq!(screen.status.notice(), Some(notice));
        assert!(!screen.status.notice_is_error());
    }
}

#[tokio::test]
async fn a_failed_request_says_it_could_not_answer() {
    let (mut screen, fake) = boxed(repeating()).await;
    let error = OpError::not_found("no stored event has that id");
    fake.respond_answer(Err(error.clone()));

    press(&mut screen, KeyCode::Char('a')).await;

    let notice = format!("Could not answer: {}", error_line(&error));
    assert_eq!(screen.status.notice(), Some(notice.as_str()));
    assert!(screen.status.notice_is_error());
}

/// The reply comes after `J` moved the choice to Wednesday's standup, which is `accepted`:
/// the notice still names the decline that was sent for Budget sync.
#[tokio::test]
async fn a_reply_after_the_choice_moved_names_the_answer_sent() {
    let (mut screen, fake) = boxed(repeating()).await;

    let out = screen.update(Msg::Key(key(KeyCode::Char('d'))));
    press(&mut screen, KeyCode::Char('J')).await;
    assert_eq!(
        screen.choice.id,
        Some(WEDNESDAY_STANDUP),
        "the choice moved"
    );
    settle(&mut screen, out).await;

    assert_eq!(screen.status.notice(), Some("declined · z undoes"));
    let target = RespondTarget::Event {
        id: BUDGET_SYNC,
        series: false,
    };
    assert_eq!(only_sent(&fake).target, target);
}

/// The notice names the undo key in force: `u` under the vim keys. The box was opened with
/// the default keys, whose letters it keeps.
#[tokio::test]
async fn the_queued_notice_names_the_undo_key_in_force() {
    let (mut screen, _fake) = boxed(repeating()).await;
    let vim = keymap_from("[general]\nkeymap = \"vim\"\n");
    screen.set_keymap(Arc::new(vim));

    press(&mut screen, KeyCode::Char('a')).await;

    assert_eq!(screen.status.notice(), Some("accepted · u undoes"));
}

/// A guard, so it passed before the answer was built: before a calendar has synced there is
/// no event to answer, and `y` says nothing, opens nothing and sends nothing.
#[tokio::test]
async fn y_waits_for_the_grid() {
    let fake = Arc::new(FakeCalendar::default());
    let mut screen = CalendarScreen::new(calendar_ctx(fake.clone()), work_and_home());
    screen.start();

    screen.update(Msg::Key(key(KeyCode::Char('y'))));

    assert_eq!(screen.status.notice(), None);
    assert!(screen.modal.is_none());
    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
}

/// `J` chooses the standup; `w` then reads a new range, held, so the standup is not in hand:
/// `y` does nothing, as `g j` does.
#[tokio::test]
async fn while_a_new_range_is_read_y_does_nothing() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    press(&mut screen, KeyCode::Char('J')).await;
    fake.hold_reads();

    keys(&mut screen, &[KeyCode::Char('w'), KeyCode::Char('y')]).await;

    assert_eq!(screen.choice.id, Some(STANDUP), "the choice stays");
    assert_eq!(screen.status.notice(), None);
    assert!(screen.modal.is_none());
    assert_eq!(sent(&fake), Vec::<CalendarRespondRequest>::new());
}

#[tokio::test]
async fn the_box_shows_the_event_escaped_with_its_when_calendar_and_answer() {
    let setup = standup_as(|event| EventSummary {
        summary: "Stand\u{1b}[31mup".to_string().into(),
        ..event
    });
    let (mut screen, _fake) = setup.shown_with_fake().await;
    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Char('y')]).await;

    let inside = inside_the_box(&rows(&screen, 90, 24));
    let event = [
        "Stand\\u{1b}[31mup",
        "Fri 10 Oct 2025, 09:00 to 09:15",
        "Calendar: work calendar (work)",
        "Your answer: accepted",
    ];
    assert_eq!(inside.get(..4), Some(&event.map(String::from)[..]));
    assert!(!inside.iter().any(|row| row.starts_with("s answer for")));
}

/// The rows inside the answer box's border, trimmed on the right.
fn inside_the_box(drawn: &[String]) -> Vec<String> {
    let top = drawn
        .iter()
        .position(|row| row.contains("┌ Answer"))
        .unwrap();
    let left = drawn[top].chars().position(|c| c == '┌').unwrap();
    let below = drawn.iter().skip(top + 1);
    let inner = below.take_while(|row| row.chars().nth(left) != Some('└'));
    let text = |row: &String| row.chars().skip(left + 1).take(54).collect::<String>();
    inner.map(|row| text(row).trim_end().to_string()).collect()
}

#[tokio::test]
async fn answer_box_snapshots() {
    for (width, height) in SIZES {
        let keys = [&WEDNESDAY[..], &[KeyCode::Char('y')]].concat();
        let shot = Shot::new(repeating(), &keys);
        insta::assert_snapshot!(
            format!("answer_box_{width}x{height}"),
            shot.drawn(width, height).await
        );
        let keys = [&keys[..], &[KeyCode::Char('s')]].concat();
        let shot = Shot::new(repeating(), &keys);
        insta::assert_snapshot!(
            format!("answer_box_series_{width}x{height}"),
            shot.drawn(width, height).await
        );
        let keys = [&WEDNESDAY[..], &[KeyCode::Char('y'), KeyCode::Char('A')]].concat();
        let mut keys = keys;
        keys.extend("Running late".chars().map(KeyCode::Char));
        let shot = Shot::new(repeating(), &keys);
        insta::assert_snapshot!(
            format!("answer_note_{width}x{height}"),
            shot.drawn(width, height).await
        );
    }
}
