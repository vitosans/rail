//! What every handler runs against: the paths, the shared HTTP client, the browser opener and
//! the daemon's in-memory state.

use std::sync::{Arc, Mutex, PoisonError};

use url::Url;

use super::handlers::inline_refresh::InlineRefreshes;
use super::pending::PendingTable;
use crate::auth::{ItemIdCache, http_client};
use crate::config::lock::lock_config;
use crate::ops::{BrowserEnv, ErrorCode, OpError};
use crate::paths::Paths;
use crate::sync::SyncManager;

/// Starts the browser on a URL. Injected so tests never start a real one; the binary passes
/// its opener, which honours `RAIL_TEST_OPENER` in debug builds.
/// It gets the display and browser of the client that began the login.
pub type Opener = Arc<dyn Fn(&Url, &BrowserEnv) -> std::io::Result<()> + Send + Sync>;

pub struct DaemonContext {
    pub paths: Paths,
    /// Token requests and preset fetches: timeouts set, redirects off.
    pub http: reqwest::Client,
    pub opener: Opener,
    /// Remote pictures for the reader: https from public addresses only.
    pub(crate) remote: super::RemoteFetch,
    /// A token endpoint used instead of the provider's: a debug-build test hook, compiled out of
    /// release builds so nothing can redirect a real login.
    #[cfg(debug_assertions)]
    token_url: Option<String>,
    /// The Gmail API root used instead of Google's: a debug-build test hook like `token_url`.
    #[cfg(debug_assertions)]
    gmail_url: Option<String>,
    /// The Graph API root used instead of Microsoft's: a debug-build test hook like `token_url`.
    #[cfg(debug_assertions)]
    graph_url: Option<String>,
    /// The Google Calendar API root used instead of Google's: a debug-build test hook like
    /// `token_url`. Graph's calendar is under `graph_url`.
    #[cfg(debug_assertions)]
    gcal_url: Option<String>,
    /// One sync engine per configured account, their writer and status board.
    pub(crate) sync: SyncManager,
    /// One split scheduler and connection-owned setup sessions for this daemon.
    pub(crate) splits: Arc<super::splits_runtime::SplitRuntime>,
    pub(crate) split_sessions: Arc<super::handlers::splits_setup::Sessions>,
    #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
    pub(crate) split_verifier: Option<Arc<dyn super::splits_verifier::SplitCredentialVerifier>>,
    /// 1Password item ids, kept for the daemon's lifetime.
    pub(crate) op_ids: ItemIdCache,
    /// Held by every handler that writes config.toml or moves tokens, so two front ends can
    /// never interleave their writes.
    config_lock: Mutex<()>,
    /// Logins and consents waiting on the user.
    pub(crate) pending: PendingTable,
    /// Messages whose body `attachment.image` fetched again for a missing Content-ID.
    pub(crate) inline_refreshes: InlineRefreshes,
    /// Tests hold a save at its start to prove a disconnect cannot stop it.
    #[cfg(any(test, feature = "test-gates"))]
    pub save_gate: Arc<SaveGate>,
    /// Tests hold begins after their loopback is bound to prove the cap holds under a burst.
    #[cfg(any(test, feature = "test-gates"))]
    pub begin_gate: Arc<BeginGate>,
}

/// A test hook: when armed, every begin counts itself in `reached` and waits for `open`.
#[cfg(any(test, feature = "test-gates"))]
pub struct BeginGate {
    pub armed: std::sync::atomic::AtomicBool,
    pub reached: tokio::sync::Semaphore,
    pub open: tokio::sync::watch::Sender<bool>,
    /// The login URL of every begin that reached the gate.
    pub urls: Mutex<Vec<Url>>,
}

#[cfg(any(test, feature = "test-gates"))]
impl Default for BeginGate {
    fn default() -> Self {
        Self {
            armed: std::sync::atomic::AtomicBool::new(false),
            reached: tokio::sync::Semaphore::new(0),
            open: tokio::sync::watch::Sender::new(false),
            urls: Mutex::new(Vec::new()),
        }
    }
}

#[cfg(any(test, feature = "test-gates"))]
impl BeginGate {
    pub(crate) async fn pass(&self, url: &Url) {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            self.urls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(url.clone());
            self.reached.add_permits(1);
            let mut open = self.open.subscribe();
            let _ = open.wait_for(|open| *open).await;
        }
    }
}

