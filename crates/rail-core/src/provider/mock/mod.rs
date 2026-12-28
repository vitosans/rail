//! A scripted provider for engine tests: an in-memory mailbox with a history log, a page
//! size, injected failures, a message that arrives mid-backfill, and a record of calls.
//! Windows compare in whole seconds, like Gmail's `after:` and `before:`. Like Gmail, it can
//! list out of order (`shuffle_within_ms`), and its page tokens are valid only for their own
//! listing and refused once stale (`expire_page_tokens`).

mod drafts;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::gmail::actions::GmailCall;
use super::http::{RetryPolicy, retry_policy_override};
use super::{
    Body, ChangeSet, Envelope, EnvelopePage, IdPage, OutgoingMail, PageToken, Profile, Provider,
    ProviderError, Relabel, RemoteFolder, RemoteId, SavedDraft, SentReceipt, SyncCursor,
    ThreadTarget, Window,
};
use crate::provider::FolderKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Call {
    Folders,
    Profile,
    Backfill,
    Changes,
    Removed,
    Body,
    Search,
    Envelopes,
    Modify,
    Trash,
    Send,
    FindByHeader,
    Attachment,
    DraftCreate,
    DraftUpdate,
    DraftDelete,
    DraftList,
}

pub(crate) enum Change {
    Added(String),
    Deleted(String),
    Relabel(Relabel),
}

/// One message the mock was asked to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SentRaw {
    pub raw: Vec<u8>,
    pub thread_id: Option<String>,
}

/// One draft the mock holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MockDraft {
    pub message_id: String,
    pub raw: Vec<u8>,
    pub thread_id: Option<String>,
}

pub(crate) struct Mailbox {
    pub folders: Vec<RemoteFolder>,
    pub messages: BTreeMap<String, Envelope>,
    pub bodies: HashMap<String, Body>,
    pub history: Vec<(u64, Change)>,
    pub history_id: u64,
    /// Cursors below this are expired.
    pub expired_below: u64,
    pub page_size: usize,
    pub search_hits: Vec<String>,
    /// Ids whose metadata or body "fails to parse".
    pub broken: HashSet<String>,
    /// A failure for a call, after that many successful calls of it.
    pub failures: VecDeque<(Call, usize, ProviderError)>,
    pub calls: Vec<(Call, Option<Window>)>,
    /// After serving this many backfill pages, this message arrives (with history).
    pub arrive_after_page: Option<(usize, Envelope)>,
    pub pages_served: usize,
    /// How long each backfill page takes.
    pub page_delay: Duration,
    pub body_delay: Duration,
    pub bodies_in_flight: usize,
    pub max_bodies_in_flight: usize,
    /// History records one `changes` answer carries at most (0: all); `more` says the rest wait.
    pub change_page: usize,
    /// Every `changes` answer says more waits, as a broken server might.
    pub always_more: bool,
    /// List out of order, as Gmail does: each message sorts as if received up to this many
    /// milliseconds later than it was (a fixed amount per id). 0: strictly newest first.
    pub shuffle_within_ms: i64,
    /// Page tokens carry the generation they were issued in; older ones are refused, as
    /// Gmail refuses a stale token (`expire_page_tokens`).
    pub token_generation: u64,
    /// Answer a stale or foreign token with the listing's first page instead of refusing it,
    /// as Gmail answered a made-up token in the live test.
    pub ignore_unknown_tokens: bool,
    /// Ids listed before every other one, in this order, whatever their date (Gmail lists
    /// imported mail by when it arrived, not by its `internalDate`).
    pub list_first: Vec<String>,
    /// The page token each listing call was given, in order (failed calls too).
    pub list_tokens: Vec<Option<String>>,
    /// Every id whose metadata was asked for (`envelopes`), in order: Gmail's `messages.get`.
    pub metadata_gets: Vec<String>,
    /// The scoped retry policy each call ran under (`None`: the client's own), in order.
    pub policies: Vec<(Call, Option<RetryPolicy>)>,
    /// Every Gmail-style modify the mock made (`apply` turns a change into one): (thread ids,
    /// add, remove), in order.
    pub modifies: Vec<(Vec<RemoteId>, Vec<RemoteId>, Vec<RemoteId>)>,
    /// Every modify's targets (with their messages' facts), in order.
    pub modify_targets: Vec<Vec<ThreadTarget>>,
    /// Every thread id a trash was made for, in order.
    pub trashed: Vec<RemoteId>,
    /// Every `apply` call: its targets and its change, in order (failed ones too).
    pub applied: Vec<(Vec<ThreadTarget>, super::Change)>,
    /// Scripted answers for the next `apply_with_moves` calls, first in first out: what a
    /// provider whose ids change (IMAP) would report. With none left, a call is an `apply`.
    pub move_answers: std::collections::VecDeque<super::Applied>,
    /// How long each modify or trash call takes.
    pub action_delay: Duration,
    /// How long each `folders` call takes before it answers.
    pub folders_delay: Duration,
    /// Set by `hold_sends`: every send says it started, then waits to be released.
    pub send_hold: Option<Arc<SendHold>>,
    /// Every `send` call, in order.
    pub sent: Vec<SentRaw>,
    /// `Message-ID` headers the mailbox holds (`<id>`): a send adds its own.
    pub known_header_ids: HashSet<String>,
    /// Attachment bytes by (message id, part id).
    pub attachment_bytes: HashMap<(String, String), Vec<u8>>,
    pub missing_threads: HashSet<String>, // deleted at Gmail: a send or draft create naming one is `NotFound`
    /// The provider drafts by draft id.
    pub drafts: BTreeMap<String, MockDraft>,
    /// Numbers the ids of drafts and their messages.
    pub next_draft: u64,
    /// Draft ids "deleted at Gmail": an update or delete naming one is `NotFound`.
    pub missing_drafts: HashSet<String>,
    /// Play Graph's draft model: a send consumes the draft it names (`OutgoingMail::remote`),
    /// and a forward carries its originals.
    pub graph_model: bool,
    /// Every `OutgoingMail` a send took, in order (refused ones left out).
    pub sent_mail: Vec<OutgoingMail>,
    /// What `standing_error` answers.
    pub standing_error: Option<ProviderError>,
    /// What `removal_check` answers: set, the mock plays a provider whose `changes` cannot
    /// report removals (IMAP), and `removed` names the held ids it no longer has.
    pub removal_prefix: Option<String>,
    /// The held ids each `removed` call was given, in order.
    pub removals_asked: Vec<Vec<RemoteId>>,
}

