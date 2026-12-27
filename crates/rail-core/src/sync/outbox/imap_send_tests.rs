//! Outbox worker tests for ImapSmtp two-phase send and Sent-folder retry logic.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use tokio::sync::Notify;

use super::sending_tests::{Harness, queued_draft};
use crate::provider::{
    Body, Change, ChangeSet, EnvelopePage, IdPage, OutgoingMail, PageToken, Profile, Provider,
    ProviderError, RemoteFolder, RemoteId, SavedDraft, SentReceipt, SyncCursor, ThreadTarget,
    Window,
};
use crate::store::outbox::OutboxState;

/// A provider that sends in two phases, as IMAP/SMTP does: `relay_send` is the SMTP
/// submission and `finish_send` the Sent copy. It keeps no memory of what it relayed, so a
/// clone handed to a second worker behaves like the provider of a restarted daemon; only the
/// counters are shared.
#[derive(Clone, Default)]
struct MockTwoPhaseProvider {
    /// How many times a message was submitted over SMTP.
    smtp_sends: Arc<AtomicUsize>,
    /// Whether each relayed message came with a provider draft (`mail.remote`).
    relayed_with_remote: Arc<std::sync::Mutex<Vec<bool>>>,
    finish_calls: Arc<AtomicUsize>,
    /// `finish_send` fails with a transient error while set.
    fail_finish: Arc<AtomicBool>,
    /// `finish_send` fails with a permanent error while set.
    fail_finish_for_good: Arc<AtomicBool>,
    /// `finish_send` signals `in_finish` and then never returns while set: the daemon dies
    /// there.
    hang_in_finish: Arc<AtomicBool>,
    in_finish: Arc<Notify>,
    sent_already_calls: Arc<AtomicUsize>,
    /// What `sent_already` answers; `None` is "not in Sent".
    sent_already_error: Arc<std::sync::Mutex<Option<ProviderError>>>,
}

impl MockTwoPhaseProvider {
    fn new() -> Self {
        Self::default()
    }

    fn smtp_sends(&self) -> usize {
        self.smtp_sends.load(Ordering::SeqCst)
    }

