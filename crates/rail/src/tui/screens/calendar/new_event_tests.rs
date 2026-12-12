//! `n` over the calendar: the calendars that take new events, the picker when there are
//! several, the editor on the template, each way out of the editor, the review box's keys,
//! `calendar.create` with grace and its answers, and `z` after it. The event file is deleted at
//! every end, and the flow's `Debug` names its stage alone.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crossterm::event::KeyCode;
use jiff::civil::{date, time};
use rail_core::ops::{CalendarCreateRequest, CalendarInfo, OpError, RowToken};
use rail_core::paths::Paths;

use super::CalendarScreen;
use super::fixtures::{Setup, WIDE, calendar, rows};
use crate::tui::app::{Effect, Msg};
use crate::tui::data::FakeCalendar;
use crate::tui::event_file::disk::EVENT_FILE_MAX_AGE;
use crate::tui::event_file::template::{NEW_EVENT_MINUTES, template};
use crate::tui::modals::{Modal, PickerKind};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::{Editor, calendar_ctx, key, settle_capturing, work_and_home};

pub(super) const NO_CALENDAR: &str = "No calendar here takes new events: turn the calendar on for an \
    account with a calendar you can write to.";
const NOTHING_WRITTEN: &str = "Nothing written, so no event was added.";
pub(super) const HINT: &str = "y save   e edit   Esc discard";
pub(super) const ERROR_HINT: &str = "e edit   Esc discard";
/// A new event as a user saves it: a title, the template's times, a guest and a description.
pub(super) const TYPED: &str = "Title: Budget sync\nStart: 2025-10-10 13:00\nEnd: 2025-10-10 13:30\n\
    Where:\nGuests: sam@example.com\nOptional:\nRepeat: no\n\nAgenda to follow.\n";
/// The rows `TYPED` gives on work's calendar.
const ROWS: [&str; 6] = [
    "Calendar: work calendar (work)",
    "Title: Budget sync",
    "Start: 2025-10-10 13:00",
    "End: 2025-10-10 13:30",
    "Guests: sam@example.com",
    "Description: 1 line",
];
/// What `client_token` makes.
const TOKEN_CHARS: usize = 24;

/// Each file the editor was opened on, with the text it held then.
pub(super) type Seen = Arc<Mutex<Vec<(PathBuf, String)>>>;
/// The new events the fake link was asked to add.
pub(super) type Requests = Vec<CalendarCreateRequest>;

pub(super) struct Flow {
    pub(super) _tmp: tempfile::TempDir,
    pub(super) screen: CalendarScreen,
    pub(super) fake: Arc<FakeCalendar>,
    pub(super) editor: Editor,
    /// Where the event files go.
    pub(super) dir: PathBuf,
}

/// The screen shown over October with `calendars` listed, its files under a new directory.
pub(super) async fn flow(calendars: Vec<CalendarInfo>) -> Flow {
    flow_with(Setup {
        calendars,
        ..Setup::october()
    })
    .await
}

/// The screen `setup` shows, its files under a new directory.
pub(super) async fn flow_with(setup: Setup) -> Flow {
    let tmp = tempfile::tempdir().unwrap();
    let (mut screen, fake) = setup.shown_with_fake().await;
    screen.ctx.paths = Paths::all_in(tmp.path());
    let dir = screen.ctx.paths.events_dir();
    Flow {
        _tmp: tmp,
        screen,
        fake,
        editor: Editor::default(),
        dir,
    }
}

/// Work's calendar, which takes new events and makes meetings as `can_meet` says.
pub(super) fn work(can_meet: Option<bool>) -> CalendarInfo {
    CalendarInfo {
        can_meet,
        ..calendar(1, "work", None, WIDE)
    }
}

/// What `n` writes on today, Friday 10 October 2025, at the test clock's 12:40 UTC.
fn blank() -> String {
    template(
        date(2025, 10, 10),
        time(13, 0, 0, 0),
        NEW_EVENT_MINUTES,
        None,
    )
}

/// The file `n` writes for calendar `id`.
pub(super) fn file_of(flow: &Flow, id: i64) -> PathBuf {
    flow.dir
        .join(format!("new-{id}-{}.txt", std::process::id()))
}

