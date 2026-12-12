//! `a` (`calendar.note`) up to the editor: the chosen event's note or the cursor day's, read
//! afresh; a new event Rail has not sent cannot have one; the note's private file, or a leftover
//! there with its notice; what drops the read's answer, in whatever order the answers come; and
//! each editor exit going back to the flow that opened the editor.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::ops::notes::NOT_SENT_YET;
use rail_core::ops::{
    BeginResponse, NoteBody, NoteTarget, NoteWhen, NotesReply, OpError, PendingId, PendingKind,
    WriteState,
};

use super::CalendarScreen;
use super::delete_tests::provisional;
use super::edit_tests::{answers, budget_chosen};
use super::editing::Stage;
use super::fixtures::{Answers, Setup, all_day, at, event_note, note_body, rows};
use super::new_event::UNREAD;
use super::new_event_tests::{Flow, flow_with};
use super::note_details_tests::{block, note_targets};
use super::note_save_tests::deliver as settled;
use super::notes::Stage as NoteStage;
use super::notes_tests::{noted, pass};
use super::reopen_tests::errors_offering_the_failed_change;
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::data::{CalendarEvent, FakeCalendar, FakeNoteRead, NoteEvent};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::{calendar_ctx, key, work_and_home};

const READING: &str = "Reading the note…";
const LEFTOVER: &str = "opened the text from your last editor session";
const STORE_BUSY: &str = "the store is busy";
const FRIDAY: &str = "2025-10-10";
/// The event `budget_chosen` chooses.
const BUDGET: i64 = 30;
/// The event `J` chooses first on Friday.
const STANDUP: i64 = 20;
/// A private file's and its directory's permission bits.
const OWNER_FILE: u32 = 0o600;
const OWNER_DIR: u32 = 0o700;

fn notes_dir(flow: &Flow) -> PathBuf {
    flow.screen.ctx.paths.notes_dir()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// `code` pressed, and the answers of the jobs it started, kept from the screen.
async fn held(flow: &mut Flow, code: KeyCode) -> Vec<TaskResult> {
    let effects = flow.screen.update(Msg::Key(key(code)));
    answers(effects).await
}

/// `results` given to the screen, and the effects they give, not run.
fn deliver(screen: &mut CalendarScreen, results: Vec<TaskResult>) -> Vec<Effect> {
    let given = results
        .into_iter()
        .map(|result| screen.update(Msg::Task(result)));
    given.flatten().collect()
}

/// Whatever box a key left open closed, so an answer meets the screen alone: the review box
/// with `Esc` and then `y`, which discards, any other box with `Esc`.
async fn close_boxes(flow: &mut Flow) {
    if flow.screen.editing.reviewing() {
        flow.press(KeyCode::Esc).await;
        flow.press(KeyCode::Char('y')).await;
    }
    if flow.screen.modal.is_some() {
        flow.press(KeyCode::Esc).await;
    }
    assert!(flow.screen.modal.is_none(), "a box is still open");
    assert!(
        !flow.screen.editing.reviewing(),
        "the review box is still open"
    );
}

/// The file `effects` open the editor on.
fn editor_path(effects: &[Effect]) -> Option<PathBuf> {
    effects.iter().find_map(|effect| match effect {
        Effect::RunEditor { path, .. } => Some(path.clone()),
        _ => None,
    })
}

/// The numbers of the `calendar.note` requests, oldest first.
fn note_ids(fake: &FakeCalendar) -> Vec<u64> {
    let reads = fake.note_reads.lock().unwrap();
    let ids = reads.iter().filter_map(|read| match read {
        FakeNoteRead::Note { id, .. } => Some(*id),
        FakeNoteRead::Notes { .. } => None,
    });
    ids.collect()
}

/// `calendar.note`'s answer to request `id`, by hand.
fn note_answer(id: u64, result: Result<Option<NoteBody>, OpError>) -> TaskResult {
    TaskResult::Calendar(CalendarEvent::Notes(NoteEvent::Note { id, result }))
}

/// Friday with a note kept from Vendor sync, an event no longer in Rail, at 11:00.
fn kept_on_friday() -> NotesReply {
    let when = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-10T11:00"),
    };
    NotesReply {
        days: Vec::new(),
        events: vec![event_note(
            3,
            None,
            "Vendor sync",
            when,
            "Bring the contract.",
        )],
        truncated: false,
    }
}

