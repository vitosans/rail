//! Wire tests for `account.validate` and password management operations.

use std::sync::Arc;

use super::client::DaemonClient;
use super::{Connector, ServeConfig};
use crate::ops::op::{
    AccountPasswordCheck, AccountPasswordDelete, AccountPasswordSet, AccountValidate,
};
use crate::ops::{
    AccountPasswordCheckRequest, AccountPasswordDeleteRequest, AccountPasswordSetRequest,
    AccountValidateRequest, Secret,
};
use crate::paths::Paths;
use crate::test_support::{daemon_context, start_daemon};

/// The servers are a closed port on this machine: a test that makes Rail connect (a sync,
/// `account.validate`) is refused at once and nothing leaves the host.
const IMAP_CONFIG: &str = r#"
[general]
secrets = "file"

[[accounts]]
name = "mail"
kind = "imapsmtp"
address = "user@example.com"
imap_host = "127.0.0.1"
imap_port = 9
imap_tls = "required"
smtp_host = "127.0.0.1"
smtp_port = 9
smtp_tls = "required"
"#;

async fn test_daemon(tmp: &tempfile::TempDir, config: &str) -> (Paths, DaemonClient) {
    let paths = Paths::all_in(tmp.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), config).unwrap();
    let (ctx, _) = daemon_context(&paths);
    let _daemon = start_daemon(ctx, ServeConfig::default()).await;
    let client = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    (paths, client)
}

#[tokio::test]
async fn test_password_operations_over_daemon_wire() {
    let tmp = tempfile::tempdir().unwrap();
    let (_paths, client) = test_daemon(&tmp, IMAP_CONFIG).await;

    // Check before setting: no password
    let check_before = client
        .call::<AccountPasswordCheck>(&AccountPasswordCheckRequest {
            account: "mail".into(),
            service: None,
        })
        .await
        .unwrap();
    assert!(!check_before.has_password);

    // Set password
    let set_res = client
        .call::<AccountPasswordSet>(&AccountPasswordSetRequest {
            account: "mail".into(),
            password: Secret::new("secret123".to_string()),
            service: None,
        })
        .await
        .unwrap();
    assert_eq!(set_res.account, "mail");

    // Check after setting: has password
    let check_after = client
        .call::<AccountPasswordCheck>(&AccountPasswordCheckRequest {
            account: "mail".into(),
            service: None,
        })
        .await
        .unwrap();
    assert!(check_after.has_password);

    // Delete password
    let del_res = client
        .call::<AccountPasswordDelete>(&AccountPasswordDeleteRequest {
            account: "mail".into(),
            service: None,
        })
        .await
        .unwrap();
    assert!(del_res.deleted);

    // Check after delete: no password
    let check_final = client
        .call::<AccountPasswordCheck>(&AccountPasswordCheckRequest {
            account: "mail".into(),
            service: None,
        })
        .await
        .unwrap();
    assert!(!check_final.has_password);
}

#[tokio::test]
async fn test_account_validate_wire_failure_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let (_paths, client) = test_daemon(&tmp, IMAP_CONFIG).await;

    // Validate with dummy host that fails to connect
    let err = client
        .call::<AccountValidate>(&AccountValidateRequest {
            account: Some("mail".into()),
            imap_host: None,
            imap_port: None,
            imap_tls: None,
            username: None,
            password: Some(Secret::new("testpass".to_string())),
            smtp_host: None,
            smtp_port: None,
            smtp_tls: None,
            smtp_username: None,
            smtp_password: None,
        })
        .await
        .unwrap_err();

    // Verify error was returned over wire
    assert!(!err.message.is_empty());
}

fn password(account: &str, service: Option<&str>) -> AccountPasswordCheckRequest {
    AccountPasswordCheckRequest {
        account: account.into(),
        service: service.map(str::to_string),
    }
}

fn delete(account: &str, service: Option<&str>) -> AccountPasswordDeleteRequest {
    AccountPasswordDeleteRequest {
        account: account.into(),
        service: service.map(str::to_string),
    }
}

/// Second review, should fix: `deleted` says whether something was removed, not merely that
/// the call went through.
#[tokio::test]
async fn deleting_a_password_that_is_not_stored_says_nothing_was_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let (_paths, client) = test_daemon(&tmp, IMAP_CONFIG).await;
    let nothing = client
        .call::<AccountPasswordDelete>(&delete("mail", Some("smtp")))
        .await
        .unwrap();
    assert!(!nothing.deleted);
}

/// Second review, should fix: a secret store that cannot be read is an error. Answering "no
/// password" would send the person to set one that is already there, and answering
/// "deleted" would leave one they believe is gone.
#[tokio::test]
async fn a_secret_store_that_cannot_be_read_is_an_error_for_check_and_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let (paths, client) = test_daemon(&tmp, IMAP_CONFIG).await;
    std::fs::create_dir_all(paths.secrets_file()).unwrap();

    let checked = client
        .call::<AccountPasswordCheck>(&password("mail", None))
        .await;
    assert_eq!(
        checked.unwrap_err().code,
        crate::ops::ErrorCode::Secrets,
        "check"
    );
    let deleted = client
        .call::<AccountPasswordDelete>(&delete("mail", None))
        .await;
    assert_eq!(
        deleted.unwrap_err().code,
        crate::ops::ErrorCode::Secrets,
        "delete"
    );
    let set = client
        .call::<AccountPasswordSet>(&AccountPasswordSetRequest {
            account: "mail".into(),
            password: Secret::new("pw"),
            service: None,
        })
        .await
        .unwrap_err();
    assert_eq!(set.code, crate::ops::ErrorCode::Secrets, "set");
    assert!(
        !set.message.to_lowercase().contains("directory"),
        "the system's words stay in detail: {}",
        set.message
    );
    assert!(set.detail.is_some(), "{set:?}");
}

/// Issue #293, at add time: `account.validate` with TLS off against a server whose greeting
/// says `LOGINDISABLED` is refused in Rail's words, and the typed password never leaves Rail.
#[tokio::test]
async fn validating_with_tls_off_sends_no_password_to_a_server_that_says_logindisabled() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let greeting = b"* OK [CAPABILITY IMAP4rev1 STARTTLS LOGINDISABLED] ready\r\n";
        socket.write_all(greeting).await.unwrap();
        let mut received = Vec::new();
        socket.read_to_end(&mut received).await.unwrap();
        String::from_utf8_lossy(&received).to_string()
    });
    let config = IMAP_CONFIG
        .replace("imap_port = 9", &format!("imap_port = {port}"))
        .replace("imap_tls = \"required\"", "imap_tls = \"off\"");
    let tmp = tempfile::tempdir().unwrap();
    let (_paths, client) = test_daemon(&tmp, &config).await;

    let err = client
        .call::<AccountValidate>(&AccountValidateRequest {
            account: Some("mail".into()),
            imap_host: None,
            imap_port: None,
            imap_tls: None,
            username: None,
            password: Some(Secret::new("testpass".to_string())),
            smtp_host: None,
            smtp_port: None,
            smtp_tls: None,
            smtp_username: None,
            smtp_password: None,
        })
        .await
        .unwrap_err();

    let received = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("the connection is closed")
        .unwrap();
    assert_eq!(
        err.message,
        crate::provider::imap_smtp::client::LOGIN_DISABLED
    );
    assert_eq!(err.class, crate::error::ErrorClass::Permanent);
    assert_eq!(received, "", "nothing may be sent, least of all LOGIN");
}
