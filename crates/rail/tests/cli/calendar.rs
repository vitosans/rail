//! `rail calendar enable|disable` in the real binary. Enable signs in again through the
//! stand-in browser against a mocked Google (token endpoint, mailbox check and calendar list)
//! and turns the calendar on, or, with the Calendar API off, names the `gcloud` command and
//! saves nothing; Ctrl-C cancels it and saves nothing; an unknown account fails before the
//! opener; disable turns the calendar off.

#[cfg(debug_assertions)]
use super::{KillsChild, query, wait_for_url};
use super::{StopsDaemon, WORK_FILE_BACKEND, bounded, rail_cmd, stdout_of, write_config};

/// A mocked Google sign-in: the token endpoint answers the code `the-code` once with new
/// tokens and the mailbox check names me@example.com. Each test serves its own calendar list.
#[cfg(debug_assertions)]
async fn google_sign_in() -> wiremock::MockServer {
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("code=the-code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "new-access", "refresh_token": "new-refresh",
            "expires_in": 3600, "token_type": "Bearer"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "emailAddress": "me@example.com"
        })))
        .mount(&server)
        .await;
    server
}

/// Serves the calendar list on `server`, to the new access token only, with `status` and `body`.
#[cfg(debug_assertions)]
async fn calendar_list(server: &wiremock::MockServer, status: u16, body: serde_json::Value) {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, ResponseTemplate};

    Mock::given(method("GET"))
        .and(path("/calendar/v3/users/me/calendarList"))
        .and(header("authorization", "Bearer new-access"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

/// Plays the browser for a running `rail calendar enable`: checks that the sign-in URL asks for
/// the calendar, follows the redirect with `the-code`, and waits for `rail` to exit.
#[cfg(debug_assertions)]
async fn sign_in_and_wait(
    mut running: KillsChild,
    url_file: &std::path::Path,
) -> std::process::Output {
    let consent = wait_for_url(url_file).await;
    let scope = query(&consent, "scope");
    assert!(scope.contains("calendar.events"), "{scope}");
    let (state, redirect) = (query(&consent, "state"), query(&consent, "redirect_uri"));
    reqwest::get(format!("{redirect}/?code=the-code&state={state}"))
        .await
        .unwrap();
    let child = running.0.take().unwrap();
    tokio::task::spawn_blocking(move || child.wait_with_output())
        .await
        .unwrap()
        .unwrap()
}

/// With the Google Calendar API off in the project, enable stops after the sign-in, names the
/// `gcloud` command that turns it on, and saves nothing.
#[cfg(debug_assertions)]
#[tokio::test]
async fn calendar_enable_with_the_calendar_api_off_names_the_gcloud_command_and_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let config = write_config(&dir, WORK_FILE_BACKEND);
    let server = google_sign_in().await;
    let off = "Google Calendar API has not been used in project 1 before or it is disabled.";
    let refusal = serde_json::json!({"error": {
        "code": 403,
        "message": off,
        "errors": [{"domain": "usageLimits", "reason": "accessNotConfigured", "message": off}],
    }});
    calendar_list(&server, 403, refusal).await;
    let url_file = dir.path().join("url.txt");
    let out = sign_in_and_wait(enable_against(&dir, &server, &url_file), &url_file).await;

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr
            .contains("gcloud services enable calendar-json.googleapis.com --project <project-id>"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(config).unwrap(), WORK_FILE_BACKEND);
    assert!(!dir.path().join("data").join("secrets.json").exists());
}

/// `rail calendar enable work` with its token endpoint, mailbox check and calendar list on
/// `server`; the stand-in browser records the sign-in URL in `url_file`.
#[cfg(debug_assertions)]
fn enable_against(
    dir: &tempfile::TempDir,
    server: &wiremock::MockServer,
    url_file: &std::path::Path,
) -> KillsChild {
    let child = rail_cmd(dir)
        .args(["calendar", "enable", "work"])
        .env("RAIL_TEST_URL_FILE", url_file)
        .env("RAIL_TEST_TOKEN_URL", format!("{}/token", server.uri()))
        .env(
            "RAIL_TEST_GMAIL_URL",
            format!("{}/gmail/v1/users/me/", server.uri()),
        )
        .env(
            "RAIL_TEST_GCAL_URL",
            format!("{}/calendar/v3/", server.uri()),
        )
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    KillsChild(Some(child))
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn calendar_enable_saves_the_tokens_turns_the_calendar_on_and_says_so() {
    use rail_core::auth::{FileSecretStore, SecretStore};

    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let config = write_config(&dir, WORK_FILE_BACKEND);
    let server = google_sign_in().await;
    let list = serde_json::json!({"kind": "calendar#calendarList", "items": []});
    calendar_list(&server, 200, list).await;
    let url_file = dir.path().join("url.txt");
    let out = sign_in_and_wait(enable_against(&dir, &server, &url_file), &url_file).await;

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains("Open this URL in your browser"),
        "the sign-in address is printed: {stdout:?}"
    );
    assert!(
        stdout.contains(
            "Calendar on for \"work\" (me@example.com); its calendars appear after the next sync."
        ),
        "got {stdout:?}"
    );
    let secrets = FileSecretStore::new(dir.path().join("data").join("secrets.json"));
    let tokens = secrets.get_tokens("me@example.com").unwrap().unwrap();
    assert_eq!(tokens.access_token, "new-access");
    let text = std::fs::read_to_string(config).unwrap();
    assert!(text.contains("calendar = true"), "{text}");
}

/// Ctrl-C (SIGINT) while enable waits on the browser cancels it: nothing is saved, the
/// calendar stays off and the daemon holds nothing pending afterwards.
#[cfg(debug_assertions)]
#[tokio::test]
async fn ctrl_c_during_calendar_enable_cancels_it_and_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let config = write_config(&dir, WORK_FILE_BACKEND);
    let url_file = dir.path().join("url.txt");
    let child = rail_cmd(&dir)
        .args(["calendar", "enable", "work"])
        .env("RAIL_TEST_URL_FILE", &url_file)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut running = KillsChild(Some(child));
    wait_for_url(&url_file).await;
    let pid = running.0.as_ref().unwrap().id();
    let interrupted = std::process::Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());
    let child = running.0.take().unwrap();
    let out = tokio::task::spawn_blocking(move || child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("login cancelled; nothing was saved"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(config).unwrap(), WORK_FILE_BACKEND);
    assert!(!dir.path().join("data").join("secrets.json").exists());
    let status = rail_cmd(&dir).args(["daemon", "status"]).output().unwrap();
    assert!(stdout_of(&status).contains(" 0 pending,"), "{status:?}");
}

#[test]
fn calendar_enable_of_an_unknown_account_fails_before_the_opener() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let config = write_config(&dir, WORK_FILE_BACKEND);
    let url_file = dir.path().join("url.txt");
    let out = bounded(
        rail_cmd(&dir)
            .args(["calendar", "enable", "nobody"])
            .env("RAIL_TEST_URL_FILE", &url_file),
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no account named or addressed"),
        "got {stderr:?}"
    );
    assert!(!url_file.exists(), "the opener must not run");
    assert_eq!(std::fs::read_to_string(config).unwrap(), WORK_FILE_BACKEND);
    assert!(!dir.path().join("data").join("secrets.json").exists());
}

#[test]
fn calendar_disable_turns_the_calendar_off_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let config = write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "disable", "work"]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert_eq!(
        stdout_of(&out),
        "Calendar off for \"work\"; its stored calendars and events were removed.\n"
    );
    assert_eq!(std::fs::read_to_string(config).unwrap(), WORK_FILE_BACKEND);
}
