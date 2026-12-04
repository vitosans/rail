//! Against fake Microsoft Graph: which event a delete of one occurrence addresses, and what a
//! create answered 409 gives, whatever Graph's code.

use serde_json::json;
use wiremock::MockServer;

use crate::calendar::change::ChangeScope;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, EventTarget};
use crate::provider::graph::calendar_body_tests::{KEY, LOS_ANGELES, draft, morning};
use crate::provider::graph::calendar_edit_tests::{answer, events_at, seen};
use crate::provider::graph::calendar_tests::{CALENDAR, calendar_at};
use crate::provider::graph::fixtures::ROOT;

const OCCURRENCE: &str = "AAMkADocc1=";
const SERIES: &str = "AAMkADser=";

#[tokio::test]
async fn deleting_one_occurrence_of_a_series_sends_one_delete_to_that_occurrence() {
    let server = MockServer::start().await;
    let at = format!("{ROOT}/me/events/{OCCURRENCE}");
    answer(&server, "DELETE", &at, 204, json!(null)).await;
    let busy = json!({"error": {"code": "ServiceUnavailable", "message": "busy"}});
    answer(
        &server,
        "DELETE",
        &format!("{ROOT}/me/events/{SERIES}"),
        500,
        busy,
    )
    .await;
    let one = EventTarget {
        calendar_remote: CALENDAR.into(),
        event_remote: OCCURRENCE.into(),
        series_remote: Some(SERIES.into()),
        scope: ChangeScope::One,
    };

    assert_eq!(calendar_at(&server).delete(&one).await, Ok(()));

    let requests = seen(&server).await;
    let sent: Vec<(&str, &str)> = (requests.iter())
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(sent, [("DELETE", at.as_str())]);
}

#[tokio::test]
async fn a_create_answered_409_is_a_conflict_after_one_post_whatever_graph_s_code() {
    for code in ["ErrorIrresolvableConflict", "ErrorDuplicateTransactionId"] {
        let server = MockServer::start().await;
        let refused = json!({"error": {"code": code, "message": "refused"}});
        answer(&server, "POST", &events_at(), 409, refused).await;

        let made = (calendar_at(&server))
            .create(CALENDAR, &draft(morning()), LOS_ANGELES, KEY)
            .await;

        assert_eq!(made, Err(ProviderError::Conflict), "{code}");
        assert_eq!(seen(&server).await.len(), 1, "{code}");
    }
}
