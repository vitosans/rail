//! The folder listing against fake Graph: a nested tree named `Parent/Child` with parents,
//! the well-known kinds, search folders and non-mail roots left out with their children,
//! paging, ids Rail would not send, and a failing well-known lookup.

use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::fixtures::{Graph, ROOT, folder};
use super::folders::{MAX_FOLDER_DEPTH, MAX_FOLDER_PAGES, MAX_FOLDERS};
use crate::provider::{FolderKind, Provider, ProviderError, RemoteFolder};

fn s(text: &str) -> String {
    text.to_string()
}

fn ids(found: &[RemoteFolder]) -> Vec<&str> {
    found.iter().map(|f| f.remote_id.as_str()).collect()
}

#[tokio::test]
async fn a_nested_tree_is_named_parent_slash_child_with_its_parents_and_kinds() {
    let g = Graph::start().await;
    g.mount_root(json!([
        folder("f-inbox", "Inbox", 1),
        folder("f-sent", "Sent Items", 0),
        folder("f-deleted", "Deleted Items", 0),
        folder("f-projects", "Projects", 1),
    ]))
    .await;
    g.mount_children("f-inbox", json!([folder("f-clients", "Clients", 1)]))
        .await;
    g.mount_children("f-clients", json!([folder("f-acme", "Acme", 0)]))
        .await;
    g.mount_children("f-projects", json!([folder("f-2026", "2026", 0)]))
        .await;
    g.mount_well_known(&[
        ("inbox", "f-inbox"),
        ("sentitems", "f-sent"),
        ("deleteditems", "f-deleted"),
    ])
    .await;
    let found = g.provider().folders().await.unwrap();
    let shown: Vec<(String, FolderKind, Option<String>)> = found
        .iter()
        .map(|f| (f.name.clone(), f.kind, f.parent.clone()))
        .collect();
    assert_eq!(
        shown,
        [
            (s("Deleted Items"), FolderKind::Trash, None),
            (s("Inbox"), FolderKind::Inbox, None),
            (s("Inbox/Clients"), FolderKind::User, Some(s("f-inbox"))),
            (
                s("Inbox/Clients/Acme"),
                FolderKind::User,
                Some(s("f-clients"))
            ),
            (s("Projects"), FolderKind::User, None),
            (s("Projects/2026"), FolderKind::User, Some(s("f-projects"))),
            (s("Sent Items"), FolderKind::Sent, None),
        ]
    );
    let acme = found
        .iter()
        .find(|f| f.name == "Inbox/Clients/Acme")
        .unwrap();
    assert_eq!(acme.remote_id, "f-acme");
}