/// A test hook: when armed, every save signals `reached` and waits for `release`.
#[cfg(any(test, feature = "test-gates"))]
#[derive(Default)]
pub struct SaveGate {
    pub armed: std::sync::atomic::AtomicBool,
    pub reached: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

#[cfg(any(test, feature = "test-gates"))]
impl SaveGate {
    pub(crate) async fn pass(&self) {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            self.reached.notify_one();
            self.release.notified().await;
        }
    }
}

#[cfg(all(debug_assertions, feature = "test-gates"))]
fn split_fixture_base() -> Result<Option<String>, OpError> {
    std::env::var_os("RAIL_TEST_JEV_URL")
        .map(|base| {
            base.into_string()
                .map_err(|_| OpError::invalid_input("invalid split fixture endpoint"))
        })
        .transpose()
}

fn split_evaluator() -> Result<Arc<dyn crate::splits::service::SplitEvaluator>, OpError> {
    use crate::splits::jev::ReqwestTransport;

    let invalid = || OpError::internal("split evaluator could not be initialized");
    #[cfg(all(debug_assertions, feature = "test-gates"))]
    if let Some(base) = split_fixture_base()? {
        let transport = ReqwestTransport::for_loopback_fixture(&base).map_err(|_| invalid())?;
        return Ok(Arc::new(crate::splits::jev::JevClient::new(transport)));
    }
    let transport = ReqwestTransport::new().map_err(|_| invalid())?;
    Ok(Arc::new(crate::splits::jev::JevClient::new(transport)))
}

impl DaemonContext {
    pub(crate) fn split_verifier(
        &self,
    ) -> Result<Arc<dyn super::splits_verifier::SplitCredentialVerifier>, OpError> {
        use super::splits_verifier::ModelsVerifier;
        #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
        if let Some(verifier) = &self.split_verifier {
            return Ok(verifier.clone());
        }
        #[cfg(all(debug_assertions, feature = "test-gates"))]
        if let Some(base) = split_fixture_base()? {
            return Ok(Arc::new(ModelsVerifier::for_loopback_fixture(&base)?));
        }
        Ok(Arc::new(ModelsVerifier::new()?))
    }

    pub fn new(paths: Paths, opener: Opener) -> Result<Self, OpError> {
        Ok(Self {
            paths,
            http: http_client()?,
            opener,
            remote: super::RemoteFetch::new()?,
            #[cfg(debug_assertions)]
            token_url: None,
            #[cfg(debug_assertions)]
            gmail_url: None,
            #[cfg(debug_assertions)]
            graph_url: None,
            #[cfg(debug_assertions)]
            gcal_url: None,
            sync: SyncManager::new(Arc::new(crate::sync::providers::provider_for)),
            splits: Arc::new(super::splits_runtime::SplitRuntime::new(
                Arc::new(split_evaluator),
                Arc::new(crate::splits::service::SystemClock),
            )),
            split_sessions: Arc::default(),
            #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
            split_verifier: None,
            op_ids: ItemIdCache::default(),
            config_lock: Mutex::new(()),
            pending: PendingTable::default(),
            inline_refreshes: InlineRefreshes::default(),
            #[cfg(any(test, feature = "test-gates"))]
            save_gate: Arc::new(SaveGate::default()),
            #[cfg(any(test, feature = "test-gates"))]
            begin_gate: Arc::new(BeginGate::default()),
        })
    }

    /// Replace only split evaluation, time and credential verification in synthetic tests.
    #[cfg(any(test, all(debug_assertions, feature = "test-gates")))]
    pub fn with_split_dependencies(
        mut self,
        evaluator: Arc<dyn crate::splits::service::SplitEvaluator>,
        clock: Arc<dyn crate::splits::service::ServiceClock>,
        verifier: Arc<dyn super::splits_verifier::SplitCredentialVerifier>,
    ) -> Self {
        self.splits = Arc::new(super::splits_runtime::SplitRuntime::new(
            Arc::new(move || Ok(evaluator.clone())),
            clock,
        ));
        self.split_verifier = Some(verifier);
        self
    }

    /// Shorten how long a failed inline-picture body refresh is shared before a retry.
    #[cfg(test)]
    pub(crate) fn with_inline_refresh_cooldown(mut self, cooldown: std::time::Duration) -> Self {
        self.inline_refreshes = InlineRefreshes::with_cooldown(cooldown);
        self
    }

    /// Replace the provider's token endpoint. Honoured in debug builds only.
    #[cfg_attr(not(debug_assertions), allow(unused_mut, unused_variables))]
    pub fn with_token_url(mut self, token_url: Option<String>) -> Self {
        #[cfg(debug_assertions)]
        {
            self.token_url = token_url;
        }
        self
    }