impl Flow {
    /// A key, and every effect it gives run, the editor answered by `self.editor`.
    pub(super) async fn press(&mut self, code: KeyCode) {
        let effects = self.screen.update(Msg::Key(key(code)));
        settle_capturing(&mut self.screen, effects, &Arc::default(), &self.editor).await;
    }

    /// From now on the editor notes the file and its text, writes `text` over it and exits
    /// with `code`.
    pub(super) fn editor_writes(&self, text: impl Into<String>, code: i32) -> Seen {
        let seen = Seen::default();
        let (log, text) = (seen.clone(), text.into());
        self.editor.set(move |path| {
            let before = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            log.lock().unwrap().push((path.to_path_buf(), before));
            std::fs::write(path, &text).map_err(|e| e.to_string())?;
            Ok(code)
        });
        seen
    }

    /// The event files on disk.
    pub(super) fn files(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub(super) fn shown(&self) -> String {
        rows(&self.screen, 90, 24).join("\n")
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.screen.status.notice()
    }
}

#[tokio::test]
async fn with_no_calendar_taking_events_n_says_so_and_writes_no_file() {
    let read_only = CalendarInfo {
        can_write: false,
        ..work(None)
    };
    let no_account = calendar(2, "gone", None, WIDE);
    let mut flow = flow(vec![read_only, no_account]).await;
    let seen = flow.editor_writes(TYPED, 0);

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(NO_CALENDAR));
    assert!(seen.lock().unwrap().is_empty(), "no editor");
    assert!(flow.screen.modal.is_none());
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn with_one_calendar_taking_events_n_opens_the_editor_on_the_template_at_once() {
    let read_only = CalendarInfo {
        can_write: false,
        ..calendar(2, "home", None, WIDE)
    };
    let mut flow = flow(vec![read_only, work(None)]).await;

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('n'))));

    let [Effect::RunEditor { command, path }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!(command, &["fake".to_string()]);
    assert_eq!(path, &file_of(&flow, 1));
    assert_eq!(std::fs::read_to_string(path).unwrap(), blank());
    assert!(flow.screen.modal.is_none(), "no picker");
}

#[tokio::test]
async fn on_another_day_the_new_event_starts_at_nine() {
    let mut flow = flow(vec![work(None)]).await;
    let seen = flow.editor_writes(TYPED, 0);

    flow.press(KeyCode::Char('l')).await;
    flow.press(KeyCode::Char('n')).await;

    let opened = seen.lock().unwrap().clone();
    let expected = template(
        date(2025, 10, 11),
        time(9, 0, 0, 0),
        NEW_EVENT_MINUTES,
        None,
    );
    assert_eq!(opened, [(file_of(&flow, 1), expected)]);
}

#[tokio::test]
async fn with_two_n_asks_which_and_the_choice_opens_the_editor_on_its_own_file() {
    let mut flow = flow(vec![work(None), calendar(2, "home", None, WIDE)]).await;
    let seen = flow.editor_writes(TYPED, 0);

    flow.press(KeyCode::Char('n')).await;

    assert!(
        matches!(&flow.screen.modal, Some(Modal::Picker(p)) if p.kind() == PickerKind::Calendar)
    );
    let shown = flow.shown();
    for words in [
        "Add to",
        "work calendar · work",
        "home calendar · home",
        "Enter adds to it · Esc cancels · ↑↓ move",
    ] {
        assert!(shown.contains(words), "{words}: {shown}");
    }
    assert!(flow.files().is_empty(), "no file before the choice");
    flow.press(KeyCode::Down).await;
    flow.press(KeyCode::Enter).await;
    let opened = seen.lock().unwrap().clone();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0].0, file_of(&flow, 2));
    let shown = flow.shown();
    assert!(shown.contains("Calendar: home calendar (home)"), "{shown}");
}

