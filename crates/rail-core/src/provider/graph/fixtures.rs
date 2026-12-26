//! Fake Microsoft Graph: JSON in the shapes of the Graph v1.0 reference, with fake data, served
//! by wiremock under `/v1.0/`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{headers, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::delta::PAGE_SIZE;
use super::search::MESSAGE_FIELDS;
use super::{GRAPH_CONCURRENCY, GraphProvider};
use crate::provider::http::{
    ApiClient, Dialect, IMMUTABLE_IDS, Quota, RetryPolicy, api_http_client,
};
use crate::provider::tokens::FixedTokens;

/// Where the fake API lives on the mock server.
pub(crate) const ROOT: &str = "/v1.0";

/// A Graph client for the fake API at `base`: quick retries, no quota, the real limiter.
pub(crate) fn api_at(base: &str) -> ApiClient {
    ApiClient::new(
        api_http_client().unwrap(),
        Url::parse(base).unwrap(),
        FixedTokens::new(["test-access"]),
    )
    .with_policy(RetryPolicy::quick())
    .with_quota(Quota::unlimited())
    .with_dialect(Dialect::Graph)
    .with_concurrency(GRAPH_CONCURRENCY)
}

/// `api_at` over a client with no timeouts and no connection pool: under a paused clock,
/// reqwest's own timers would fire while a request waits on the fake server.
pub(crate) fn api_untimed(base: &str) -> ApiClient {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .build()
        .unwrap();
    ApiClient::new(
        http,
        Url::parse(base).unwrap(),
        FixedTokens::new(["test-access"]),
    )
    .with_policy(RetryPolicy::quick())
    .with_quota(Quota::unlimited())
    .with_dialect(Dialect::Graph)
    .with_concurrency(GRAPH_CONCURRENCY)
}

pub(crate) struct Graph {
    pub server: MockServer,
    pub batch: FakeBatch,
    delta_paths: Arc<Mutex<HashSet<String>>>,
}

impl Graph {
    pub(crate) async fn start() -> Self {
        let graph = Self {
            server: MockServer::start().await,
            batch: FakeBatch::default(),
            delta_paths: Arc::default(),
        };
        graph.mount_defaults().await;
        graph
    }

    /// Forget the scenario's mocks. The batch answers and issued delta links remain valid.
    pub(crate) async fn reset(&self) {
        self.server.reset().await;
        self.mount_defaults().await;
    }

    async fn mount_defaults(&self) {
        Mock::given(method("POST"))
            .and(path(format!("{ROOT}/$batch")))
            .respond_with(self.batch.clone())
            .mount(&self.server)
            .await;
        // A delta link stays quiet until explicitly given changes. Next links have no default.
        let paths = self.delta_paths.clone();
        let origin = self.server.uri();
        Mock::given(method("GET"))
            .and(headers("Prefer", vec![IMMUTABLE_IDS, PAGE_SIZE]))
            .and(move |r: &Request| {
                paths
                    .lock()
                    .unwrap()
                    .contains(&r.url[url::Position::BeforePath..])
            })
            .respond_with(move |r: &Request| {
                let link = format!("{origin}{}", &r.url[url::Position::BeforePath..]);
                ResponseTemplate::new(200)
                    .set_body_json(json!({"value": [], "@odata.deltaLink": link}))
            })
            .with_priority(u8::MAX)
            .mount(&self.server)
            .await;
    }

    pub(crate) fn base(&self) -> String {
        format!("{}{ROOT}/", self.server.uri())
    }

    pub(crate) fn provider(&self) -> GraphProvider {
        GraphProvider::new(api_at(&self.base()))
    }

    pub(crate) fn provider_with_days(&self, days: u32) -> GraphProvider {
        self.provider().with_history_days(days)
    }

    /// Serve `page` as `folder`'s initial delta (the request that carries `$select`).
    pub(crate) async fn mount_initial(&self, folder: &str, page: Value) {
        Mock::given(method("GET"))
            .and(path(format!(
                "{ROOT}/me/mailFolders/{folder}/messages/delta"
            )))
            .and(query_param("$select", MESSAGE_FIELDS))
            .and(headers("Prefer", vec![IMMUTABLE_IDS, PAGE_SIZE]))
            .respond_with(ResponseTemplate::new(200).set_body_json(page))
            .mount(&self.server)
            .await;
    }

    /// Serve the delta `page` at the link `name` (see `link_to`).
    pub(crate) async fn mount_link(&self, name: &str, page: Value) {
        Mock::given(method("GET"))
            .and(path(format!("{ROOT}/links/{name}")))
            .and(headers("Prefer", vec![IMMUTABLE_IDS, PAGE_SIZE]))
            .respond_with(ResponseTemplate::new(200).set_body_json(page))
            .mount(&self.server)
            .await;
    }

    /// A delta page of `items`, linking to its next page or to the next round.
    pub(crate) fn page(&self, items: Vec<Value>, next: Option<&str>, delta: Option<&str>) -> Value {
        let mut page = json!({"value": items});
        if let Some(next) = next {
            page["@odata.nextLink"] = json!(self.link_to(next));
        }
        if let Some(delta) = delta {
            self.delta_paths
                .lock()
                .unwrap()
                .insert(format!("{ROOT}/links/{delta}"));
            page["@odata.deltaLink"] = json!(self.link_to(delta));
        }
        page
    }

    /// An absolute link under the fake API, as Graph writes its next and delta links.
    pub(crate) fn link_to(&self, name: &str) -> String {
        format!("{}{ROOT}/links/{name}", self.server.uri())
    }

    /// Serve `folders` as the root's children (one page).
    pub(crate) async fn mount_root(&self, folders: Value) {
        self.mount_folders("me/mailFolders", folders).await;
    }

