//! An invitation mail over a real store in an account whose calendar is off: what the calendar
//! left in the store (a stored event that reads otherwise, an answer queued from the message)
//! is not drawn, and the answer row says the calendar is off.

use super::refused::queue_answer;
use super::{Setup, opened, push_status, rows};

#[tokio::test]
async fn with_the_calendar_off_a_leftover_stored_event_and_queued_answer_are_not_drawn() {
    let setup = Setup {
        calendar_on: false,
        hit: true,
        ..Setup::plain()
    };
    let mut f = opened(setup).await;
    queue_answer(&f);
    push_status(&mut f, false).await;
    let shown = rows(&f);
    assert_eq!(
        shown,
        [
            "Invitation: Budget sync",
            "When: Fri 10 Oct 2025, 13:40 to 14:10",
            "Organizer: sam@example.com",
            "Your answer: none in Rail yet (calendar off for work)",
            "",
        ]
    );
    let queued = |r: &String| r.contains("On your calendar") || r.contains("(queued)");
    assert!(!shown.iter().any(queued), "{shown:#?}");
}