#[tokio::test]
async fn the_picker_filtered_to_nothing_says_so_and_esc_writes_no_file() {
    let mut flow = flow(vec![work(None), calendar(2, "home", None, WIDE)]).await;
    let seen = flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;

    for c in "zzz".chars() {
        flow.press(KeyCode::Char(c)).await;
    }
    let shown = flow.shown();
    assert!(shown.contains("No calendar matches."), "{shown}");
    flow.press(KeyCode::Esc).await;

    assert!(flow.screen.modal.is_none());
    assert!(seen.lock().unwrap().is_empty(), "no editor");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn n_first_removes_the_event_files_older_than_a_day() {
    let mut flow = flow(vec![work(None)]).await;
    std::fs::create_dir_all(&flow.dir).unwrap();
    let left = flow.dir.join("new-7-1.txt");
    let file = std::fs::File::create(&left).unwrap();
    let long_ago = SystemTime::now() - EVENT_FILE_MAX_AGE * 2;
    file.set_modified(long_ago).unwrap();

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('n'))));

    assert!(matches!(effects.as_slice(), [Effect::RunEditor { .. }]));
    assert_eq!(flow.files(), [file_of(&flow, 1)]);
}

#[tokio::test]
async fn a_file_that_cannot_be_written_says_so_and_opens_no_editor() {
    let mut flow = flow(vec![work(None)]).await;
    std::fs::write(&flow.screen.ctx.paths.cache_dir, "not a directory").unwrap();

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('n'))));

    assert!(effects.is_empty(), "{effects:?}");
    let notice = flow.notice().unwrap_or_default();
    assert!(
        notice.starts_with("Could not write the event file: "),
        "{notice}"
    );
    assert!(flow.screen.status.notice_is_error());
}

#[tokio::test]
async fn an_untouched_file_adds_nothing_sends_nothing_and_leaves_no_file() {
    for saved in [blank(), blank().replace('\n', "\r\n") + "\n\n"] {
        let mut flow = flow(vec![work(None)]).await;
        flow.editor_writes(saved, 0);

        flow.press(KeyCode::Char('n')).await;

        assert_eq!(flow.notice(), Some(NOTHING_WRITTEN));
        assert_eq!(flow.fake.create_requests(), Requests::new());
        assert_eq!(flow.files(), Vec::<PathBuf>::new());
        assert!(!flow.shown().contains(HINT));
    }
}

#[tokio::test]
async fn a_non_zero_exit_asks_to_keep_the_text_and_yes_reviews_it() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 1);

    flow.press(KeyCode::Char('n')).await;

    let Some(Modal::Confirm(confirm)) = &flow.screen.modal else {
        panic!("no question");
    };
    let lines = [
        "The editor exited with status 1.",
        "Yes reviews the text; no discards it.",
    ];
    assert_eq!(confirm.lines(), lines);
    assert!(flow.shown().contains("Keep what you wrote?"));
    flow.press(KeyCode::Char('y')).await;
    assert!(flow.screen.modal.is_none());
    let shown = flow.shown();
    for row in ROWS.into_iter().chain([HINT]) {
        assert!(shown.contains(row), "{row}: {shown}");
    }
    assert_eq!(
        flow.files().len(),
        1,
        "the file stays while the box is open"
    );
}

#[tokio::test]
async fn no_to_keeping_the_text_discards_it_and_leaves_no_file() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 1);
    flow.press(KeyCode::Char('n')).await;
    assert!(matches!(flow.screen.modal, Some(Modal::Confirm(_))));
    assert!(flow.shown().contains("Keep what you wrote?"));
    assert_eq!(flow.files().len(), 1);

    flow.press(KeyCode::Char('n')).await;

    assert!(flow.screen.modal.is_none());
    assert!(!flow.shown().contains(HINT), "no box");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.create_requests(), Requests::new());
}

#[tokio::test]
async fn an_editor_that_could_not_run_says_why_and_leaves_no_file() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor
        .set(|_| Err("no editor named vi\u{1b}[2J".into()));

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some("no editor named vi\\u{1b}[2J"));
    assert!(flow.screen.status.notice_is_error());
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(!flow.shown().contains(HINT), "no box");
}