/// The one folder a new mock mailbox has.
fn inbox_folder() -> RemoteFolder {
    RemoteFolder {
        parent: None,
        remote_id: "INBOX".into(),
        name: "Inbox".into(),
        kind: FolderKind::Inbox,
    }
}

impl Default for Mailbox {
    fn default() -> Self {
        Self {
            folders: vec![inbox_folder()],
            messages: BTreeMap::new(),
            bodies: HashMap::new(),
            history: Vec::new(),
            history_id: 1,
            expired_below: 0,
            page_size: 100,
            search_hits: Vec::new(),
            broken: HashSet::new(),
            failures: VecDeque::new(),
            calls: Vec::new(),
            arrive_after_page: None,
            pages_served: 0,
            page_delay: Duration::ZERO,
            body_delay: Duration::ZERO,
            bodies_in_flight: 0,
            max_bodies_in_flight: 0,
            change_page: 0,
            always_more: false,
            shuffle_within_ms: 0,
            token_generation: 0,
            ignore_unknown_tokens: false,
            list_first: Vec::new(),
            list_tokens: Vec::new(),
            metadata_gets: Vec::new(),
            policies: Vec::new(),
            modifies: Vec::new(),
            modify_targets: Vec::new(),
            trashed: Vec::new(),
            applied: Vec::new(),
            move_answers: std::collections::VecDeque::new(),
            action_delay: Duration::ZERO,
            folders_delay: Duration::ZERO,
            send_hold: None,
            sent: Vec::new(),
            known_header_ids: HashSet::new(),
            attachment_bytes: HashMap::new(),
            missing_threads: HashSet::new(),
            drafts: BTreeMap::new(),
            next_draft: 0,
            missing_drafts: HashSet::new(),
            graph_model: false,
            sent_mail: Vec::new(),
            standing_error: None,
            removal_prefix: None,
            removals_asked: Vec::new(),
        }
    }
}

/// A test message: subject `subject <id>`, from `sender@example.com`, in the inbox, unread.
pub(crate) fn envelope(id: &str, thread: &str, internal_ms: i64) -> Envelope {
    Envelope {
        remote_id: id.to_string(),
        thread_id: thread.to_string(),
        subject: format!("subject {id}"),
        from: vec![super::Mailbox {
            name: Some("Sender".into()),
            address: "sender@example.com".into(),
        }],
        date: internal_ms / 1000,
        internal_date: internal_ms,
        snippet: format!("snippet {id}"),
        folders: vec!["INBOX".into()],
        ..Envelope::default()
    }
}

