//! `z` over the calendar: nothing queued says so; after a queued answer it sends
//! `calendar.undo` with the answer's row and token (both rows of a series answer), says
//! `undoing…` until the daemon answers, then mail's words for the answer; past the grace, by
//! the clock or by the ticks, it is too late and sends nothing, and the notice lasts as long.
//! Each answer has its own token; only the newest queued answer is taken back, and an answer
//! already given or failed leaves the one before. `z` while an answer is out waits for its
//! reply, takes nothing back when it was not queued, and is not for an answer sent after it.
//! And the marks a queued answer brings come from the re-read the new queue depth starts.

use crossterm::event::KeyCode;
use rail_core::calendar::model::{Answer, Response};
use rail_core::ops::{
    CalendarQueueDepth, CalendarUndoResponse, EventSummary, OpError, RespondOutcome, RowToken,
    UNDO_DOUBT, WriteKind, WriteMark, WriteState,
};

use super::CalendarScreen;
use super::fixtures::{Setup, october, press, statuses};
use super::inspector_fixtures::{inspector, keys};
use crate::tui::app::{Effect, Msg};
use crate::tui::data::{DaemonEvent, FakeCalendar, FakeRead};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::{key, settle};

/// Budget sync, on Wednesday 8 October: `needs reply`, and here repeating.
const BUDGET_SYNC: i64 = 5;
/// What `client_token` makes.
const TOKEN_CHARS: usize = 24;
/// From today, Friday, to Wednesday, Budget sync chosen, and the box opened.
const OPEN: [KeyCode; 4] = [
    KeyCode::Char('h'),
    KeyCode::Char('h'),
    KeyCode::Char('J'),
    KeyCode::Char('y'),
];

fn repeating_events() -> Vec<EventSummary> {
    let repeat = |event: EventSummary| EventSummary {
        recurring: event.id == BUDGET_SYNC,
        ..event
    };
    october().into_iter().map(repeat).collect()
}

/// October, Budget sync repeating, chosen, and its box open.
async fn boxed() -> (CalendarScreen, std::sync::Arc<FakeCalendar>) {
    let setup = Setup {
        events: repeating_events(),
        ..Setup::october()
    };
    let (mut screen, fake) = setup.shown_with_fake().await;
    keys(&mut screen, &OPEN).await;
    (screen, fake)
}

/// `boxed`, then `d`: declined, queued as row 1 under the request's token.
async fn declined() -> (CalendarScreen, std::sync::Arc<FakeCalendar>) {
    let (mut screen, fake) = boxed().await;
    press(&mut screen, KeyCode::Char('d')).await;
    assert_eq!(screen.status.notice(), Some("declined · z undoes"));
    (screen, fake)
}

fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

/// The token the one `calendar.respond` was sent with.
fn sent_token(fake: &FakeCalendar) -> String {
    let requests = fake.respond_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    requests[0].client_token.clone()
}

#[tokio::test]
async fn z_with_nothing_queued_says_there_is_nothing_to_undo() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;

    press(&mut screen, KeyCode::Char('z')).await;

    assert_eq!(screen.status.notice(), Some("Nothing to undo."));
    assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
}

#[tokio::test]
async fn z_takes_the_queued_answer_back_saying_undoing_until_the_daemon_answers() {
    let (mut screen, fake) = declined().await;
    let row = token(1, &sent_token(&fake));

    let out = screen.update(Msg::Key(key(KeyCode::Char('z'))));
    assert_eq!(screen.status.notice(), Some("undoing…"));
    settle(&mut screen, out).await;

    assert_eq!(fake.undo_requests(), [vec![row]]);
    assert_eq!(screen.status.notice(), Some("undone"));
    press(&mut screen, KeyCode::Char('z')).await;
    assert_eq!(screen.status.notice(), Some("Nothing to undo."));
    assert_eq!(fake.undo_requests().len(), 1, "one undo for one answer");
}

