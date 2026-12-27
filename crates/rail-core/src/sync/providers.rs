//! Building an account's provider by its kind: the factory the daemon's sync manager uses.

use std::sync::Arc;

use url::Url;

use super::manager::ProviderRequest;
use crate::accounts::{endpoints_for_login, login_secret};
use crate::auth::{TokenSource, build_client, http_client, open_secret_store};
use crate::config::{AccountConfig, AccountKind, SyncSettings};
use crate::ops::OpError;
use crate::provider::Provider;
use crate::provider::gmail::{GMAIL_API, GmailProvider};
use crate::provider::graph::{GRAPH_API, GRAPH_CONCURRENCY, GraphProvider};
use crate::provider::http::{ApiClient, Dialect, Quota, api_http_client};
use crate::provider::tokens::OAuthTokens;

/// Graph's pace for one account: quota units a minute (one per request, one per batch item),
/// under Outlook's 10,000 requests per 10 minutes per app and mailbox.
pub const GRAPH_QUOTA_PER_MINUTE: u32 = 900;
/// Units a Graph account may spend at once before the pacing starts.
pub const GRAPH_QUOTA_BURST: u32 = 100;

/// Whether Rail syncs accounts of `kind`: every kind has a provider in this version
/// (`SyncPhase::Unsupported` stays for a kind without one).
pub fn syncs(kind: AccountKind) -> bool {
    matches!(
        kind,
        AccountKind::Gmail | AccountKind::M365 | AccountKind::ImapSmtp
    )
}