/// A send kept in flight for a test: the mock notifies `started` when a send reaches it,
/// and the send goes on once `release` is notified.
#[derive(Default)]
pub(crate) struct SendHold {
    pub started: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

#[derive(Clone, Default)]
pub(crate) struct MockProvider {
    pub mailbox: Arc<Mutex<Mailbox>>,
}

impl MockProvider {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Mailbox> {
        self.mailbox.lock().unwrap()
    }

    /// Gmail's `threads.modify`, played on the mailbox and recorded.
    pub(crate) async fn modify(
        &self,
        threads: &[ThreadTarget],
        add: &[RemoteId],
        remove: &[RemoteId],
    ) -> Result<(), ProviderError> {
        self.enter(Call::Modify, None)?;
        let delay = self.lock().action_delay;
        tokio::time::sleep(delay).await;
        let mut m = self.lock();
        let ids = ThreadTarget::thread_ids(threads);
        m.modifies
            .push((ids.clone(), add.to_vec(), remove.to_vec()));
        m.modify_targets.push(threads.to_vec());
        relabel_threads(&mut m, &ids, add, remove);
        Ok(())
    }

    /// Gmail's `threads.trash`, played on the mailbox and recorded.
    pub(crate) async fn trash(&self, threads: &[ThreadTarget]) -> Result<(), ProviderError> {
        self.enter(Call::Trash, None)?;
        let delay = self.lock().action_delay;
        tokio::time::sleep(delay).await;
        let mut m = self.lock();
        let ids = ThreadTarget::thread_ids(threads);
        m.trashed.extend(ids.iter().cloned());
        relabel_threads(
            &mut m,
            &ids,
            &["TRASH".into()],
            &[super::INBOX_LABEL.into()],
        );
        Ok(())
    }

    /// Gmail's `messages.batchModify` adding `INBOX` (a snooze's return), played on the mailbox
    /// and recorded; it fails as a modify does.
    pub(crate) async fn return_to_inbox(&self, messages: &[RemoteId]) -> Result<(), ProviderError> {
        self.enter(Call::Modify, None)?;
        let delay = self.lock().action_delay;
        tokio::time::sleep(delay).await;
        let mut m = self.lock();
        for id in messages {
            if let Some(env) = m.messages.get_mut(id)
                && !env.folders.iter().any(|f| f == super::INBOX_LABEL)
            {
                env.folders.push(super::INBOX_LABEL.into());
            }
            let change = Relabel {
                remote_id: id.clone(),
                add_folders: vec![super::INBOX_LABEL.into()],
                remove_folders: Vec::new(),
                read: None,
                starred: None,
            };
            record(&mut m, Change::Relabel(change));
        }
        Ok(())
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Mailbox) -> R) -> R {
        f(&mut self.lock())
    }

    /// A message that was there before any sync: no history record.
    pub(crate) fn seed(&self, envelope: Envelope) {
        self.lock()
            .messages
            .insert(envelope.remote_id.clone(), envelope);
    }

    /// A message that arrives now, with a history record.
    pub(crate) fn add(&self, envelope: Envelope) {
        arrive(&mut self.lock(), envelope);
    }

    pub(crate) fn delete(&self, id: &str) {
        let mut m = self.lock();
        m.messages.remove(id);
        record(&mut m, Change::Deleted(id.to_string()));
    }

    pub(crate) fn relabel(&self, change: Relabel) {
        let mut m = self.lock();
        if let Some(env) = m.messages.get_mut(&change.remote_id) {
            env.folders.retain(|f| !change.remove_folders.contains(f));
            env.folders.extend(change.add_folders.iter().cloned());
            env.is_read = change.read.unwrap_or(env.is_read);
            env.is_starred = change.starred.unwrap_or(env.is_starred);
        }
        record(&mut m, Change::Relabel(change));
    }

    pub(crate) fn fail_next(&self, call: Call, error: ProviderError) {
        self.fail_after(call, 0, error);
    }

    /// Fail the call after `successes` more successful calls of it.
    pub(crate) fn fail_after(&self, call: Call, successes: usize, error: ProviderError) {
        self.lock().failures.push_back((call, successes, error));
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        self.lock().calls.iter().map(|(c, _)| *c).collect()
    }

