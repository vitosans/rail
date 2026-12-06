use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::ready;

use rail_core::calendar::model::{EventStatus, Response};
use rail_core::daemon::MAX_FRAME_BYTES;
use rail_core::ops::{
    CalendarInfo, EventDetail, EventSummary, EventWhen, NO_SERIES, RowToken, Untrusted, WriteKind,
    WriteMark, WriteState, edit_refusal,
};
use serde_json::{Value, json};

use super::*;

#[path = "write_review_tests.rs"]
mod review_tests;

pub(crate) const ZONE: &str = "America/Los_Angeles";
/// A new event's file with a title and a time, as `new --file -` reads it.
pub(crate) const LUNCH: &str = "Title: Lunch\nStart: 2030-01-07 12:00\nEnd: 2030-01-07 12:30\n";

/// A daemon that answers each operation from a script, in order, and keeps every request.
#[derive(Default)]
pub(crate) struct Scripted {
    answers: RefCell<VecDeque<(&'static str, Result<Value, OpError>)>>,
    asked: RefCell<Vec<(&'static str, Value)>>,
    /// The flag a session over it raises while a save is sent, and its value at each call.
    pub(crate) sending: AtomicBool,
    pub(crate) raised: RefCell<Vec<bool>>,
}

impl Scripted {
    /// `name` answered with `answer`.
    pub(crate) fn then(self, name: &'static str, answer: Value) -> Self {
        self.answers.borrow_mut().push_back((name, Ok(answer)));
        self
    }

    /// `name` refused with `error`.
    pub(crate) fn fails(self, name: &'static str, error: OpError) -> Self {
        self.answers.borrow_mut().push_back((name, Err(error)));
        self
    }

    /// The operations asked, in order.
    pub(crate) fn asked(&self) -> Vec<&'static str> {
        self.asked.borrow().iter().map(|(name, _)| *name).collect()
    }

    /// The request the first `name` sent.
    pub(crate) fn request(&self, name: &str) -> Value {
        let asked = self.asked.borrow();
        let found = asked.iter().find(|(asked, _)| *asked == name);
        found.map(|(_, request)| request.clone()).expect(name)
    }
}

impl Daemon for Scripted {
    fn call<O: Operation>(
        &self,
        request: &O::Request,
    ) -> impl Future<Output = Result<O::Response, OpError>> {
        let sent = serde_json::to_value(request).unwrap();
        self.asked.borrow_mut().push((O::NAME, sent));
        let up = self.sending.load(Ordering::SeqCst);
        self.raised.borrow_mut().push(up);
        let next = self.answers.borrow_mut().pop_front();
        let (name, answer) = next.unwrap_or_else(|| panic!("nothing scripted for {}", O::NAME));
        assert_eq!(name, O::NAME, "asked out of order");
        ready(answer.map(|value| serde_json::from_value(value).unwrap()))
    }
}

/// What a flow printed on standard output and error, and how it ended.
pub(crate) struct Ran {
    pub(crate) out: String,
    pub(crate) err: String,
    pub(crate) result: color_eyre::Result<()>,
    /// The event files left in the folder, none at every end; `None` when no file was ever
    /// written, as the folder is made with the first.
    pub(crate) left: Option<usize>,
}

impl Ran {
    /// The error it ended with, as `main` prints it.
    pub(crate) fn error(&self) -> String {
        let error = self.result.as_ref().expect_err("the flow succeeded");
        error.to_string()
    }
}

/// `flow` on a session over `daemon` for the work account (Gmail), with `input` as standard
/// input, `editor` as the editor and a new folder for event files.
pub(crate) async fn ran(
    daemon: &Scripted,
    input: &str,
    editor: &mut dyn FnMut(&Path) -> Result<i32, String>,
    flow: impl AsyncFnOnce(&mut Session<'_, Scripted>) -> color_eyre::Result<()>,
) -> Ran {
    let dir = tempfile::tempdir().unwrap();
    let (mut input, mut out, mut err) = (input.as_bytes(), Vec::new(), Vec::new());
    let mut session = Session {
        daemon,
        zone: TimeZone::get(ZONE).unwrap(),
        zone_name: ZONE.to_string(),
        kinds: vec![("work".to_string(), AccountKind::Gmail)],
        events: dir.path().join("events"),
        term: Terminal {
            input: &mut input,
            out: &mut out,
            err: &mut err,
            editor,
            sent: &daemon.sending,
        },
    };
    let result = flow(&mut session).await;
    drop(session);
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    let left = (std::fs::read_dir(dir.path().join("events")).ok()).map(Iterator::count);
    Ran {
        out: text(out),
        err: text(err),
        result,
        left,
    }
}

/// An editor a flow must not open.
pub(crate) fn no_editor(_: &Path) -> Result<i32, String> {
    panic!("the editor was opened")
}

/// Calendar `id` of the work account, called `name`.
pub(crate) fn calendar(id: i64, name: &str, can_write: bool) -> CalendarInfo {
    CalendarInfo {
        id,
        account: "work".to_string(),
        address: "me@example.com".to_string(),
        name: Untrusted::new(name.to_string()),
        color: None,
        is_primary: id == 1,
        can_write,
        can_meet: Some(false),
        selected: true,
        window_start: None,
        window_end: None,
        synced_at: None,
    }
}

/// `calendar.list`'s answer.
pub(crate) fn listed(calendars: Vec<CalendarInfo>) -> Value {
    json!({ "calendars": serde_json::to_value(calendars).unwrap() })
}

/// A write's answer: row `row`.
pub(crate) fn queued(row: i64) -> Value {
    json!({ "row": { "row": row, "client_token": format!("t{row}") } })
}

pub(crate) fn refusal(message: &str) -> OpError {
    OpError::invalid_input(message)
}

/// An editor that writes `text` over its file and exits with `code`.
pub(crate) fn writes(text: &'static str, code: i32) -> impl FnMut(&Path) -> Result<i32, String> {
    move |path| {
        std::fs::write(path, text).unwrap();
        Ok(code)
    }
}

/// An editor that changes `from` to `to` in its file and exits 0.
pub(crate) fn changes(
    from: &'static str,
    to: &'static str,
) -> impl FnMut(&Path) -> Result<i32, String> {
    move |path| {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains(from), "{text}");
        std::fs::write(path, text.replace(from, to)).unwrap();
        Ok(0)
    }
}

/// An editor that leaves its file as it was.
pub(crate) fn leaves_it() -> impl FnMut(&Path) -> Result<i32, String> {
    |_| Ok(0)
}

/// Event 12 of calendar 2, "Retro" in Room 4 on Monday 2030-01-07 from 12:00 to 12:30 in
/// `ZONE`, which the account organizes, at version "1".
pub(crate) fn retro(recurring: bool) -> EventDetail {
    let event = EventSummary {
        id: 12,
        calendar_id: 2,
        summary: Untrusted::new("Retro".to_string()),
        location: Some(Untrusted::new("Room 4".to_string())),
        when: EventWhen::Timed {
            starts_at: 1_894_046_400,
            ends_at: 1_894_048_200,
            time_zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::Organizer,
        organizer: None,
        join_url: None,
        recurring,
        write: None,
    };
    let (body, body_cut, attendees, attendees_left_out) = (None, false, Vec::new(), 0);
    let etag = Some("\"1\"".to_string());
    EventDetail {
        event,
        body,
        body_cut,
        attendees,
        attendees_left_out,
        etag,
    }
}

/// `retro(false)` marked with row 9, a `kind` change in `state`.
pub(crate) fn marked(kind: WriteKind, state: WriteState) -> EventDetail {
    let mut detail = retro(false);
    let row = RowToken {
        row: 9,
        client_token: "t9".to_string(),
    };
    detail.event.write = Some(WriteMark { row, kind, state });
    detail
}

/// `calendar.event`'s answer.
pub(crate) fn shown(detail: &EventDetail) -> Value {
    serde_json::to_value(detail).unwrap()
}

/// The queue sentence after row 16.
pub(crate) const QUEUED_16: &str = "Queued as r16: rail calendar queue shows it, rail calendar undo r16 takes it back while it \
     waits.";

/// The review of `LUNCH` on Team, then the question.
const LUNCH_REVIEW: &str = "Calendar: Team (work)\nTitle: Lunch\nStart: 2030-01-07 12:00\nEnd: \
    2030-01-07 12:30\nSave? [y/N] ";

/// `new` in the editor on the work account's one writable calendar, Team (2).
async fn new_in_editor(
    daemon: &Scripted,
    input: &str,
    editor: &mut dyn FnMut(&Path) -> Result<i32, String>,
) -> Ran {
    ran(daemon, input, editor, async |s| {
        s.new_event(None, None).await
    })
    .await
}

fn team() -> Scripted {
    Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)]))
}

