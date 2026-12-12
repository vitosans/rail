use oauth2::AuthType;
use url::Url;

use crate::config::AccountKind;

/// Gmail API scope for reading and modifying mail.
pub const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

/// Google Calendar scopes a calendar account adds: events, and the calendar list, which
/// `calendar.events` alone cannot read.
pub const GOOGLE_CALENDAR_SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/calendar.events",
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
];

/// The Microsoft Graph scope a calendar account adds.
pub const GRAPH_CALENDAR_SCOPE: &str = "https://graph.microsoft.com/Calendars.ReadWrite";

/// Microsoft Graph delegated scopes Rail asks for.
pub const GRAPH_SCOPES: [&str; 4] = [
    "https://graph.microsoft.com/Mail.ReadWrite",
    "https://graph.microsoft.com/Mail.Send",
    "https://graph.microsoft.com/User.Read",
    "offline_access",
];

/// The scope the v2 admin-consent endpoint takes: every permission the app registration lists.
pub const ADMIN_CONSENT_SCOPE: &str = "https://graph.microsoft.com/.default";

const MICROSOFT_AUTHORITY: &str = "https://login.microsoftonline.com/";

/// Authority aliases that name no single organisation, so no admin can consent through them.
const MULTI_TENANT_ALIASES: [&str; 3] = ["common", "organizations", "consumers"];

/// Provider-specific OAuth endpoints and parameters.
#[derive(Debug, Clone)]
pub struct OAuthEndpoints {
    pub auth_url: String,
    pub token_url: String,
    pub scopes: Vec<String>,
    pub auth_type: AuthType,
    /// Extra query parameters on the authorization URL.
    pub extra_auth_params: Vec<(String, String)>,
}

/// Endpoints for an account kind; `tenant` only applies to Microsoft 365.
pub fn endpoints_for(kind: AccountKind, tenant: Option<&str>) -> OAuthEndpoints {
    match kind {
        AccountKind::Gmail => OAuthEndpoints {
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token_url: "https://oauth2.googleapis.com/token".to_string(),
            scopes: vec![GMAIL_SCOPE.to_string()],
            auth_type: AuthType::BasicAuth,
            // Google only issues a refresh token with offline access and an explicit consent prompt.
            extra_auth_params: vec![
                ("access_type".to_string(), "offline".to_string()),
                ("prompt".to_string(), "consent".to_string()),
            ],
        },
        AccountKind::M365 => {
            let tenant = tenant.unwrap_or("common");
            OAuthEndpoints {
                auth_url: format!(
                    "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize"
                ),
                token_url: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"),
                scopes: GRAPH_SCOPES.iter().map(|s| (*s).to_string()).collect(),
                // Public client: credentials go in the body, never HTTP basic auth.
                auth_type: AuthType::RequestBody,
                extra_auth_params: Vec::new(),
            }
        }
    }
}

/// The scopes calendar access adds to a login of `kind`, after the mail ones.
pub fn calendar_scopes(kind: AccountKind) -> &'static [&'static str] {
    match kind {
        AccountKind::Gmail => &GOOGLE_CALENDAR_SCOPES,
        AccountKind::M365 => &[GRAPH_CALENDAR_SCOPE],
    }
}

/// Whether `tenant` names one organisation (a tenant id or domain), as admin consent needs.
pub(crate) fn is_concrete_tenant(tenant: &str) -> bool {
    !tenant.is_empty()
        && !MULTI_TENANT_ALIASES
            .iter()
            .any(|alias| tenant.eq_ignore_ascii_case(alias))
}