    /// Refuse every page token issued so far.
    pub(crate) fn expire_page_tokens(&self) {
        self.lock().token_generation += 1;
    }

    /// How many times each id's metadata was asked for, for the ids asked more than once.
    pub(crate) fn metadata_refetches(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for id in &self.lock().metadata_gets {
            *counts.entry(id.clone()).or_default() += 1;
        }
        counts.into_iter().filter(|(_, n)| *n > 1).collect()
    }

    pub(crate) fn backfill_windows(&self) -> Vec<Window> {
        self.lock()
            .calls
            .iter()
            .filter_map(|(c, w)| (*c == Call::Backfill).then_some(*w).flatten())
            .collect()
    }

    /// Record the call and fail it if a failure for it is queued.
    fn enter(&self, call: Call, window: Option<Window>) -> Result<(), ProviderError> {
        let mut m = self.lock();
        m.calls.push((call, window));
        m.policies.push((call, retry_policy_override()));
        let Some(index) = m.failures.iter().position(|(c, _, _)| *c == call) else {
            return Ok(());
        };
        if m.failures[index].1 > 0 {
            m.failures[index].1 -= 1;
            return Ok(());
        }
        Err(m.failures.remove(index).map(|(_, _, e)| e).unwrap())
    }
}

fn record(m: &mut Mailbox, change: Change) {
    m.history_id += 1;
    let id = m.history_id;
    m.history.push((id, change));
}

/// Apply a thread change to the mock's messages, with a history record each, as Gmail would.
fn relabel_threads(m: &mut Mailbox, ids: &[RemoteId], add: &[RemoteId], remove: &[RemoteId]) {
    use super::{STARRED_LABEL, UNREAD_LABEL};
    let flag = |labels: &[RemoteId], name: &str| labels.iter().any(|l| l == name);
    let folders = |labels: &[RemoteId]| -> Vec<RemoteId> {
        labels
            .iter()
            .filter(|l| *l != UNREAD_LABEL && *l != STARRED_LABEL)
            .cloned()
            .collect()
    };
    let changed: Vec<String> = m
        .messages
        .values()
        .filter(|e| ids.contains(&e.thread_id))
        .map(|e| e.remote_id.clone())
        .collect();
    for id in changed {
        let change = Relabel {
            remote_id: id.clone(),
            add_folders: folders(add),
            remove_folders: folders(remove),
            read: flag(remove, UNREAD_LABEL)
                .then_some(true)
                .or(flag(add, UNREAD_LABEL).then_some(false)),
            starred: flag(add, STARRED_LABEL)
                .then_some(true)
                .or(flag(remove, STARRED_LABEL).then_some(false)),
        };
        if let Some(env) = m.messages.get_mut(&id) {
            env.folders.retain(|f| !change.remove_folders.contains(f));
            env.folders.extend(change.add_folders.iter().cloned());
            env.is_read = change.read.unwrap_or(env.is_read);
            env.is_starred = change.starred.unwrap_or(env.is_starred);
        }
        record(m, Change::Relabel(change));
    }
}

fn arrive(m: &mut Mailbox, envelope: Envelope) {
    let id = envelope.remote_id.clone();
    m.messages.insert(id.clone(), envelope);
    record(m, Change::Added(id));
}

/// A page token that says where the next page starts, for which listing, in which generation.
fn issue_token(generation: u64, window: &Window, offset: usize) -> PageToken {
    let bound = |b: Option<i64>| b.map_or("-".to_string(), |v| v.to_string());
    PageToken(format!(
        "{generation}.{}.{}.{offset}",
        bound(window.after_ms),
        bound(window.before_ms)
    ))
}

/// Where `token` says the next page starts; refused when it is stale or from another listing
/// (or, with `ignore_unknown_tokens`, read as the start).
fn token_offset(m: &Mailbox, window: &Window, token: &PageToken) -> Result<usize, ProviderError> {
    let offset = token.0.rsplit('.').next().and_then(|o| o.parse().ok());
    match offset {
        Some(offset) if issue_token(m.token_generation, window, offset) == *token => Ok(offset),
        _ if m.ignore_unknown_tokens => Ok(0),
        _ => Err(ProviderError::PageTokenRejected),
    }
}

/// Where a message sorts in a listing: its receive time, pushed later by a fixed amount below
/// `spread` (FNV-1a of its id), so a listing is out of order by up to `spread` ms.
fn listing_key(envelope: &Envelope, spread: i64) -> (i64, String) {
    let jitter = match u64::try_from(spread) {
        Ok(spread) if spread > 0 => {
            let hash = envelope
                .remote_id
                .bytes()
                .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
                });
            i64::try_from(hash % spread).unwrap()
        }
        _ => 0,
    };
    (envelope.internal_date + jitter, envelope.remote_id.clone())
}