#[tokio::test]
async fn new_in_the_editor_shows_the_review_and_a_yes_adds_the_event() {
    let daemon = team().then("calendar.create", queued(16));
    let mut opened = String::new();
    let mut editor = |path: &Path| {
        opened = std::fs::read_to_string(path).unwrap();
        writes(LUNCH, 0)(path)
    };

    let ran = new_in_editor(&daemon, "y\n", &mut editor).await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert!(opened.starts_with("Title:\nStart: "), "{opened}");
    let added = format!("Added \"Lunch\" to Team (work). {QUEUED_16}\n");
    assert_eq!(ran.out, format!("{LUNCH_REVIEW}{added}"));
    assert_eq!((ran.err.as_str(), ran.left), ("", Some(0)));
    let sent = daemon.request("calendar.create");
    assert_eq!(
        (sent["text"].as_str(), sent["grace"].as_bool()),
        (Some(LUNCH), Some(false))
    );
    assert_eq!(sent["replaces"], Value::Null);
}

#[tokio::test]
async fn new_left_as_written_adds_nothing_and_says_so_on_standard_error() {
    let daemon = team();

    let ran = new_in_editor(&daemon, "", &mut leaves_it()).await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert_eq!(ran.out, "");
    assert_eq!(ran.err, "Nothing written, so no event was added.\n");
    assert_eq!((daemon.asked(), ran.left), (vec!["calendar.list"], Some(0)));
}

