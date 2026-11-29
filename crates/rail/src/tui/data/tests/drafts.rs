//! Draft operations and the mail events they emit.

use super::*;

fn save_request(kind: DraftKind) -> DraftSaveRequest {
    DraftSaveRequest {
        account: "work".into(),
        draft: None,
        kind,
        reply_to: (kind != DraftKind::New).then_some(ReplyTo { message: 3 }),
        to: vec!["dana@example.com".into()],
        cc: vec![],
        bcc: vec![],
        subject: "SECRET subject".into(),
        body: "SECRET body".into(),
        attachments: vec![DraftAttachment::File {
            path: "/tmp/SECRET.pdf".into(),
        }],
        client_token: "tok-save".into(),
    }
}

#[tokio::test]
async fn the_fake_records_draft_calls_and_answers_them() {
    let fake = std::sync::Arc::new(FakeDaemon::default());
    let link = DaemonLink::fake(fake.clone());
    let bound = Duration::from_secs(5);
    let call = SaveCall {
        seq: 2,
        request: save_request(DraftKind::New),
    };
    let saved = events(link.draft_save(call.clone()), 1, bound).await;
    let [
        MailEvent::DraftSaved {
            seq: 2,
            result: Ok(first),
        },
    ] = saved.as_slice()
    else {
        panic!("{saved:?}");
    };
    assert_eq!(first.message_id, "<fake@example.com>");
    let again = events(link.draft_save(call), 1, bound).await;
    let [
        MailEvent::DraftSaved {
            result: Ok(second), ..
        },
    ] = again.as_slice()
    else {
        panic!("{again:?}");
    };
    assert_ne!(first.draft, second.draft, "a fresh draft each time");
    let sent = events(link.draft_send(4, first.draft, "tok-send".into()), 1, bound).await;
    assert!(
        matches!(sent.as_slice(), [MailEvent::DraftSent { seq: 4, client_token, result: Ok(_), .. }] if client_token == "tok-send"),
        "{sent:?}"
    );
    let gone = events(link.draft_discard(first.draft), 1, bound).await;
    assert!(matches!(
        gone.as_slice(),
        [MailEvent::DraftDiscarded { result: Ok(()), .. }]
    ));
    assert_eq!(
        fake.calls.lock().unwrap()[0],
        FakeCall::DraftSave {
            kind: DraftKind::New,
            to: vec!["dana@example.com".into()],
            subject: "SECRET subject".into(),
            attachments: 1,
        }
    );
    let calls = fake.calls.lock().unwrap();
    assert_eq!(
        calls[2..],
        [
            FakeCall::DraftSend {
                draft: first.draft,
                client_token: "tok-send".into()
            },
            FakeCall::DraftDiscard { draft: first.draft }
        ]
    );
}

#[tokio::test]
async fn a_save_hook_and_the_scripted_answers_replace_the_defaults() {
    let fake = std::sync::Arc::new(FakeDaemon::default());
    let link = DaemonLink::fake(fake.clone());
    let bound = Duration::from_secs(5);
    *fake.on_save.lock().unwrap() = Some(Box::new(|call| {
        Err(OpError::invalid_input(format!("hooked {}", call.seq)))
    }));
    *fake.send_answer.lock().unwrap() = Some(Err(OpError::internal("no send")));
    *fake.discard_answer.lock().unwrap() = Some(Err(OpError::internal("no discard")));
    let call = SaveCall {
        seq: 9,
        request: save_request(DraftKind::Reply),
    };
    let saved = events(link.draft_save(call), 1, bound).await;
    assert!(matches!(
        saved.as_slice(),
        [MailEvent::DraftSaved {
            seq: 9,
            result: Err(_)
        }]
    ));
    let sent = events(link.draft_send(1, 5, "t".into()), 1, bound).await;
    assert!(matches!(
        sent.as_slice(),
        [MailEvent::DraftSent { result: Err(_), .. }]
    ));
    let gone = events(link.draft_discard(5), 1, bound).await;
    assert!(matches!(
        gone.as_slice(),
        [MailEvent::DraftDiscarded {
            draft: 5,
            result: Err(_)
        }]
    ));
}

