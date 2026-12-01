//! `g j` on the chosen event: nothing chosen and an event without a link each give their notice;
//! a link `safe_link` refuses, or one that is not https, gets mail's refusal, escaped, and never
//! reaches the opener; an https link asks mail's "Open this link?" first, `y` hands it to the
//! opener and `n` does not; a browser that will not start gives mail's notice; and the
//! inspector's Event view joins too.

use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::KeyCode;
use rail_core::ops::EventSummary;
use url::Url;

use super::CalendarScreen;
use super::fixtures::{Setup, october, press, rows};
use crate::tui::effects::Opener;
use crate::tui::keys::View;
use crate::tui::modals::Modal;
use crate::tui::test_util::recording_opener;
use crate::tui::text::link_lines;

/// Today's first event, which `J` chooses.
const STANDUP: i64 = 20;
/// The meeting's join link.
const MEETING: &str = "https://meet.example.com/abc-defg";

/// October, today's standup carrying `link`, with `opener` as the browser.
fn setup(link: Option<&str>, opener: Opener) -> Setup {
    let events = october()
        .into_iter()
        .map(|event| match event.id {
            STANDUP => EventSummary {
                join_url: link.map(Into::into),
                ..event
            },
            _ => event,
        })
        .collect();
    Setup {
        events,
        opener,
        ..Setup::october()
    }
}

/// `setup`, shown, its reads answered.
async fn with_link(link: Option<&str>, opener: Opener) -> CalendarScreen {
    setup(link, opener).shown().await
}

async fn keys(screen: &mut CalendarScreen, codes: &[KeyCode]) {
    for &code in codes {
        press(screen, code).await;
    }
}

/// `J`, then `g j`: today's standup chosen and joined.
async fn choose_and_join(screen: &mut CalendarScreen) {
    let codes = [KeyCode::Char('J'), KeyCode::Char('g'), KeyCode::Char('j')];
    keys(screen, &codes).await;
}

/// What the opener was handed.
fn opened(log: &Mutex<Vec<Url>>) -> Vec<Url> {
    log.lock().expect("opener log").clone()
}

fn meeting() -> Url {
    Url::parse(MEETING).expect("the meeting's link parses")
}

/// The open question's lines, when it is "Open this link?".
fn asked(screen: &CalendarScreen) -> Option<Vec<String>> {
    match &screen.modal {
        Some(Modal::Confirm(confirm)) => Some(confirm.lines().to_vec()),
        _ => None,
    }
}

#[tokio::test]
async fn with_nothing_chosen_it_says_to_choose_an_event_first() {
    let (opener, log) = recording_opener();
    let mut screen = with_link(Some(MEETING), opener).await;

    keys(&mut screen, &[KeyCode::Char('g'), KeyCode::Char('j')]).await;

    let notice = "Choose an event first: J or K";
    assert_eq!(screen.status.notice(), Some(notice));
    assert!(!screen.status.notice_is_error());
    assert!(screen.modal.is_none());
    assert_eq!(opened(&log), Vec::<Url>::new(), "the opener is not called");
}

#[tokio::test]
async fn an_event_without_a_join_link_says_so() {
    let (opener, log) = recording_opener();
    let mut screen = with_link(None, opener).await;

    choose_and_join(&mut screen).await;

    let notice = "This event has no join link.";
    assert_eq!(screen.status.notice(), Some(notice));
    assert!(!screen.status.notice_is_error());
    assert!(screen.modal.is_none());
    assert_eq!(opened(&log), Vec::<Url>::new(), "the opener is not called");
}

/// `safe_link` refuses `javascript:`; it passes `http` and `mailto`, which the https check then
/// refuses. None of them asks, and `y` after the refusal opens nothing.
#[tokio::test]
async fn links_that_are_not_https_are_refused_and_never_opened() {
    let links = [
        "javascript:alert(1)",
        "http://meet.example.com/abc-defg",
        "mailto:dana@example.com",
    ];
    for link in links {
        let (opener, log) = recording_opener();
        let mut screen = with_link(Some(link), opener).await;

        choose_and_join(&mut screen).await;

        let refusal = format!("Rail does not open this link: {link}");
        assert_eq!(screen.status.notice(), Some(refusal.as_str()), "{link}");
        assert!(screen.status.notice_is_error(), "{link}");
        assert!(screen.modal.is_none(), "{link}");
        press(&mut screen, KeyCode::Char('y')).await;
        assert!(opened(&log).is_empty(), "{link}");
    }
}

