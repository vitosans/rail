//! One bounded learner per live split service. Actor and writer operations
//! only enqueue a wake or commit a version-checked result.
use std::time::Duration;
use std::{path::PathBuf, sync::Arc};
use tokio::{sync::mpsc, task::JoinHandle};

use super::{
    OpError, ServiceClock, SplitWrite, WriterHandle,
    support::{read, stopped},
};
use crate::store::splits::reward;

pub(super) fn spawn(
    db: PathBuf,
    writer: WriterHandle,
    clock: Arc<dyn ServiceClock>,
) -> (mpsc::Sender<()>, JoinHandle<()>) {
    let (wake, mut inbox) = mpsc::channel(1);
    let task = tokio::spawn(async move {
        let mut point_first = false;
        while inbox.recv().await.is_some() {
            let mut retry = Duration::from_secs(1);
            loop {
                match step(&db, &writer, clock.as_ref(), point_first).await {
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
) -> Result<bool, OpError> {
    if point_first && point(db, writer, clock).await? {
        return Ok(true);
    }
    if let Some(batch) = read(db.to_owned(), reward::candidate).await? {
        let (model, _) = tokio::task::spawn_blocking(move || batch.train_with_status())
            .await
            .map_err(|_| stopped())?;
        writer
            .split_at(
                SplitWrite::PublishRewardModel {
                    model: Box::new(model),
                },
                clock.now(),
            )
            .await?;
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