    fn finish_calls(&self) -> usize {
        self.finish_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for MockTwoPhaseProvider {
    async fn folders(&self) -> Result<Vec<RemoteFolder>, ProviderError> {
        Ok(Vec::new())
    }

    async fn profile(&self) -> Result<Profile, ProviderError> {
        Ok(Profile {
            cursor: SyncCursor("test".into()),
            messages_total: Some(0),
        })
    }

    async fn list(
        &self,
        _window: &Window,
        _page: Option<&PageToken>,
    ) -> Result<IdPage, ProviderError> {
        Ok(IdPage {
            ids: Vec::new(),
            next: None,
        })
    }

    fn list_page_size(&self) -> usize {
        100
    }

    async fn changes(&self, _cursor: &SyncCursor) -> Result<ChangeSet, ProviderError> {
        Ok(ChangeSet::default())
    }

    async fn body(&self, _id: &str) -> Result<Body, ProviderError> {
        Err(ProviderError::NotFound)
    }

    async fn search(&self, _query: &str, _limit: usize) -> Result<Vec<RemoteId>, ProviderError> {
        Ok(Vec::new())
    }

    async fn envelopes(&self, _ids: &[RemoteId]) -> Result<EnvelopePage, ProviderError> {
        Ok(EnvelopePage::default())
    }

    async fn apply(
        &self,
        _threads: &[ThreadTarget],
        _change: &Change,
    ) -> Result<(), ProviderError> {
        Ok(())
    }

    /// The worker must never call this for a two-phase provider: it would relay and file
    /// in one step, with nothing recorded in between.
    async fn send(&self, _mail: &OutgoingMail) -> Result<SentReceipt, ProviderError> {
        panic!("a two-phase provider is sent through relay_send and finish_send");
    }

    fn two_phase_send(&self) -> bool {
        true
    }

    async fn relay_send(&self, mail: &OutgoingMail) -> Result<SentReceipt, ProviderError> {
        self.smtp_sends.fetch_add(1, Ordering::SeqCst);
        self.relayed_with_remote
            .lock()
            .unwrap()
            .push(mail.remote.is_some());
        Ok(SentReceipt {
            message_id: Some(mail.outgoing.message_id.clone()),
            thread_id: None,
        })
    }

    async fn finish_send(
        &self,
        _mail: &OutgoingMail,
        receipt: SentReceipt,
    ) -> Result<SentReceipt, ProviderError> {
        self.finish_calls.fetch_add(1, Ordering::SeqCst);
        if self.hang_in_finish.load(Ordering::SeqCst) {
            self.in_finish.notify_one();
            std::future::pending::<()>().await;
        }
        if self.fail_finish_for_good.load(Ordering::SeqCst) {
            return Err(ProviderError::permanent("the Sent mailbox is over quota"));
        }
        if self.fail_finish.load(Ordering::SeqCst) {
            return Err(ProviderError::transient("the Sent copy could not be filed"));
        }
        Ok(receipt)
    }

    async fn draft_save(&self, _mail: &OutgoingMail) -> Result<SavedDraft, ProviderError> {
        Err(ProviderError::NotFound)
    }

    async fn sent_already(&self, _mail: &OutgoingMail) -> Result<bool, ProviderError> {
        self.sent_already_calls.fetch_add(1, Ordering::SeqCst);
        match self.sent_already_error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(false),
        }
    }

    fn send_consumes_draft(&self) -> bool {
        false
    }

    fn forward_carries_originals(&self) -> bool {
        false
    }

    async fn attachment(&self, _message: &RemoteId, _part: &str) -> Result<Vec<u8>, ProviderError> {
        Err(ProviderError::NotFound)
    }

    async fn draft_delete(&self, _draft_id: &str) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn draft_find(&self, _message_id: &str) -> Result<Option<RemoteId>, ProviderError> {
        Ok(None)
    }
}

fn worker_over(h: &Harness, provider: &MockTwoPhaseProvider) -> super::Worker {
    let provider = Arc::new(provider.clone());
    h.rig.worker_on(provider, None, Arc::new(Notify::new()))
}

/// Second review, item 10, the test that gates the merge. The relay accepts the message and
/// the Sent copy fails. The acceptance is in the store, so a daemon restarted from there
/// files the Sent copy and never submits the message a second time.
#[tokio::test]
async fn a_failed_sent_copy_is_finished_after_a_restart_without_a_second_smtp_send() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    provider.fail_finish.store(true, Ordering::SeqCst);
    let (draft, row) = queued_draft(&h, 42, vec![]).await;

    worker_over(&h, &provider).step().await;

    assert_eq!(provider.smtp_sends(), 1, "relayed once");
    assert_eq!(provider.finish_calls(), 1);
    let pending = h.row(row).await.unwrap();
    assert_eq!(pending.state, OutboxState::Pending);
    assert_eq!(pending.attempts, 1);
    assert!(
        pending.relay_accepted_at.is_some(),
        "the acceptance is stored with the row"
    );
    assert!(h.with_store(|s| s.draft(draft).unwrap()).is_some());

    // The daemon restarts: a new worker, a provider with no memory of the relay.
    provider.fail_finish.store(false, Ordering::SeqCst);
    let restarted = worker_over(&h, &provider);
    restarted.recover().await;
    h.advance_past(pending.not_before).await;
    restarted.step().await;

    assert_eq!(provider.smtp_sends(), 1, "no second SMTP send");
    assert_eq!(
        provider.finish_calls(),
        2,
        "only the Sent copy was tried again"
    );
    assert!(h.row(row).await.is_none());
    assert!(h.with_store(|s| s.draft(draft).unwrap()).is_none());
}