    /// Serve `folders` as `parent`'s children (one page).
    pub(crate) async fn mount_children(&self, parent: &str, folders: Value) {
        let at = format!("me/mailFolders/{parent}/childFolders");
        self.mount_folders(&at, folders).await;
    }

    async fn mount_folders(&self, at: &str, folders: Value) {
        Mock::given(method("GET"))
            .and(path(format!("{ROOT}/{at}")))
            .and(query_param("includeHiddenFolders", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": folders})))
            .mount(&self.server)
            .await;
    }

    /// The well-known folders the mailbox has, `(name, id)`; the other names answer 404.
    pub(crate) async fn mount_well_known(&self, known: &[(&str, &str)]) {
        for (name, id) in known {
            Mock::given(method("GET"))
                .and(path(format!("{ROOT}/me/mailFolders/{name}")))
                .and(query_param("$select", "id"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": id})))
                .mount(&self.server)
                .await;
        }
    }
}

/// A Graph date `minutes` before now.
pub(crate) fn recent(minutes: i64) -> String {
    super::dates::iso((crate::auth::unix_now() - minutes * 60) * 1000)
}

/// A `mailFolder` as Graph lists it.
pub(crate) fn folder(id: &str, name: &str, children: u32) -> Value {
    json!({
        "id": id, "displayName": name, "parentFolderId": "f-root",
        "childFolderCount": children, "unreadItemCount": 0, "totalItemCount": 0,
        "isHidden": false
    })
}

/// A `message` as the delta and a single get answer it, received (and sent) at `received`.
pub(crate) fn message(id: &str, conversation: &str, folder: &str, received: &str) -> Value {
    json!({
        "@odata.type": "#microsoft.graph.message",
        "id": id, "conversationId": conversation,
        "internetMessageId": format!("<{id}@example.com>"),
        "subject": format!("subject {id}"),
        "from": {"emailAddress": {"name": "Ann", "address": "ann@example.com"}},
        "sender": {"emailAddress": {"name": "Ann", "address": "ann@example.com"}},
        "toRecipients": [{"emailAddress": {"name": "Me", "address": "me@corp.example"}}],
        "ccRecipients": [], "bccRecipients": [], "replyTo": [],
        "receivedDateTime": received, "sentDateTime": received,
        "isRead": false, "isDraft": false, "flag": {"flagStatus": "notFlagged"},
        "bodyPreview": format!("preview {id}"), "parentFolderId": folder,
        "hasAttachments": false
    })
}

/// A delta item for a message gone from the folder (deleted, or moved out).
pub(crate) fn removed(id: &str) -> Value {
    json!({"@odata.type": "#microsoft.graph.message", "id": id, "@removed": {"reason": "deleted"}})
}

/// Answers `$batch` posts from a table keyed by `METHOD /path` (the query left out), in reverse
/// order as Graph may; a request with no answer gets a 404. Records every sub-request.
#[derive(Clone, Default)]
pub(crate) struct FakeBatch {
    answers: Arc<Mutex<HashMap<String, (u16, Value)>>>,
    /// Requests the next batch throttles, with the `Retry-After` their item carries.
    throttled: Arc<Mutex<HashMap<String, Option<String>>>>,
    seen: Arc<Mutex<Vec<Value>>>,
    posts: Arc<AtomicUsize>,
}

impl FakeBatch {
    pub(crate) fn answer(&self, method: &str, path: &str, status: u16, body: Value) {
        let key = format!("{method} {path}");
        self.answers.lock().unwrap().insert(key, (status, body));
    }

    /// The next batch answers this request with a 429 (a throttled item) asking for a second.
    pub(crate) fn throttle_once(&self, method: &str, path: &str) {
        self.throttle_with(method, path, Some("1"));
    }

    /// The next batch answers this request with a 429 whose item carries `retry_after` (no
    /// header with `None`).
    pub(crate) fn throttle_with(&self, method: &str, path: &str, retry_after: Option<&str>) {
        self.throttled
            .lock()
            .unwrap()
            .insert(format!("{method} {path}"), retry_after.map(str::to_string));
    }

    /// Every sub-request posted so far, in order.
    pub(crate) fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    /// How many batches were posted.
    pub(crate) fn posts(&self) -> usize {
        self.posts.load(Ordering::SeqCst)
    }

    fn reply(&self, sub: &Value) -> Value {
        let url = sub["url"].as_str().unwrap_or_default();
        let bare = url.split('?').next().unwrap_or_default();
        let key = format!("{} {bare}", sub["method"].as_str().unwrap_or_default());
        let throttled = self.throttled.lock().unwrap().remove(&key);
        let (status, body, retry_after) = match throttled {
            Some(after) => (
                429,
                json!({"error": {"code": "TooManyRequests", "message": "slow down"}}),
                after,
            ),
            None => {
                let (status, body) = self
                    .answers
                    .lock()
                    .unwrap()
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| {
                        (
                            404,
                            json!({"error": {"code": "ErrorItemNotFound", "message": "not found"}}),
                        )
                    });
                (status, body, Some("1".to_string()))
            }
        };
        let headers = match retry_after {
            Some(after) => json!({"Retry-After": after}),
            None => json!({}),
        };
        json!({"id": sub["id"], "status": status, "headers": headers, "body": body})
    }
}

impl Respond for FakeBatch {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        self.posts.fetch_add(1, Ordering::SeqCst);
        let posted: Value = serde_json::from_slice(&request.body).unwrap();
        let subs = posted["requests"].as_array().cloned().unwrap_or_default();
        let mut responses = Vec::new();
        for sub in subs {
            self.seen.lock().unwrap().push(sub.clone());
            responses.push(self.reply(&sub));
        }
        responses.reverse();
        ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
    }
}