#[tokio::test]
async fn a_refused_link_is_escaped_in_the_notice() {
    let (opener, log) = recording_opener();
    let link = "https://meet.example.com/\u{1b}[31mred";
    let mut screen = with_link(Some(link), opener).await;

    choose_and_join(&mut screen).await;

    let refusal = "Rail does not open this link: https://meet.example.com/\\u{1b}[31mred";
    assert_eq!(screen.status.notice(), Some(refusal));
    assert_eq!(opened(&log), Vec::<Url>::new(), "the opener is not called");
}

#[tokio::test]
async fn an_https_link_asks_first_and_y_hands_it_to_the_opener() {
    let (opener, log) = recording_opener();
    let mut screen = with_link(Some(MEETING), opener).await;

    choose_and_join(&mut screen).await;

    assert_eq!(asked(&screen), Some(link_lines(&meeting())));
    let drawn = rows(&screen, 150, 40).join("\n");
    assert!(drawn.contains("Open this link?"), "{drawn}");
    assert!(opened(&log).is_empty(), "nothing opens before `y`");
    press(&mut screen, KeyCode::Char('y')).await;
    assert_eq!(opened(&log), [meeting()]);
    assert!(screen.modal.is_none());
}

#[tokio::test]
async fn n_answers_the_question_and_opens_nothing() {
    let (opener, log) = recording_opener();
    let mut screen = with_link(Some(MEETING), opener).await;

    choose_and_join(&mut screen).await;
    assert!(asked(&screen).is_some(), "the question is open");
    press(&mut screen, KeyCode::Char('n')).await;

    assert!(screen.modal.is_none());
    assert_eq!(opened(&log), Vec::<Url>::new(), "the opener is not called");
}

#[tokio::test]
async fn a_browser_that_will_not_start_gives_the_browser_notice() {
    let opener: Opener = Arc::new(|_: &Url| Err(io::Error::other("no display")));
    let mut screen = with_link(Some(MEETING), opener).await;

    choose_and_join(&mut screen).await;
    press(&mut screen, KeyCode::Char('y')).await;

    let notice = "Could not start the browser: no display";
    assert_eq!(screen.status.notice(), Some(notice));
    assert!(screen.status.notice_is_error());
}

/// Never drawn, the screen shows no details, so `J` reads no answer for the standup; `w` then
/// reads a new range, which lists nothing until it is answered. `g j` waits, as `J` and `K` do.
#[tokio::test]
async fn while_a_new_range_is_read_and_no_answer_is_held_it_does_nothing() {
    let (opener, log) = recording_opener();
    let (mut screen, fake) = setup(Some(MEETING), opener).shown_with_fake().await;

    press(&mut screen, KeyCode::Char('J')).await;
    fake.hold_reads();
    let codes = [KeyCode::Char('w'), KeyCode::Char('g'), KeyCode::Char('j')];
    keys(&mut screen, &codes).await;

    assert_eq!(screen.choice.id, Some(STANDUP), "the choice stays");
    assert_eq!(screen.status.notice(), None);
    assert!(screen.modal.is_none());
    assert_eq!(opened(&log), Vec::<Url>::new(), "the opener is not called");
}

#[tokio::test]
async fn the_inspector_joins_too() {
    let (opener, log) = recording_opener();
    let mut screen = with_link(Some(MEETING), opener).await;

    keys(&mut screen, &[KeyCode::Char('J'), KeyCode::Enter]).await;
    assert_eq!(screen.views()[0], View::Event, "the inspector has focus");
    let codes = [KeyCode::Char('g'), KeyCode::Char('j'), KeyCode::Char('y')];
    keys(&mut screen, &codes).await;

    assert_eq!(opened(&log), [meeting()]);
}