/// The daemon dies after the relay accepted the message and before the Sent copy is filed:
/// the row is found in flight at the next start, and still is not relayed again.
#[tokio::test]
async fn a_row_in_flight_after_the_relay_is_not_relayed_again_at_the_next_start() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    provider.hang_in_finish.store(true, Ordering::SeqCst);
    let (_draft, row) = queued_draft(&h, 43, vec![]).await;

    let first = worker_over(&h, &provider);
    let died = tokio::time::timeout(super::tests::WAIT, async {
        tokio::select! {
            _ = first.step() => panic!("the step cannot finish: finish_send hangs"),
            () = provider.in_finish.notified() => {}
        }
    });
    died.await.expect("the worker reaches finish_send");
    drop(first);
    let inflight = h.row(row).await.unwrap();
    assert_eq!(inflight.state, OutboxState::Inflight);
    assert!(inflight.relay_accepted_at.is_some());

    provider.hang_in_finish.store(false, Ordering::SeqCst);
    let restarted = worker_over(&h, &provider);
    restarted.recover_and_step().await;

    assert_eq!(provider.smtp_sends(), 1, "no second SMTP send");
    assert_eq!(provider.finish_calls(), 2);
    assert!(h.row(row).await.is_none());
}

/// First review, must fix 1: a draft that was saved to the server (`mail.remote` is set) is
/// still submitted over SMTP when it is sent.
#[tokio::test]
async fn a_draft_saved_to_the_server_is_still_relayed() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    let (draft, row) = queued_draft(&h, 44, vec![]).await;
    h.with_store(|s| {
        s.conn()
            .execute(
                "UPDATE drafts SET remote_draft_id = 'Drafts:9:1', remote_message_id = 'Drafts:9:1'
                 WHERE id = ?1",
                [draft],
            )
            .unwrap();
    });

    worker_over(&h, &provider).step().await;

    assert_eq!(provider.smtp_sends(), 1);
    assert_eq!(*provider.relayed_with_remote.lock().unwrap(), [true]);
    assert!(h.row(row).await.is_none());
}

/// Second review, item 10: when the Sent mailbox cannot be asked, the answer is not "not
/// sent". The row waits; nothing is relayed until the question can be answered.
#[tokio::test]
async fn a_sent_lookup_that_fails_relays_nothing() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    provider.fail_finish.store(true, Ordering::SeqCst);
    let (_draft, row) = queued_draft(&h, 45, vec![]).await;
    let worker = worker_over(&h, &provider);
    worker.step().await;
    assert_eq!(provider.smtp_sends(), 1);
    // Forget the stored acceptance, as a row written before 0014 would have none: the
    // lookup alone now stands between the retry and a second relay.
    h.with_store(|s| {
        s.conn()
            .execute(
                "UPDATE outbox SET relay_accepted_at = NULL WHERE id = ?1",
                [row],
            )
            .unwrap();
    });
    *provider.sent_already_error.lock().unwrap() =
        Some(ProviderError::transient("IMAP network error"));

    let pending = h.row(row).await.unwrap();
    h.advance_past(pending.not_before).await;
    worker.step().await;

    assert_eq!(provider.sent_already_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.smtp_sends(), 1, "an unanswered lookup is not a no");
    let waiting = h.row(row).await.unwrap();
    assert_eq!(waiting.state, OutboxState::Pending);
    assert_eq!(waiting.attempts, 2);
}

/// A row whose relay accepted the message, left pending by a Sent copy that failed once.
async fn accepted_row(
    h: &Harness,
    provider: &MockTwoPhaseProvider,
    n: i64,
) -> (crate::ops::DraftId, crate::ops::OutboxId) {
    provider.fail_finish.store(true, Ordering::SeqCst);
    let (draft, row) = queued_draft(h, n, vec![]).await;
    worker_over(h, provider).step().await;
    let pending = h.row(row).await.unwrap();
    assert!(pending.relay_accepted_at.is_some());
    provider.fail_finish.store(false, Ordering::SeqCst);
    h.advance_past(pending.not_before).await;
    (draft, row)
}

