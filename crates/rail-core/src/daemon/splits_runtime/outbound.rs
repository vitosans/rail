//! Check the current disclosure grant at the last admission point before mail leaves Rail.

use std::sync::Arc;

use async_trait::async_trait;

use super::SplitEvaluator;
use crate::auth::jev_key::JevApiKey;
use crate::config;
use crate::error::ErrorClass;
use crate::paths::Paths;
use crate::splits::hosted_consent;
use crate::splits::jev::JevError;
use crate::splits::{ConfigRevision, EvaluationRequest, ValidatedBatch, normalize_sender};
use crate::store::splits::SplitStoreError;

pub(super) struct HostedEvaluator {
    pub(super) paths: Paths,
    pub(super) inner: Arc<dyn SplitEvaluator>,
}

#[async_trait]
impl SplitEvaluator for HostedEvaluator {
    fn allows_dispatch(
        &self,
        expected: &ConfigRevision,
        account: &str,
    ) -> Result<bool, SplitStoreError> {
        let (text, config) = config::load_text_or_empty(&self.paths.config_file())
            .map_err(|error| SplitStoreError::Storage(error.class()))?;
        let settings = &config.split_inboxes;
        if !settings.enabled
            || ConfigRevision::from_bytes(text.as_bytes()) != *expected
            || !normalize_sender(account)
                .is_ok_and(|mailbox| settings.accounts.contains(&mailbox.address))
        {
            return Ok(false);
        }
        hosted_consent::covers_in_config(&self.paths, &config)
            .map_err(|_| SplitStoreError::Storage(ErrorClass::Transient))
    }

    async fn evaluate(
        &self,
        request: &EvaluationRequest,
        key: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError> {
        self.inner.evaluate(request, key).await
    }
}

#[cfg(test)]
#[path = "outbound_tests.rs"]
mod tests;