#[test]
fn a_save_call_and_the_draft_events_debug_without_content() {
    let call = SaveCall {
        seq: 3,
        request: save_request(DraftKind::Forward),
    };
    let shown = format!("{call:?}");
    assert!(
        !shown.contains("SECRET") && !shown.contains("dana"),
        "{shown}"
    );
    assert!(
        shown.contains("seq: 3") && shown.contains("Forward"),
        "{shown}"
    );
    let saved = MailEvent::DraftSaved {
        seq: 3,
        result: Err(OpError::internal("SECRET detail")),
    };
    let sent = MailEvent::DraftSent {
        seq: 4,
        draft: 8,
        client_token: "SECRET-token".into(),
        result: Err(OpError::internal("SECRET detail")),
    };
    let edited = MailEvent::EditorDone(Err("cannot run SECRET".into()));
    for event in [saved, sent, edited] {
        let shown = format!("{event:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}

#[tokio::test]
async fn the_reader_answers_reply_sources_suggestions_and_drafts() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let envelopes: Vec<_> = inbox_threads("w", 2).into_iter().map(|e| (0, e)).collect();
    let mut store = seed_store(&paths, &[("work", "w@example.com")], &envelopes);
    let (message, thread, account): (i64, i64, i64) = store
        .conn()
        .query_row(
            "SELECT m.id, m.thread_id, m.account_id FROM messages m ORDER BY m.id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let _ = &mut store;
    let reader = StoreReader::new(paths.db_file());
    let bound = Duration::from_secs(5);
    for target in [ReplyTarget::Message(message), ReplyTarget::Thread(thread)] {
        let got = events(reader.reply_source(1, target), 1, bound).await;
        let [
            MailEvent::ReplySource {
                seq: 1,
                result: Ok(Some(source)),
            },
        ] = got.as_slice()
        else {
            panic!("{got:?}");
        };
        assert_eq!((source.message, source.account_id), (message, account));
    }
    let missing = events(
        reader.reply_source(2, ReplyTarget::Message(9_999)),
        1,
        bound,
    )
    .await;
    assert!(matches!(
        missing.as_slice(),
        [MailEvent::ReplySource {
            result: Ok(None),
            ..
        }]
    ));
    let empty = events(reader.reply_source(3, ReplyTarget::Thread(9_999)), 1, bound).await;
    assert!(matches!(
        empty.as_slice(),
        [MailEvent::ReplySource {
            result: Ok(None),
            ..
        }]
    ));
    let found = events(reader.suggest(4, String::new()), 1, bound).await;
    let [
        MailEvent::Suggestions {
            seq: 4,
            result: Ok(entries),
        },
    ] = found.as_slice()
    else {
        panic!("{found:?}");
    };
    assert!(
        !entries.is_empty(),
        "the seeded senders are in the address book"
    );
    let missing = events(reader.draft(6, 999), 1, bound).await;
    assert!(matches!(
        missing.as_slice(),
        [MailEvent::Draft {
            seq: 6,
            result: Ok(None)
        }]
    ));
}

#[tokio::test]
async fn the_fake_records_push_and_import_and_answers_with_the_token() {
    let fake = std::sync::Arc::new(FakeDaemon::default());
    let link = DaemonLink::fake(fake.clone());
    let bound = Duration::from_secs(5);
    let pushed = events(link.draft_push(3, 7, "tok-push".into()), 1, bound).await;
    assert!(
        matches!(pushed.as_slice(), [MailEvent::DraftPushed { seq: 3, draft: 7, client_token, result: Ok(_) }] if client_token == "tok-push"),
        "{pushed:?}"
    );
    let imported = events(
        link.draft_import(4, "work".into(), 42, "tok-import".into()),
        1,
        bound,
    )
    .await;
    assert!(
        matches!(
            imported.as_slice(),
            [MailEvent::DraftImported {
                seq: 4,
                message: 42,
                result: Ok(_)
            }]
        ),
        "{imported:?}"
    );
    assert_eq!(
        *fake.calls.lock().unwrap(),
        [
            FakeCall::DraftPush {
                draft: 7,
                client_token: "tok-push".into()
            },
            FakeCall::DraftImport {
                account: "work".into(),
                message: 42,
                client_token: "tok-import".into()
            }
        ]
    );
    *fake.push_answer.lock().unwrap() = Some(Err(OpError::internal("no push")));
    *fake.import_answer.lock().unwrap() = Some(Err(OpError::internal("no import")));
    let pushed = events(link.draft_push(1, 7, "t".into()), 1, bound).await;
    assert!(matches!(
        pushed.as_slice(),
        [MailEvent::DraftPushed { result: Err(_), .. }]
    ));
    let imported = events(link.draft_import(2, "work".into(), 1, "t".into()), 1, bound).await;
    assert!(matches!(
        imported.as_slice(),
        [MailEvent::DraftImported { result: Err(_), .. }]
    ));
}

#[tokio::test]
async fn the_daemon_link_sends_the_push_and_import_requests_the_ops_name() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), WORK).unwrap();
    let (ctx, _urls) = daemon_ctx(&paths, None).await;
    let link = DaemonLink::new(ctx.daemon.clone());
    let bound = Duration::from_secs(10);
    let pushed = events(link.draft_push(1, 999, "tok".into()), 1, bound).await;
    let [
        MailEvent::DraftPushed {
            client_token,
            result: Err(_),
            ..
        },
    ] = pushed.as_slice()
    else {
        panic!("{pushed:?}");
    };
    assert_eq!(
        client_token, "tok",
        "the daemon knows the op and answers it"
    );
    let imported = events(
        link.draft_import(2, "work".into(), 999, "tok".into()),
        1,
        bound,
    )
    .await;
    assert!(
        matches!(
            imported.as_slice(),
            [MailEvent::DraftImported {
                message: 999,
                result: Err(_),
                ..
            }]
        ),
        "{imported:?}"
    );
}

