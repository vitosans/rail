//! One bounded learner per live split service. Actor and writer operations
//! only enqueue a wake or commit a version-checked result.
use std::time::Duration;
use std::{path::PathBuf, sync::Arc};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

use super::{
    OpError, ServiceClock, SplitWrite, WriterHandle,
    support::{read, stopped},
};
use crate::ops::daemon::SplitTrainingStatus;
use crate::store::splits::{SplitWriteOutcome, reward};

#[derive(Default)]
pub(crate) struct TrainingProgress {
    pub active: bool,
    pub last_published: Option<SplitTrainingStatus>,
}

/// A failed write or canceled worker also ends the visible training interval.
struct ActiveFit<'a> {
    progress: &'a watch::Sender<TrainingProgress>,
    published: Option<SplitTrainingStatus>,
}

impl<'a> ActiveFit<'a> {
    fn start(progress: &'a watch::Sender<TrainingProgress>) -> Self {
        progress.send_modify(|state| state.active = true);
        Self {
            progress,
            published: None,
        }
    }
}

impl Drop for ActiveFit<'_> {
    fn drop(&mut self) {
        self.progress.send_modify(|state| {
            state.active = false;
            if let Some(report) = self.published.take() {
                state.last_published = Some(report);
            }
        });
    }
}

pub(super) fn spawn(
    db: PathBuf,
    writer: WriterHandle,
    clock: Arc<dyn ServiceClock>,
    training: watch::Sender<TrainingProgress>,
) -> (mpsc::Sender<()>, JoinHandle<()>) {
    let (wake, mut inbox) = mpsc::channel(1);
    let task = tokio::spawn(async move {
        let mut point_first = false;
        while inbox.recv().await.is_some() {
            let mut retry = Duration::from_secs(1);
            loop {
                match step(&db, &writer, clock.as_ref(), point_first, &training).await {
                    Ok(false) => break,
                    Ok(true) => {
                        point_first = !point_first;
                        retry = Duration::from_secs(1);
                        tokio::task::yield_now().await;
                    }
                    Err(error) => {
                        tracing::warn!(class=?error.class,"local split learning deferred");
                        if error.class != crate::error::ErrorClass::Transient {
                            // Permanent storage errors are retried on a new wake or startup.
                            break;
                        }
                        tokio::time::sleep(retry).await;
                        retry = (retry * 2).min(Duration::from_secs(30));
                    }
                }
            }
        }
    });
    (wake, task)
}

async fn step(
    db: &std::path::Path,
    writer: &WriterHandle,
    clock: &dyn ServiceClock,
    point_first: bool,
    training: &watch::Sender<TrainingProgress>,
) -> Result<bool, OpError> {
    if point_first && point(db, writer, clock).await? {
        return Ok(true);
    }
    if let Some(batch) = read(db.to_owned(), reward::candidate).await? {
        let mut active = batch.needs_fit().then(|| ActiveFit::start(training));
        #[cfg(any(test, feature = "test-gates"))]
        training_latch().await;
        let (model, status) = tokio::task::spawn_blocking(move || batch.train_with_status())
            .await
            .map_err(|_| stopped())?;
        let result = writer
            .split_at(
                SplitWrite::PublishRewardModel {
                    model: Box::new(model),
                },
                clock.now(),
            )
            .await?;
        if matches!(result, SplitWriteOutcome::Applied(true))
            && let Some(active) = &mut active
        {
            active.published = status;
        }
        return Ok(true);
    }
    if point_first {
        Ok(false)
    } else {
        point(db, writer, clock).await
    }
}

async fn point(
    db: &std::path::Path,
    writer: &WriterHandle,
    clock: &dyn ServiceClock,
) -> Result<bool, OpError> {
    let Some(point) = read(db.to_owned(), reward::pending_point).await? else {
        return Ok(false);
    };
    writer
        .split_at(
            SplitWrite::ApplyRewardPoint {
                point: Box::new(point),
            },
            clock.now(),
        )
        .await?;
    Ok(true)
}

#[cfg(any(test, feature = "test-gates"))]
async fn training_latch() {
    let Some(dir) = std::env::var_os("RAIL_TEST_SPLIT_LEARN_LATCH_DIR").map(PathBuf::from) else {
        return;
    };
    if !dir.join("arm").is_file() {
        return;
    }
    // Claim only this run's armed latch; no DB connection or writer lock is held.
    if std::fs::rename(dir.join("arm"), dir.join("entered")).is_err() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(30), async {
        while !dir.join("release").is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}
