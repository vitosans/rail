use super::*;
use crate::splits::{PartialReason, input::canonical_input};
use crate::store::mark_split_fixture_bodies;
use crate::store::splits::{test_support::fixture, thread_ref};

#[test]
fn unverified_body_stays_private_even_after_switching_mail_providers() {
    let (conn, _) = fixture();
    conn.execute("UPDATE accounts SET kind='gmail' WHERE id=1", [])
        .unwrap();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    let input = || canonical_input(&raw_conversation(&conn, &thread).unwrap()).unwrap();
    conn.execute(
        "UPDATE messages SET body_text='legacy attachment' WHERE id=1",
        [],
    )
    .unwrap();
    let legacy = input();
    assert!(legacy.state["messages"][0]["body_text"].is_null());
    assert_eq!(legacy.state["messages"][0]["snippet"], "snippet");
    assert!(!legacy.completeness.is_complete());
    conn.execute("UPDATE accounts SET kind='m365' WHERE id=1", [])
        .unwrap();
    assert!(input().state["messages"][0]["body_text"].is_null());

    conn.execute(
        "UPDATE messages SET body_text='verified inline text' WHERE id=1",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO split_verified_bodies(message_id) VALUES (1)",
        [],
    )
    .unwrap();
    assert_eq!(
        input().state["messages"][0]["body_text"],
        "verified inline text"
    );

    // An older Rail binary may write again after the verified fetch.
    conn.execute(
        "UPDATE messages SET body_text='another legacy attachment' WHERE id=1",
        [],
    )
    .unwrap();
    assert!(input().state["messages"][0]["body_text"].is_null());
}

#[test]
fn hosted_request_omits_cache_only_message_fields_and_attachments() {
    let (conn, snapshot) = fixture();
    let request = || {
        let thread = thread_ref(&conn, 1).unwrap().unwrap();
        let input = canonical_input(&raw_conversation(&conn, &thread).unwrap()).unwrap();
        let request = crate::splits::input::evaluation_request(
            &input,
            &snapshot.definitions,
            &snapshot.model,
        )
        .unwrap();
        serde_json::to_value(request).unwrap()
    };
    let original = request();
    assert_eq!(original["state"]["messages"][0]["body_text"], "body");
    conn.execute(
        "UPDATE threads SET remote_id='private-thread-id' WHERE id=1",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE messages SET bcc_json='[{\"address\":\"bcc@example.test\"}]',
         reply_to_json='[{\"address\":\"reply@example.test\"}]', body_html='<p data-secret=\"private\">body</p>',
         message_id='private-rfc-id', remote_id='private-provider-id', in_reply_to='private-parent',
         references_ids='private-reference', links='[\"https://private.example.test/\"]',
         vouched_domains='[\"private.example.test\"]' WHERE id=1",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO attachments(message_id,remote_part_id,filename,local_path)
         VALUES (1,'private-part','private-file.txt','private-file-path')",
        [],
    )
    .unwrap();
    mark_split_fixture_bodies(&conn).unwrap();
    assert_eq!(request(), original);
    conn.execute("UPDATE messages SET body_text=NULL WHERE id=1", [])
        .unwrap();
    assert_eq!(
        request()["state"]["messages"][0]["body_text"],
        serde_json::Value::Null
    );
}

#[test]
fn split_raw_empty_fetched_body_is_complete_but_missing_body_is_partial() {
    let (conn, _) = fixture();
    conn.execute(
        "UPDATE messages SET subject='',snippet='',body_text='',body_fetched_at=1 WHERE id=1",
        [],
    )
    .unwrap();
    mark_split_fixture_bodies(&conn).unwrap();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    let raw = raw_conversation(&conn, &thread).unwrap();
    assert_eq!(raw.messages[0].body_text.as_deref(), Some(""));
    assert!(raw.messages[0].body_fetched);
    assert!(canonical_input(&raw).unwrap().completeness.is_complete());
    conn.execute("UPDATE messages SET body_text=NULL WHERE id=1", [])
        .unwrap();
    let raw = raw_conversation(&conn, &thread).unwrap();
    assert!(raw.messages[0].body_text.is_none());
    assert!(!raw.messages[0].body_fetched);
    assert!(!canonical_input(&raw).unwrap().completeness.is_complete());
    conn.execute(
        "UPDATE messages SET body_text=?1 WHERE id=1",
        [crate::sync::UNREADABLE_BODY],
    )
    .unwrap();
    mark_split_fixture_bodies(&conn).unwrap();
    let raw = raw_conversation(&conn, &thread).unwrap();
    assert!(raw.messages[0].body_text.is_none());
    assert!(!raw.messages[0].body_fetched);
}