/// The account's provider, by its kind.
pub fn provider_for(request: ProviderRequest) -> Result<Arc<dyn Provider>, OpError> {
    match request.account.kind {
        AccountKind::Gmail => gmail_for(request),
        AccountKind::M365 => graph_for(request),
        AccountKind::ImapSmtp => imap_smtp_for(request),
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
    Ok(Arc::new(GmailProvider::new(api)))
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
    Ok(Arc::new(
        GraphProvider::new(api)
            .with_history_days(window_days(&request))
            .with_own_address(&request.account.address),
    ))
}

/// An IMAP/SMTP provider for the account.
pub fn imap_smtp_for(request: ProviderRequest) -> Result<Arc<dyn Provider>, OpError> {
    Ok(Arc::new(imap_smtp_provider(&request)?))
}

fn imap_smtp_provider(
    request: &ProviderRequest,
) -> Result<crate::provider::imap_smtp::ImapSmtpProvider, OpError> {
    use crate::provider::imap_smtp::ImapSmtpProvider;
    let account = &request.account;
    if account.kind != AccountKind::ImapSmtp {
        return Err(OpError::invalid_input(
            "this account is not an IMAP/SMTP account",
        ));
    }
    let host = |host: &Option<String>, key: &str| {
        (host.clone().filter(|h| !h.trim().is_empty()))
            .ok_or_else(|| OpError::invalid_input(format!("missing {key} for IMAP/SMTP account")))
    };
    let (imap_password, smtp_password) = stored_passwords(request)?;
    // Ports and TLS modes through the account's accessors, as `account.validate` reads
    // them: a validated account must sync and send on the ports that were tested.
    let provider = ImapSmtpProvider::new(
        host(&account.imap_host, "imap_host")?,
        account.imap_port(),
        account.imap_tls(),
        account.imap_user().to_string(),
        imap_password,
        host(&account.smtp_host, "smtp_host")?,
        Some(account.smtp_port()),
        account.smtp_tls(),
        Some(account.smtp_user().to_string()),
        smtp_password,
        account.sent_folder.clone(),
    );
    Ok(ImapSmtpProvider {
        append_to_sent: account.append_to_sent.unwrap_or(true),
        ..provider
    })
}

/// The account's IMAP password and, if it may be given one, its SMTP password. Without an
/// SMTP password the account still reads mail; a send is refused (`smtp_transport`).
fn stored_passwords(
    request: &ProviderRequest,
) -> Result<
    (
        crate::ops::Secret<String>,
        Option<crate::ops::Secret<String>>,
    ),
    OpError,
> {
    let secrets = open_secret_store(&request.config, &request.paths, &request.ids);
    let passwords =
        crate::auth::AccountPasswords::read(secrets.as_ref(), &request.account.address)?;
    let imap = passwords.for_imap().cloned().ok_or_else(|| {
        OpError::new(
            crate::ops::ErrorCode::Auth,
            crate::error::ErrorClass::Permanent,
            "no IMAP password stored for this account; run `rail secrets password <account>`",
        )
    })?;
    Ok((imap, passwords.for_smtp().cloned()))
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
    let base = Url::parse(root)
        .map_err(|_| OpError::internal(format!("the {what} API address does not parse")))?;
    Ok(
        ApiClient::new(api_http_client()?, base, Arc::new(OAuthTokens::new(source)))
            .with_observer(request.observer.clone()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ItemIdCache;
    use crate::config::{Config, General, SecretsBackend};
    use crate::paths::Paths;
    use crate::test_support::sample_account;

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
        assert!(
            syncs(AccountKind::Gmail) && syncs(AccountKind::M365) && syncs(AccountKind::ImapSmtp)
        );
    }

    #[test]
    fn imap_smtp_provider_building() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(tmp.path());
        let mut account = sample_account();
        account.kind = AccountKind::ImapSmtp;
        account.imap_host = Some("imap.example.com".into());
        account.smtp_host = Some("smtp.example.com".into());

        // Password not stored yet -> ErrorCode::Auth
        let req = request(account.clone(), paths.clone());
        let err = imap_smtp_for(req).err().expect("auth required");
        assert_eq!(err.code, crate::ops::ErrorCode::Auth);

        // Store password
        let secrets = open_secret_store(
            &Config {
                general: General {
                    secrets: SecretsBackend::File,
                    ..General::default()
                },
                ..Config::default()
            },
            &paths,
            &ItemIdCache::default(),
        );
        secrets
            .set_password(
                &crate::auth::password_key(&account.address, None),
                &crate::ops::Secret::new("testpass".to_string()),
            )
            .unwrap();

        // Now provider_for and imap_smtp_for succeed
        let built = imap_smtp_for(request(account.clone(), paths.clone()));
        assert!(built.is_ok());
        let provider = provider_for(request(account, paths));
        assert!(provider.is_ok());
    }

    /// Second review, must fix 4: the SMTP server gets the `smtp` entry, else the shared
    /// one, and never the entry stored for IMAP only.
    #[test]
    fn the_smtp_server_is_never_given_the_imap_only_password() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(tmp.path());
        let account = AccountConfig {
            kind: AccountKind::ImapSmtp,
            imap_host: Some("imap.example.com".into()),
            smtp_host: Some("relay.example.net".into()),
            ..sample_account()
        };
        let request = request(account.clone(), paths.clone());
        let secrets = open_secret_store(&request.config, &paths, &request.ids);
        let store = |service, password: &str| {
            let key = crate::auth::password_key(&account.address, service);
            secrets
                .set_password(&key, &crate::ops::Secret::new(password))
                .unwrap();
        };
        let smtp_password = |request: &ProviderRequest| {
            let provider = imap_smtp_provider(request).unwrap();
            assert_eq!(provider.password.expose(), "imap-only");
            provider.smtp_password.map(|p| p.expose().to_string())
        };

        store(Some("imap"), "imap-only");
        assert_eq!(smtp_password(&request), None);
        store(None, "shared");
        assert_eq!(smtp_password(&request).as_deref(), Some("shared"));
        store(Some("smtp"), "smtp-only");
        assert_eq!(smtp_password(&request).as_deref(), Some("smtp-only"));
    }

    /// `account.validate` reads ports and TLS modes through `AccountConfig`'s accessors. The
    /// provider must read them the same way, or a validated account syncs on another port.
    #[test]
    fn the_provider_uses_the_ports_and_tls_modes_validation_uses() {
        use crate::config::model::TlsMode;
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(tmp.path());
        for tls in [None, Some(TlsMode::Opportunistic), Some(TlsMode::Off)] {
            let account = AccountConfig {
                kind: AccountKind::ImapSmtp,
                imap_host: Some("imap.example.com".into()),
                smtp_host: Some("smtp.example.com".into()),
                imap_tls: tls,
                smtp_tls: tls,
                ..sample_account()
            };
            let request = request(account.clone(), paths.clone());
            let secrets = open_secret_store(&request.config, &paths, &request.ids);
            let key = crate::auth::password_key(&account.address, None);
            secrets
                .set_password(&key, &crate::ops::Secret::new("pw"))
                .unwrap();

            let provider = imap_smtp_provider(&request).unwrap();

            assert_eq!(provider.imap_port, account.imap_port(), "{tls:?}");
            assert_eq!(provider.imap_tls_mode, account.imap_tls(), "{tls:?}");
            assert_eq!(provider.smtp_port, Some(account.smtp_port()), "{tls:?}");
            assert_eq!(provider.smtp_tls_mode, account.smtp_tls(), "{tls:?}");
        }
    }
}