#[tokio::test]
async fn a_series_answer_with_an_occurrence_row_takes_both_back_in_one_undo() {
    let (mut screen, fake) = boxed().await;
    let (series, occurrence) = (token(7, "abc"), token(8, "abc-one"));
    fake.respond_answer(Ok(RespondOutcome::Queued {
        row: series.clone(),
        occurrence: Some(occurrence.clone()),
    }));
    keys(&mut screen, &[KeyCode::Char('s'), KeyCode::Char('a')]).await;

    press(&mut screen, KeyCode::Char('z')).await;

    assert_eq!(fake.undo_requests(), [vec![series, occurrence]]);
}

#[tokio::test]
async fn the_undo_answer_says_undone_too_late_or_undone_in_part() {
    let cases = [
        (vec![1], vec![], "undone"),
        (vec![], vec![1], "too late to undo"),
        (vec![1], vec![2], "undone in part: some were already sent"),
    ];
    for (undone, too_late, notice) in cases {
        let (mut screen, fake) = declined().await;
        fake.undo_answer(Ok(CalendarUndoResponse {
            undone,
            too_late,
            in_doubt: Vec::new(),
        }));

        press(&mut screen, KeyCode::Char('z')).await;

        assert_eq!(screen.status.notice(), Some(notice));
        assert!(!screen.status.notice_is_error());
    }
}

/// An undo that took back a new event an earlier try may have added lists the warning in
/// `:errors` as its own entry, and the notice stays the undo's; one with nothing in doubt lists
/// nothing.
#[tokio::test]
async fn z_on_a_new_event_the_answer_names_in_doubt_lists_the_doubt_warning_in_errors() {
    for (in_doubt, listed) in [(vec![1], vec![UNDO_DOUBT]), (vec![], vec![])] {
        let (mut screen, fake) = declined().await;
        fake.undo_answer(Ok(CalendarUndoResponse {
            undone: vec![1],
            too_late: Vec::new(),
            in_doubt,
        }));

        press(&mut screen, KeyCode::Char('z')).await;

        assert_eq!(screen.status.notice(), Some("undone"));
        assert!(!screen.status.notice_is_error());
        let errors: Vec<&str> = screen.status.errors().map(|e| e.text.as_str()).collect();
        assert_eq!(errors, listed);
    }
}

#[tokio::test]
async fn a_failed_undo_says_it_could_not_undo() {
    let (mut screen, fake) = declined().await;
    let error = OpError::internal("the store is locked");
    fake.undo_answer(Err(error.clone()));

    press(&mut screen, KeyCode::Char('z')).await;

    let notice = format!("Could not undo: {}", error_line(&error));
    assert_eq!(screen.status.notice(), Some(notice.as_str()));
    assert!(screen.status.notice_is_error());
}

#[tokio::test]
async fn z_past_the_grace_is_too_late_and_sends_nothing() {
    let (mut screen, fake) = declined().await;
    screen.pass_undo_deadline();

    press(&mut screen, KeyCode::Char('z')).await;

    assert_eq!(screen.status.notice(), Some("Too late to undo."));
    assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
    press(&mut screen, KeyCode::Char('z')).await;
    assert_eq!(screen.status.notice(), Some("Nothing to undo."));
}

#[tokio::test]
async fn z_after_the_notice_ran_out_is_too_late() {
    let (mut screen, fake) = declined().await;
    for _ in 0..UNDO_TICKS {
        screen.update(Msg::Tick);
    }

    press(&mut screen, KeyCode::Char('z')).await;

    assert_eq!(screen.status.notice(), Some("Too late to undo."));
    assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
}

#[tokio::test]
async fn an_answer_already_given_leaves_nothing_to_undo() {
    let (mut screen, fake) = boxed().await;
    fake.respond_answer(Ok(RespondOutcome::Already));
    press(&mut screen, KeyCode::Char('a')).await;

    press(&mut screen, KeyCode::Char('z')).await;

    assert_eq!(screen.status.notice(), Some("Nothing to undo."));
    assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
}

/// The token the `calendar.respond` with `answer` was sent with. The fake records a request
/// when its reply is settled, so the order of `respond_requests` is the replies' order.
fn token_of(fake: &FakeCalendar, answer: Answer) -> String {
    let requests = fake.respond_requests();
    let sent = requests.iter().find(|request| request.answer == answer);
    sent.expect("an answer was sent").client_token.clone()
}

