use std::sync::Arc;
use std::time::Duration;

#[cfg(debug_assertions)]
use rail_core::config::SecretsBackend;
#[cfg(debug_assertions)]
use rail_core::config::splits::{self as config_splits, SplitEdit};
use rail_core::daemon::{Connector, DaemonClient};
#[cfg(debug_assertions)]
use rail_core::ops::DaemonInfoRequest;
#[cfg(debug_assertions)]
use rail_core::ops::splits::*;
use rail_core::ops::{DaemonStopRequest, OpError, op};
use rail_core::paths::Paths;
#[cfg(debug_assertions)]
use rail_core::splits::{ConfigRevision, SplitDefinition};
#[cfg(debug_assertions)]
use rail_core::store::Store;
#[cfg(debug_assertions)]
use wiremock::matchers::{method, path};
#[cfg(debug_assertions)]
use wiremock::{Mock, MockServer, ResponseTemplate};

#[cfg(debug_assertions)]
use super::{
    SECRET, assert_logs_clean, command, finish, override_expected, process, proxy_environment,
    qualify_guarded_binary, require_authorization, selected_binary,
};

pub(super) async fn connect(paths: &Paths) -> DaemonClient {
    let connector = Connector::new(
        paths.clone(),
        Arc::new(|| Err(OpError::internal("unexpected fixture daemon spawn"))),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(Some(client)) = connector.connect_existing().await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("actual daemon starts within bound")
}

pub(super) async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("local operation completes within bound")
}

pub(super) async fn stop(client: DaemonClient) {
    let response = within(client.call::<op::DaemonStop>(&DaemonStopRequest {})).await;
    assert!(
        response.is_ok()
            || response.is_err_and(|error| error.code == rail_core::ops::ErrorCode::Daemon),
        "daemon stop outcome"
    );
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn split_endpoint_binary_context_canonical_and_proxy_bypass() {
    assert!(
        override_expected(),
        "positive qualification requires an enabled debug artifact"
    );
    // Arm the credentialed loopback fixture only after checking this exact executable.
    let artifact = tempfile::tempdir().unwrap();
    let binary = artifact.path().join("rail");
    std::fs::copy(selected_binary(), &binary).unwrap();
    qualify_guarded_binary(&binary).await;
    let target = endpoints().await;
    let proxy = endpoints().await;
    let dir = tempfile::tempdir().unwrap();
    configure(&dir);
    let mut command = command(&binary, &dir);
    command
        .args(["daemon", "run"])
        .env("RAIL_TEST_JEV_URL", format!("{}/", target.uri()));
    proxy_environment(&mut command, &proxy.uri());
    let child = process::Running::spawn(command);
    let paths = Paths::all_in(dir.path());
    let client = connect(&paths).await;
    let info = within(client.call::<op::DaemonInfoOp>(&DaemonInfoRequest {}))
        .await
        .unwrap();
    assert!(info.pid > 0, "actual non-test daemon answered");
    onboard(&client, &paths).await;
    let revision = wait_for_memberships(&client).await;
    check_requests(target.received_requests().await.unwrap());
    check_question_versions(&client, &dir, revision).await;
    assert!(
        proxy.received_requests().await.unwrap().is_empty(),
        "neither the key check nor classification uses the configured proxy"
    );
    stop(client).await;
    let output = finish(child, Duration::from_secs(10)).await;
    output.assert_bounded();
    assert!(output.status.success(), "fixture daemon exits normally");
    output.assert_redacted();
    assert_logs_clean(&dir);
}

#[cfg(debug_assertions)]
async fn check_question_versions(
    client: &DaemonClient,
    dir: &tempfile::TempDir,
    revision: ConfigRevision,
) {
    let reader = Store::open_reader(&Paths::all_in(dir.path()).db_file()).unwrap();
    let thread = rail_core::store::splits::thread_ref(reader.conn(), 1)
        .unwrap()
        .unwrap();
    let taught = within(client.call::<op::SplitTeachRead>(&SplitTeachReadRequest {
        thread,
        expected_revision: revision,
    }))
    .await
    .unwrap();
    assert_eq!(taught.rules.question_versions.len(), 2);
    for version in taught.rules.question_versions.values() {
        assert_eq!(
            *version,
            rail_core::splits::input::ACTIVE_QUESTION_TEMPLATE.version()
        );
    }
}

#[cfg(debug_assertions)]
async fn endpoints() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"models":[]})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../rail-core/src/splits/fixtures/response.json"
                ))
                .to_vec(),
            ),
        )
        .mount(&server)
        .await;
    server
}