#[tokio::test]
async fn an_editor_that_fails_asks_to_keep_the_text_and_no_saves_nothing() {
    let (kept, dropped) = (team().then("calendar.create", queued(16)), team());

    let yes = new_in_editor(&kept, "y\ny\n", &mut writes(LUNCH, 3)).await;
    let no = new_in_editor(&dropped, "n\n", &mut writes(LUNCH, 3)).await;

    let keep = "The editor exited with status 3.\nKeep what you wrote? [y/N] ";
    assert!(
        yes.out.starts_with(&format!("{keep}{LUNCH_REVIEW}")),
        "{}",
        yes.out
    );
    assert!(yes.result.is_ok(), "{:?}", yes.result);
    assert_eq!(
        (no.out.as_str(), no.error()),
        (keep, "nothing was saved".to_string())
    );
    assert_eq!((dropped.asked(), no.left), (vec!["calendar.list"], Some(0)));
}

#[tokio::test]
async fn an_editor_that_cannot_run_ends_with_why_and_leaves_no_file() {
    let daemon = team();
    let mut editor = |_: &Path| Err("cannot run \"vim\u{1b}\": not found".to_string());

    let ran = new_in_editor(&daemon, "", &mut editor).await;

    assert_eq!(ran.error(), "cannot run \"vim\\u{1b}\": not found");
    assert_eq!((ran.out.as_str(), ran.left), ("", Some(0)));
}

#[tokio::test]
async fn a_mistake_asks_to_edit_again_and_a_yes_opens_the_same_file() {
    let daemon = team().then("calendar.create", queued(16));
    let (mut texts, mut paths) = (vec![LUNCH, "Title: Lunch\nZone: x\n"], Vec::new());
    let mut editor = |path: &Path| {
        paths.push(path.to_path_buf());
        writes(texts.pop().unwrap(), 0)(path)
    };

    let ran = new_in_editor(&daemon, "y\ny\n", &mut editor).await;

    let again = "line 2: unknown header \"Zone\"\nEdit again? [y/N] ";
    assert!(
        ran.out.starts_with(&format!("{again}{LUNCH_REVIEW}")),
        "{}",
        ran.out
    );
    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert_eq!((paths.len(), paths[0] == paths[1]), (2, true));
}

#[tokio::test]
async fn a_refused_save_asks_to_edit_again_and_a_no_saves_nothing() {
    let words = "Team (work) cannot make a meeting.";
    let daemon = team().fails("calendar.create", refusal(words));

    let ran = new_in_editor(&daemon, "y\nn\n", &mut writes(LUNCH, 0)).await;

    let again = format!("{LUNCH_REVIEW}{words}\nEdit again? [y/N] ");
    assert_eq!(
        (ran.out.as_str(), ran.error()),
        (again.as_str(), "nothing was saved".into())
    );
    assert_eq!(ran.left, Some(0));
}