#[tokio::test]
async fn a_on_a_chosen_event_reads_its_note_and_opens_it_in_a_private_file() {
    let mut flow = budget_chosen().await;
    let note = note_body("Ask for Q4.\nThen hiring.", Some(5), Some("Budget sync"));
    flow.fake.set_note(Some(note));

    let answer = held(&mut flow, KeyCode::Char('a')).await;
    assert_eq!(flow.notice(), Some(READING));
    let effects = deliver(&mut flow.screen, answer);

    let target = NoteTarget::Event { id: BUDGET };
    assert_eq!(note_targets(&flow.fake), [target]);
    let path = editor_path(&effects).expect("the editor opens");
    assert_eq!(path, notes_dir(&flow).join("note-5.txt"));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "Ask for Q4.\nThen hiring.\n"
    );
    assert_eq!(mode(&path), OWNER_FILE);
    assert_eq!(mode(&notes_dir(&flow)), OWNER_DIR);
    assert_eq!(flow.notice(), None, "the reading notice goes");
}

#[tokio::test]
async fn a_first_note_on_an_event_opens_an_empty_file_named_for_the_event() {
    let mut flow = budget_chosen().await;

    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let effects = deliver(&mut flow.screen, answer);

    let path = editor_path(&effects).expect("the editor opens");
    assert_eq!(path, notes_dir(&flow).join(format!("event-{BUDGET}.txt")));
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
}

#[tokio::test]
async fn with_nothing_chosen_a_writes_the_cursor_days_note() {
    let mut flow = flow_with(Setup::october()).await;
    flow.fake
        .set_note(Some(note_body("Call the plumber.", None, None)));

    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let effects = deliver(&mut flow.screen, answer);

    let target = NoteTarget::Day { day: FRIDAY.into() };
    assert_eq!(note_targets(&flow.fake), [target]);
    let path = editor_path(&effects).expect("the editor opens");
    assert_eq!(path, notes_dir(&flow).join(format!("day-{FRIDAY}.txt")));
    assert_eq!(fs::read_to_string(&path).unwrap(), "Call the plumber.\n");
}

#[tokio::test]
async fn on_a_day_with_only_a_kept_note_the_choosers_first_row_writes_the_days_own_note() {
    let setup = Setup {
        notes: kept_on_friday(),
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;

    held(&mut flow, KeyCode::Char('a')).await;
    let answer = held(&mut flow, KeyCode::Enter).await;
    let effects = deliver(&mut flow.screen, answer);

    let target = NoteTarget::Day { day: FRIDAY.into() };
    assert_eq!(note_targets(&flow.fake), [target]);
    let path = editor_path(&effects).expect("the editor opens");
    assert_eq!(path, notes_dir(&flow).join(format!("day-{FRIDAY}.txt")));
}

#[tokio::test]
async fn an_event_rail_has_not_sent_yet_cannot_have_a_note() {
    let setup = Setup {
        events: vec![provisional(WriteState::Queued)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.press(KeyCode::Char('J')).await;

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('a'))));

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(flow.notice(), Some(NOT_SENT_YET));
    assert_eq!(note_targets(&flow.fake), Vec::<NoteTarget>::new());
}

#[tokio::test]
async fn a_waits_for_the_grid() {
    let fake = Arc::new(FakeCalendar::default());
    let mut screen = CalendarScreen::new(calendar_ctx(fake.clone()), work_and_home());
    screen.start();

    let effects = screen.update(Msg::Key(key(KeyCode::Char('a'))));

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(screen.status.notice(), None);
    assert_eq!(note_targets(&fake), Vec::<NoteTarget>::new());
}

#[tokio::test]
async fn a_failed_read_says_why_and_opens_nothing() {
    let mut flow = flow_with(Setup::october()).await;
    flow.fake.fail_note(STORE_BUSY);

    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let effects = deliver(&mut flow.screen, answer);

    assert_eq!(editor_path(&effects), None);
    let why = error_line(&OpError::internal(STORE_BUSY));
    let text = format!("Could not read the note: {why}");
    assert_eq!(flow.notice(), Some(text.as_str()));
    assert!(flow.screen.status.notice_is_error());
}

#[tokio::test]
async fn a_note_file_that_cannot_be_written_says_so_and_opens_no_editor() {
    let mut flow = flow_with(Setup::october()).await;
    let dir = notes_dir(&flow);
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::write(&dir, "not a directory").unwrap();

    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let effects = deliver(&mut flow.screen, answer);

    assert_eq!(editor_path(&effects), None);
    let notice = flow.notice().unwrap_or_default();
    assert!(
        notice.starts_with("Could not write the note file: "),
        "{notice}"
    );
    assert!(flow.screen.status.notice_is_error());
}

