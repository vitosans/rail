//! The boxes a change or a deletion opens, drawn over the month grid at both sizes: the scope
//! box, the review of the changes, and the delete box for a series and for a new event Rail is
//! still adding.

use crossterm::event::KeyCode;
use rail_core::ops::EventSummary;

use super::delete_tests::{boxed, new_event_chosen};
use super::edit_tests::{budget, budget_chosen, budget_detail, chosen, editor_edits};
use crate::tui::screen::Screen;
use crate::tui::test_util::snapshot;
use crate::tui::theme::Theme;

/// Budget sync's file renamed, moved three days on, a guest added and a longer description.
fn to_budget_review(text: &str) -> String {
    let moved = text.replace("2025-10-10", "2025-10-13");
    let guests = "Guests: sam@example.com, lee@example.com\n";
    (moved.replace("Title: Budget sync", "Title: Budget review"))
        .replace("Guests: sam@example.com\n", guests)
        .replace(
            "Agenda to follow.",
            "Agenda:\n- Q4 numbers\n- Hiring\n- Offsite",
        )
}

#[tokio::test]
async fn edit_box_snapshots() {
    let repeating = EventSummary {
        recurring: true,
        ..budget()
    };
    let mut scope = chosen(repeating.clone(), budget_detail(repeating), None).await;
    scope.press(KeyCode::Char('e')).await;
    let mut review = budget_chosen().await;
    editor_edits(&review, to_budget_review);
    review.press(KeyCode::Char('e')).await;
    for (width, height) in [(90, 24), (150, 40)] {
        for (name, flow) in [("event_scope", &scope), ("event_review_changes", &review)] {
            let shown = snapshot(width, height, |frame| {
                flow.screen.view(frame, &Theme::default());
            });
            insta::assert_snapshot!(format!("{name}_{width}x{height}"), shown);
        }
    }
}

#[tokio::test]
async fn delete_box_snapshots() {
    let repeating = EventSummary {
        recurring: true,
        ..budget()
    };
    let series = boxed(repeating).await;
    let mut new = new_event_chosen().await;
    new.press(KeyCode::Char('x')).await;
    for (width, height) in [(90, 24), (150, 40)] {
        for (name, flow) in [
            ("event_delete_series", &series),
            ("event_delete_provisional", &new),
        ] {
            let shown = snapshot(width, height, |frame| {
                flow.screen.view(frame, &Theme::default());
            });
            insta::assert_snapshot!(format!("{name}_{width}x{height}"), shown);
        }
    }
}