#[cfg(debug_assertions)]
fn configure(dir: &tempfile::TempDir) {
    let paths = Paths::all_in(dir.path());
    let text = "[general]\nsecrets='file'\n[[accounts]]\nname='reader'\nkind='gmail'\naddress='reader@example.test'\nclient_id='synthetic-client'\n";
    super::super::write_config(dir, text);
    rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
    let mut revision = ConfigRevision::from_bytes(text.as_bytes());
    for (suffix, name) in [(1, "Billing"), (2, "Reply")] {
        let definition = SplitDefinition {
            id: format!("10000000-0000-4000-8000-{suffix:012}")
                .parse()
                .unwrap(),
            name: name.into(),
            question: format!("Does this concern {name}?"),
            filter: String::new(),
            enabled: true,
            hide_empty: false,
            remove_from_unsorted: false,
        };
        revision = config_splits::commit(
            &paths.config_file(),
            &revision,
            &SplitEdit::Put {
                create: true,
                definition,
            },
        )
        .unwrap();
    }
    let mut store = Store::open(&paths.db_file()).unwrap();
    store.install_split_schema_for_test().unwrap();
    seed(&store);
    // This fixture represents one previously verified ordinary body fetch.
    rail_core::store::mark_split_fixture_bodies(store.conn()).unwrap();
}

#[cfg(debug_assertions)]
fn seed(store: &Store) {
    store.conn().execute_batch(r#"
        INSERT INTO accounts(id,name,kind,address) VALUES(1,'reader','gmail','reader@example.test');
        INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES(1,1,'inbox','Inbox','inbox');
        INSERT INTO threads(id,account_id,remote_id) VALUES(1,1,'endpoint-thread');
        INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,subject,date,
            internal_date,snippet,body_text,body_fetched_at) VALUES(1,1,1,'endpoint-message',
            '[{"address":"sender@example.test"}]','[{"address":"reader@example.test"}]',
            'synthetic endpoint subject',1700000000,1700000000000,'synthetic snippet','synthetic body',1);
        INSERT INTO message_folders(message_id,folder_id) VALUES(1,1);
    "#).unwrap();
}

#[cfg(debug_assertions)]
async fn onboard(client: &DaemonClient, paths: &Paths) {
    let list = within(client.call::<op::SplitList>(&SplitListRequest::default()))
        .await
        .unwrap();
    let begin = within(client.call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
        expected_revision: list.revision.clone(),
        mode: SplitSetupMode::Initial,
    }))
    .await
    .unwrap();
    let accounts = vec!["reader@example.test".into()];
    rail_core::splits::hosted_consent::confirm(paths, begin.session_id, &accounts).unwrap();
    let verified = within(
        client.call::<op::SplitSetupVerify>(&SplitSetupVerifyRequest {
            session_id: begin.session_id,
            backend: SecretsBackend::File,
            api_key: Some(rail_core::ops::Secret::new(SECRET)),
        }),
    )
    .await
    .unwrap();
    assert!(
        verified.key_ready,
        "actual models verification makes the key ready"
    );
    let saved = within(
        client.call::<op::SplitSetupCommit>(&SplitSetupCommitRequest {
            session_id: begin.session_id,
            accounts,
            daily_request_limit: 100,
            enable: true,
            expected_revision: list.revision,
        }),
    )
    .await
    .unwrap();
    assert!(
        matches!(
            saved.state,
            SplitApplyState::Applied | SplitApplyState::SavedPendingReconcile
        ),
        "setup is committed"
    );
}

