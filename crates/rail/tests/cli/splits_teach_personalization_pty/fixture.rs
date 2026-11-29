use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use rail_core::daemon::{Connector, DaemonClient};
use rail_core::ops::{
    OpError, op,
    splits::{SplitListRequest, SplitTeachReadRequest},
};
use rail_core::paths::Paths;
use rail_core::provider::{Body, Envelope, FolderKind, Mailbox, RemoteFolder};
use rail_core::splits::{ConfigRevision, SplitAccount, SplitId, SplitSnapshot, ThreadRef};
use rail_core::store::view::{AccountFilter, ListQuery, PageAt, Scope};
use rail_core::store::{Store, splits};
use rail_core::sync::batch::Batch;

use super::super::e01_terminal::feature_off_env;

pub(super) const ACCOUNTS: [&str; 2] = ["river@example.test", "lake@example.test"];
pub(super) const SID: &str = "10000000-0000-4000-8000-000000000001";
pub(super) const MIXED_SENDER: &str = "bulletin@relay.example.test";
pub(super) const REPEATING: &str = "Production checkout is down. Customer requests are failing. On-call response is required to restore service.";
pub(super) const NEWS: &str = "Read our monthly newsletter. Join an upcoming webinar and browse this season's product offers.";
pub(super) const INCIDENT: &str = "Shoppers cannot complete purchases. The payment gateway is unavailable. Page an engineer immediately to mitigate the outage.";
pub(super) const DISABLED_ENDPOINT: &str = "http://127.0.0.1:9/";
const CONFIG: &str = r#"
[general]
secrets='file'
images=false
remote_images=false
[keys]
split_explain='f4'
[[accounts]]
name='River'
kind='gmail'
address='river@example.test'
client_id='synthetic'
[[accounts]]
name='Lake'
kind='gmail'
address='lake@example.test'
client_id='synthetic'
[split_inboxes]
enabled=true
accounts=['river@example.test','lake@example.test']
daily_request_limit=100
[split_inboxes.setup]
setup_version=1
consent_version=1
credential_backend='file'
credential_ref='00000000-0000-4000-8000-000000000001'
[[split_inboxes.splits]]
id='10000000-0000-4000-8000-000000000001'
name='Operations'
question='Do I want this conversation in Operations?'
filter='is:unread'
enabled=true
hide_empty=false
remove_from_unsorted=true
"#;

pub(super) struct Profile {
    sync_store: Store,
    pub dir: tempfile::TempDir,
    pub paths: Paths,
    pub accounts: [i64; 2],
    base: i64,
    next: i64,
}

impl Profile {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        let config_file = crate::write_config(&dir, CONFIG);
        let config = rail_core::config::load(&config_file).unwrap();
        rail_core::splits::hosted_consent::record_fixture_consent(&paths, &config.split_inboxes)
            .unwrap();
        let mut sync_store = Store::open(&paths.db_file()).unwrap();
        let accounts: [i64; 2] = sync_store
            .sync_accounts_from_config(&config)
            .unwrap()
            .try_into()
            .unwrap();
        // The independent fixture writer needs the same explicit grant as the daemon.
        let snapshot = SplitSnapshot {
            revision: ConfigRevision::from_bytes(&std::fs::read(config_file).unwrap()),
            enabled: config.split_inboxes.enabled,
            active_accounts: accounts
                .into_iter()
                .zip(ACCOUNTS)
                .map(|(account_id, address)| SplitAccount {
                    account_id,
                    address: address.into(),
                })
                .collect(),
            consented_accounts: accounts.into(),
            model: rail_core::config::splits::DEFAULT_MODEL.into(),
            daily_request_limit: config.split_inboxes.daily_request_limit,
            setup: config.split_inboxes.setup,
            definitions: config.split_inboxes.splits,
        };
        sync_store
            .split_write(
                &splits::SplitWrite::Reconcile {
                    snapshot: Box::new(snapshot),
                },
                rail_core::auth::unix_now(),
            )
            .unwrap();
        Self {
            sync_store,
            dir,
            paths,
            accounts,
            base: rail_core::auth::unix_now() - 120,
            next: 0,
        }
    }

    // This is the production provider-batch transaction, including dirtying and projection.
    // The test supplies the provider data. The child owns its actual daemon and TUI.
    pub fn arrive(&mut self, account: usize, subject: &str, body: &str, sender: &str) -> String {
        self.arrive_with_read_state(account, subject, body, sender, false)
    }

    pub fn arrive_with_read_state(
        &mut self,
        account: usize,
        subject: &str,
        body: &str,
        sender: &str,
        is_read: bool,
    ) -> String {
        self.next += 1;
        let at = self.base + self.next;
        let thread = format!("case-{:03}", self.next);
        let message = format!("message-{:03}", self.next);
        let envelope = Envelope {
            remote_id: message.clone(),
            thread_id: thread.clone(),
            message_id: Some(format!("<{message}@example.test>")),
            date: at,
            internal_date: at * 1000,
            subject: subject.to_owned(),
            snippet: body.chars().take(65).collect(),
            from: vec![Mailbox {
                name: None,
                address: sender.into(),
            }],
            to: vec![Mailbox {
                name: None,
                address: ACCOUNTS[account].into(),
            }],
            folders: vec!["INBOX".into()],
            is_read,
            size: body.len().try_into().unwrap(),
            ..Envelope::default()
        };
        let batch = Self::inbox_batch(self.accounts[account], message, envelope, body);
        let outcome = self.sync_store.apply(&batch, at).unwrap();
        assert_eq!(outcome.upserted, 1);
        thread
    }

    fn inbox_batch(account_id: i64, message: String, envelope: Envelope, body: &str) -> Batch {
        let folder = RemoteFolder {
            remote_id: "INBOX".into(),
            name: "Inbox".into(),
            kind: FolderKind::Inbox,
            parent: None,
        };
        Batch {
            folders: Some(vec![folder]),
            upserts: vec![envelope],
            bodies: vec![(
                message,
                Body {
                    text: body.into(),
                    ..Body::default()
                },
            )],
            ..Batch::new(account_id)
        }
    }

    pub fn thread(&self, remote: &str) -> ThreadRef {
        let db = Store::open_reader(&self.paths.db_file()).unwrap();
        let id = db
            .conn()
            .query_row("SELECT id FROM threads WHERE remote_id=?1", [remote], |r| {
                r.get(0)
            })
            .unwrap();
        splits::thread_ref(db.conn(), id)
            .unwrap()
            .expect("arrived thread has a split incarnation")
    }

    pub fn rows(&self, account: i64, split: Option<SplitId>) -> Vec<i64> {
        let db = Store::open_reader(&self.paths.db_file()).unwrap();
        let accounts = vec![account];
        let scope = match split {
            Some(split_id) => Scope::Split { accounts, split_id },
            None => Scope::Unsorted { accounts },
        };
        let query = ListQuery {
            scope,
            filter: rail_core::store::filter::parse(""),
            saved: None,
            account: AccountFilter::Any,
            utc_offset: 0,
        };
        let page = db.thread_page(&query, PageAt::First).unwrap();
        assert!(
            !page.older && !page.newer,
            "all synthetic cases fit in one page"
        );
        page.rows.iter().map(|row| row.key.thread_id).collect()
    }
}

