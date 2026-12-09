use super::{Config, DaemonContext, ErrorCode, OpError, Ordering, Running, SplitPauseReason};
use super::{SplitRuntime, SplitWrite, Store, lock};

impl SplitRuntime {
    pub(crate) fn request_check(&self) {
        self.check_on_tick.store(true, Ordering::Release);
    }

    pub(crate) fn hosted_accounts(&self) -> Vec<String> {
        lock(&self.hosted_accounts).clone()
    }

    pub(crate) async fn inactive_reason(
        &self,
        ctx: &DaemonContext,
        config: &Config,
    ) -> Result<Option<SplitPauseReason>, OpError> {
        if !config.split_inboxes.enabled {
            return Ok(None);
        }
        if let Err(reason) = config.split_inboxes.validate_setup_settings() {
            return Ok(Some(reason));
        }
        let paths = ctx.paths.clone();
        let config = config.clone();
        ctx.blocking(move || {
            crate::splits::hosted_consent::covers_in_config(&paths, &config)
                .map(|covers| (!covers).then_some(SplitPauseReason::SetupRequired))
                .map_err(|error| {
                    OpError::io(ErrorCode::Store, "reading hosted sorting consent", &error)
                })
        })
        .await
    }

    /// Checked under the same editing lock as setup recording a new grant.
    pub(super) async fn pause_if_inactive(
        &self,
        ctx: &DaemonContext,
        config: &Config,
    ) -> Result<bool, OpError> {
        if config.split_inboxes.enabled {
            self.disabled_checked.store(false, Ordering::Release);
        }
        let reason = match self.inactive_reason(ctx, config).await {
            Ok(reason) => reason,
            Err(error) => {
                self.deactivate(ctx, Some(SplitPauseReason::StorageFailed))
                    .await?;
                return Err(error);
            }
        };
        if config.split_inboxes.enabled && reason.is_none() {
            return Ok(false);
        }
        let needs_revocation = !self.disabled_checked.load(Ordering::Acquire);
        let stopped = self.deactivate(ctx, reason).await;
        if !config.split_inboxes.enabled
            && needs_revocation
            && let Err(error) = super::revoke::revoke(ctx).await
        {
            self.disabled_checked.store(false, Ordering::Release);
            self.request_check();
            return Err(error);
        }
        stopped?;
        self.check_on_tick
            .store(config.split_inboxes.enabled, Ordering::Release);
        Ok(true)
    }

    pub(crate) fn report_reconcile_error(&self, error: &OpError) {
        if error
            .detail
            .as_ref()
            .is_some_and(|detail| detail.get() == "conflict")
        {
            tracing::debug!("split reconciliation superseded by a configuration change");
        } else {
            tracing::warn!(code = ?error.code, "split reconciliation failed; will retry");
            self.request_check();
        }
    }

    /// Called under the editing lock. A restart with a previously enabled store also
    /// withdraws its projection before reporting the feature disabled.
    pub(super) async fn deactivate(
        &self,
        ctx: &DaemonContext,
        reason: Option<SplitPauseReason>,
    ) -> Result<(), OpError> {
        *lock(&self.pause) = reason;
        lock(&self.hosted_accounts).clear();
        if self.disabled_checked.load(Ordering::Acquire) {
            return Ok(());
        }
        let active = self.running.lock().await.take();
        if let Some(active) = active {
            if reason.is_none() {
                ctx.split_sessions.invalidate_consent();
            }
            self.next_epoch();
            *lock(&self.training) = None;
            self.publish_training();
            stop_running(active).await?;
        }
        let db = ctx.paths.db_file();
        if ctx.blocking(move || enabled_projection(&db)).await? {
            let writer = ctx.sync.writer(ctx).await?;
            writer.split_at(SplitWrite::Deactivate, self.now()).await?;
            self.publish(ctx.paths.db_file()).await;
        }
        self.disabled_checked
            .store(reason.is_none(), Ordering::Release);
        Ok(())
    }
}

pub(super) fn split_reader(db: &std::path::Path) -> Result<Option<Store>, OpError> {
    if !db
        .try_exists()
        .map_err(|e| OpError::io(ErrorCode::Store, "checking the mail store", &e))?
    {
        return Ok(None);
    }
    let store = match Store::open_reader(db) {
        Ok(store) => store,
        // The ordinary writer commits each mail migration separately, so a reader
        // can meet any older version. Split storage is installed only at the latest
        // version: an older store without it has no split projection to deactivate.
        // One that an earlier build left with split storage waits for the daemon.
        Err(error @ crate::store::StoreError::NotSetUp { found, expected }) if found < expected => {
            return if Store::split_storage_at(db)? {
                Err(error.into())
            } else {
                Ok(None)
            };
        }
        Err(error) => return Err(error.into()),
    };
    Ok(crate::store::migrations::has_split_storage(store.conn())?.then_some(store))
}