#[cfg(debug_assertions)]
async fn wait_for_memberships(client: &DaemonClient) -> ConfigRevision {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let list = client
                .call::<op::SplitList>(&SplitListRequest::default())
                .await
                .unwrap();
            if list.counts.splits.len() == 2
                && list.counts.splits.values().all(|count| *count == Some(1))
            {
                break list.revision;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("canonical responses reach both published memberships")
}

#[cfg(debug_assertions)]
fn check_requests(requests: Vec<wiremock::Request>) {
    assert_eq!(
        requests.len(),
        2,
        "one models request and one canonical evaluation"
    );
    let get = requests
        .iter()
        .find(|request| request.method == "GET")
        .expect("models request");
    let post = requests
        .iter()
        .find(|request| request.method == "POST")
        .expect("evaluation request");
    assert!(
        get.url.path() == "/v1/models" && get.body.is_empty(),
        "auth-only fixed models route"
    );
    assert!(post.url.path() == "/v1/systemone", "fixed evaluation route");
    let value: serde_json::Value =
        serde_json::from_slice(&post.body).expect("canonical JSON request");
    check_disclosed_fields(&value);
    check_compiled_questions(&value);
    for request in requests {
        let expected = format!("Bearer {SECRET}");
        require_authorization(
            request
                .headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                == Some(expected.as_str()),
        );
        assert!(
            request.headers["accept-encoding"] == "identity",
            "identity encoding"
        );
    }
}

#[cfg(debug_assertions)]
fn check_disclosed_fields(value: &serde_json::Value) {
    fn exact_keys(value: &serde_json::Value, fields: &[&str]) {
        let object = value.as_object().expect("disclosed JSON object");
        assert_eq!(object.len(), fields.len(), "unexpected field count");
        for field in fields {
            assert!(
                object.contains_key(*field),
                "missing disclosed field {field}"
            );
        }
    }
    exact_keys(value, &["model", "state", "questions"]);
    let state = &value["state"];
    exact_keys(
        state,
        &[
            "schema_version",
            "account_owner",
            "completeness",
            "messages",
        ],
    );
    exact_keys(&state["completeness"], &["status", "reasons"]);
    let messages = state["messages"].as_array().expect("conversation messages");
    assert!((1..=24).contains(&messages.len()));
    for message in messages {
        exact_keys(
            message,
            &[
                "position",
                "direction",
                "from",
                "to",
                "cc",
                "sent_at",
                "subject",
                "snippet",
                "body_text",
            ],
        );
    }
    let evidence = &value["questions"]["rail_mail_evidence_v1"];
    exact_keys(evidence, &["type", "instructions", "criteria"]);
}

#[cfg(debug_assertions)]
fn check_compiled_questions(value: &serde_json::Value) {
    assert_eq!(value["model"], "jev-latest");
    let questions = value["questions"].as_object().expect("question map");
    assert_eq!(questions["rail_mail_evidence_v1"]["type"], "choice");
    assert!(
        questions.len() == 3
            && questions.contains_key("split_10000000000040008000000000000001")
            && questions.contains_key("split_10000000000040008000000000000002"),
        "exact split identities"
    );
    let template = &rail_core::splits::input::ACTIVE_QUESTION_TEMPLATE;
    for (id, criterion) in [
        (
            "split_10000000000040008000000000000001",
            "Does this concern Billing?",
        ),
        (
            "split_10000000000040008000000000000002",
            "Does this concern Reply?",
        ),
    ] {
        let compiled = template.compile(criterion);
        assert_eq!(
            questions[id],
            serde_json::json!({
                "type": "noul",
                "instructions": compiled.instructions
            })
        );
    }
}
