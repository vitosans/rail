//! An account's calendar client, built beside its mail provider, the token an enable
//! probe reads with, and the meeting-link check both providers' mappers share.

use std::sync::Arc;

use crate::auth::ItemIdCache;
use crate::calendar::change::ChangeScope;
use crate::config::{AccountConfig, AccountKind, Config, General, SecretsBackend};
use crate::paths::Paths;
use crate::provider::ProviderError;
use crate::provider::calendar::{EventTarget, https_link};
use crate::provider::tokens::{AccessTokens, GrantedToken};
use crate::sync::manager::ProviderRequest;
use crate::sync::providers::{gmail_for, graph_for};
use crate::test_support::sample_account;

/// A request for `account` whose every endpoint is unreachable.
fn request(account: AccountConfig, paths: Paths) -> ProviderRequest {
    ProviderRequest {
        paths,
        config: Config {
            general: General {
                secrets: SecretsBackend::File,
                ..General::default()
            },
            ..Config::default()
        },
        account,
        ids: ItemIdCache::default(),
        token_url: Some("http://127.0.0.1:9/token".into()),
        gmail_url: Some("http://127.0.0.1:9/gmail/v1/users/me/".into()),
        graph_url: Some("http://127.0.0.1:9/v1.0/".into()),
        gcal_url: Some("http://127.0.0.1:9/calendar/v3/".into()),
        observer: Arc::new(|_| {}),
    }
}

fn account(kind: AccountKind, calendar: bool) -> AccountConfig {
    AccountConfig {
        kind,
        calendar,
        ..sample_account()
    }
}

#[test]
fn only_an_account_with_its_calendar_on_gets_a_calendar_client() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = || Paths::all_in(tmp.path());
    let built = |kind: AccountKind, calendar: bool| {
        let request = request(account(kind, calendar), paths());
        match kind {
            AccountKind::Gmail => gmail_for(request),
            AccountKind::M365 => graph_for(request),
        }
        .unwrap()
    };
    for kind in [AccountKind::Gmail, AccountKind::M365] {
        assert!(built(kind, false).calendar().is_none(), "{kind:?} off");
        assert!(built(kind, true).calendar().is_some(), "{kind:?} on");
    }
}

#[test]
fn a_google_calendar_root_that_does_not_parse_is_refused_only_when_the_calendar_is_on() {
    let tmp = tempfile::tempdir().unwrap();
    let with_bad_root = |calendar: bool| {
        let mut request = request(
            account(AccountKind::Gmail, calendar),
            Paths::all_in(tmp.path()),
        );
        request.gcal_url = Some("not a url".into());
        gmail_for(request)
    };
    assert!(with_bad_root(false).is_ok());
    assert!(with_bad_root(true).is_err());
}

#[tokio::test]
async fn a_granted_token_is_handed_out_as_is_and_a_refusal_needs_a_new_login() {
    let granted = GrantedToken::new("fresh-access".to_string());
    assert_eq!(granted.token().await, Ok("fresh-access".to_string()));
    let refreshed = granted.refresh().await;
    assert!(
        matches!(refreshed, Err(ProviderError::NeedsAuth { .. })),
        "{refreshed:?}"
    );
    assert_eq!(granted.token().await, Ok("fresh-access".to_string()));
}

#[test]
fn a_target_addresses_its_occurrence_or_its_series_and_refuses_a_series_with_no_id() {
    // Arrange
    let one = EventTarget {
        calendar_remote: "home".to_string(),
        event_remote: "e1_20261203T090000Z".to_string(),
        series_remote: Some("e1".to_string()),
        scope: ChangeScope::One,
    };
    let series = EventTarget {
        scope: ChangeScope::Series,
        ..one.clone()
    };
    let lone = EventTarget {
        series_remote: None,
        ..series.clone()
    };

    // Act
    let addressed = [&one, &series, &lone].map(EventTarget::addressed);

    // Assert
    assert_eq!(
        addressed,
        [
            Ok("e1_20261203T090000Z"),
            Ok("e1"),
            Err(ProviderError::permanent(
                "a change to the whole series names no series"
            )),
        ]
    );
}

/// A user name or password before the host is how a link shows one site and opens another:
/// `https://meet.google.com@evil.example/x` opens `evil.example`.
#[test]
fn a_meeting_link_with_a_user_or_password_is_not_offered() {
    // Arrange
    let disguised = "https://meet.google.com@evil.example/x";
    let with_password = "https://user:pw@meet.google.com/x";
    let empty_password = "https://:pw@meet.google.com/x";
    let plain = "https://meet.google.com/abc-defg-hij";

    // Act
    let links = [disguised, with_password, empty_password, plain].map(https_link);

    // Assert
    assert_eq!(links, [None, None, None, Some(plain.to_string())]);
}
