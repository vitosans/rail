//! Building an account's provider by its kind: the factory the daemon's sync manager uses.

use std::sync::Arc;

use url::Url;

use super::manager::ProviderRequest;
use crate::accounts::{endpoints_for_login, login_secret};
use crate::auth::{TokenSource, build_client, http_client, open_secret_store};
use crate::config::{AccountConfig, AccountKind, SyncSettings};
use crate::ops::OpError;
use crate::provider::Provider;
use crate::provider::calendar::CalendarProvider;
use crate::provider::gcal::{GCAL_API, GoogleCalendar};
use crate::provider::gmail::{GMAIL_API, GmailProvider};
use crate::provider::graph::{GRAPH_API, GRAPH_CONCURRENCY, GraphCalendar, GraphProvider};
use crate::provider::http::{ApiClient, Dialect, Quota, SiblingQuota, api_http_client};
use crate::provider::tokens::{GrantedToken, OAuthTokens};

/// Graph's pace for one account: quota units a minute (one per request, one per batch item),
/// under Outlook's 10,000 requests per 10 minutes per app and mailbox.
pub const GRAPH_QUOTA_PER_MINUTE: u32 = 900;
/// Units a Graph account may spend at once before the pacing starts.
pub const GRAPH_QUOTA_BURST: u32 = 100;
/// Google Calendar's pace for one account, apart from Gmail's: requests a minute, under
/// Google's 600 a minute per user.
pub const GCAL_QUOTA_PER_MINUTE: u32 = 500;
/// Requests a Google Calendar account may spend at once before the pacing starts.
pub const GCAL_QUOTA_BURST: u32 = 50;

/// Whether Rail syncs accounts of `kind`: every kind has a provider in this version
/// (`SyncPhase::Unsupported` stays for a kind without one).
pub fn syncs(kind: AccountKind) -> bool {
    matches!(kind, AccountKind::Gmail | AccountKind::M365)
}

/// The account's provider, by its kind.
pub fn provider_for(request: ProviderRequest) -> Result<Arc<dyn Provider>, OpError> {
    match request.account.kind {
        AccountKind::Gmail => gmail_for(request),
        AccountKind::M365 => graph_for(request),
    }
}

/// A Gmail provider for the account.
pub fn gmail_for(request: ProviderRequest) -> Result<Arc<dyn Provider>, OpError> {
    if request.account.kind != AccountKind::Gmail {
        return Err(OpError::invalid_input(
            "this account is not a Gmail account",
        ));
    }
    let root = request.gmail_url.as_deref().unwrap_or(GMAIL_API);
    let api = api_for(&request, root, "Gmail")?;
    let calendar = google_calendar_for(&request, &api)?;
    Ok(Arc::new(GmailProvider::new(api).with_calendar(calendar)))
}

/// The account's Google Calendar client when its calendar is on: a sibling of the Gmail
/// client (the same tokens, HTTP client and limiter) with a quota of its own, and another on
/// Gmail's root and quota that mails an answer to an invitation the calendar does not hold.
pub(super) fn google_calendar_for(
    request: &ProviderRequest,
    gmail: &ApiClient,
) -> Result<Option<Arc<dyn CalendarProvider>>, OpError> {
    if !request.account.calendar {
        return Ok(None);
    }
    let root = request.gcal_url.as_deref().unwrap_or(GCAL_API);
    let quota = Quota::new(GCAL_QUOTA_PER_MINUTE, GCAL_QUOTA_BURST);
    let api = gmail.sibling(
        api_root(root, "Google Calendar")?,
        Dialect::GoogleCalendar,
        SiblingQuota::Own(quota),
    );
    let gmail_root = api_root(request.gmail_url.as_deref().unwrap_or(GMAIL_API), "Gmail")?;
    let mail = gmail.sibling(gmail_root, Dialect::Google, SiblingQuota::Shared);
    let account = &request.account;
    let calendar =
        GoogleCalendar::new(api).with_mail(mail, &account.address, account.from_name.as_deref());
    Ok(Some(Arc::new(calendar)))
}

