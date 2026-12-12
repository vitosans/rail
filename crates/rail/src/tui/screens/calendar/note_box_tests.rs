//! The note boxes over the month grid, each reached through the real flow (`a`, the read, the
//! editor's outcome, the save's answer): drawn at both sizes, and in areas too small for them.

use crossterm::event::KeyCode;
use rail_core::ops::{EventSummary, MAX_NOTE_BYTES, NoteSetOutcome, NoteSetReply, OpError};

use super::edit_tests::{budget, budget_detail, chosen};
use super::fixtures::{Setup, note_body};
use super::inspector_fixtures::SIZES;
use super::new_event_tests::{Flow, flow_with};
use super::note_kept_tests::chooser_rows;
use super::note_outcome_tests::{DAY_NOTE, box_lines, budget_noted, friday};
use super::notes_tests::{noted, october_notes};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::{render_lines, snapshot};
use crate::tui::text::{escape, width};
use crate::tui::theme::Theme;

/// Areas smaller than a box: no columns, one column, three rows, less than its border, none.
const TINY: [(u16, u16); 6] = [(0, 24), (1, 24), (90, 3), (1, 1), (2, 2), (0, 0)];
/// The Remove box's last line for a note that is not kept, and for a kept one.
const UNDO_LINE: &str = "Rail keeps no other copy; z undoes the removal right after.";
const KEPT_LINE: &str = "Rail keeps no other copy, and a kept note cannot be brought back.";
/// Vendor sync's kept note: its id, and its first line as stored, an escape character in it.
const KEPT: i64 = 3;
const KEPT_FIRST: &str = "Bring\u{1b}[2J the contract.";

/// 300 direction marks: 2,400 columns once escaped.
fn long_title() -> String {
    "\u{202e}".repeat(300)
}

/// Wednesday's chooser open (`h h a`), Vendor sync's kept line titled `summary` in the notes
/// reply and its note stored.
async fn kept_chooser(summary: &str) -> Flow {
    let mut notes = october_notes();
    for line in notes.events.iter_mut().filter(|line| line.note_id == KEPT) {
        line.summary = summary.to_string().into();
    }
    let mut flow = flow_with(Setup {
        notes,
        ..Setup::october()
    })
    .await;
    let text = format!("{KEPT_FIRST}\nAnd the budget.");
    flow.fake
        .set_note(Some(note_body(&text, Some(KEPT), Some(summary))));
    for code in ['h', 'h', 'a'].map(KeyCode::Char) {
        flow.press(code).await;
    }
    flow
}

/// `kept_chooser`'s kept note opened (`j Enter`) with the editor writing `writes`.
async fn kept_written(summary: &str, writes: &str) -> Flow {
    let mut flow = kept_chooser(summary).await;
    flow.editor_writes(writes, 0);
    flow.press(KeyCode::Char('j')).await;
    flow.press(KeyCode::Enter).await;
    flow
}

/// `a`, the editor writing `text` and exiting with `code`.
async fn written(mut flow: Flow, text: &str, code: i32) -> Flow {
    flow.editor_writes(text, code);
    flow.press(KeyCode::Char('a')).await;
    flow
}

/// Friday's note saved over `Theirs.` (`changed`) or over a note removed meanwhile.
async fn stale(changed: bool) -> Flow {
    let flow = friday(true).await;
    let current = changed.then(|| note_body("Theirs.", None, None));
    let outcome = NoteSetOutcome::Stale { current };
    flow.fake.note_set_answer(Ok(NoteSetReply { outcome }));
    written(flow, "Mine.", 0).await
}

/// The Remove box asked again: the event left Rail at its first yes.
async fn retried() -> Flow {
    let mut flow = written(budget_noted().await, "", 0).await;
    let gone = OpError::not_found("no calendar event #30");
    flow.fake.note_set_answer(Err(gone));
    flow.press(KeyCode::Char('y')).await;
    flow
}