#[test]
fn split_raw_nul_and_multibyte_prefixes_match_full_canonical_evidence() {
    let (conn, _) = fixture();
    for text in [
        "before\0after".to_owned(),
        format!("\0{}", "x".repeat(3000)),
        format!("{}\0{}", "é".repeat(255), "🚋".repeat(700)),
    ] {
        conn.execute(
            "UPDATE messages SET subject=?1,snippet=?1,body_text=?1 WHERE id=1",
            [text],
        )
        .unwrap();
        mark_split_fixture_bodies(&conn).unwrap();
        let bounded = raw_conversation(&conn, &thread_ref(&conn, 1).unwrap().unwrap()).unwrap();
        let actual = canonical_input(&bounded).unwrap();
        let expected = canonical_input(&full_snapshot(&conn, &bounded)).unwrap();
        assert_eq!(actual.state, expected.state);
        assert_eq!(actual.hash, expected.hash);
        assert_eq!(actual.completeness, expected.completeness);
    }
}

#[test]
fn split_raw_bounded_body_keeps_opposite_endings_in_compiled_state() {
    let (conn, _) = fixture();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    let mut hashes = Vec::new();
    for decision in ["Approval required", "Already approved"] {
        let text = format!(
            "Request\0{}\n{decision}\n> Previous discussion.\n> Status pending.",
            "🚋".repeat(12_000)
        );
        conn.execute(
            "UPDATE messages SET body_text=?1,body_fetched_at=1 WHERE id=1",
            [&text],
        )
        .unwrap();
        mark_split_fixture_bodies(&conn).unwrap();
        let raw = raw_conversation(&conn, &thread).unwrap();
        let projected = raw.messages[0].body_text.as_deref().unwrap();
        assert!(projected.starts_with("Request\0"));
        assert!(projected.contains(decision));
        assert!(projected.len() < 5 * 1024);
        let compiled = canonical_input(&raw).unwrap();
        let expected = canonical_input(&full_snapshot(&conn, &raw)).unwrap();
        assert_eq!(compiled.state, expected.state);
        assert_eq!(compiled.hash, expected.hash);
        assert!(!compiled.completeness.is_complete());
        assert!(
            compiled.state["messages"][0]["body_text"]
                .as_str()
                .unwrap()
                .contains(decision)
        );
        hashes.push(compiled.hash);
    }
    assert_ne!(hashes[0], hashes[1]);
}

#[test]
fn split_raw_body_windows_preserve_contiguous_bytes_and_provider_marker() {
    let (conn, _) = fixture();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    let read_cap = 2 * (MAX_BODY_BYTES + 4) + TRUNCATED_MARKER.len();
    for length in [MAX_BODY_BYTES, read_cap, read_cap + 1, read_cap * 5] {
        let text = format!(
            "{}\0{TRUNCATED_MARKER}",
            "x".repeat(length - 1 - TRUNCATED_MARKER.len())
        );
        conn.execute(
            "UPDATE messages SET body_text=?1,body_fetched_at=1 WHERE id=1",
            [&text],
        )
        .unwrap();
        mark_split_fixture_bodies(&conn).unwrap();
        let raw = raw_conversation(&conn, &thread).unwrap();
        let projected = raw.messages[0].body_text.as_deref().unwrap();
        assert_eq!(projected.len(), length.min(read_cap));
        if length <= read_cap {
            assert_eq!(projected, text);
        }
        assert!(projected.ends_with(&format!("\0{TRUNCATED_MARKER}")));
        let compiled = canonical_input(&raw).unwrap();
        let expected = canonical_input(&full_snapshot(&conn, &raw)).unwrap();
        assert_eq!(compiled.state, expected.state);
        assert_eq!(compiled.hash, expected.hash);
        assert!(!compiled.completeness.is_complete());
    }
}