/// Split envelopes into readable ones and the ids of "broken" ones.
fn readable(m: &Mailbox, envelopes: Vec<Envelope>) -> (Vec<Envelope>, Vec<RemoteId>) {
    let (broken, fine): (Vec<_>, Vec<_>) = envelopes
        .into_iter()
        .partition(|e| m.broken.contains(&e.remote_id));
    (fine, broken.into_iter().map(|e| e.remote_id).collect())
}

#[async_trait::async_trait]
impl Provider for MockProvider {
    async fn folders(&self) -> Result<Vec<RemoteFolder>, ProviderError> {
        let delay = self.lock().folders_delay;
        tokio::time::sleep(delay).await;
        self.enter(Call::Folders, None)?;
        Ok(self.lock().folders.clone())
    }

    async fn profile(&self) -> Result<Profile, ProviderError> {
        self.enter(Call::Profile, None)?;
        let m = self.lock();
        Ok(Profile {
            cursor: SyncCursor(m.history_id.to_string()),
            messages_total: Some(m.messages.len() as u64),
        })
    }

    async fn list(
        &self,
        window: &Window,
        page: Option<&PageToken>,
    ) -> Result<IdPage, ProviderError> {
        // Recorded before `enter`, so `list_tokens` lines up with `backfill_windows`.
        self.lock().list_tokens.push(page.map(|p| p.0.clone()));
        self.enter(Call::Backfill, Some(*window))?;
        let delay = self.lock().page_delay;
        tokio::time::sleep(delay).await;
        let mut m = self.lock();
        let offset = match page {
            None => 0,
            Some(token) => token_offset(&m, window, token)?,
        };
        let mut listed: Vec<&Envelope> = m
            .messages
            .values()
            .filter(|e| window.contains(e.internal_date))
            .collect();
        let spread = m.shuffle_within_ms;
        listed.sort_by_key(|e| {
            let first = m.list_first.iter().position(|id| *id == e.remote_id);
            (
                first.unwrap_or(usize::MAX),
                std::cmp::Reverse(listing_key(e, spread)),
            )
        });
        let size = m.page_size.max(1);
        let ids: Vec<RemoteId> = listed
            .iter()
            .skip(offset)
            .take(size)
            .map(|e| e.remote_id.clone())
            .collect();
        let next = (offset + size < listed.len())
            .then(|| issue_token(m.token_generation, window, offset + size));
        m.pages_served += 1;
        if m.arrive_after_page
            .as_ref()
            .is_some_and(|(n, _)| *n == m.pages_served)
        {
            let (_, newcomer) = m.arrive_after_page.take().unwrap();
            arrive(&mut m, newcomer);
        }
        Ok(IdPage { ids, next })
    }

    fn list_page_size(&self) -> usize {
        self.lock().page_size.max(1)
    }

    async fn changes(&self, cursor: &SyncCursor) -> Result<ChangeSet, ProviderError> {
        self.enter(Call::Changes, None)?;
        let m = self.lock();
        let from: u64 = cursor.0.parse().unwrap();
        if from < m.expired_below {
            return Err(ProviderError::CursorExpired);
        }
        let pending: Vec<&(u64, Change)> = m.history.iter().filter(|(id, _)| *id > from).collect();
        let take = match m.change_page {
            0 => pending.len(),
            page => page.min(pending.len()),
        };
        let cursor = match take < pending.len() {
            true => pending[take - 1].0,
            false => m.history_id,
        };
        let mut set = ChangeSet {
            cursor: SyncCursor(cursor.to_string()),
            more: take < pending.len() || m.always_more,
            ..ChangeSet::default()
        };
        for (_, change) in pending.into_iter().take(take) {
            match change {
                Change::Added(id) if m.broken.contains(id) => set.skipped.push(id.clone()),
                Change::Added(id) => set.added.extend(m.messages.get(id).cloned()),
                Change::Deleted(id) => set.deleted.push(id.clone()),
                Change::Relabel(r) => set.relabeled.push(r.clone()),
            }
        }
        Ok(set)
    }

    fn removal_check(&self, _cursor: &SyncCursor) -> Option<String> {
        self.lock().removal_prefix.clone()
    }

