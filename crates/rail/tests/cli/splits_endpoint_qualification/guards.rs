use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use rail_core::config::splits::{SetupSettings, SplitEdit};
use rail_core::config::{self, SecretsBackend};
use rail_core::ops::splits::{SplitFeatureState, SplitListRequest, SplitPauseReason};
use rail_core::ops::{ErrorCode, OpError, op};
use rail_core::paths::Paths;
use rail_core::splits::{ConfigRevision, CredentialRef, SplitSetupRecord, hosted_consent};
use wiremock::MockServer;

use super::{
    SECRET, URL_MARKER, assert_logs_clean, command, context, finish, override_expected, process,
    proxy_environment, selected_binary,
};

#[tokio::test]
async fn split_endpoint_binary_guard_executes_context_without_remote_requests() {
    #[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
    let release = super::super::splits::e03::ReleaseArtifact::select().await;
    #[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
    let retained = release.as_ref().map(|artifact| artifact.path());
    #[cfg(not(all(debug_assertions, any(target_os = "linux", target_os = "macos"))))]
    let retained = {
        assert!(
            std::env::var_os("RAIL_E03_RELEASE_BINARY").is_none()
                && std::env::var_os("RAIL_E03_RELEASE_SHA256").is_none(),
            "explicit E03 selection requires a debug macOS/Linux harness"
        );
        None::<&std::path::Path>
    };
    let enabled = override_expected();
    let target = MockServer::start().await;
    let proxy = MockServer::start().await;
    let selected = selected_binary();
    let binary = retained.unwrap_or(&selected);
    for base in invalid_bases(&target.uri()) {
        check_selector(binary, &base, enabled, &proxy.uri()).await;
    }
    assert!(target.received_requests().await.unwrap().is_empty());
    assert!(proxy.received_requests().await.unwrap().is_empty());
    #[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
    if let Some(release) = release {
        release.run(&target, &proxy).await;
    }
}

/// Exercise the actual evaluator factory before giving this executable synthetic keys or mail.
#[cfg(debug_assertions)]
pub(crate) async fn qualify_guarded_binary(binary: &Path) {
    check_selector(
        binary,
        OsStr::new("http://127.0.0.1:1/invalid-override"),
        true,
        "http://127.0.0.1:1",
    )
    .await;
}

const ACCOUNT: &str = "[general]\nsecrets='file'\n[[accounts]]\nkind='gmail'\nname='reader'\naddress='reader@example.test'\nclient_id='synthetic'\n";

async fn check_selector(binary: &Path, base: &OsStr, guarded: bool, proxy: &str) {
    let dir = tempfile::tempdir().unwrap();
    super::super::write_config(&dir, ACCOUNT);
    let paths = Paths::all_in(dir.path());
    let mut command = command(binary, &dir);
    command
        .args(["daemon", "run"])
        .env("RAIL_TEST_JEV_URL", base);
    proxy_environment(&mut command, proxy);
    let child = process::Running::spawn(command);
    let client = context::connect(&paths).await;
    let request = SplitListRequest::default();
    let inactive = context::within(client.call::<op::SplitList>(&request))
        .await
        .unwrap();
    assert_eq!(inactive.feature_state, SplitFeatureState::Disabled);
    configure_empty_account(&paths, &inactive.revision);
    let unapproved = context::within(client.call::<op::SplitList>(&request))
        .await
        .expect("config alone cannot start the evaluator");
    assert_eq!(unapproved.feature_state, SplitFeatureState::SetupRequired);
    let config = config::load(&paths.config_file()).unwrap();
    hosted_consent::record_fixture_consent(&paths, &config.split_inboxes).unwrap();
    let result = context::within(client.call::<op::SplitList>(&request)).await;
    if guarded {
        let Err(error) = result else {
            panic!("active guarded evaluator accepted an invalid endpoint");
        };
        assert_rejection(base, &error);
    } else {
        // A release or ungated debug binary ignores the override. There are no keys
        // or messages in this profile, so it cannot dispatch a request to Jev.
        let status = result
            .expect("ordinary evaluator ignores test endpoints")
            .service_status;
        assert_eq!(
            status.pause_reason,
            Some(SplitPauseReason::CredentialUnavailable)
        );
    }
    context::stop(client).await;
    let output = finish(child, Duration::from_secs(10)).await;
    output.assert_bounded();
    output.assert_redacted();
    assert!(output.status.success(), "fixture daemon exits normally");
    assert_logs_clean(&dir);
}

fn assert_rejection(base: &OsStr, error: &OpError) {
    let (code, message) = if base.to_str().is_some() {
        (
            ErrorCode::Internal,
            "split evaluator could not be initialized",
        )
    } else {
        (ErrorCode::InvalidInput, "invalid split fixture endpoint")
    };
    assert_eq!(error.code, code);
    assert!(
        error.message == message && error.detail.is_none(),
        "selector returns the sanitized endpoint rejection"
    );
}

fn configure_empty_account(paths: &Paths, revision: &ConfigRevision) {
    let path = paths.config_file();
    config::splits::commit(
        &path,
        revision,
        &SplitEdit::Setup {
            record: SplitSetupRecord {
                setup_version: 1,
                credential_backend: SecretsBackend::File,
                credential_ref: CredentialRef::new(),
            },
            settings: SetupSettings {
                accounts: vec!["reader@example.test".into()],
                daily_request_limit: 1,
                enable: true,
            },
        },
    )
    .unwrap();
}

fn invalid_bases(base: &str) -> Vec<std::ffi::OsString> {
    let authority = base.strip_prefix("http://").expect("local fixture origin");
    let mut cases: Vec<std::ffi::OsString> = vec![
        "".into(),
        format!("{base}/{URL_MARKER}").into(),
        format!("{base}/?{URL_MARKER}").into(),
        format!("http://user:{SECRET}@{authority}/").into(),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        cases.push(std::ffi::OsString::from_vec(vec![0xff]));
    }
    cases
}