#[tokio::test]
async fn the_reader_answers_the_drafts_folder_of_the_accounts_asked_for() {
    use rail_core::store::drafts::{DraftWrite, Recipient};
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let mut store = seed_store(&paths, &[("work", "w@example.com")], &[]);
    let account: i64 = store
        .conn()
        .query_row("SELECT id FROM accounts LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let write = DraftWrite {
        id: None,
        account_id: account,
        kind: DraftKind::New,
        thread_id: None,
        remote_thread_id: None,
        in_reply_to: None,
        references: None,
        to: vec![Recipient {
            name: None,
            address: "dana@example.com".into(),
        }],
        cc: vec![],
        bcc: vec![],
        subject: "hello".into(),
        body: String::new(),
        attachments: vec![],
        message_id: "<a@example.com>".into(),
        source_remote_id: None,
    };
    store.draft_upsert(&write, 1_760_000_000).unwrap();
    let reader = StoreReader::new(paths.db_file());
    let bound = Duration::from_secs(5);
    let mine = events(reader.drafts_folder(8, vec![account]), 1, bound).await;
    assert!(
        matches!(mine.as_slice(), [MailEvent::DraftsFolder { seq: 8, result: Ok(rows) }] if rows.len() == 1),
        "{mine:?}"
    );
    let other = events(reader.drafts_folder(9, vec![account + 100]), 1, bound).await;
    assert!(
        matches!(other.as_slice(), [MailEvent::DraftsFolder { seq: 9, result: Ok(rows) }] if rows.is_empty()),
        "{other:?}"
    );
}

#[test]
fn the_push_import_and_folder_events_debug_without_content() {
    let pushed = MailEvent::DraftPushed {
        seq: 1,
        draft: 2,
        client_token: "SECRET-token".into(),
        result: Err(OpError::internal("SECRET detail")),
    };
    let imported = MailEvent::DraftImported {
        seq: 3,
        message: 4,
        result: Err(OpError::internal("SECRET detail")),
    };
    let folder = MailEvent::DraftsFolder {
        seq: 5,
        result: Err(ReadError::Failed(OpError::internal("SECRET detail"))),
    };
    for event in [pushed, imported, folder] {
        let shown = format!("{event:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}