fn enabled_projection(db: &std::path::Path) -> Result<bool, OpError> {
    let Some(store) = split_reader(db)? else {
        return Ok(false);
    };
    if !crate::store::migrations::splits_installed(store.conn())? {
        return Ok(false);
    }
    store
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM split_runtime WHERE enabled=1)",
            [],
            |r| r.get(0),
        )
        .map_err(crate::store::StoreError::from)
        .map_err(OpError::from)
}

pub(super) async fn stop_running(active: Running) -> Result<(), OpError> {
    if let Some(task) = active.rebuild {
        task.abort();
        let _ = task.await;
    }
    active.observer.abort();
    let _ = active.observer.await;
    active.task.shutdown().await
}

pub(super) async fn resume_if_current(
    paths: crate::paths::Paths,
    revision: &crate::splits::ConfigRevision,
    service: &super::SplitService,
    admission: u64,
) -> Result<(), OpError> {
    let expected = revision.clone();
    let permitted = tokio::task::spawn_blocking(move || {
        let (text, config) = crate::config::load_text_or_empty(&paths.config_file())?;
        if crate::splits::ConfigRevision::from_bytes(text.as_bytes()) != expected
            || !config.split_inboxes.enabled
        {
            return Ok(false);
        }
        crate::splits::hosted_consent::covers_in_config(&paths, &config)
            .map_err(|e| OpError::io(ErrorCode::Store, "reading hosted sorting consent", &e))
    })
    .await
    .map_err(|_| OpError::internal("checking split activation failed"))??;
    if !permitted {
        return Err(super::superseded());
    }
    service.resume_reconcile(admission).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::splits::service::SystemClock;

    #[test]
    fn disabled_projection_handles_a_mail_migration_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rail.db");
        let store = Store::open_at_version(&db, 5).unwrap();
        assert!(!enabled_projection(&db).unwrap());
        assert_eq!(store.schema_version().unwrap(), 5);

        store
            .conn()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(enabled_projection(&db).is_err());
    }

    #[test]
    fn store_one_version_behind_without_split_storage_has_nothing_to_deactivate() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rail.db");
        let behind = crate::store::migrations::LATEST_VERSION - 1;
        let store = Store::open_at_version(&db, behind).unwrap();

        assert!(split_reader(&db).unwrap().is_none());
        assert!(!enabled_projection(&db).unwrap());
        assert_eq!(store.schema_version().unwrap(), behind);
    }

    #[test]
    fn store_behind_with_split_storage_waits_for_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rail.db");
        let behind = crate::store::migrations::LATEST_VERSION - 1;
        let store = Store::open_at_version(&db, behind).unwrap();
        let tx = store.conn().unchecked_transaction().unwrap();
        crate::store::migrations::install_foundation_for_test(&tx).unwrap();
        tx.commit().unwrap();

        let error = split_reader(&db)
            .err()
            .expect("split storage must not be skipped");
        assert_eq!(error.class, crate::error::ErrorClass::Transient);
        assert!(enabled_projection(&db).is_err());
    }

    #[tokio::test]
    async fn enabled_config_without_daemon_consent_cannot_start_sorting() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::all_in(dir.path());
        crate::paths::create_private_dir(&paths.config_dir).unwrap();
        let credential = crate::splits::CredentialRef::new();
        let text = format!(
            "[[accounts]]\nname='a'\nkind='gmail'\naddress='a@example.test'\nclient_id='synthetic'\n\
             [split_inboxes]\nenabled=true\naccounts=['a@example.test']\n[split_inboxes.setup]\n\
             setup_version=1\ncredential_backend='file'\ncredential_ref='{credential}'\n"
        );
        std::fs::write(paths.config_file(), text).unwrap();
        let (ctx, _) = crate::test_support::daemon_context(&paths);
        ctx.splits.reconcile(&ctx).await.unwrap();
        assert_eq!(
            ctx.splits.pause_reason().await,
            Some(SplitPauseReason::SetupRequired)
        );
        assert!(ctx.splits.running.lock().await.is_none());
        assert!(ctx.splits.hosted_accounts().is_empty());
        assert!(!paths.db_file().exists());
    }

    #[tokio::test]
    async fn disabled_startup_and_config_checks_do_not_create_an_actor_or_store() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::all_in(dir.path());
        let (mut ctx, _) = crate::test_support::daemon_context(&paths);
        let attempts = Arc::new(AtomicUsize::new(0));
        let observe = attempts.clone();
        ctx.splits = Arc::new(SplitRuntime::new(
            Arc::new(move || {
                observe.fetch_add(1, Ordering::SeqCst);
                Err(OpError::internal("unexpected evaluator construction"))
            }),
            Arc::new(SystemClock),
        ));
        let ctx = Arc::new(ctx);
        ctx.splits.reconcile(&ctx).await.unwrap();
        SplitRuntime::tick(&ctx);
        assert!(lock(&ctx.splits.background).is_none());
        assert!(ctx.splits.running.lock().await.is_none());
        assert!(ctx.splits.hosted_accounts().is_empty());
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
        assert!(!paths.db_file().exists());
    }
}