#[tokio::test]
async fn a_leftover_opens_with_its_notice_and_one_that_cannot_be_read_opens_with_none() {
    let mut flow = flow_with(Setup::october()).await;
    let dir = notes_dir(&flow);
    let key = format!("day-{FRIDAY}");
    let left = crate::tui::note_file::write(&dir, &key, "Half a thought").unwrap();

    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let effects = deliver(&mut flow.screen, answer);

    assert_eq!(editor_path(&effects), Some(left.clone()));
    assert_eq!(fs::read_to_string(&left).unwrap(), "Half a thought\n");
    assert_eq!(flow.notice(), Some(LEFTOVER));

    fs::write(&left, [0xff, 0xfe]).unwrap();
    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let effects = deliver(&mut flow.screen, answer);

    assert_eq!(editor_path(&effects), Some(left.clone()));
    assert_eq!(fs::read(&left).unwrap(), [0xff, 0xfe], "opened as it is");
    assert_ne!(flow.notice(), Some(LEFTOVER));
    assert_ne!(flow.notice(), Some(READING));
}

#[tokio::test]
async fn a_drops_the_event_read_out_so_its_answer_opens_nothing() {
    let mut flow = budget_chosen().await;
    let event_read = held(&mut flow, KeyCode::Char('e')).await;
    let note_read = held(&mut flow, KeyCode::Char('a')).await;

    let effects = deliver(&mut flow.screen, event_read);

    assert!(effects.is_empty(), "{effects:?}");
    assert!(flow.screen.modal.is_none());
    assert!(matches!(flow.screen.editing.stage, Stage::Idle));
    let effects = deliver(&mut flow.screen, note_read);
    assert!(editor_path(&effects).is_some(), "{effects:?}");
}

#[tokio::test]
async fn n_e_or_x_after_a_drops_the_note_read() {
    for later in ['n', 'e', 'x'] {
        let mut flow = budget_chosen().await;
        let note_read = held(&mut flow, KeyCode::Char('a')).await;
        assert_eq!(note_ids(&flow.fake).len(), 1, "the read went out");
        flow.press(KeyCode::Char(later)).await;
        close_boxes(&mut flow).await;

        let effects = deliver(&mut flow.screen, note_read);

        assert_eq!(editor_path(&effects), None, "after {later}");
    }
}

/// `e` in `:errors` reads the change back; the note's answer, coming before that read's, finds
/// nothing waiting for it.
#[tokio::test]
async fn e_on_a_failed_change_in_errors_drops_the_note_read() {
    let mut flow = budget_chosen().await;
    let note_read = held(&mut flow, KeyCode::Char('a')).await;
    assert_eq!(note_ids(&flow.fake).len(), 1, "the read went out");
    errors_offering_the_failed_change(&mut flow).await;
    let change_read = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));
    assert!(!change_read.is_empty(), "the change is read back");
    close_boxes(&mut flow).await;

    let effects = deliver(&mut flow.screen, note_read);

    assert_eq!(editor_path(&effects), None);
}

/// A sign-in box opened over `screen`, as a sign-in the daemon began opens one.
pub(super) fn sign_in_opened(screen: &mut CalendarScreen) {
    let begun = BeginResponse {
        id: PendingId("p1".into()),
        kind: PendingKind::Login,
        url: "https://accounts.example.com/o/oauth2/auth".into(),
        opened: true,
    };
    let (account, result) = ("work".to_string(), Ok(begun));
    let begun = CalendarEvent::Begun { account, result };
    screen.update(Msg::Task(TaskResult::Calendar(begun)));
    assert!(screen.sign_in.is_some(), "no sign-in box");
}

/// A sign-in box open when the note's read answers: no editor opens under it, and the read is
/// dropped.
#[tokio::test]
async fn a_note_read_answering_under_a_sign_in_box_opens_no_editor() {
    let mut flow = budget_chosen().await;
    let note_read = held(&mut flow, KeyCode::Char('a')).await;
    sign_in_opened(&mut flow.screen);

    let effects = deliver(&mut flow.screen, note_read);

    assert_eq!(editor_path(&effects), None);
    assert!(matches!(flow.screen.note_flow.stage, NoteStage::Idle));
    assert!(flow.screen.sign_in.is_some());
}

