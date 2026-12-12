//! Answering an invitation in Microsoft 365 through Graph's `accept`, `tentativelyAccept` and
//! `decline` actions, after reading the answer Graph already has.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::calendar::{GraphCalendar, on_calendar};
use super::calendar_wire::ResponseStatus;
use super::{COST_REQUEST, graph_id};
use crate::calendar::model::Answer;
use crate::provider::ProviderError;
use crate::provider::calendar::EventTarget;

/// What the read before an answer asks Graph for.
const ANSWER_FIELDS: &str = "responseStatus,responseRequested";
/// An id that is not one Graph gave in its own form.
pub(super) const BAD_ID: &str = "an event id is not one Rail sends to Microsoft 365";

/// The answer Graph has for the user on one event.
#[derive(Deserialize)]
struct Held {
    #[serde(rename = "responseStatus")]
    response_status: Option<ResponseStatus>,
    /// Whether the organizer asked for answers. Missing reads as true: the organizer is told
    /// unless Graph says no answer was asked for.
    #[serde(rename = "responseRequested")]
    response_requested: Option<bool>,
}

impl GraphCalendar {
    /// Answer the invitation `target` addresses (for a series, its master event) with Graph's
    /// action for `answer`, after reading the answer Graph has. Nothing is posted when Graph
    /// already has that answer and either no `comment` is given or `check_first` says this
    /// answer may already have been posted: the read asks for no note to compare a comment
    /// with, so a first send posts it, and a send that may be a repeat takes the held answer as
    /// its own. The organizer is told when `notify` asks for it and the organizer asked for
    /// answers. The post is tried once: one that may have reached Graph is not repeated blindly.
    ///
    /// Microsoft 365 takes a declined meeting off the attendee's calendar, so a decline that may
    /// be a repeat (`check_first`) and finds the event gone is taken as sent, and nothing is
    /// posted. A first send, or any other answer, that finds the event gone is `NotFound`.
    pub(super) async fn answer(
        &self,
        target: &EventTarget,
        answer: Answer,
        comment: Option<&str>,
        notify: bool,
        check_first: bool,
    ) -> Result<(), ProviderError> {
        let id = target.addressed()?;
        if !graph_id(id) {
            return Err(ProviderError::permanent(BAD_ID));
        }
        let path = format!("me/events/{id}");
        let query = [("$select", ANSWER_FIELDS.to_string())];
        let held: Held = match self.get(&path, &query, &[]).await {
            Err(ProviderError::NotFound) if check_first && answer == Answer::Declined => {
                return Ok(());
            }
            read => read?,
        };
        let (word, action) = graph_words(answer);
        let has = held.response_status.and_then(|status| status.response);
        if has.as_deref() == Some(word) && (comment.is_none() || check_first) {
            return Ok(());
        }
        let requested = held.response_requested.unwrap_or(true);
        let mut body = Map::new();
        body.insert("sendResponse".into(), Value::Bool(notify && requested));
        if let Some(note) = comment {
            body.insert("comment".into(), Value::from(note));
        }
        let action_path = format!("{path}/{action}");
        self.api
            .post_json_bytes(
                &action_path,
                Some(&Value::Object(body)),
                COST_REQUEST,
                false,
            )
            .await
            .map(|_| ())
            .map_err(on_calendar)
    }
}

/// Graph's word for `answer` in `responseStatus.response`, and the action that sends it.
fn graph_words(answer: Answer) -> (&'static str, &'static str) {
    match answer {
        Answer::Accepted => ("accepted", "accept"),
        Answer::Tentative => ("tentativelyAccepted", "tentativelyAccept"),
        Answer::Declined => ("declined", "decline"),
    }
}