    async fn removed(
        &self,
        _cursor: &SyncCursor,
        held: &[RemoteId],
    ) -> Result<Vec<RemoteId>, ProviderError> {
        self.enter(Call::Removed, None)?;
        let mut m = self.lock();
        m.removals_asked.push(held.to_vec());
        let gone = held.iter().filter(|id| !m.messages.contains_key(*id));
        Ok(gone.cloned().collect())
    }

    async fn body(&self, id: &str) -> Result<Body, ProviderError> {
        self.enter(Call::Body, None)?;
        let delay = {
            let mut m = self.lock();
            m.bodies_in_flight += 1;
            m.max_bodies_in_flight = m.max_bodies_in_flight.max(m.bodies_in_flight);
            m.body_delay
        };
        tokio::time::sleep(delay).await;
        let mut m = self.lock();
        m.bodies_in_flight -= 1;
        if m.broken.contains(id) {
            return Err(ProviderError::permanent("could not read the body"));
        }
        Ok(m.bodies.get(id).cloned().unwrap_or_else(|| Body {
            text: format!("body of {id}"),
            ..Body::default()
        }))
    }

    async fn search(&self, _query: &str, limit: usize) -> Result<Vec<RemoteId>, ProviderError> {
        self.enter(Call::Search, None)?;
        Ok(self
            .lock()
            .search_hits
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    async fn envelopes(&self, ids: &[RemoteId]) -> Result<EnvelopePage, ProviderError> {
        self.enter(Call::Envelopes, None)?;
        let mut m = self.lock();
        m.metadata_gets.extend(ids.iter().cloned());
        let found: Vec<Envelope> = ids
            .iter()
            .filter_map(|id| m.messages.get(id).cloned())
            .collect();
        let (envelopes, skipped) = readable(&m, found);
        Ok(EnvelopePage {
            envelopes,
            skipped,
            next: None,
        })
    }

    async fn apply(
        &self,
        threads: &[ThreadTarget],
        change: &super::Change,
    ) -> Result<(), ProviderError> {
        self.lock().applied.push((threads.to_vec(), change.clone()));
        match super::gmail::actions::gmail_call(change) {
            GmailCall::Trash => self.trash(threads).await,
            GmailCall::Modify { add, remove } => self.modify(threads, &add, &remove).await,
            GmailCall::Return { messages } => self.return_to_inbox(&messages).await,
        }
    }

    async fn apply_with_moves(
        &self,
        threads: &[ThreadTarget],
        change: &super::Change,
    ) -> super::Applied {
        let scripted = self.lock().move_answers.pop_front();
        match scripted {
            Some(answer) => {
                self.lock().applied.push((threads.to_vec(), change.clone()));
                answer
            }
            None => super::Applied::unmoved(self.apply(threads, change).await),
        }
    }

    async fn send(&self, mail: &OutgoingMail) -> Result<SentReceipt, ProviderError> {
        self.send_mail(mail).await
    }

    async fn draft_save(&self, mail: &OutgoingMail) -> Result<SavedDraft, ProviderError> {
        self.save_mail(mail).await.map(SavedDraft::from)
    }

    async fn sent_already(&self, mail: &OutgoingMail) -> Result<bool, ProviderError> {
        Ok(self.find_header(&mail.outgoing.message_id).await?.is_some())
    }

    fn send_consumes_draft(&self) -> bool {
        self.lock().graph_model
    }

    fn forward_carries_originals(&self) -> bool {
        self.lock().graph_model
    }

    fn standing_error(&self) -> Option<ProviderError> {
        self.lock().standing_error.clone()
    }

    async fn attachment(&self, message: &RemoteId, part: &str) -> Result<Vec<u8>, ProviderError> {
        self.enter(Call::Attachment, None)?;
        let m = self.lock();
        m.attachment_bytes
            .get(&(message.clone(), part.to_string()))
            .cloned()
            .ok_or(ProviderError::NotFound)
    }

    async fn draft_delete(&self, draft_id: &str) -> Result<(), ProviderError> {
        self.enter(Call::DraftDelete, None)?;
        let delay = self.lock().action_delay;
        tokio::time::sleep(delay).await;
        drafts::delete(&mut self.lock(), draft_id)
    }

    async fn draft_find(&self, message_id: &str) -> Result<Option<RemoteId>, ProviderError> {
        self.enter(Call::DraftList, None)?;
        Ok(drafts::find(&self.lock(), message_id))
    }
}

#[cfg(test)]
mod tests;
