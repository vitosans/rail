use super::*;

#[test]
fn small_inboxes_read_folder_links_and_look_up_only_their_threads() {
    let mut store = empty();
    put(&mut store, 1, threads("w", 77));
    put(&mut store, 2, threads("h", 500));
    let key = store
        .thread_page(&query(Scope::Inbox { account_id: 1 }), PageAt::First)
        .unwrap()
        .rows[38]
        .key;
    for q in [
        query(Scope::Inbox { account_id: 1 }),
        query(Scope::Unified { accounts: vec![1] }),
        ListQuery {
            account: AccountFilter::Only(1),
            ..query(Scope::Unified {
                accounts: vec![1, 2],
            })
        },
    ] {
        for at in [
            PageAt::First,
            PageAt::Last,
            PageAt::Older(key),
            PageAt::Newer(key),
            PageAt::From(key),
        ] {
            let plan = plan(&store, &q, at);
            assert!(plan.contains("message_folders_by_folder"), "{at:?}: {plan}");
            assert!(
                plan.contains("SEARCH t USING INTEGER PRIMARY KEY"),
                "{at:?}: {plan}"
            );
        }
    }
    let outside_scope = ListQuery {
        account: AccountFilter::Only(2),
        ..query(Scope::Inbox { account_id: 1 })
    };
    assert!(
        store
            .thread_page(&outside_scope, PageAt::First)
            .unwrap()
            .rows
            .is_empty()
    );
}