#[tokio::test]
async fn a_file_the_editor_removed_cannot_be_read_back_and_says_so() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor.set(|path| {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
        Ok(0)
    });

    flow.press(KeyCode::Char('n')).await;

    let notice = flow.notice().unwrap_or_default().to_string();
    assert!(
        notice.starts_with("Could not read the event file back: "),
        "{notice}"
    );
    assert!(
        !notice.contains("new-1-"),
        "the path is never shown: {notice}"
    );
    assert!(flow.screen.status.notice_is_error());
    assert!(!flow.shown().contains(HINT), "no box");
}

#[tokio::test]
async fn a_file_error_shows_alone_and_e_reopens_the_same_file_with_the_typed_text() {
    let mut flow = flow(vec![work(None)]).await;
    let bad = "Title: Budget sync\nZone: UTC\n";
    let first = flow.editor_writes(bad, 0);
    flow.press(KeyCode::Char('n')).await;
    let shown = flow.shown();
    assert!(shown.contains("Line 2: unknown header \"Zone\""), "{shown}");
    assert!(shown.contains(ERROR_HINT), "{shown}");
    assert!(!shown.contains("Calendar: work"), "{shown}");

    let again = flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('e')).await;

    let path = first.lock().unwrap()[0].0.clone();
    assert_eq!(again.lock().unwrap().clone(), [(path, bad.to_string())]);
    let shown = flow.shown();
    for row in ROWS.into_iter().chain([HINT]) {
        assert!(shown.contains(row), "{row}: {shown}");
    }
}

#[tokio::test]
async fn a_meeting_the_calendar_cannot_make_gets_the_providers_words_and_y_does_nothing() {
    let mut flow = flow(vec![work(Some(false))]).await;
    flow.editor_writes(TYPED.replace("Repeat: no", "Meeting: meet\nRepeat: no"), 0);
    flow.press(KeyCode::Char('n')).await;

    let shown = flow.shown();
    let refusal = "Google Calendar does not offer Meet on work calendar (work).";
    assert!(shown.contains(refusal), "{shown}");
    assert!(shown.contains("Meeting: Google Meet"), "{shown}");
    assert!(shown.contains(ERROR_HINT), "{shown}");
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.fake.create_requests(), Requests::new());
}

#[tokio::test]
async fn a_calendar_that_makes_meetings_offers_one_and_takes_it() {
    let mut flow = flow(vec![work(Some(true))]).await;
    let seen = flow.editor_writes(TYPED.replace("Repeat: no", "Meeting: meet\nRepeat: no"), 0);
    flow.press(KeyCode::Char('n')).await;

    assert!(seen.lock().unwrap()[0].1.contains("\nMeeting: no\n"));
    let shown = flow.shown();
    assert!(shown.contains("Meeting: Google Meet"), "{shown}");
    assert!(shown.contains(HINT), "{shown}");
}

#[tokio::test]
async fn y_queues_calendar_create_with_grace_removes_the_file_and_says_added() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    assert!(
        flow.shown()
            .contains("Saving emails an invitation to 1 guest.")
    );

    flow.press(KeyCode::Char('y')).await;

    let requests = flow.fake.create_requests();
    let [request] = requests.as_slice() else {
        panic!("{requests:?}");
    };
    assert_eq!(request.calendar, 1);
    assert_eq!(request.zone, "UTC");
    assert_eq!(request.text, TYPED);
    assert_eq!(request.replaces, None);
    assert!(request.grace);
    assert_eq!(request.client_token.len(), TOKEN_CHARS);
    assert_eq!(request.draft.title, "Budget sync");
    assert_eq!(request.draft.description, "Agenda to follow.");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(!flow.shown().contains(HINT), "the box closed");
    assert_eq!(flow.notice(), Some("added \"Budget sync\" · z undoes"));
}

#[tokio::test]
async fn the_added_notice_escapes_the_title() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED.replace("Budget sync", "Budget\u{202e} sync"), 0);
    flow.press(KeyCode::Char('n')).await;

    flow.press(KeyCode::Char('y')).await;

    assert_eq!(
        flow.notice(),
        Some("added \"Budget\\u{202e} sync\" · z undoes")
    );
}