pub(super) struct Daemon {
    pub client: DaemonClient,
    child: crate::KillsChild,
    connector: Connector,
}

impl Daemon {
    pub async fn start(profile: &Profile, binary: &Path) -> Self {
        Self::start_with_latch(profile, binary, None).await
    }

    pub async fn start_with_latch(profile: &Profile, binary: &Path, latch: Option<&Path>) -> Self {
        let mut cmd = Command::new(binary);
        crate::rail_env(&mut cmd, &profile.dir);
        feature_off_env(&mut cmd, &profile.dir, DISABLED_ENDPOINT, DISABLED_ENDPOINT);
        if let Some(dir) = latch {
            cmd.env("RAIL_TEST_SPLIT_LEARN_LATCH_DIR", dir);
        } else {
            cmd.env_remove("RAIL_TEST_SPLIT_LEARN_LATCH_DIR");
        }
        let child = crate::KillsChild(Some(
            cmd.args(["daemon", "run"])
                .env("RAIL_TEST_IDLE_SECS", "300")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        ));
        let connector = Connector::new(
            profile.paths.clone(),
            Arc::new(|| {
                Err(OpError::internal(
                    "this test client only connects to its owned daemon",
                ))
            }),
        );
        let client = Self::wait_for_counts(&connector, profile).await;
        assert_eq!(client.daemon().pid, child.0.as_ref().unwrap().id());
        assert_eq!(
            std::fs::canonicalize(&client.daemon().data_dir).unwrap(),
            std::fs::canonicalize(&profile.paths.data_dir).unwrap()
        );
        println!("disposable daemon pid={}", client.daemon().pid);
        Self {
            client,
            child,
            connector,
        }
    }

    async fn wait_for_counts(connector: &Connector, profile: &Profile) -> DaemonClient {
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if let Ok(Some(client)) = connector.connect_existing().await {
                    let view = client
                        .call::<op::SplitList>(&SplitListRequest::default())
                        .await
                        .unwrap();
                    let reader = Store::open_reader(&profile.paths.db_file()).unwrap();
                    if view.counts.splits.values().any(Option::is_some)
                        && let Some(thread) = splits::thread_ref(reader.conn(), 1).unwrap()
                        && client
                            .call::<op::SplitTeachRead>(&SplitTeachReadRequest {
                                thread,
                                expected_revision: view.revision,
                            })
                            .await
                            .is_ok()
                    {
                        break client;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("disposable daemon did not publish its initial counts")
    }

    pub async fn stop(mut self) {
        self.connector.stop(self.client).await.unwrap();
        let mut child = self.child.0.take().unwrap();
        assert!(child.wait().unwrap().success());
    }
}