/// The decline is queued; the accept is out when `z` comes, which waits for it: its reply
/// brings one undo, of the accept's row.
#[tokio::test]
async fn z_while_an_answer_is_out_takes_that_answer_back_once_it_is_queued() {
    let (mut screen, fake) = declined().await;
    keys(&mut screen, &[KeyCode::Char('y')]).await;
    let out = screen.update(Msg::Key(key(KeyCode::Char('a'))));

    press(&mut screen, KeyCode::Char('z')).await;
    assert_eq!(screen.status.notice(), Some("undoing…"));
    assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
    settle(&mut screen, out).await;

    let accepted = token_of(&fake, Answer::Accepted);
    assert_eq!(fake.undo_requests(), [vec![token(1, &accepted)]]);
    assert_eq!(screen.status.notice(), Some("undone"));
}

/// Two answers out; the newer one's reply comes first. The older one's, after it, does not
/// take `z` away from the newer one.
#[tokio::test]
async fn an_older_answers_reply_after_a_newer_ones_leaves_z_on_the_newer() {
    let (mut screen, fake) = boxed().await;
    let older = screen.update(Msg::Key(key(KeyCode::Char('d'))));
    keys(&mut screen, &[KeyCode::Char('y')]).await;
    let newer = screen.update(Msg::Key(key(KeyCode::Char('a'))));
    settle(&mut screen, newer).await;
    settle(&mut screen, older).await;

    press(&mut screen, KeyCode::Char('z')).await;

    let accepted = token_of(&fake, Answer::Accepted);
    assert_eq!(fake.undo_requests(), [vec![token(1, &accepted)]]);
}

/// `z` while the decline is out, then the accept: the `z` came before the accept, so the
/// accept's reply takes nothing back and leaves it for `z`.
#[tokio::test]
async fn a_z_before_a_newer_answer_does_not_take_that_answer_back() {
    let (mut screen, fake) = boxed().await;
    let older = screen.update(Msg::Key(key(KeyCode::Char('d'))));
    press(&mut screen, KeyCode::Char('z')).await;
    keys(&mut screen, &[KeyCode::Char('y')]).await;
    let newer = screen.update(Msg::Key(key(KeyCode::Char('a'))));

    settle(&mut screen, older).await;
    settle(&mut screen, newer).await;

    assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
    assert_eq!(screen.status.notice(), Some("accepted · z undoes"));
}

/// `z` while an answer is out, whose reply then says it was already given or failed: nothing
/// is taken back, not the queued answer before it either, and the reply's notice explains.
#[tokio::test]
async fn z_while_an_answer_is_out_that_is_not_queued_takes_nothing_back() {
    let error = OpError::internal("the store is locked");
    let cases = [
        (
            Ok(RespondOutcome::Already),
            "You already declined.".to_string(),
        ),
        (
            Err(error.clone()),
            format!("Could not answer: {}", error_line(&error)),
        ),
    ];
    for (reply, notice) in cases {
        let (mut screen, fake) = declined().await;
        fake.respond_answer(reply);
        keys(&mut screen, &[KeyCode::Char('y')]).await;
        let out = screen.update(Msg::Key(key(KeyCode::Char('d'))));

        press(&mut screen, KeyCode::Char('z')).await;
        settle(&mut screen, out).await;

        assert_eq!(fake.undo_requests(), Vec::<Vec<RowToken>>::new());
        assert_eq!(screen.status.notice(), Some(notice.as_str()));
    }
}