/// An editor that deletes its file leaves nothing to save or edit again: the flow ends.
#[tokio::test]
async fn a_file_gone_after_the_editor_ends_the_flow_with_nothing_saved() {
    let daemon = team();
    let mut opened = 0;
    let mut editor = |path: &Path| {
        opened += 1;
        if opened == 1 {
            std::fs::remove_file(path).unwrap();
        }
        Ok(0)
    };

    let ran = new_in_editor(&daemon, "y\n", &mut editor).await;

    let error = ran.error();
    let why = error.strip_prefix("could not read the event file back: ");
    assert!(
        why.is_some_and(|why| why.ends_with("; nothing was saved")),
        "{error}"
    );
    assert_eq!((opened, ran.out.as_str(), ran.left), (1, "", Some(0)));
}

/// A file saved longer than a request can carry is a mistake to fix, not one Rail sends.
#[tokio::test]
async fn a_file_saved_longer_than_a_request_can_carry_asks_to_edit_it_again() {
    let (daemon, long) = (team(), "a".repeat(MAX_FRAME_BYTES + 1));
    let mut editor = |path: &Path| {
        std::fs::write(path, &long).unwrap();
        Ok(0)
    };

    let ran = new_in_editor(&daemon, "n\n", &mut editor).await;

    let asked = "the event file is longer than 1024 KiB\nEdit again? [y/N] ";
    assert!(ran.out.ends_with(asked), "{}", ran.out);
    assert_eq!(ran.error(), "nothing was saved");
}

#[tokio::test]
async fn a_no_to_save_sends_nothing() {
    let daemon = team();

    let ran = new_in_editor(&daemon, "n\n", &mut writes(LUNCH, 0)).await;

    assert_eq!(
        (ran.out.as_str(), ran.error()),
        (LUNCH_REVIEW, "nothing was saved".to_string())
    );
    assert_eq!(daemon.asked(), ["calendar.list"]);
}

/// `edit 12` with `series`, over `daemon`.
async fn edit(
    daemon: &Scripted,
    series: bool,
    input: &str,
    editor: &mut dyn FnMut(&Path) -> Result<i32, String>,
) -> Ran {
    ran(daemon, input, editor, async |s| {
        s.edit_event(12, series).await
    })
    .await
}

#[tokio::test]
async fn edit_shows_each_change_with_its_old_value_and_a_yes_saves_it() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.update", queued(16));

    let ran = edit(
        &daemon,
        false,
        "y\n",
        &mut changes("Where: Room 4", "Where: Room 5"),
    )
    .await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    let review = "Retro\nMon 2030-01-07 12:00-12:30\n\nWhere: Room 5 (was Room 4)\nSave? [y/N] ";
    let saved = format!("Saved your changes to \"Retro\" (#12). {QUEUED_16}\n");
    assert_eq!(ran.out, format!("{review}{saved}"));
    let sent = daemon.request("calendar.update");
    assert_eq!(
        (sent["event"].as_i64(), sent["scope"].as_str()),
        (Some(12), Some("one"))
    );
    assert_eq!(
        (sent["base_etag"].as_str(), sent["grace"].as_bool()),
        (Some("\"1\""), Some(false))
    );
    assert_eq!(sent["changes"]["place"]["after"], "Room 5");
    assert_eq!((sent["zone"].as_str(), ran.left), (Some(ZONE), Some(0)));
}

#[tokio::test]
async fn edit_of_the_series_says_so_and_sends_no_version() {
    let mut series = retro(true);
    series.event.summary = Untrusted::new("Retro\u{202e}".to_string());
    let daemon = Scripted::default()
        .then("calendar.event", shown(&series))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.update", queued(16));
    let mut opened = String::new();
    let mut editor = |path: &Path| {
        opened = std::fs::read_to_string(path).unwrap();
        changes("Where: Room 4", "Where: Room 5")(path)
    };

    let ran = edit(&daemon, true, "y\n", &mut editor).await;

    assert!(!opened.contains("\nStart:"), "{opened}");
    assert!(
        ran.out
            .starts_with("Retro\\u{202e}\nMon 2030-01-07 12:00-12:30\nFor: the whole series\n")
    );
    let saved =
        format!("Saved your changes to \"Retro\\u{{202e}}\" (#12) for the series. {QUEUED_16}\n");
    assert!(ran.out.ends_with(&saved), "{}", ran.out);
    let sent = daemon.request("calendar.update");
    assert_eq!(
        (sent["scope"].as_str(), &sent["base_etag"]),
        (Some("series"), &Value::Null)
    );
}