#[tokio::test]
async fn z_after_the_save_takes_the_new_event_back() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    flow.press(KeyCode::Char('y')).await;
    let client_token = flow.fake.create_requests()[0].client_token.clone();

    flow.press(KeyCode::Char('z')).await;

    let row = RowToken {
        row: 1,
        client_token,
    };
    assert_eq!(flow.fake.undo_requests(), [vec![row]]);
    assert_eq!(flow.notice(), Some("undone"));
}

#[tokio::test]
async fn a_refused_save_keeps_the_box_and_the_file_and_e_still_opens_the_text() {
    let mut flow = flow(vec![work(None)]).await;
    let error = OpError::internal("the queue is full");
    flow.fake.create_answer(Err(error.clone()));
    let seen = flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;

    flow.press(KeyCode::Char('y')).await;

    let shown = flow.shown();
    let why = format!("Could not save: {}", error_line(&error));
    assert!(shown.contains(&why), "{why}: {shown}");
    assert!(shown.contains(ERROR_HINT), "{shown}");
    assert_eq!(flow.files().len(), 1);
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(flow.fake.create_requests().len(), 1, "y does nothing now");
    flow.press(KeyCode::Char('e')).await;
    let opened = seen.lock().unwrap().clone();
    assert_eq!(opened.len(), 2, "{opened:?}");
    assert_eq!(opened[1].1, TYPED);
}

#[tokio::test]
async fn esc_then_n_keeps_the_box_and_esc_then_y_discards_it_and_its_file() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;
    assert!(flow.screen.claims_key(key(KeyCode::Char('q'))));

    flow.press(KeyCode::Esc).await;
    assert!(
        flow.shown()
            .contains("Discard this new event? y discards, n keeps")
    );
    flow.press(KeyCode::Char('n')).await;
    assert!(flow.shown().contains(HINT));
    assert_eq!(flow.files().len(), 1);
    flow.press(KeyCode::Char('q')).await;
    flow.press(KeyCode::Char('y')).await;

    assert!(!flow.shown().contains(HINT), "the box closed");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert_eq!(flow.notice(), None);
    assert_eq!(flow.fake.create_requests(), Requests::new());
    assert!(!flow.screen.claims_key(key(KeyCode::Char('q'))));
}

#[tokio::test]
async fn while_saving_the_box_says_so_and_every_key_waits() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));

    assert!(flow.shown().contains("Saving…"));
    for code in [KeyCode::Esc, KeyCode::Char('e'), KeyCode::Char('y')] {
        let more = flow.screen.update(Msg::Key(key(code)));
        assert!(more.is_empty(), "{code:?}: {more:?}");
    }
    assert!(flow.screen.claims_key(key(KeyCode::Char('q'))));
    settle_capturing(&mut flow.screen, effects, &Arc::default(), &flow.editor).await;
    assert_eq!(flow.fake.create_requests().len(), 1);
    assert_eq!(flow.notice(), Some("added \"Budget sync\" · z undoes"));
}

#[tokio::test]
async fn the_flow_shows_in_debug_by_its_stage_alone() {
    let mut flow = flow(vec![work(None)]).await;
    flow.editor_writes(TYPED, 0);
    flow.press(KeyCode::Char('n')).await;

    let debug = format!("{:?}", flow.screen.editing);

    assert!(debug.contains("Review"), "{debug}");
    let dir = flow.dir.display().to_string();
    for secret in ["Budget", "sam@", "Agenda", "new-1-", dir.as_str()] {
        assert!(!debug.contains(secret), "{secret}: {debug}");
    }
}

/// A guard, so it passed before the flow was built: before a calendar has synced there is no
/// grid, and `n` says nothing, opens nothing and writes nothing.
#[tokio::test]
async fn n_waits_for_the_grid() {
    let fake = Arc::new(FakeCalendar::default());
    let mut screen = CalendarScreen::new(calendar_ctx(fake), work_and_home());
    screen.start();

    let effects = screen.update(Msg::Key(key(KeyCode::Char('n'))));

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(screen.status.notice(), None);
    assert!(screen.modal.is_none());
}
