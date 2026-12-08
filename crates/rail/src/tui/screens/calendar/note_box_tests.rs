//! The note boxes over the month grid, each reached through the real flow (`a`, the read, the
//! editor's outcome, the save's answer): drawn at both sizes, and in areas too small for them.

use crossterm::event::KeyCode;
use rail_core::ops::{EventSummary, MAX_NOTE_BYTES, NoteSetOutcome, NoteSetReply, OpError};

use super::edit_tests::{budget, budget_detail, chosen};
use super::fixtures::note_body;
use super::inspector_fixtures::SIZES;
use super::new_event_tests::Flow;
use super::note_outcome_tests::{DAY_NOTE, box_lines, budget_noted, friday};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::{render_lines, snapshot};
use crate::tui::text::{escape, width};
use crate::tui::theme::Theme;

/// Areas smaller than a box: no columns, one column, three rows, less than its border, none.
const TINY: [(u16, u16); 6] = [(0, 24), (1, 24), (90, 3), (1, 1), (2, 2), (0, 0)];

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