#[tokio::test]
async fn edit_of_the_series_of_a_one_off_is_refused_before_any_file() {
    let daemon = Scripted::default().then("calendar.event", shown(&retro(false)));

    let ran = edit(&daemon, true, "", &mut no_editor).await;

    assert_eq!(ran.error(), NO_SERIES);
    assert_eq!((daemon.asked(), ran.left), (vec!["calendar.event"], None));
}

#[tokio::test]
async fn edit_refuses_a_read_only_calendar_a_guest_and_a_waiting_deletion_before_any_file() {
    let mut guest = retro(false);
    guest.event.my_response = Response::Accepted;
    let deleting = marked(WriteKind::Delete, WriteState::Sending);
    let cases = [
        (retro(false), calendar(2, "Team", false), false),
        (guest, calendar(2, "Team", true), false),
        (deleting, calendar(2, "Team", true), true),
    ];

    for (detail, team, waiting) in cases {
        let words = edit_refusal(&team, Some(&detail.event), waiting);
        let daemon = Scripted::default()
            .then("calendar.event", shown(&detail))
            .then("calendar.list", listed(vec![team]));

        let ran = edit(&daemon, false, "", &mut no_editor).await;

        assert_eq!(Some(ran.error()), words);
        assert_eq!(ran.left, None);
    }
}

#[tokio::test]
async fn edit_left_as_it_was_saves_nothing_and_says_so_on_standard_error() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]));

    let ran = edit(&daemon, false, "", &mut leaves_it()).await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert_eq!(
        (ran.out.as_str(), ran.err.as_str()),
        ("", "No changes, so nothing was saved.\n")
    );
    assert_eq!(ran.left, Some(0));
}

/// A change waiting to be sent, or a deletion that failed, does not stop an edit.
#[tokio::test]
async fn edit_opens_an_event_with_a_waiting_change_or_a_failed_deletion() {
    let marks = [
        (WriteKind::Update, WriteState::Queued),
        (WriteKind::Delete, WriteState::Failed),
    ];
    for (kind, state) in marks {
        let daemon = Scripted::default()
            .then("calendar.event", shown(&marked(kind, state)))
            .then("calendar.list", listed(vec![calendar(2, "Team", true)]));

        let ran = edit(&daemon, false, "", &mut leaves_it()).await;

        assert!(ran.result.is_ok(), "{:?}", ran.result);
        assert_eq!(ran.err, "No changes, so nothing was saved.\n");
    }
}

/// A refused save prints the detail and the hint as `main` prints them; a refusal before the
/// file is printed escaped.
#[tokio::test]
async fn a_refusal_prints_its_detail_and_hint_and_is_escaped() {
    let refused = refusal("Team (work) is full.").with_detail("quota\u{1b}[2J");
    let daemon = team().fails("calendar.create", refused.with_hint("free some space"));
    let mut odd = calendar(2, "Team\u{202e}", false);
    odd.account = "work\u{7}".to_string();
    let read_only = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", listed(vec![odd]));

    let new = new_in_editor(&daemon, "y\nn\n", &mut writes(LUNCH, 0)).await;
    let edited = edit(&read_only, false, "", &mut no_editor).await;

    let outside = "from outside Rail (the provider or the system): \"quota\\u{1b}[2J\"";
    let words = format!("Team (work) is full.\n{outside}\nhint: free some space\n");
    assert_eq!(new.out, format!("{LUNCH_REVIEW}{words}{EDIT_AGAIN}"));
    let read_only = "Team\\u{202e} (work\\u{7}) is read-only, so Rail cannot add or change its \
                     events.";
    assert_eq!(edited.error(), read_only);
}

/// An edit that renames the event says the new title, and its request carries a token.
#[tokio::test]
async fn an_edit_that_renames_the_event_says_the_new_title() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.update", queued(16));

    let ran = edit(&daemon, false, "y\n", &mut changes("Retro", "Review")).await;

    let saved = format!("Saved your changes to \"Review\" (#12). {QUEUED_16}\n");
    assert!(ran.out.ends_with(&saved), "{}", ran.out);
    let token = &daemon.request("calendar.update")["client_token"];
    assert!(token.as_str().is_some_and(|t| !t.is_empty()), "{token}");
}
