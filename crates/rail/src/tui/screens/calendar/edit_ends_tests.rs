//! The ends of `e` the main flow's tests leave out: the screen dropped, as when Rail quits,
//! with the scope box open, with "Keep what you wrote?" open, or with a save out, and a save
//! whose job panics; and a read for `e`, `x` or `:errors` `e` answered under the palette or
//! help, or after the event is unchosen. The drops with the changes box or a reopened change
//! open are in `edit_tests` and `reopen_tests`.

use std::path::PathBuf;
use std::time::Duration;

use crossterm::event::KeyCode;
use rail_core::ops::{EventSummary, OpError};
use tokio::sync::mpsc;

use super::edit_tests::{
    BUDGET, READING, answers, budget, budget_chosen, budget_detail, chosen, editor_edits, to_room_5,
};
use super::new_event_ends_tests::left_after_dropping;
use super::new_event_tests::{ERROR_HINT, Flow};
use super::reopen_tests::{
    FAILED_ROW, errors_offering_the_failed_change, failed_change, failed_chosen, row,
};
use crate::tui::app::{Effect, Msg, TaskSink};
use crate::tui::data::{FakeEventWrite, FakeWriteCall};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::key;

/// Budget sync, repeating, chosen and read for `e`.
async fn repeating_chosen() -> Flow {
    let repeating = EventSummary {
        recurring: true,
        ..budget()
    };
    chosen(repeating.clone(), budget_detail(repeating), None).await
}

/// The answers to the jobs `effects` start, handed to the screen: what they start in turn.
pub(super) async fn answered(flow: &mut Flow, effects: Vec<Effect>) -> Vec<Effect> {
    let mut more = Vec::new();
    for result in answers(effects).await {
        more.extend(flow.screen.update(Msg::Task(result)));
    }
    more
}

/// The save `effects` start, run as a job of its own whose panic goes on to the supervisor;
/// what it answers first reaches the screen.
async fn run_panicking(flow: &mut Flow, effects: Vec<Effect>) {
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
}

#[tokio::test]
async fn dropping_the_screen_with_the_scope_box_open_writes_and_sends_nothing() {
    let mut flow = repeating_chosen().await;
    let seen = editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;
    assert!(flow.shown().contains("Edit a repeating event"));
    let Flow {
        _tmp,
        screen,
        fake,
        dir,
        ..
    } = flow;

    drop(screen);

    assert!(!dir.exists(), "nothing written, not even the folder");
    let read = FakeEventWrite::ReadForWrite { event: BUDGET };
    assert_eq!(fake.event_writes(), [read], "only the read was sent");
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
}

#[tokio::test]
async fn dropping_the_screen_while_keep_what_you_wrote_is_open_over_a_change_removes_the_file() {
    let mut flow = budget_chosen().await;
    flow.editor.set(|path| {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        std::fs::write(path, to_room_5(&text)).map_err(|e| e.to_string())?;
        Ok(1)
    });
    flow.press(KeyCode::Char('e')).await;
    assert!(flow.shown().contains("Keep what you wrote?"));
    assert_eq!(flow.files().len(), 1);

    assert_eq!(left_after_dropping(flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn dropping_the_screen_while_a_change_is_saving_removes_the_file() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    assert!(flow.shown().contains("Saving…"));
    assert_eq!(flow.files().len(), 1);
    drop(effects);

    assert_eq!(left_after_dropping(flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_change_whose_save_panics_gives_the_changes_box_back_with_why() {
    let mut flow = budget_chosen().await;
    flow.fake.panics_in(FakeWriteCall::Update);
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));

    run_panicking(&mut flow, effects).await;

    let shown = flow.shown();
    let stopped = OpError::internal("the save stopped on an internal error");
    let words = format!("Could not save: {}", error_line(&stopped));
    assert!(!shown.contains("Saving…"), "{shown}");
    assert!(shown.contains(&words), "{shown}");
    assert!(shown.contains("Save changes"), "{shown}");
    assert!(shown.contains(ERROR_HINT), "{shown}");
    assert_eq!(flow.files().len(), 1, "the file stays for e");
    assert!(flow.stage().contains("Review"), "{}", flow.stage());
}

#[tokio::test]
async fn the_palette_opened_while_xs_read_is_out_keeps_its_keys() {
    let mut flow = repeating_chosen().await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('x'))));
    flow.press(KeyCode::Char(':')).await;

    let more = answered(&mut flow, effects).await;

    assert!(more.is_empty(), "{more:?}");
    let palette = matches!(flow.screen.modal, Some(Modal::Palette(_)));
    assert!(palette, "the palette stays, no delete box over it");
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
    let read = FakeEventWrite::ReadForWrite { event: BUDGET };
    assert_eq!(flow.fake.event_writes(), [read]);
    assert_ne!(flow.notice(), Some(READING));
}

#[tokio::test]
async fn help_opened_while_es_read_is_out_keeps_its_keys_and_no_file_is_written() {
    let mut flow = budget_chosen().await;
    let seen = editor_edits(&flow, to_room_5);
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));
    flow.press(KeyCode::Char('?')).await;

    let more = answered(&mut flow, effects).await;

    let opens = more.iter().any(|e| matches!(e, Effect::RunEditor { .. }));
    assert!(!opens, "{more:?}");
    let help = matches!(flow.screen.modal, Some(Modal::Help(_)));
    assert!(help, "help stays open");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
}

#[tokio::test]
async fn the_palette_opened_while_an_errors_change_is_read_back_opens_nothing() {
    let mut flow = failed_chosen(failed_change()).await;
    errors_offering_the_failed_change(&mut flow).await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));
    flow.press(KeyCode::Char(':')).await;

    let more = answered(&mut flow, effects).await;

    assert!(more.is_empty(), "no read of the event: {more:?}");
    let palette = matches!(flow.screen.modal, Some(Modal::Palette(_)));
    assert!(palette, "the palette stays");
    let change = FakeEventWrite::Change {
        row: row(FAILED_ROW),
    };
    assert_eq!(flow.fake.event_writes(), [change]);
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
}

#[tokio::test]
async fn unchoosing_while_es_read_is_out_drops_its_notice_and_its_answer() {
    let mut flow = budget_chosen().await;
    let seen = editor_edits(&flow, to_room_5);
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));
    assert_eq!(flow.notice(), Some(READING));

    flow.press(KeyCode::Esc).await;

    assert_eq!(flow.screen.choice.id, None, "Esc unchose the event");
    assert_ne!(flow.notice(), Some(READING));
    let more = answered(&mut flow, effects).await;
    assert!(more.is_empty(), "{more:?}");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
}
