//! Normal event-loop paste delivery and the real handover's terminal-mode decisions.

use std::cell::{Cell, RefCell};

use crossterm::event::KeyCode;
use futures_util::stream;
use ratatui::backend::TestBackend;

use super::*;
use crate::tui::test_util::{Hello, RecordingClipboard, key, once};

thread_local! {
    static MODES: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    static FAIL_ENABLE: Cell<bool> = const { Cell::new(false) };
}

fn record(enabled: bool) -> io::Result<()> {
    MODES.with(|modes| modes.borrow_mut().push(enabled));
    if enabled && FAIL_ENABLE.with(|fail| fail.replace(false)) {
        return Err(io::Error::other("synthetic partial terminal write"));
    }
    Ok(())
}

fn modes() -> Vec<bool> {
    MODES.with(|modes| modes.borrow().clone())
}

fn handover() -> Handover {
    MODES.with(|modes| modes.borrow_mut().clear());
    FAIL_ENABLE.with(|fail| fail.set(false));
    Handover::with(|| Ok(()), || Ok(())).recording_paste(record)
}

#[derive(Default)]
struct PasteScreen {
    enabled: bool,
    received: Vec<String>,
}

impl Screen for PasteScreen {
    fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Key(key) if key.code == KeyCode::Char('o') => self.enabled = true,
            Msg::Key(key) if key.code == KeyCode::Char('c') => self.enabled = false,
            Msg::Paste(text) => self.received.push(text.as_str().into()),
            _ => {}
        }
        Vec::new()
    }

    fn view(&self, _: &mut ratatui::Frame, _: &Theme) {}

    fn bracketed_paste(&self) -> bool {
        self.enabled
    }
}

async fn run_events(
    events: Vec<io::Result<TermEvent>>,
    hand: &mut Handover,
) -> (App<PasteScreen>, io::Result<()>) {
    let mut app = App::new(
        PasteScreen::default(),
        Box::new(RecordingClipboard::default()),
    );
    let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
    let result = run_loop(&mut terminal, &mut app, once(stream::iter(events)), hand).await;
    (app, result)
}

fn press(character: char) -> io::Result<TermEvent> {
    Ok(TermEvent::Key(key(KeyCode::Char(character))))
}

#[tokio::test]
async fn paste_mode_tracks_only_opted_in_screens_and_restores_on_end() {
    let mut hand = handover();
    let (app, result) = run_events(
        vec![
            Ok(TermEvent::Paste("discard before open".into())),
            press('o'),
            press('o'),
            Ok(TermEvent::Paste(String::new())),
            Ok(TermEvent::Paste("q\u{1b}\u{3}".into())),
            press('c'),
            Ok(TermEvent::Paste("discard after close".into())),
            press('o'),
        ],
        &mut hand,
    )
    .await;
    result.unwrap();
    assert_eq!(app.screen.received, ["q\u{1b}\u{3}"]);
    assert!(!app.quit);
    assert_eq!(modes(), [true, false, true, false]);
}

#[tokio::test]
async fn paste_mode_restores_after_event_stream_error() {
    let mut hand = handover();
    let (_, result) = run_events(
        vec![press('o'), Err(io::Error::other("input ended"))],
        &mut hand,
    )
    .await;
    assert!(result.is_err());
    assert_eq!(modes(), [true, false]);
}

#[tokio::test]
async fn paste_mode_attempts_disable_after_partial_enable_error() {
    let mut hand = handover();
    FAIL_ENABLE.with(|fail| fail.set(true));
    let (_, result) = run_events(vec![press('o')], &mut hand).await;
    assert!(result.is_err());
    assert_eq!(
        modes(),
        [true, false],
        "failed write leaves terminal mode uncertain"
    );
}

#[test]
fn paste_mode_is_disabled_for_editor_and_reenabled_after_resume() {
    let mut hand = handover();
    hand.set_bracketed_paste(true).unwrap();
    hand.suspend().unwrap();
    assert_eq!(modes(), [true, false]);
    hand.resume().unwrap();
    assert!(hand.take_returned());
    assert!(!hand.take_returned());
    hand.set_bracketed_paste(true).unwrap();
    hand.set_bracketed_paste(false).unwrap();
    assert_eq!(modes(), [true, false, true, false]);
}

#[test]
fn paste_mode_keeps_failed_resume_uncertain_until_explicit_disable() {
    let _ = handover();
    let mut hand = Handover::with(|| Ok(()), || Err(io::Error::other("resume failed")))
        .recording_paste(record);
    hand.set_bracketed_paste(true).unwrap();
    assert!(hand.resume().is_err());
    hand.set_bracketed_paste(false).unwrap();
    assert_eq!(modes(), [true, false]);
}

#[tokio::test]
async fn paste_mode_stays_disabled_for_an_ordinary_screen() {
    let mut hand = handover();
    let mut app = App::new(Hello::default(), Box::new(RecordingClipboard::default()));
    let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
    run_loop(
        &mut terminal,
        &mut app,
        once(stream::iter(vec![Ok(TermEvent::Paste(
            "q\u{1b}\u{3}".into(),
        ))])),
        &mut hand,
    )
    .await
    .unwrap();
    assert!(!app.quit);
    assert!(app.screen.keys.is_empty());
    assert!(
        modes().is_empty(),
        "ordinary screens never request paste mode"
    );
}
