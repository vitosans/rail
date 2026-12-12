//! The ends of `n` the main flow's tests leave out: the screen dropped while the event file is
//! open, as when Rail quits, a file that cannot be read back as text, and a save whose job
//! panics.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::KeyCode;
use tokio::sync::mpsc;

use super::new_event_tests::{ERROR_HINT, Flow, Requests, TYPED, file_of, flow, work};
use crate::tui::app::{Effect, Msg, TaskSink};
use crate::tui::screen::Screen;
use crate::tui::test_util::{key, settle_capturing};

const UNREAD: &str = "Could not read the event file back: ";

/// From now on the editor writes a title that is not UTF-8 and exits with `code`.
fn editor_writes_not_text(flow: &Flow, code: i32) {
    flow.editor.set(move |path| {
        std::fs::write(path, b"Title: Caf\xe9\n").map_err(|e| e.to_string())?;
        Ok(code)
    });
}

/// The box over a file that is not text says why and offers no `y`; the file stays, `e` opens
/// the same file again, and `Esc` then `y` deletes it.
async fn the_box_keeps_the_file_for_e_until_discarded(flow: &mut Flow) {
    let path = file_of(flow, 1);
    let shown = flow.shown();
    assert_eq!(flow.notice(), None, "the box says why: {shown}");
    assert!(shown.contains(UNREAD), "{shown}");
    assert!(shown.contains(ERROR_HINT), "{shown}");
    assert!(!shown.contains("y save"), "{shown}");
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(flow.fake.create_requests(), Requests::new());
    assert_eq!(flow.files(), std::slice::from_ref(&path));

    editor_writes_not_text(flow, 0);
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));
    let [Effect::RunEditor { path: again, .. }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!(again, &path);
    settle_capturing(&mut flow.screen, effects, &Arc::default(), &flow.editor).await;
    assert!(flow.shown().contains(UNREAD));
    flow.press(KeyCode::Esc).await;
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(!flow.shown().contains(ERROR_HINT), "the box closed");
}

/// The screen dropped, as quitting Rail drops it: the event files still on disk after it.
pub(super) fn left_after_dropping(flow: Flow) -> Vec<PathBuf> {
    let Flow {
        _tmp, screen, dir, ..
    } = flow;
    drop(screen);
    assert!(dir.is_dir(), "the events directory stays");
    let entries = std::fs::read_dir(&dir).unwrap();
    entries.map(|entry| entry.unwrap().path()).collect()
}

#[tokio::test]
async fn dropping_the_screen_with_the_box_open_removes_the_file() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    assert_eq!(flow.files().len(), 1, "the box has the file");

    assert_eq!(left_after_dropping(flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn dropping_the_screen_while_keep_what_you_wrote_is_open_removes_the_file() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 1);
    flow.press(KeyCode::Char('n')).await;
    assert!(flow.shown().contains("Keep what you wrote?"));
    assert_eq!(flow.files().len(), 1);

    assert_eq!(left_after_dropping(flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn dropping_the_screen_while_saving_removes_the_file() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    assert!(flow.shown().contains("Saving…"));
    assert_eq!(flow.files().len(), 1);
    drop(effects);

    assert_eq!(left_after_dropping(flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_file_that_is_not_text_stays_in_the_box_for_e() {
    let mut flow = flow(vec![work(None)]).await;
    editor_writes_not_text(&flow, 0);

    flow.press(KeyCode::Char('n')).await;

    the_box_keeps_the_file_for_e_until_discarded(&mut flow).await;
}

#[tokio::test]
async fn a_kept_file_that_is_not_text_stays_in_the_box_for_e() {
    let mut flow = flow(vec![work(None)]).await;
    editor_writes_not_text(&flow, 1);
    flow.press(KeyCode::Char('n')).await;
    assert!(flow.shown().contains("Keep what you wrote?"));

    flow.press(KeyCode::Char('y')).await;

    the_box_keeps_the_file_for_e_until_discarded(&mut flow).await;
}

#[tokio::test]
async fn a_save_whose_job_panics_gives_the_box_back_with_why() {
    let mut flow = flow(vec![work(None)]).await;
    flow.fake.create_panics();
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    let Ok([Effect::Spawn(job)]) = <[Effect; 1]>::try_from(effects) else {
        panic!("a save is one job");
    };

    let (tx, mut rx) = mpsc::unbounded_channel();
    let running = tokio::spawn(job(TaskSink::new(tx, 0)));
    let joined = tokio::time::timeout(Duration::from_secs(10), running).await;
    let joined = joined.expect("the job ended in time");
    assert!(
        joined.is_err_and(|e| e.is_panic()),
        "the panic goes on to the supervisor"
    );
    while let Ok((_, result)) = rx.try_recv() {
        let more = flow.screen.update(Msg::Task(result));
        assert!(more.is_empty(), "{more:?}");
    }

    let shown = flow.shown();
    assert!(!shown.contains("Saving…"), "{shown}");
    assert!(shown.contains("Could not save: "), "{shown}");
    assert!(shown.contains(ERROR_HINT), "{shown}");
    assert_eq!(flow.files().len(), 1, "the file stays for e");
}