#[test]
fn split_raw_body_windows_reject_invalid_utf8_in_retained_bytes() {
    let (conn, _) = fixture();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    for length in [12, 10_000] {
        let mut bytes = vec![b'a'; length];
        bytes[length - 1] = 0xe2;
        conn.execute(
            "UPDATE messages SET body_text=CAST(?1 AS TEXT),body_fetched_at=1 WHERE id=1",
            [bytes],
        )
        .unwrap();
        mark_split_fixture_bodies(&conn).unwrap();
        assert!(raw_conversation(&conn, &thread).is_err());
    }
}

#[test]
fn split_raw_anchor_normalizes_unicode_owner_before_excluding_self() {
    let (conn, _) = fixture();
    conn.execute(
        "UPDATE accounts SET address='reader@bücher.test' WHERE id=1",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE messages SET from_json=?1 WHERE id=1",
        [r#"[{"address":"reader@xn--bcher-kva.test"}]"#],
    )
    .unwrap();
    add_message(&conn, 100, 1700000001, 1700000001000, "other@example.test");
    let raw = raw_conversation(&conn, &thread_ref(&conn, 1).unwrap().unwrap()).unwrap();
    assert_eq!(raw.anchor.as_ref().unwrap().address, "other@example.test");
    let canonical = canonical_input(&raw).unwrap();
    assert_eq!(canonical.state["messages"][0]["direction"], "sent");
}

#[test]
fn local_split_anchors_support_broad_overrides_before_semantic_preparation() {
    use crate::splits::{ConfigRevision, ResolutionSource, SplitScope};
    use crate::store::splits::{
        DirtyReason, mark_dirty, reconcile, route, rules_list,
        test_support::{request, seed, write},
    };

    let (mut conn, mut snapshot) = fixture();
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    assert!(rules_list(&conn, &thread).unwrap().routing_sender.is_none());
    snapshot.revision = ConfigRevision::from_bytes(b"local rules");
    for split in &mut snapshot.definitions {
        split.question.clear();
        split.filter = "subject:billing".into();
    }
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    let anchor = rules_list(&conn, &thread).unwrap().routing_sender.unwrap();
    assert_eq!(anchor.address, "sender@example.test");
    let destination = snapshot.definitions[1].id;
    for (scope, source) in [
        (SplitScope::Domain, ResolutionSource::Domain),
        (SplitScope::Sender, ResolutionSource::Sender),
    ] {
        let mut change = request(&conn, &snapshot, &[1]);
        change.scope = scope;
        write(&mut conn, |tx| route(tx, &change, 1));
        let rules = rules_list(&conn, &thread).unwrap();
        assert_eq!(rules.resolutions[&destination].source, source);
    }
    seed(&conn, 1, 3);
    write(&mut conn, |tx| mark_dirty(tx, &[3], DirtyReason::Semantic));
    let arrival = rules_list(&conn, &thread_ref(&conn, 3).unwrap().unwrap()).unwrap();
    assert_eq!(
        arrival.resolutions[&destination].source,
        ResolutionSource::Sender
    );
    add_message(&conn, 100, 1, 1000, "older@backfill.test");
    write(&mut conn, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    assert_eq!(
        rules_list(&conn, &thread).unwrap().routing_sender,
        Some(anchor)
    );
    assert_eq!(prepared_revision(&conn, 1), 0);
}

fn prepared_revision(conn: &Connection, thread_id: i64) -> i64 {
    conn.query_row(
        "SELECT prepared_revision FROM split_thread_state WHERE thread_id=?1",
        [thread_id],
        |r| r.get(0),
    )
    .unwrap()
}

fn add_message(conn: &Connection, id: i64, date: i64, internal: i64, sender: &str) {
    let addresses = serde_json::to_string(&vec![serde_json::json!({"address":sender})]).unwrap();
    let recipients: Vec<_> = (0..24)
        .map(|n| serde_json::json!({"address":format!("person{n}@example.test")}))
        .collect();
    conn.execute(
        "INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,cc_json,
        subject,date,internal_date,snippet,body_text,body_fetched_at)
        VALUES(?1,1,1,CAST(?1 AS TEXT),?2,?3,'[]',?4,?5,?6,?4,?7,1)",
        params![
            id,
            addresses,
            serde_json::to_string(&recipients).unwrap(),
            "é".repeat(600),
            date,
            internal,
            "🚋".repeat(1100)
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO split_verified_bodies(message_id) VALUES (?1)",
        [id],
    )
    .unwrap();
}

fn full_snapshot(conn: &Connection, bounded: &RawConversation) -> RawConversation {
    let mut full = bounded.clone();
    full.messages=conn.prepare("SELECT id,remote_id,from_json,to_json,cc_json,subject,date,internal_date,
        snippet,body_text,body_fetched_at IS NOT NULL,NULL FROM messages WHERE thread_id=1 AND account_id=1 AND is_draft=0")
        .unwrap().query_map([],raw_message).unwrap().collect::<Result<_,_>>().unwrap();
    full
}

#[test]
fn split_raw_bounded_selection_matches_full_canonical_snapshot() {
    let (conn, _) = fixture();
    for index in 0..36 {
        let date = if index % 3 == 0 { i64::MAX } else { 0 };
        let millis = if index % 11 == 0 {
            i64::MIN
        } else {
            (index - 50) * 1000 - 1
        };
        add_message(&conn, 100 + index, date, millis, "sender@example.test");
    }
    let thread = thread_ref(&conn, 1).unwrap().unwrap();
    let bounded = raw_conversation(&conn, &thread).unwrap();
    assert!(bounded.messages.len() <= 26);
    let full = full_snapshot(&conn, &bounded);
    assert!(full.messages.len() > 26);
    let expected = canonical_input(&full).unwrap();
    let actual = canonical_input(&bounded).unwrap();
    assert_eq!(actual.hash, expected.hash);
    assert_eq!(actual.state, expected.state);
    assert_eq!(actual.completeness, expected.completeness);
    let reasons = actual.state["completeness"]["reasons"].as_array().unwrap();
    assert!(reasons.contains(&serde_json::to_value(PartialReason::HeadersTruncated).unwrap()));
    assert!(reasons.contains(&serde_json::to_value(PartialReason::OlderMessagesOmitted).unwrap()));
}

#[test]
fn split_raw_negative_milliseconds_and_invalid_dates_preserve_order_and_anchor() {
    let (conn, _) = fixture();
    add_message(&conn, 100, i64::MAX, -1, "earliest@example.test");
    add_message(&conn, 101, 0, 0, "later@example.test");
    add_message(&conn, 102, i64::MIN, i64::MIN, "invalid@example.test");
    let bounded = raw_conversation(&conn, &thread_ref(&conn, 1).unwrap().unwrap()).unwrap();
    assert_eq!(
        bounded.anchor.as_ref().unwrap().address,
        "earliest@example.test"
    );
    let actual = canonical_input(&bounded).unwrap();
    let expected = canonical_input(&full_snapshot(&conn, &bounded)).unwrap();
    assert_eq!(actual.hash, expected.hash);
    assert_eq!(actual.state, expected.state);
    assert_eq!(
        actual.state["messages"][0]["sent_at"],
        "1969-12-31T23:59:59Z"
    );
    assert_eq!(
        actual.state["messages"][1]["sent_at"],
        "1970-01-01T00:00:00Z"
    );
}