/// A Microsoft 365 provider for the account: Graph's dialect, four requests in flight,
/// Graph's pace, and initial deltas within the account's `history_days`.
pub fn graph_for(request: ProviderRequest) -> Result<Arc<dyn Provider>, OpError> {
    if request.account.kind != AccountKind::M365 {
        return Err(OpError::invalid_input(
            "this account is not a Microsoft 365 account",
        ));
    }
    let root = request.graph_url.as_deref().unwrap_or(GRAPH_API);
    let api = api_for(&request, root, "Microsoft Graph")?
        .with_dialect(Dialect::Graph)
        .with_concurrency(GRAPH_CONCURRENCY)
        .with_quota(Quota::new(GRAPH_QUOTA_PER_MINUTE, GRAPH_QUOTA_BURST));
    let calendar = graph_calendar_for(&request, &api, root)?;
    Ok(Arc::new(
        GraphProvider::new(api)
            .with_history_days(window_days(&request))
            .with_own_address(&request.account.address)
            .with_calendar(calendar),
    ))
}

/// The account's Outlook calendar client when its calendar is on: a sibling of the mail
/// client at the same root, sharing its four-request limiter and its quota, since Outlook
/// counts both per app and mailbox.
fn graph_calendar_for(
    request: &ProviderRequest,
    mail: &ApiClient,
    root: &str,
) -> Result<Option<Arc<dyn CalendarProvider>>, OpError> {
    if !request.account.calendar {
        return Ok(None);
    }
    let api = mail.sibling(
        api_root(root, "Microsoft Graph")?,
        Dialect::GraphCalendar,
        SiblingQuota::Shared,
    );
    Ok(Some(Arc::new(GraphCalendar::new(api))))
}

/// A calendar client of its own on a token just granted, for turning the calendar on: the
/// dialect, root and pace a syncing account's calendar gets, and a token that is never
/// refreshed. `gcal_url` and `graph_url` are the debug-build roots used instead of the real ones.
pub(crate) fn calendar_probe(
    kind: AccountKind,
    access: String,
    gcal_url: Option<&str>,
    graph_url: Option<&str>,
) -> Result<Arc<dyn CalendarProvider>, OpError> {
    let tokens = Arc::new(GrantedToken::new(access));
    let probe: Arc<dyn CalendarProvider> = match kind {
        AccountKind::Gmail => {
            let root = api_root(gcal_url.unwrap_or(GCAL_API), "Google Calendar")?;
            let api = ApiClient::new(api_http_client()?, root, tokens)
                .with_dialect(Dialect::GoogleCalendar)
                .with_quota(Quota::new(GCAL_QUOTA_PER_MINUTE, GCAL_QUOTA_BURST));
            Arc::new(GoogleCalendar::new(api))
        }
        AccountKind::M365 => {
            let root = api_root(graph_url.unwrap_or(GRAPH_API), "Microsoft Graph")?;
            let api = ApiClient::new(api_http_client()?, root, tokens)
                .with_dialect(Dialect::GraphCalendar)
                .with_concurrency(GRAPH_CONCURRENCY)
                .with_quota(Quota::new(GRAPH_QUOTA_PER_MINUTE, GRAPH_QUOTA_BURST));
            Arc::new(GraphCalendar::new(api))
        }
    };
    Ok(probe)
}

/// The account's `history_days` as its engine gets it: `SyncSettings` from the same config
/// the request carries. A provider whose window were narrower than the engine's would let
/// the caught-up sweep delete the stored mail between the two cutoffs.
pub(crate) fn window_days(request: &ProviderRequest) -> u32 {
    SyncSettings::for_account(&request.config.general, &request.account).history_days
}