/// Microsoft's v2 admin-consent URL. The redirect comes back to `redirect_uri` with
/// `admin_consent=True&tenant=...&state=...` or with `error=...&error_description=...`.
/// The tenant goes in as one escaped path segment, so a hostile value cannot change the host
/// or the path. The URL carries no secret.
///
/// Precondition: `tenant` is concrete (see `is_concrete_tenant`); `begin_admin_consent`
/// enforces it before calling this.
pub fn admin_consent_url(client_id: &str, tenant: &str, redirect_uri: &str, state: &str) -> Url {
    debug_assert!(
        is_concrete_tenant(tenant),
        "admin consent needs a concrete tenant"
    );
    let mut url = Url::parse(MICROSOFT_AUTHORITY).expect("constant authority URL parses");
    url.path_segments_mut()
        .expect("an https URL can have path segments")
        .pop_if_empty()
        .push(tenant)
        .push("v2.0")
        .push("adminconsent");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("scope", ADMIN_CONSENT_SCOPE)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("state", state);
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::endpoints_for_login;
    use crate::config::AccountConfig;

    #[test]
    fn gmail_requests_offline_access_and_consent() {
        let e = endpoints_for(AccountKind::Gmail, None);
        assert_eq!(e.token_url, "https://oauth2.googleapis.com/token");
        assert_eq!(e.scopes, vec![GMAIL_SCOPE.to_string()]);
        assert!(
            e.extra_auth_params
                .contains(&("access_type".to_string(), "offline".to_string()))
        );
        assert!(
            e.extra_auth_params
                .contains(&("prompt".to_string(), "consent".to_string()))
        );
    }

    #[test]
    fn m365_defaults_to_common_tenant_and_honours_override() {
        let e = endpoints_for(AccountKind::M365, None);
        assert_eq!(
            e.auth_url,
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
        );
        assert!(e.scopes.iter().any(|s| s == "offline_access"));
        assert!(e.scopes.iter().any(|s| s.ends_with("/Mail.Send")));
        let e = endpoints_for(AccountKind::M365, Some("contoso.onmicrosoft.com"));
        assert_eq!(
            e.token_url,
            "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/token"
        );
    }

    /// `account` with calendar access turned on.
    fn with_calendar(account: &AccountConfig) -> AccountConfig {
        AccountConfig {
            calendar: true,
            ..account.clone()
        }
    }

    /// A Gmail login with calendar access asks for the two calendar scopes after the mail one;
    /// without it, exactly the mail one. The URLs, auth type and extra parameters stay.
    #[test]
    fn calendar_access_adds_two_scopes_on_google_and_nothing_else() {
        let gmail = crate::test_support::sample_account();
        let off = endpoints_for_login(&gmail, None);
        assert_eq!(off.scopes, ["https://www.googleapis.com/auth/gmail.modify"]);
        let on = endpoints_for_login(&with_calendar(&gmail), None);
        assert_eq!(
            on.scopes,
            [
                "https://www.googleapis.com/auth/gmail.modify",
                "https://www.googleapis.com/auth/calendar.events",
                "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
            ]
        );
        assert_eq!(on.auth_url, off.auth_url);
        assert_eq!(on.token_url, off.token_url);
        assert!(matches!(on.auth_type, AuthType::BasicAuth));
        assert_eq!(on.extra_auth_params, off.extra_auth_params);
    }

    /// A Microsoft 365 login with calendar access adds one Graph scope after the mail ones;
    /// the tenant in both URLs, the auth type and the extra parameters stay.
    #[test]
    fn calendar_access_adds_one_scope_on_graph_and_keeps_the_tenant() {
        let m365 = AccountConfig {
            kind: AccountKind::M365,
            tenant: Some("contoso.onmicrosoft.com".into()),
            ..crate::test_support::sample_account()
        };
        let mail = [
            "https://graph.microsoft.com/Mail.ReadWrite",
            "https://graph.microsoft.com/Mail.Send",
            "https://graph.microsoft.com/User.Read",
            "offline_access",
        ];
        let off = endpoints_for_login(&m365, None);
        assert_eq!(off.scopes, mail);
        let on = endpoints_for_login(&with_calendar(&m365), None);
        let mut mail_and_calendar = mail.to_vec();
        mail_and_calendar.push("https://graph.microsoft.com/Calendars.ReadWrite");
        assert_eq!(on.scopes, mail_and_calendar);
        assert_eq!(
            on.auth_url,
            "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/authorize"
        );
        assert_eq!(
            on.token_url,
            "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/token"
        );
        assert!(matches!(on.auth_type, AuthType::RequestBody));
        assert_eq!(on.extra_auth_params, off.extra_auth_params);
    }

    #[test]
    fn admin_consent_url_targets_the_tenant_and_default_scope() {
        let url = admin_consent_url(
            "cid",
            "contoso.onmicrosoft.com",
            "http://127.0.0.1:5000",
            "st",
        );
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("login.microsoftonline.com"));
        assert_eq!(url.path(), "/contoso.onmicrosoft.com/v2.0/adminconsent");
        let query: std::collections::HashMap<String, String> =
            url.query_pairs().into_owned().collect();
        assert_eq!(query["client_id"], "cid");
        assert_eq!(query["scope"], "https://graph.microsoft.com/.default");
        assert_eq!(query["redirect_uri"], "http://127.0.0.1:5000");
        assert_eq!(query["state"], "st");
    }

    #[test]
    fn admin_consent_url_escapes_a_hostile_tenant() {
        let url = admin_consent_url("cid", "a/b?c", "http://127.0.0.1", "st");
        assert_eq!(url.path(), "/a%2Fb%3Fc/v2.0/adminconsent");
        assert_eq!(url.host_str(), Some("login.microsoftonline.com"));
    }
}
