//! The calendar task's send of an answer to an invitation in mail that names no event: the
//! provider finds the event and answers it there, or mails the answer, and says which.

use super::calendar::CalendarTask;
use super::calendar_send::{Called, Unsent, Went};
use crate::calendar::change::InvitationReply;
use crate::calendar::model::Answer;
use crate::provider::calendar::{InvitationRequest, InvitationSent};
use crate::store::calendar_outbox::CalendarOutboxRow;

impl CalendarTask {
    /// Send `row`'s answer to the invitation `reply`: `answer` with `comment`, the organizer
    /// told when `notify` asks, checked first when `check_first` says it may have gone before.
    /// An answer that went through the calendar names the event it went through; one that
    /// failed names the event the provider found before it failed, if any.
    pub(super) async fn answer_invitation(
        &self,
        row: &CalendarOutboxRow,
        reply: &InvitationReply,
        answer: Answer,
        comment: Option<&str>,
        notify: bool,
        check_first: bool,
    ) -> Called {
        let request = InvitationRequest {
            calendar_remote: &row.calendar_remote,
            reply,
            label: &row.label,
            starts_at: row.starts_at,
            start_date: row.start_date.as_deref(),
            answer,
            comment,
            notify,
            check_first,
        };
        let outcome = self.parts.calendar.answer_invitation(&request).await;
        match outcome.result {
            Ok(InvitationSent::Calendar { event_remote }) => Called {
                found: Some(event_remote),
                result: Ok(Went::Calendar),
            },
            Ok(InvitationSent::Emailed) => Called {
                found: None,
                result: Ok(Went::Mail),
            },
            Err(error) => Called {
                found: outcome.found,
                result: Err(Unsent::Refused(error)),
            },
        }
    }
}