#[tokio::test]
async fn search_folders_and_non_mail_roots_are_left_out_with_their_children() {
    let g = Graph::start().await;
    let mut search = folder("f-search", "Unread mail", 0);
    search["@odata.type"] = json!("#microsoft.graph.mailSearchFolder");
    g.mount_root(json!([
        folder("f-inbox", "Inbox", 0),
        search,
        folder("f-conv", "Conversation History", 1),
        folder("f-rss", "RSS Feeds", 0),
        folder("f-subs", "RSS Subscriptions", 0),
        folder("f-sync", "Sync Issues", 3),
    ]))
    .await;
    for skipped in ["f-conv", "f-sync"] {
        Mock::given(method("GET"))
            .and(path(format!(
                "{ROOT}/me/mailFolders/{skipped}/childFolders"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
            .expect(0)
            .mount(&g.server)
            .await;
    }
    g.mount_well_known(&[("inbox", "f-inbox")]).await;
    let inventory = g.provider().known_folder_inventory().await.unwrap();
    assert_eq!(ids(&inventory.folders), ["f-inbox"]);
    assert!(inventory.complete);
}

#[tokio::test]
async fn every_page_of_a_listing_is_followed() {
    let g = Graph::start().await;
    let first = json!({
        "value": [folder("f-inbox", "Inbox", 0)],
        "@odata.nextLink": g.link_to("folders-2"),
    });
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/mailFolders")))
        .and(query_param("includeHiddenFolders", "true"))
        .and(query_param("$top", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(first))
        .expect(1)
        .mount(&g.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/links/folders-2")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"value": [folder("f-later", "Later", 0)]})),
        )
        .expect(1)
        .mount(&g.server)
        .await;
    g.mount_well_known(&[]).await;
    let found = g.provider().folders().await.unwrap();
    assert_eq!(ids(&found), ["f-inbox", "f-later"]);
}

#[tokio::test]
async fn ids_rail_would_not_put_in_a_path_are_left_out() {
    let g = Graph::start().await;
    g.mount_root(json!([
        folder("f-inbox", "Inbox", 0),
        folder("../me", "Sneaky", 1),
        folder("a b", "Space", 0),
    ]))
    .await;
    g.mount_well_known(&[("inbox", "f-inbox")]).await;
    let inventory = g.provider().known_folder_inventory().await.unwrap();
    assert_eq!(ids(&inventory.folders), ["f-inbox"]);
    assert!(!inventory.complete);
}

#[tokio::test]
async fn a_failing_well_known_lookup_fails_the_listing() {
    let g = Graph::start().await;
    g.mount_root(json!([folder("f-inbox", "Inbox", 0)])).await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/mailFolders/inbox")))
        .respond_with(ResponseTemplate::new(503))
        .mount(&g.server)
        .await;
    let error = g.provider().folders().await.unwrap_err();
    assert!(
        matches!(error, ProviderError::Transient { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_slash_in_a_folders_own_name_is_not_read_as_a_level() {
    let g = Graph::start().await;
    g.mount_root(json!([folder("f-io", "In/Out", 1)])).await;
    g.mount_children("f-io", json!([folder("f-2026", "2026", 0)]))
        .await;
    g.mount_well_known(&[]).await;
    let found = g.provider().folders().await.unwrap();
    let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["In\u{2215}Out", "In\u{2215}Out/2026"]);
}

#[tokio::test]
async fn a_child_listing_not_found_skips_that_subtree_only() {
    let g = Graph::start().await;
    g.mount_root(json!([
        folder("f-gone", "Gone", 1),
        folder("f-proj", "Projects", 1),
    ]))
    .await;
    g.mount_children("f-gone", json!([folder("f-old", "Old", 0)]))
        .await;
    g.mount_children("f-proj", json!([folder("f-2026", "2026", 0)]))
        .await;
    g.mount_well_known(&[]).await;
    let provider = g.provider();
    provider.folders().await.unwrap();
    // Now f-gone's childFolders answers 404; it is skipped, and f-old is carried over.
    g.reset().await;
    g.mount_root(json!([
        folder("f-gone", "Gone", 1),
        folder("f-proj", "Projects", 1),
    ]))
    .await;
    g.mount_children("f-proj", json!([folder("f-2026", "2026", 0)]))
        .await;
    g.mount_well_known(&[]).await;
    let found = provider.folders().await.unwrap();
    assert_eq!(ids(&found), ["f-gone", "f-old", "f-proj", "f-2026"]);
    let inventory = provider.known_folder_inventory().await.unwrap();
    assert!(!inventory.complete);
    assert!(inventory.skipped.contains("f-old"));
}

#[tokio::test]
async fn a_cold_provider_fails_the_pass_on_a_child_listing_not_found() {
    let g = Graph::start().await;
    g.mount_root(json!([folder("f-gone", "Gone", 1)])).await;
    g.mount_well_known(&[]).await;
    let error = g.provider().folders().await.unwrap_err();
    assert_eq!(error, ProviderError::NotFound);
}

#[tokio::test]
async fn a_root_listing_not_found_still_fails_the_pass() {
    let g = Graph::start().await;
    // The root's listing is not mounted: fake Graph answers 404.
    g.mount_well_known(&[]).await;
    let error = g.provider().folders().await.unwrap_err();
    assert_eq!(error, ProviderError::NotFound);
}

#[tokio::test]
async fn a_new_unreadable_subtree_marks_the_cached_inventory_incomplete_until_refresh() {
    let g = Graph::start().await;
    let provider = g.provider();
    g.mount_root(json!([folder("f-inbox", "Inbox", 0)])).await;
    assert!(provider.known_folder_inventory().await.unwrap().complete);

    g.reset().await;
    g.mount_root(json!([folder("f-new", "New", 1)])).await;
    assert_eq!(ids(&provider.folders().await.unwrap()), ["f-new"]);
    g.reset().await;
    let partial = provider.known_folder_inventory().await.unwrap();
    assert!(!partial.complete);
    assert!(
        partial.skipped.is_empty(),
        "no previous descendant was known"
    );
    assert!(provider.folders().await.is_err());
    assert!(!provider.known_folder_inventory().await.unwrap().complete);

    g.mount_root(json!([folder("f-new", "New", 0)])).await;
    provider.folders().await.unwrap();
    assert!(provider.known_folder_inventory().await.unwrap().complete);
}

#[tokio::test]
async fn the_folder_count_limit_only_marks_an_inventory_incomplete_when_it_omits_work() {
    let g = Graph::start().await;
    for (count, children, complete) in [
        (MAX_FOLDERS, 0, true),
        (MAX_FOLDERS, 1, false),
        (MAX_FOLDERS + 1, 0, false),
    ] {
        g.reset().await;
        let rows: Vec<_> = (0..count)
            .map(|i| {
                folder(
                    &format!("f-{i}"),
                    "Folder",
                    if i == 0 { children } else { 0 },
                )
            })
            .collect();
        g.mount_root(json!(rows)).await;
        let inventory = g.provider().known_folder_inventory().await.unwrap();
        assert_eq!(inventory.folders.len(), MAX_FOLDERS);
        assert_eq!(inventory.complete, complete);
    }
}

#[tokio::test]
async fn the_depth_limit_preserves_the_last_folder_and_reports_unvisited_children() {
    let g = Graph::start().await;
    for deepest_children in [0, 1] {
        g.reset().await;
        g.mount_root(json!([folder("f-0", "Root", 1)])).await;
        for depth in 1..=MAX_FOLDER_DEPTH {
            let parent = format!("f-{}", depth - 1);
            let id = format!("f-{depth}");
            let children = if depth == MAX_FOLDER_DEPTH {
                deepest_children
            } else {
                1
            };
            g.mount_children(&parent, json!([folder(&id, "Child", children)]))
                .await;
        }
        let inventory = g.provider().known_folder_inventory().await.unwrap();
        assert_eq!(inventory.folders.len(), MAX_FOLDER_DEPTH + 1);
        assert_eq!(inventory.complete, deepest_children == 0);
    }
}

#[tokio::test]
async fn the_page_limit_requires_another_link_to_mark_the_inventory_incomplete() {
    let g = Graph::start().await;
    for more_at_cap in [false, true] {
        g.reset().await;
        for number in 1..=MAX_FOLDER_PAGES {
            let id = format!("f-{number}");
            let mut page = json!({"value": [folder(&id, "Folder", 0)]});
            if number < MAX_FOLDER_PAGES || more_at_cap {
                page["@odata.nextLink"] = json!(g.link_to(&format!("folders-{}", number + 1)));
            }
            let at = if number == 1 {
                format!("{ROOT}/me/mailFolders")
            } else {
                format!("{ROOT}/links/folders-{number}")
            };
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_json(page))
                .expect(1)
                .mount(&g.server)
                .await;
        }
        let inventory = g.provider().known_folder_inventory().await.unwrap();
        assert_eq!(inventory.folders.len(), MAX_FOLDER_PAGES);
        assert_eq!(inventory.complete, !more_at_cap);
    }
}

#[tokio::test]
async fn an_unknown_child_count_preserves_the_folder_and_withholds_complete_coverage() {
    let g = Graph::start().await;
    for count in [json!(null), json!(-1)] {
        g.reset().await;
        let mut row = folder("unknown", "Unknown", 0);
        row["childFolderCount"] = count;
        g.mount_root(json!([row])).await;
        let inventory = g.provider().known_folder_inventory().await.unwrap();
        assert_eq!(ids(&inventory.folders), ["unknown"]);
        assert!(!inventory.complete);
    }
}

#[tokio::test]
async fn a_missing_collection_fails_without_replacing_the_last_folder_inventory() {
    let g = Graph::start().await;
    let provider = g.provider();
    g.mount_root(json!([folder("f-inbox", "Inbox", 0)])).await;
    let (folders, complete) = provider.sync_folders().await.unwrap();
    assert_eq!(ids(&folders), ["f-inbox"]);
    assert!(complete);

    g.reset().await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/mailFolders")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&g.server)
        .await;
    assert!(provider.sync_folders().await.is_err());
    let inventory = provider.known_folder_inventory().await.unwrap();
    assert_eq!(ids(&inventory.folders), ["f-inbox"]);
    assert!(inventory.complete);
}

#[tokio::test]
async fn a_well_known_mail_folder_missing_from_the_hierarchy_withholds_completeness() {
    let g = Graph::start().await;
    for rows in [json!([]), json!([folder("f-projects", "Projects", 0)])] {
        g.reset().await;
        g.mount_root(rows.clone()).await;
        g.mount_well_known(&[("inbox", "f-inbox")]).await;
        let (folders, complete) = g.provider().sync_folders().await.unwrap();
        assert_eq!(folders.len(), rows.as_array().unwrap().len());
        assert!(!complete);
    }
}

#[tokio::test]
async fn a_child_listing_shorter_than_its_advertised_count_keeps_its_readable_folders() {
    let g = Graph::start().await;
    g.mount_root(json!([folder("f-parent", "Parent", 2)])).await;
    g.mount_children("f-parent", json!([folder("f-readable", "Readable", 0)]))
        .await;
    let (folders, complete) = g.provider().sync_folders().await.unwrap();
    assert_eq!(ids(&folders), ["f-parent", "f-readable"]);
    assert!(!complete);
}
