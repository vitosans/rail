//! A new event's boxes over the month grid at both sizes: the review of a saved file, its first
//! error alone, the question `Esc` asks before discarding, and the calendar picker.

use crossterm::event::KeyCode;

use super::fixtures::{WIDE, calendar};
use super::new_event_tests::{Flow, flow, work};
use crate::tui::screen::Screen;
use crate::tui::test_util::snapshot;
use crate::tui::theme::Theme;

/// A new event with every header given: a place, two guests, a meeting, a repeat and a
/// description.
const EXAMPLE: &str = "Title: Budget sync\nStart: 2025-10-08 08:30\nEnd: 2025-10-08 09:00\n\
    Where: Room 4\nGuests: sam@example.com, Dana Reyes <dana@example.com>\nOptional:\n\
    Meeting: meet\nRepeat: weekly until 2025-12-31\n\nAgenda to follow.\n";
/// A file whose third line is a header the file does not have.
const ZONE_ON_LINE_3: &str = "Title: Budget sync\nStart: 2025-10-08 08:30\nZone: UTC\n\
    End: 2025-10-08 09:00\n\nAgenda to follow.\n";
const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];

/// `n` on work's calendar, which makes meetings, the editor saving `text`; then `keys`.
async fn reviewed(text: &str, keys: &[KeyCode]) -> Flow {
    let mut flow = flow(vec![work(Some(true))]).await;
    flow.editor_writes(text, 0);
    flow.press(KeyCode::Char('n')).await;
    for &code in keys {
        flow.press(code).await;
    }
    flow
}

fn drawn(flow: &Flow, width: u16, height: u16) -> String {
    snapshot(width, height, |frame| {
        flow.screen.view(frame, &Theme::default());
    })
}

#[tokio::test]
async fn new_event_box_snapshots() {
    for (width, height) in SIZES {
        let shots = [
            ("event_review_new", reviewed(EXAMPLE, &[]).await),
            ("event_review_error", reviewed(ZONE_ON_LINE_3, &[]).await),
            (
                "event_review_discard",
                reviewed(EXAMPLE, &[KeyCode::Esc]).await,
            ),
        ];
        for (name, flow) in shots {
            let shown = drawn(&flow, width, height);
            insta::assert_snapshot!(format!("{name}_{width}x{height}"), shown);
        }
        let mut two = flow(vec![work(None), calendar(2, "home", None, WIDE)]).await;
        two.press(KeyCode::Char('n')).await;
        let shown = drawn(&two, width, height);
        insta::assert_snapshot!(format!("calendar_pick_{width}x{height}"), shown);
    }
}
