//! The operation layer: every thing a user can do, as a name plus a request type and a response
//! type. The daemon's wire format, the MCP tool schemas and the front ends' calls all come from
//! these definitions. Operations execute only in the daemon.

pub mod accounts;
pub mod actions;
pub mod attachment_content;
pub mod attachment_image;
pub mod attachments;
pub mod body;
pub mod calendar;
pub mod calendar_edit;
pub mod calendar_invite;
pub mod calendar_write;
pub mod confirm;
pub mod daemon;
pub mod drafts;
pub mod error;
pub mod guide;
pub mod notes;
mod notes_debug;
pub mod op;
pub mod pending;
pub mod presets;
pub mod remote_image;
pub mod saved;
pub mod secrets;
pub mod snooze;
pub mod splits;
pub mod status;
pub mod sync;
pub mod untrusted;

#[cfg(test)]
mod attachment_content_tests;
#[cfg(test)]
mod attachments_tests;
#[cfg(test)]
mod calendar_edit_tests;
#[cfg(test)]
mod calendar_tests;
#[cfg(test)]
mod calendar_write_tests;
#[cfg(test)]
mod drafts_tests;
#[cfg(test)]
mod notes_limits_tests;
#[cfg(test)]
mod notes_tests;
#[cfg(test)]
mod snooze_tests;
#[cfg(test)]
mod tests;

