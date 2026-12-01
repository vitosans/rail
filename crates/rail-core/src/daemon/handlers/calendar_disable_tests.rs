//! `calendar.disable` through a real daemon over a store holding queued calendar changes: the
//! account's changes go with its calendar, and the answer says how many were not sent.

use super::calendar_outbox_tests::{daemon, queue_answer, standup};
use crate::calendar::model::Answer;
use crate::daemon::DaemonClient;
use crate::ops::op::CalendarDisable;
use crate::ops::{CalendarDisableRequest, CalendarDisableResponse};
use crate::paths::Paths;
use crate::store::Store;

/// Turn off the calendar of the account "work".
async fn disable(client: &DaemonClient) -> CalendarDisableResponse {
    let request = CalendarDisableRequest {
        account: "work".into(),
    };
    client.call::<CalendarDisable>(&request).await.unwrap()
}

/// How many calendar changes of the account the store still holds.
fn rows_of(paths: &Paths, account_id: i64) -> i64 {
    let store = Store::open_reader(&paths.db_file()).unwrap();
    store
        .conn()
        .query_row(
            "SELECT count(*) FROM calendar_outbox WHERE account_id = ?1",
            [account_id],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn disable_drops_the_accounts_unsent_changes_and_says_how_many() {
    let (d, account_id) = daemon(vec![standup(Vec::new())], |store, seeded| {
        queue_answer(store, seeded, "t1", Answer::Accepted);
        queue_answer(store, seeded, "t2", Answer::Declined);
        seeded.account_id
    })
    .await;
    assert_eq!(rows_of(&d.paths, account_id), 2, "both changes are queued");

    let answer = disable(&d.client).await;

    assert_eq!(
        answer,
        CalendarDisableResponse {
            account: "work".into(),
            dropped: 2,
        }
    );
    assert_eq!(rows_of(&d.paths, account_id), 0, "the changes are gone");
    assert_eq!(
        disable(&d.client).await.dropped,
        0,
        "a second run drops none"
    );
}
