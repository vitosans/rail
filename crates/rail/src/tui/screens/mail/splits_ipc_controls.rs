//! Only external evaluation, verification and time are controlled here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use rail_core::auth::jev_key::JevApiKey;
use rail_core::daemon::SplitCredentialVerifier;
use rail_core::splits::jev::{JevError, JevErrorKind};
use rail_core::splits::service::{ServiceClock, SplitEvaluator};
use rail_core::splits::{EvaluationRequest, SplitId, ValidatedBatch};
use tokio::sync::{mpsc, oneshot};

pub(super) const NOW: i64 = 1_700_000_000;

pub(super) struct Clock;

impl ServiceClock for Clock {
    fn now(&self) -> i64 {
        NOW
    }

    fn jitter(&self, _: Duration) -> Duration {
        Duration::ZERO
    }

    fn sleep_until<'life0, 'async_trait>(&'life0 self, deadline: i64) -> BoxFuture<'async_trait, ()>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            if deadline > NOW {
                std::future::pending::<()>().await;
            }
        })
    }
}

pub(super) struct Evaluation {
    pub request: EvaluationRequest,
    reply: oneshot::Sender<Result<ValidatedBatch, JevError>>,
}

impl Evaluation {
    pub fn thread_id(&self) -> i64 {
        self.request.state["messages"][0]["subject"]
            .as_str()
            .unwrap()
            .strip_prefix("ui-ipc-")
            .unwrap()
            .parse()
            .unwrap()
    }

    pub fn succeed(self, probability: f64) {
        let batch = ValidatedBatch {
            mail_evidence: None,
            answers: self
                .request
                .questions
                .keys()
                .map(|id| {
                    let split = id
                        .strip_prefix("split_")
                        .expect("canonical split question prefix")
                        .parse::<SplitId>()
                        .expect("split question identity");
                    assert_eq!(&split.question_id(), id, "canonical question identity");
                    (split, probability)
                })
                .collect(),
            usage: None,
        };
        assert_eq!(batch.answers.len(), self.request.questions.len());
        assert!(
            self.reply.send(Ok(batch)).is_ok(),
            "evaluation is still pending"
        );
    }
}

pub(super) struct Evaluator {
    requests: mpsc::UnboundedSender<Evaluation>,
    pub active: AtomicUsize,
}

impl Evaluator {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Evaluation>) {
        let (requests, receiver) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                requests,
                active: AtomicUsize::new(0),
            }),
            receiver,
        )
    }
}

struct Active<'a>(&'a AtomicUsize);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SplitEvaluator for Evaluator {
    fn evaluate<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        request: &'life1 EvaluationRequest,
        _: &'life2 JevApiKey,
    ) -> BoxFuture<'async_trait, Result<ValidatedBatch, JevError>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.active.fetch_add(1, Ordering::SeqCst);
            let _active = Active(&self.active);
            let (reply, result) = oneshot::channel();
            self.requests
                .send(Evaluation {
                    request: request.clone(),
                    reply,
                })
                .map_err(|_| JevError::new(JevErrorKind::Transport))?;
            result
                .await
                .unwrap_or_else(|_| Err(JevError::new(JevErrorKind::Transport)))
        })
    }
}

pub(super) struct Verifier(AtomicBool);

impl Verifier {
    pub fn new(allow_key_check: bool) -> Self {
        Self(AtomicBool::new(allow_key_check))
    }
}

impl SplitCredentialVerifier for Verifier {
    fn verify<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _: &'life1 JevApiKey,
    ) -> BoxFuture<'async_trait, Result<(), JevError>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async {
            assert!(
                self.0.swap(false, Ordering::SeqCst),
                "only the explicit initial setup may verify a key"
            );
            Ok(())
        })
    }
}