    /// The token endpoint override, if the hook is set and this is a debug build.
    pub(crate) fn token_url(&self) -> Option<&str> {
        #[cfg(debug_assertions)]
        {
            self.token_url.as_deref()
        }
        #[cfg(not(debug_assertions))]
        {
            None
        }
    }

    /// Replace the Gmail API root. Honoured in debug builds only.
    #[cfg_attr(not(debug_assertions), allow(unused_mut, unused_variables))]
    pub fn with_gmail_url(mut self, gmail_url: Option<String>) -> Self {
        #[cfg(debug_assertions)]
        {
            self.gmail_url = gmail_url;
        }
        self
    }

    /// The Gmail API root override, if the hook is set and this is a debug build.
    pub(crate) fn gmail_url(&self) -> Option<&str> {
        #[cfg(debug_assertions)]
        {
            self.gmail_url.as_deref()
        }
        #[cfg(not(debug_assertions))]
        {
            None
        }
    }

    /// Replace the Graph API root. Honoured in debug builds only.
    #[cfg_attr(not(debug_assertions), allow(unused_mut, unused_variables))]
    pub fn with_graph_url(mut self, graph_url: Option<String>) -> Self {
        #[cfg(debug_assertions)]
        {
            self.graph_url = graph_url;
        }
        self
    }

    /// The Graph API root override, if the hook is set and this is a debug build.
    pub(crate) fn graph_url(&self) -> Option<&str> {
        #[cfg(debug_assertions)]
        {
            self.graph_url.as_deref()
        }
        #[cfg(not(debug_assertions))]
        {
            None
        }
    }

    /// Replace the Google Calendar API root. Honoured in debug builds only.
    #[cfg(debug_assertions)]
    #[must_use]
    pub fn with_gcal_url(mut self, gcal_url: Option<String>) -> Self {
        self.gcal_url = gcal_url;
        self
    }

    /// A release build ignores the hook.
    #[cfg(not(debug_assertions))]
    #[must_use]
    pub fn with_gcal_url(self, _gcal_url: Option<String>) -> Self {
        self
    }

    /// The Google Calendar API root override, if the hook is set and this is a debug build.
    pub(crate) fn gcal_url(&self) -> Option<&str> {
        #[cfg(debug_assertions)]
        {
            self.gcal_url.as_deref()
        }
        #[cfg(not(debug_assertions))]
        {
            None
        }
    }

    /// Fetch remote pictures with `remote` instead (tests: one that takes loopback).
    #[cfg(any(test, feature = "test-gates"))]
    pub fn with_remote_fetch(mut self, remote: super::RemoteFetch) -> Self {
        self.remote = remote;
        self
    }

    /// Build every account's provider with `factory` instead of Gmail's (tests).
    #[cfg(any(test, feature = "test-gates"))]
    pub fn with_provider_factory(mut self, factory: crate::sync::ProviderFactory) -> Self {
        self.sync = SyncManager::new(factory);
        self
    }

    /// Logins and consents waiting on a browser or saving.
    pub(crate) fn pending_count(&self) -> usize {
        self.pending.active()
    }

    /// Run synchronous file, store or secret-store work on the blocking pool. Once started it
    /// runs to completion, even if the request that asked for it is dropped.
    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, OpError> + Send + 'static,
    ) -> Result<T, OpError> {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|e| OpError::internal(format!("blocking task failed: {e}")))?
    }

    /// `blocking`, holding the config lock for the whole of `work`.
    pub(crate) async fn write_locked<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&DaemonContext) -> Result<T, OpError> + Send + 'static,
    ) -> Result<T, OpError> {
        let ctx = self.clone();
        // Own the continuation independently of the requesting connection. Once the
        // blocking file write starts, its gate must stay closed until it finishes.
        tokio::spawn(async move {
            ctx.splits.close_gate().await?;
            let editing = ctx.splits.editing.lock().await;
            ctx.splits.close_gate().await?;
            let writing = ctx.clone();
            let result = ctx
                .blocking(move || {
                    let _guard = writing
                        .config_lock
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let _file = lock_config(&writing.paths.config_file()).map_err(|e| {
                        OpError::io(ErrorCode::Config, "locking the config file", &e)
                    })?;
                    work(&writing)
                })
                .await;
            drop(editing);
            // A committed file remains committed when applying it must be retried.
            if let Err(error) = ctx.splits.reconcile(&ctx).await {
                ctx.splits.report_reconcile_error(&error);
            }
            result
        })
        .await
        .map_err(|_| OpError::internal("configuration write task stopped"))?
    }
}