/// Each box, by its snapshot's name.
async fn boxes() -> [(&'static str, Flow); 6] {
    let long = "x".repeat(MAX_NOTE_BYTES + 1);
    [
        ("note_remove", written(budget_noted().await, "", 0).await),
        ("note_remove_retry", retried().await),
        ("note_keep", written(friday(false).await, DAY_NOTE, 1).await),
        (
            "note_edit_again",
            written(friday(false).await, &long, 0).await,
        ),
        ("note_changed", stale(true).await),
        ("note_removed", stale(false).await),
    ]
}

fn drawn(flow: &Flow, width: u16, height: u16) -> String {
    snapshot(width, height, |frame| {
        flow.screen.view(frame, &Theme::default());
    })
}

#[tokio::test]
async fn note_box_snapshots() {
    for (width, height) in SIZES {
        for (name, flow) in Box::pin(boxes()).await {
            assert!(
                matches!(flow.screen.modal, Some(Modal::Confirm(_))),
                "{name}"
            );
            let shown = drawn(&flow, width, height);
            insta::assert_snapshot!(format!("{name}_{width}x{height}"), shown);
        }
    }
}

/// A note's first line and its event's title, both holding control and direction characters,
/// show escaped in the Remove box and the notice after it, and no drawn row holds them raw.
#[tokio::test]
async fn the_remove_box_and_its_notice_show_the_first_line_and_title_escaped() {
    let (title, first) = ("Off\u{202e}site", "Ask\u{1b}[2J for Q4.\u{202e}");
    let event = EventSummary {
        summary: title.to_string().into(),
        ..budget()
    };
    let flow = chosen(event.clone(), budget_detail(event), None).await;
    let note = note_body(&format!("{first}\nThen hiring."), Some(5), Some(title));
    flow.fake.set_note(Some(note));
    let mut flow = written(flow, "", 0).await;

    let (lines, shown) = (box_lines(&flow), flow.shown());
    flow.press(KeyCode::Char('y')).await;

    let (title, first) = (escape(title), escape(first));
    assert_eq!(lines[0], format!("Your note on \"{title}\": {first}"));
    assert!(!shown.contains(['\u{1b}', '\u{202e}']), "{shown:?}");
    let removed = format!("removed your note on \"{title}\" · z undoes");
    assert_eq!(flow.notice(), Some(removed.as_str()));
}

#[tokio::test]
async fn note_boxes_draw_in_tiny_areas_without_spilling() {
    for (name, flow) in Box::pin(boxes()).await {
        for (cols, rows) in TINY {
            let lines = render_lines(cols, rows, |frame| {
                flow.screen.view(frame, &Theme::default());
            });
            assert_eq!(lines.len(), usize::from(rows), "{name} {cols}x{rows}");
            let wide = lines.iter().find(|line| width(line) > usize::from(cols));
            assert_eq!(wide, None, "{name} {cols}x{rows}");
        }
    }
}

/// The Remove box of a kept note, reached through the chooser on Wednesday 8 (`h h a j Enter`)
/// with the note emptied: drawn at both sizes, and in areas too small for it.
#[tokio::test]
async fn the_kept_notes_remove_box_draws_at_each_size() {
    let mut flow = flow_with(noted()).await;
    let note = note_body(
        "Bring the contract.\nAnd the budget.",
        Some(3),
        Some("Vendor sync"),
    );
    flow.fake.set_note(Some(note));
    flow.editor_writes("", 0);
    for code in ['h', 'h', 'a', 'j'].map(KeyCode::Char) {
        flow.press(code).await;
    }
    flow.press(KeyCode::Enter).await;

    assert!(matches!(flow.screen.modal, Some(Modal::Confirm(_))));
    for (width, height) in SIZES {
        let shown = drawn(&flow, width, height);
        insta::assert_snapshot!(format!("note_remove_kept_{width}x{height}"), shown);
    }
    for (cols, rows) in TINY {
        let lines = render_lines(cols, rows, |frame| {
            flow.screen.view(frame, &Theme::default());
        });
        assert_eq!(lines.len(), usize::from(rows), "{cols}x{rows}");
        let wide = lines.iter().find(|line| width(line) > usize::from(cols));
        assert_eq!(wide, None, "{cols}x{rows}");
    }
}

/// A kept note's title long enough to fill the screen is cut in the Remove box, once escaped and
/// not escaped again, so its last line, which says the note cannot come back, is drawn above
/// `y yes`.
#[tokio::test]
async fn a_long_kept_title_leaves_the_remove_boxs_last_line_drawn() {
    let flow = kept_written(&long_title(), "").await;

    // 50 columns: six escaped marks, the backslash of the seventh, and `…`.
    let label = format!("{}\\…", "\\u{202e}".repeat(6));
    let whose = format!("Your note on \"{label}\": {}", escape(KEPT_FIRST));
    assert_eq!(box_lines(&flow), [whose, KEPT_LINE.to_string()]);
    let shown = flow.shown();
    assert!(shown.contains(KEPT_LINE), "{shown}");
}

/// A kept note's title as the notes reply has it, holding a direction mark and a line separator,
/// and its first line, holding an escape character, show escaped in the Remove box and in the
/// notices of a removal and of a save.
#[tokio::test]
async fn a_kept_notes_title_and_first_line_show_escaped_in_its_box_and_notices() {
    let title = "Vendor\u{202e} sync\u{2028}x";
    let mut flow = kept_written(title, "").await;

    let whose = format!("Your note on \"{}\": {}", escape(title), escape(KEPT_FIRST));
    assert_eq!(box_lines(&flow)[0], whose);
    flow.press(KeyCode::Char('y')).await;
    let removed = format!("removed your note on \"{}\"", escape(title));
    assert_eq!(flow.notice(), Some(removed.as_str()));

    let flow = kept_written(title, "Bring the NDA.").await;
    let saved = format!("saved your note on \"{}\" · z undoes", escape(title));
    assert_eq!(flow.notice(), Some(saved.as_str()));
}

/// A kept note from an event with no title is `(no title)` in its row and in its Remove box.
#[tokio::test]
async fn a_kept_note_with_no_title_is_named_no_title() {
    let mut flow = kept_chooser("").await;

    assert_eq!(chooser_rows(&flow)[1], "11:00 (no title) (not in Rail now)");
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('j')).await;
    flow.press(KeyCode::Enter).await;
    let whose = format!("Your note on \"(no title)\": {}", escape(KEPT_FIRST));
    assert_eq!(box_lines(&flow)[0], whose);
}