/// Brief 2, F4: the relay has the message. Whatever fails afterwards, the row is not failed
/// as unsent, the draft does not go back to editing, and nothing is relayed again; at worst
/// the Sent copy is missing.
#[tokio::test]
async fn an_accepted_row_completes_even_when_the_sent_lookup_fails() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    let (draft, row) = accepted_row(&h, &provider, 46).await;
    *provider.sent_already_error.lock().unwrap() = Some(ProviderError::permanent(
        "the Sent mailbox cannot be opened",
    ));

    worker_over(&h, &provider).step().await;

    assert_eq!(provider.smtp_sends(), 1);
    assert!(h.row(row).await.is_none(), "the row is done");
    assert!(h.with_store(|s| s.draft(draft).unwrap()).is_none());
    assert!(h.failures().is_empty(), "{:?}", h.failures());
}

#[tokio::test]
async fn an_accepted_row_completes_even_when_its_attachments_can_no_longer_be_read() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    let (draft, row) = accepted_row(&h, &provider, 47).await;
    h.with_store(|s| {
        s.conn()
            .execute(
                "UPDATE drafts SET attachments_json = 'not json' WHERE id = ?1",
                [draft],
            )
            .unwrap();
    });

    worker_over(&h, &provider).step().await;

    assert_eq!(provider.smtp_sends(), 1);
    assert!(h.row(row).await.is_none(), "the row is done");
    assert!(h.with_store(|s| s.draft(draft).unwrap()).is_none());
    assert!(h.failures().is_empty(), "{:?}", h.failures());
}

/// The Sent copy fails for good right after the relay accepted the message: still a sent
/// message, not a failed row.
#[tokio::test]
async fn a_sent_copy_refused_for_good_after_the_relay_does_not_fail_the_send() {
    let h = Harness::new().await;
    let provider = MockTwoPhaseProvider::new();
    provider.fail_finish_for_good.store(true, Ordering::SeqCst);
    let (draft, row) = queued_draft(&h, 48, vec![]).await;

    worker_over(&h, &provider).step().await;

    assert_eq!(provider.smtp_sends(), 1);
    assert!(h.row(row).await.is_none(), "the row is done");
    assert!(h.with_store(|s| s.draft(draft).unwrap()).is_none());
    assert!(h.failures().is_empty(), "{:?}", h.failures());
}

/// Brief 2, F5: the relay takes the message and the connection drops before its reply. The
/// message may be with the recipient. The Sent mailbox cannot say (it cannot even be
/// reached here), so Rail does not submit it again by itself: the row ends with an error
/// that says so, and however often the worker runs, the server sees one submission.
#[tokio::test]
async fn a_relay_that_drops_its_reply_is_not_asked_a_second_time() {
    use crate::config::model::TlsMode;
    use crate::provider::imap_smtp::smtp_tests::wire::{Quirk, server};
    use crate::provider::imap_smtp::{ImapSmtpProvider, UNCONFIRMED_SEND};

    let h = Harness::new().await;
    let (smtp_port, seen) = server(Quirk::DropAfterData).await;
    let provider = ImapSmtpProvider::new(
        "127.0.0.1".into(),
        9,
        TlsMode::Off,
        "me@example.com".into(),
        crate::ops::Secret::new("pw"),
        "127.0.0.1".into(),
        Some(smtp_port),
        TlsMode::Off,
        Some("me@example.com".into()),
        Some(crate::ops::Secret::new("pw")),
        None,
    );
    let (draft, row) = queued_draft(&h, 49, vec![]).await;
    let worker = h
        .rig
        .worker_on(Arc::new(provider), None, Arc::new(Notify::new()));

    worker.step().await;

    assert_eq!(seen.lock().unwrap().messages.len(), 1);
    let failed = h.row(row).await.unwrap();
    assert_eq!(
        failed.state,
        OutboxState::Failed,
        "not waiting to try again"
    );
    assert_eq!(h.failures()[0].error.message, UNCONFIRMED_SEND);
    assert!(h.with_store(|s| s.draft(draft).unwrap()).is_some());

    h.advance_past(i64::MAX).await;
    worker.step().await;
    assert_eq!(
        seen.lock().unwrap().messages.len(),
        1,
        "exactly one submission"
    );
}