/// Each answer goes under a new token, and the newer queued answer replaces the older one as
/// the answer `z` takes back.
#[tokio::test]
async fn each_answer_has_its_own_token_and_z_takes_back_the_newest() {
    let (mut screen, fake) = declined().await;
    keys(&mut screen, &[KeyCode::Char('y'), KeyCode::Char('a')]).await;

    let requests = fake.respond_requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    let (first, second) = (&requests[0].client_token, &requests[1].client_token);
    assert_ne!(first, second);
    for sent in [first, second] {
        assert_eq!(sent.len(), TOKEN_CHARS, "{sent}");
        assert!(sent.chars().all(|c| c.is_ascii_alphanumeric()), "{sent}");
    }
    press(&mut screen, KeyCode::Char('z')).await;
    assert_eq!(fake.undo_requests(), [vec![token(1, second)]]);
}

/// An answer already given, or one that failed, leaves the queued answer before it as the one
/// `z` takes back.
#[tokio::test]
async fn an_answer_already_given_or_failed_keeps_the_earlier_answer_for_z() {
    let error = OpError::internal("the store is locked");
    for reply in [Ok(RespondOutcome::Already), Err(error)] {
        let (mut screen, fake) = declined().await;
        let first = sent_token(&fake);
        fake.respond_answer(reply);
        keys(&mut screen, &[KeyCode::Char('y'), KeyCode::Char('a')]).await;

        press(&mut screen, KeyCode::Char('z')).await;

        assert_eq!(fake.undo_requests(), [vec![token(1, &first)]]);
        assert_eq!(screen.status.notice(), Some("undone"));
    }
}

/// The queued answer's notice and `z` both last `UNDO_TICKS`: a tick before the end the notice
/// shows and `z` takes the answer back; at the end the notice is gone.
#[tokio::test]
async fn the_undo_notice_and_z_last_until_the_ticks_run_out() {
    let (mut screen, fake) = declined().await;
    for _ in 1..UNDO_TICKS {
        screen.update(Msg::Tick);
    }
    assert_eq!(screen.status.notice(), Some("declined · z undoes"));
    press(&mut screen, KeyCode::Char('z')).await;
    assert_eq!(fake.undo_requests().len(), 1);
    assert_eq!(screen.status.notice(), Some("undone"));

    let (mut screen, _fake) = declined().await;
    for _ in 0..UNDO_TICKS {
        screen.update(Msg::Tick);
    }
    assert_eq!(screen.status.notice(), None);
}

fn events_reads(fake: &FakeCalendar) -> usize {
    let reads = fake.reads.lock().unwrap();
    let events = reads
        .iter()
        .filter(|r| matches!(r, FakeRead::Events { .. }));
    events.count()
}

/// The answer itself reads nothing, of any kind, and asks for nothing but its request. The
/// daemon then publishes the new queue depth; the change reads the range once, whose events
/// carry the overlaid answer and its mark, and the inspector's answer line shows them.
#[tokio::test]
async fn the_mark_comes_from_the_read_the_new_queue_depth_starts() {
    let (mut screen, fake) = boxed().await;
    let before = events_reads(&fake);
    let reads = fake.reads.lock().unwrap().len();
    let effects = screen.update(Msg::Key(key(KeyCode::Char('d'))));
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert!(matches!(effects[0], Effect::Spawn(_)), "{effects:?}");
    settle(&mut screen, effects).await;
    let after = fake.reads.lock().unwrap().len();
    assert_eq!(after, reads, "the answer reads nothing");
    let marked = |event: EventSummary| match event.id {
        BUDGET_SYNC => EventSummary {
            my_response: Response::Declined,
            write: Some(WriteMark {
                row: RowToken {
                    row: 1,
                    client_token: "t1".into(),
                },
                kind: WriteKind::Respond,
                state: WriteState::Queued,
            }),
            ..event
        },
        _ => event,
    };
    fake.set_events(repeating_events().into_iter().map(marked).collect(), false);
    let mut work = statuses().remove(0);
    if let Some(calendar) = work.calendar.as_mut() {
        calendar.writes = CalendarQueueDepth {
            queued: 1,
            ..CalendarQueueDepth::default()
        };
    }

    let effects = screen.daemon(&DaemonEvent::Progress(Box::new(work)));
    settle(&mut screen, effects).await;

    assert_eq!(events_reads(&fake), before + 1, "one read of the range");
    let shown = inspector(&screen);
    let line = "Your answer: declined (queued)";
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}