/// The chooser's first row writes the day's own note, and the save's notice names the day.
#[tokio::test]
async fn the_choosers_first_row_saves_under_the_days_name() {
    let mut flow = flow_with(noted()).await;
    flow.fake
        .set_note(Some(note_body("Bring the budget sheet.", None, None)));
    flow.editor_writes("Bring the budget sheet and pens.", 0);

    for code in ['h', 'h', 'a'].map(KeyCode::Char) {
        flow.press(code).await;
    }
    flow.press(KeyCode::Enter).await;

    let saved = "saved the note for Wed 8 Oct · z undoes";
    assert_eq!(flow.notice(), Some(saved));
}

/// The same for a chosen event's long title: the line that says `z` undoes the removal is drawn.
#[tokio::test]
async fn a_long_event_title_leaves_the_remove_boxs_undo_line_drawn() {
    let title = long_title();
    let event = EventSummary {
        summary: title.clone().into(),
        ..budget()
    };
    let flow = chosen(event.clone(), budget_detail(event), None).await;
    flow.fake
        .set_note(Some(note_body("Ask for Q4.", Some(5), Some(&title))));

    let flow = written(flow, "", 0).await;

    assert!(matches!(flow.screen.modal, Some(Modal::Confirm(_))));
    let shown = flow.shown();
    assert!(shown.contains(UNDO_LINE), "{shown}");
}

/// Friday's note with the first line `first`, emptied in the editor: its Remove box.
async fn friday_removed(first: &str) -> Flow {
    let flow = friday(false).await;
    flow.fake.set_note(Some(note_body(first, None, None)));
    written(flow, "", 0).await
}

/// A day note's first line wider than the Remove box is cut to its 70 columns: 100 `x` keep 69
/// and `…`.
#[tokio::test]
async fn a_long_first_line_is_cut_to_the_remove_boxs_width() {
    let flow = friday_removed(&"x".repeat(100)).await;

    let whose = &box_lines(&flow)[0];
    let cut = format!(": {}…", "x".repeat(69));
    assert!(whose.ends_with(&cut), "{whose}");
}

/// 120 direction marks, 960 columns once escaped, are cut the same way, so at 90x16 the undo
/// line is drawn. Uncut, they would wrap over 14 rows below the label's row, and with the undo
/// line that is 16 rows where the box has room for 13.
#[tokio::test]
async fn a_long_escaped_first_line_leaves_the_remove_boxs_undo_line_drawn() {
    let flow = friday_removed(&"\u{202e}".repeat(120)).await;

    let shown = drawn(&flow, 90, 16);
    assert!(shown.contains(UNDO_LINE), "{shown}");
}