/// While a new range is read the chosen event is not shown, so `a` does nothing, as `e` and
/// `x` do: no read, no editor, the notice as it was, and the flow idle.
#[tokio::test]
async fn while_a_new_range_hides_the_chosen_event_a_does_nothing() {
    let mut flow = flow_with(Setup::october()).await;
    flow.press(KeyCode::Char('J')).await;
    flow.fake.hold_reads();
    flow.press(KeyCode::Char('w')).await;
    assert_eq!(flow.screen.choice.id, Some(STANDUP), "w keeps the choice");
    assert!(
        flow.screen.chosen_event().is_none(),
        "the day lists nothing"
    );
    let notice = flow.notice().map(str::to_string);

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('a'))));

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(flow.notice(), notice.as_deref());
    assert!(matches!(flow.screen.note_flow.stage, NoteStage::Idle));
}

/// The words that name the note are fixed when `a` reads: a new range read before the read
/// answers hides the event, and the save still names it by its title.
#[tokio::test]
async fn a_note_read_answering_while_a_new_range_is_read_names_the_event_by_its_title() {
    let mut flow = flow_with(Setup::october()).await;
    flow.press(KeyCode::Char('J')).await;
    flow.fake.hold_reads();
    held(&mut flow, KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('w')).await;
    assert!(
        flow.screen.chosen_event().is_none(),
        "the day lists nothing"
    );
    let id = *note_ids(&flow.fake).last().expect("the note read went out");
    flow.editor_writes("Ask about the rota.", 0);

    settled(&mut flow, Msg::Task(note_answer(id, Ok(None)))).await;

    let words = "added a note to \"Standup\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

/// `e` in `:errors` refused while the calendars are not read drops the note read too, so its
/// answer opens no editor after the user asked for the change.
#[tokio::test]
async fn a_refused_e_in_errors_drops_the_note_read() {
    let mut flow = flow_with(Setup {
        answers: Answers::Failed(STORE_BUSY),
        ..Setup::october()
    })
    .await;
    let note_read = held(&mut flow, KeyCode::Char('a')).await;
    assert_eq!(note_ids(&flow.fake).len(), 1, "the read went out");
    errors_offering_the_failed_change(&mut flow).await;
    flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));
    assert_eq!(flow.notice(), Some(UNREAD));

    let effects = deliver(&mut flow.screen, note_read);

    assert_eq!(editor_path(&effects), None);
}

/// In Agenda, `j` from one day's row of a three-day event to the next day's row of the same
/// event changes the cursor day, and so drops the note read.
#[tokio::test]
async fn an_agenda_move_to_the_same_events_next_day_drops_the_note_read() {
    let event = all_day(7, "2025-10-09", "2025-10-12", "Offsite");
    let mut flow = flow_with(Setup::on(FRIDAY, vec![event])).await;
    flow.press(KeyCode::Char('A')).await;
    flow.press(KeyCode::Char('J')).await;
    assert_eq!(flow.screen.choice.id, Some(7));
    let day = flow.screen.cursor();
    let note_read = held(&mut flow, KeyCode::Char('a')).await;
    assert_eq!(flow.notice(), Some(READING));
    flow.press(KeyCode::Char('j')).await;
    assert_ne!(flow.screen.cursor(), day, "the cursor day moved");
    assert_eq!(flow.screen.choice.id, Some(7), "the same event");

    let effects = deliver(&mut flow.screen, note_read);

    assert_eq!(editor_path(&effects), None);
    assert_eq!(flow.notice(), None);
}

#[tokio::test]
async fn a_new_choice_or_another_day_drops_the_note_read() {
    for moved in ['J', 'l'] {
        let mut flow = flow_with(Setup::october()).await;
        let note_read = held(&mut flow, KeyCode::Char('a')).await;
        assert_eq!(flow.notice(), Some(READING));
        flow.press(KeyCode::Char(moved)).await;

        let effects = deliver(&mut flow.screen, note_read);

        assert_eq!(editor_path(&effects), None, "after {moved}");
        assert_eq!(flow.notice(), None, "after {moved}");
    }
}

#[tokio::test]
async fn an_answer_after_an_events_reply_cleared_the_choice_opens_no_editor() {
    let mut flow = budget_chosen().await;
    let note_read = held(&mut flow, KeyCode::Char('a')).await;
    assert_eq!(note_ids(&flow.fake).len(), 1, "the read went out");
    flow.fake.set_events(Vec::new(), false);
    pass(&mut flow.screen, 2).await;
    assert_eq!(flow.screen.choice.id, None, "the reply cleared the choice");

    let effects = deliver(&mut flow.screen, note_read);

    assert_eq!(editor_path(&effects), None);
}