pub use crate::calendar::event::{
    EventChanges, EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery,
    RoleChange, TextChange, TimesChange,
};
pub use crate::calendar::event_rules::{
    MAX_DESCRIPTION_BYTES, MAX_FIELD_CHARS, MAX_GUESTS, MAX_REPEAT_COUNT, check_description,
    check_guest, check_guest_count, check_place, check_repeat, check_times, check_title,
    checked_draft, event_zone, guest_count, guest_list, local_start_date, plain_description,
    wall_instant,
};
pub use crate::calendar::provider_rules::{
    TEAMS_DESCRIPTION, after_with_join_text, meeting_refusal, microsoft_zone_refusal,
};
pub use accounts::{
    AccountAddRequest, AccountRemoveRequest, AccountRemoveResponse, AgentAccountAdd,
    AgentAccountRemove, BeginResponse, ClientSecretInput, ConsentBeginRequest, LoginBeginRequest,
    NO_SECRETS_FROM_AGENTS, OP_REFERENCE_PREFIX, SavedAccount,
};
pub use actions::{
    Action, ActionApplyRequest, ActionApplyResponse, ActionFailed, ActionRetryRequest,
    ActionRetryResponse, ActionUndoRequest, ActionUndoResponse, DraftId, M365_LABELS,
    M365_NO_ARCHIVE, MAX_ACTION_LABELS, MAX_ACTION_THREADS, MAX_CLIENT_TOKEN_CHARS, MAX_UNDO_ROWS,
    OutboxDepth, OutboxId, RowToken, UNDO_GRACE, checked_token, client_token,
};
pub use attachment_content::{Signature, content_matches};
pub use attachment_image::{
    AttachmentImageRequest, AttachmentImageResponse, IMAGE_STALE_AFTER, IMAGE_TYPES,
    MAX_IMAGE_BYTES, MAX_IMAGE_CACHE_BYTES, image_extension,
};
pub use attachments::{
    AttachmentOpenRequest, AttachmentOpenResponse, AttachmentOutcome, AttachmentResult,
    AttachmentSaveRequest, AttachmentSaveResponse, CONTENT_MISMATCH, MAX_DIR_BYTES,
    MAX_PART_ID_BYTES, MAX_SAVE_PARTS, OPENABLE, STALE_AFTER, not_absolute_dir, openable,
    unwritable_dir,
};
pub use body::{
    BodyFetchRequest, BodyFetchResponse, BodyFetchResult, BodyOutcome, MAX_BODY_FETCH,
    MAX_MESSAGE_ID_CHARS,
};
pub use calendar::{
    ATTENDEE_REPLY_BYTES, AttendeeInfo, BODY_REPLY_BYTES, CalendarDisableRequest,
    CalendarDisableResponse, CalendarEnableRequest, CalendarEventRequest, CalendarEventsRequest,
    CalendarEventsResponse, CalendarInfo, CalendarListRequest, CalendarListResponse, EventDetail,
    EventSpan, EventSummary, EventWhen, MAX_EVENT_DAYS, MAX_EVENTS, MAX_LINE_CHARS, Organizer,
    cut_body, cut_line, day_synced, no_event,
};
pub use calendar_edit::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarCreateRequest, CalendarDeleteRequest,
    CalendarUpdateRequest, CalendarWriteResponse, CutField, NAMED_TWICE, NO_SERIES, PROVISIONAL,
    SENT_OR_SENDING, UNDO_DOUBT, added_then_gone, calendar_label, calendar_service,
    cannot_edit_here, cut_refusal, doubt_line, doubt_unsettled, edit_refusal, edit_words,
    may_have_added, scope_refusal,
};
pub use calendar_invite::{
    AnsweredBy, CalendarInvitationsRequest, CalendarInvitationsResponse, InvitationAnswer,
    InvitationStart, InvitationSummary, InvitationWarning, MAX_INVITATIONS,
};
pub use calendar_write::{
    CalendarRespondRequest, CalendarRetryRequest, CalendarRetryResponse, CalendarUndoRequest,
    CalendarUndoResponse, CalendarWritesRequest, CalendarWritesResponse, MAX_NOTE_CHARS,
    MAX_RESPOND_TOKEN_CHARS, OCCURRENCE_TOKEN_SUFFIX, QueuedWrite, RespondOutcome, RespondTarget,
    WriteKind, WriteMark, WriteScope, WriteStart, WriteState, checked_note, respond_refusal,
};
pub use confirm::{ConfirmPlan, MAX_NAME_CHARS, plan_digest, shown};
pub use daemon::{
    BrowserEnv, DaemonInfo, DaemonInfoRequest, DaemonStopRequest, DaemonStopResponse, HelloRequest,
    HelloResponse, MAX_BROWSER_ENV_CHARS,
};
pub use drafts::{
    AttachmentSummary, DraftAttachment, DraftDiscardRequest, DraftDiscardResponse,
    DraftImportRequest, DraftImportResponse, DraftPushRequest, DraftPushResponse, DraftSaveRequest,
    DraftSaveResponse, DraftSendRequest, DraftSendResponse, MAX_ADDRESS_CHARS, MAX_ATTACHMENTS,
    MAX_BODY_BYTES, MAX_MESSAGE_BYTES, MAX_RECIPIENTS, MAX_SUBJECT_BYTES, ReplyTo,
    estimated_raw_size, new_message_id, parse_recipient, too_large_text,
};
pub(crate) use error::write_config_text;
pub use error::{ErrorCode, OpError, preset_file_message};
pub use guide::{Audience, GuideInputs, GuideRequest, GuideResponse, GuideStep, StepKind};
pub use notes::{
    CalendarNoteRequest, CalendarNotesRequest, DayNoteLine, EventNoteLine, MAX_NOTE_BYTES,
    NOTE_LINE_CHARS, NOTE_TOO_LARGE, NoteBase, NoteBody, NoteReply, NoteSetOutcome, NoteSetReply,
    NoteSetRequest, NoteTarget, NoteWhen, NotesReply,
};
pub use op::{Operation, names};
pub use pending::{
    CancelRequest, MAX_WAIT_SECS, PendingId, PendingKind, PendingOutcome, PendingState,
    WaitRequest, WaitResponse,
};
pub use presets::{
    PresetFetchRequest, PresetFetchResponse, PresetListing, PresetSummary, PresetsListRequest,
    PresetsListResponse,
};
pub use remote_image::{MAX_REMOTE_URL_BYTES, RemoteImageRequest, RemoteImageResponse};
pub use saved::{SavedSearchListResponse, SavedSearchPutRequest, SavedSearchRemoveRequest};
pub use secrets::{SecretsConfigureRequest, SecretsConfigureResponse};
pub use snooze::{
    MAX_SNOOZE_SECS, MIN_SNOOZE_SECS, NOT_IN_INBOX, SnoozeClearRequest, SnoozeClearResponse,
    SnoozeSetRequest, SnoozeSetResponse, SnoozeWoke,
};
pub use status::{
    AccountStatus, AccountSummary, AccountsListRequest, AccountsListResponse, DoctorReport,
    StatusRequest, StatusResponse, TokenState,
};
pub use sync::{
    AccountSyncStatus, AgentSyncNow, CalendarQueueDepth, CalendarSyncStatus, DEFAULT_SEARCH_LIMIT,
    HitSource, MAX_QUERY_CHARS, MAX_SEARCH_LIMIT, SearchFailure, SearchHit, SearchRequest,
    SearchResponse, SyncErrorInfo, SyncNowRequest, SyncNowResponse, SyncPhase, SyncStatusRequest,
    SyncStatusResponse, SyncTarget,
};
pub use untrusted::{Secret, Untrusted};

/// serde default for flags that are on unless the caller says otherwise.
pub(crate) fn yes() -> bool {
    true
}
