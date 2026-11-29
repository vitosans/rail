//! Independent G2 fixtures. All writes target a temporary database and the real writer.

use std::path::PathBuf;
use std::time::Duration;

use rail_core::ops::splits::{SplitRouteRequest, SplitRouteResponse};
use rail_core::splits::input::evaluation_request;
use rail_core::splits::jev::validate_response;
use rail_core::splits::{
    ClaimedEvaluation, PreparedInput, SplitScope, SplitSnapshot, canonical_input,
};
use rail_core::store::Store;
use rail_core::store::splits::{self, RequestReservation, SplitWrite, SplitWriteOutcome};
use rail_core::sync::{WriterHandle, WriterTask, spawn_writer};
use serde_json::{Value, json};

pub(super) const NOW: i64 = 1_700_000_000;

pub(super) struct Fixture {
    _directory: tempfile::TempDir,
    pub db: PathBuf,
    pub snapshot: SplitSnapshot,
    pub reader: Store,
    pub writer: WriterHandle,
    task: WriterTask,
}

impl Fixture {
    pub fn seeded() -> Self {
        Self::seeded_with_extra(0)
    }

    pub fn seeded_with_extra(extra: u32) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("qa-split.db");
        let store = Store::open(&db).unwrap();
        let snapshot = super::g1_fixture::seed(&store);
        store
            .conn()
            .execute("UPDATE accounts SET kind='m365' WHERE id=2", [])
            .unwrap();
        for index in 0..extra {
            let id = i64::from(index) + 10;
            store
                .conn()
                .execute(
                    "INSERT INTO threads(id,account_id,remote_id) VALUES(?1,1,?2)",
                    (id, format!("qa-page-thread-{index}")),
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
                 subject,date,internal_date,snippet,body_text,body_fetched_at)
                 VALUES(?1,1,?1,?2,'[{\"address\":\"sender@example.test\"}]',
                 '[{\"address\":\"reader@example.test\"}]','Synthetic page',?3,?4,
                 'Synthetic page','Synthetic page body',1)",
                    (id, format!("qa-page-message-{index}"), NOW, NOW * 1000),
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO message_folders(message_id,folder_id) VALUES(?1,1)",
                    [id],
                )
                .unwrap();
        }
        drop(store);
        let (writer, task) = spawn_writer(&db).unwrap();
        let reader = Store::open_reader(&db).unwrap();
        Self {
            _directory: directory,
            db,
            snapshot,
            reader,
            writer,
            task,
        }
    }

    /// Establish the accepted G1 projection only; this does not test runtime bootstrap.
    pub async fn with_g1_projection() -> Self {
        let fixture = Self::seeded();
        let outcome = fixture
            .writer
            .split_at(
                SplitWrite::Reconcile {
                    snapshot: Box::new(fixture.snapshot.clone()),
                },
                NOW,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, SplitWriteOutcome::Runtime(state) if state.ready));
        // Both accounts consented. This fixture starts with complete fetched bodies.
        let store = Store::open(&fixture.db).unwrap();
        rail_core::store::mark_split_fixture_bodies(store.conn()).unwrap();
        fixture
    }

    pub fn scalar(&self, sql: &str) -> i64 {
        self.reader
            .conn()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    pub fn revisions(&self, id: i64) -> (i64, i64) {
        self.reader.conn().query_row(
            "SELECT dirty_revision,prepared_revision FROM split_thread_state WHERE thread_id=?1",
            [id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap()
    }

    pub fn input_hash(&self, id: i64) -> String {
        self.reader
            .conn()
            .query_row(
                "SELECT input_hash FROM split_thread_state WHERE thread_id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub fn membership(&self, id: i64, split: usize) -> (String, bool) {
        self.reader.conn().query_row(
            "SELECT kind,removal_safe FROM split_memberships WHERE thread_id=?1 AND split_id=?2",
            (id, self.snapshot.definitions[split].id.to_string()),
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap()
    }

    pub async fn claim_unreserved(&self, id: i64, now: i64) -> ClaimedEvaluation {
        let thread = splits::thread_ref(self.reader.conn(), id).unwrap().unwrap();
        let raw = splits::raw_conversation(self.reader.conn(), &thread).unwrap();
        let input = PreparedInput {
            thread,
            expected_dirty_revision: raw.dirty_revision,
            canonical: canonical_input(&raw).unwrap(),
            anchor: raw.anchor,
        };
        let request = evaluation_request(
            &input.canonical,
            &self.snapshot.definitions,
            &self.snapshot.model,
        )
        .unwrap();
        assert!(matches!(
            self.writer
                .split_at(
                    SplitWrite::Prepare {
                        input: Box::new(input.clone())
                    },
                    now,
                )
                .await
                .unwrap(),
            SplitWriteOutcome::Prepared(true)
        ));
        let SplitWriteOutcome::Claimed(Some(claimed)) = self
            .writer
            .split_at(
                SplitWrite::Claim {
                    input: Box::new(input),
                    request: Box::new(request),
                },
                now,
            )
            .await
            .unwrap()
        else {
            panic!("eligible synthetic conversation was not claimed");
        };
        *claimed
    }

    pub async fn reserve(
        &self,
        claimed: &ClaimedEvaluation,
        day: &str,
        now: i64,
    ) -> RequestReservation {
        let SplitWriteOutcome::Reservation(reservation) = self
            .writer
            .split_at(
                SplitWrite::ReserveRequest {
                    lease: claimed.lease.clone(),
                    utc_day: day.into(),
                },
                now,
            )
            .await
            .unwrap()
        else {
            panic!("reservation returned an unrelated outcome")
        };
        reservation
    }

    pub async fn claim(&self, id: i64, now: i64) -> ClaimedEvaluation {
        let claimed = self.claim_unreserved(id, now).await;
        assert!(matches!(
            self.reserve(&claimed, "2023-11-14", now).await,
            RequestReservation::Reserved(_)
        ));
        claimed
    }

    pub async fn complete(&self, claimed: ClaimedEvaluation, now: i64) -> bool {
        let answers: serde_json::Map<String, Value> = claimed
            .request
            .questions
            .keys()
            .map(|id| (id.clone(), json!({"type":"noul","noul":0.9})))
            .collect();
        let bytes =
            serde_json::to_vec(&json!({"model":claimed.request.model,"answers":answers})).unwrap();
        let batch = validate_response(&bytes, &claimed.request).unwrap();
        let SplitWriteOutcome::Applied(applied) = self
            .writer
            .split_at(
                SplitWrite::Complete {
                    lease: claimed.lease,
                    batch,
                },
                now,
            )
            .await
            .unwrap()
        else {
            panic!("completion returned an unrelated outcome");
        };
        applied
    }

    pub fn route_request(&self, id: i64) -> SplitRouteRequest {
        SplitRouteRequest {
            threads: vec![splits::thread_ref(self.reader.conn(), id).unwrap().unwrap()],
            source_split_id: None,
            destination_split_id: Some(self.snapshot.definitions[0].id),
            scope: SplitScope::Conversation,
            expected_revision: self.snapshot.revision.clone(),
            expected_rules_revision: splits::runtime(self.reader.conn()).unwrap().rules_revision,
        }
    }

    pub async fn route(&self, request: SplitRouteRequest, now: i64) -> SplitRouteResponse {
        let SplitWriteOutcome::Routed(response) = self
            .writer
            .split_at(SplitWrite::Route { request }, now)
            .await
            .unwrap()
        else {
            panic!("route returned an unrelated outcome");
        };
        response
    }

    pub async fn finish(self) {
        drop(self.reader);
        drop(self.writer);
        assert!(self.task.finish(Duration::from_secs(5)).await);
    }

    pub async fn restart(self) -> Self {
        let Self {
            _directory,
            db,
            snapshot,
            reader,
            writer,
            task,
        } = self;
        drop(reader);
        drop(writer);
        assert!(
            task.finish(Duration::from_secs(5)).await,
            "old writer must actually finish"
        );
        let (writer, task) = spawn_writer(&db).unwrap();
        let reader = Store::open_reader(&db).unwrap();
        Self {
            _directory,
            db,
            snapshot,
            reader,
            writer,
            task,
        }
    }
}