#[tokio::test]
async fn an_answer_under_an_open_box_is_dropped_without_a_notice() {
    for failed in [false, true] {
        let mut flow = flow_with(Setup::october()).await;
        if failed {
            flow.fake.fail_note(STORE_BUSY);
        }
        let note_read = held(&mut flow, KeyCode::Char('a')).await;
        assert_eq!(flow.notice(), Some(READING));
        flow.press(KeyCode::Char(':')).await;

        let effects = deliver(&mut flow.screen, note_read);

        assert!(effects.is_empty(), "failed {failed}: {effects:?}");
        assert!(matches!(flow.screen.modal, Some(Modal::Palette(_))));
        assert_eq!(flow.notice(), None, "failed {failed}");
    }
}

#[tokio::test]
async fn a_second_a_drops_the_first_reads_answer() {
    let mut flow = flow_with(Setup::october()).await;
    let first = held(&mut flow, KeyCode::Char('a')).await;
    let second = held(&mut flow, KeyCode::Char('a')).await;

    let effects = deliver(&mut flow.screen, first);
    assert_eq!(editor_path(&effects), None);
    let effects = deliver(&mut flow.screen, second);

    assert!(editor_path(&effects).is_some(), "{effects:?}");
}

/// Wednesday's details read and `a`'s read are out together; each answer lands in its own place
/// whichever comes first.
#[tokio::test]
async fn the_details_read_and_as_read_each_take_their_own_answer_in_either_order() {
    for details_first in [true, false] {
        let mut flow = flow_with(noted()).await;
        rows(&flow.screen, 150, 40);
        held(&mut flow, KeyCode::Char('h')).await;
        held(&mut flow, KeyCode::Char('h')).await;
        held(&mut flow, KeyCode::Char('a')).await;
        held(&mut flow, KeyCode::Enter).await;
        let [details, fresh] = note_ids(&flow.fake)[..] else {
            panic!("two note reads: {:?}", note_ids(&flow.fake));
        };
        let details = note_answer(details, Ok(Some(note_body("Shown text.", None, None))));
        let fresh = note_answer(fresh, Ok(Some(note_body("Fresh text.", None, None))));
        let order = if details_first {
            [details, fresh]
        } else {
            [fresh, details]
        };

        let effects = deliver(&mut flow.screen, order.into());

        let path = editor_path(&effects).expect("the editor opens");
        assert_eq!(fs::read_to_string(&path).unwrap(), "Fresh text.\n");
        let shown = block(&flow.screen, 3);
        assert_eq!(
            shown,
            ["Your note for Wed 8 Oct (a edits):", "Shown text.", ""],
            "details first: {details_first}"
        );
    }
}

#[tokio::test]
async fn each_editor_exit_goes_to_the_flow_that_opened_the_editor() {
    let mut flow = flow_with(Setup::october()).await;
    let answer = held(&mut flow, KeyCode::Char('a')).await;
    let path = editor_path(&deliver(&mut flow.screen, answer)).expect("the editor opens");

    let exit = TaskResult::EditorDone(Err("no editor named vi\u{1b}[2J".into()));
    let effects = flow.screen.update(Msg::Task(exit));

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(flow.notice(), Some("no editor named vi\\u{1b}[2J"));
    assert!(flow.screen.modal.is_none());
    assert!(matches!(flow.screen.editing.stage, Stage::Idle));
    assert!(path.exists(), "the note's file is left alone");

    flow.editor_writes("Title: Lunch\n", 3);
    flow.press(KeyCode::Char('n')).await;
    assert!(matches!(flow.screen.modal, Some(Modal::Confirm(_))));
    assert!(
        flow.shown().contains("Keep what you wrote?"),
        "{}",
        flow.shown()
    );
}

#[tokio::test]
async fn an_editor_exit_no_flow_waits_on_is_dropped() {
    let mut flow = flow_with(Setup::october()).await;

    for exit in [Ok(0), Ok(3), Err("no editor".to_string())] {
        let effects = flow.screen.update(Msg::Task(TaskResult::EditorDone(exit)));

        assert!(effects.is_empty(), "{effects:?}");
    }
    assert_eq!(flow.notice(), None);
    assert!(flow.screen.modal.is_none());
}