/// The API client for the account at `root`, refreshing its tokens through the configured
/// secret store. The client secret (an `op://` reference is read now) stays in the OAuth
/// client.
fn api_for(request: &ProviderRequest, root: &str, what: &str) -> Result<ApiClient, OpError> {
    let secret = login_secret(&request.account, &request.config, &request.paths)?;
    let account = AccountConfig {
        client_secret: secret.map(|s| s.expose().to_string()),
        ..request.account.clone()
    };
    let endpoints = endpoints_for_login(&account, request.token_url.as_deref());
    let client = build_client(&account, &endpoints, None)?;
    let secrets = open_secret_store(&request.config, &request.paths, &request.ids);
    let source = TokenSource::new(account.address.clone(), client, http_client()?, secrets);
    let base = api_root(root, what)?;
    Ok(
        ApiClient::new(api_http_client()?, base, Arc::new(OAuthTokens::new(source)))
            .with_observer(request.observer.clone()),
    )
}

/// The API root `root` as a URL; `what` names the API in the refusal.
fn api_root(root: &str, what: &str) -> Result<Url, OpError> {
    Url::parse(root)
        .map_err(|_| OpError::internal(format!("the {what} API address does not parse")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ItemIdCache;
    use crate::config::{Config, General, SecretsBackend};
    use crate::paths::Paths;
    use crate::provider::ProviderError;
    use crate::provider::tokens::FixedTokens;
    use crate::test_support::sample_account;
    use reqwest::StatusCode;
    use wiremock::{Mock, MockServer, ResponseTemplate};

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

    #[test]
    fn a_microsoft_account_gets_no_provider() {
        let tmp = tempfile::tempdir().unwrap();
        let account = AccountConfig {
            kind: AccountKind::M365,
            ..sample_account()
        };
        let err = gmail_for(request(account, Paths::all_in(tmp.path())))
            .err()
            .expect("refused");
        assert_eq!(err.code, crate::ops::ErrorCode::InvalidInput);
    }

    #[test]
    fn a_gmail_account_builds_without_touching_the_network() {
        let tmp = tempfile::tempdir().unwrap();
        let built = gmail_for(request(sample_account(), Paths::all_in(tmp.path())));
        assert!(built.is_ok());
        let mut bad = request(sample_account(), Paths::all_in(tmp.path()));
        bad.gmail_url = Some("not a url".into());
        assert!(gmail_for(bad).is_err());
    }

    #[test]
    fn each_kind_gets_its_provider_without_touching_the_network() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = || Paths::all_in(tmp.path());
        let m365 = AccountConfig {
            kind: AccountKind::M365,
            ..sample_account()
        };
        assert!(provider_for(request(sample_account(), paths())).is_ok());
        assert!(provider_for(request(m365.clone(), paths())).is_ok());
        let refused = graph_for(request(sample_account(), paths()))
            .err()
            .expect("a Gmail account is not Graph's");
        assert_eq!(refused.code, crate::ops::ErrorCode::InvalidInput);
        let mut bad = request(m365, paths());
        bad.graph_url = Some("not a url".into());
        assert!(graph_for(bad).is_err());
        assert!(syncs(AccountKind::Gmail) && syncs(AccountKind::M365));
    }

    #[tokio::test]
    async fn each_microsoft_365_calendar_client_reads_a_changed_copy_as_a_conflict() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::path("/v1.0/me/calendars"))
            .respond_with(ResponseTemplate::new(StatusCode::PRECONDITION_FAILED))
            .mount(&server)
            .await;
        let root = format!("{}/v1.0/", server.uri());
        let tmp = tempfile::tempdir().unwrap();
        let account = AccountConfig {
            kind: AccountKind::M365,
            calendar: true,
            ..sample_account()
        };
        let syncing = request(account, Paths::all_in(tmp.path()));
        let base = Url::parse(&root).unwrap();
        let mail = ApiClient::new(api_http_client().unwrap(), base, FixedTokens::new(["t"]))
            .with_dialect(Dialect::Graph);
        let calendar = graph_calendar_for(&syncing, &mail, &root).unwrap();
        let probe = calendar_probe(AccountKind::M365, "t".into(), None, Some(&root)).unwrap();
        for client in [calendar.expect("its calendar is on"), probe] {
            let error = client.calendars().await.unwrap_err();
            assert_eq!(error, ProviderError::Conflict);
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}
