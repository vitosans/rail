use super::actions::*;
use super::client::{ImapCapabilities, ImapStream, classify_imap_error};
use super::folders::DiscoveredFolders;
use crate::error::ErrorClass;
use crate::provider::ProviderError;
use crate::provider::{Change, FolderKind, RemoteFolder, TargetMessage, ThreadTarget};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn setup_mock_session() -> (async_imap::Session<ImapStream>, tokio::io::DuplexStream) {
    let (client_io, mut server_io) = tokio::io::duplex(4096);
    let mut client = async_imap::Client::new(ImapStream::Mock(client_io));

    // Handle greeting
    server_io
        .write_all(b"* OK Mock IMAP Server Ready\r\n")
        .await
        .unwrap();
    client.read_response().await.unwrap();

    // Spawn task to answer login
    let login_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        let tag = cmd.split_whitespace().next().unwrap_or("a0000");
        let resp = format!("{tag} OK LOGIN completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
        server_io
    });

    let (session, _) = client
        .login_with_capabilities("user", "pass")
        .await
        .map_err(|(e, _)| classify_imap_error(&e))
        .unwrap();

    let server_io = login_task.await.unwrap();
    (session, server_io)
}

/// A server that answers whatever an action sends and records each command (without its tag),
/// until the client hangs up. Every mailbox has UIDVALIDITY 100. A copy or a move answers with
/// `COPYUID 777`, each new UID being the old one plus 1000. A command that contains one of
/// `refuse` gets a tagged `NO`; with `copyuid_first`, a refused move still sends its untagged
/// `COPYUID` line before the `NO`.
struct Script {
    refuse: &'static [&'static str],
    copyuid_first: bool,
}

const ANSWER_ALL: Script = Script {
    refuse: &[],
    copyuid_first: false,
};

fn refusing(refuse: &'static [&'static str]) -> Script {
    Script {
        refuse,
        copyuid_first: false,
    }
}

fn copyuid(command: &str) -> String {
    let uids = command.split_whitespace().nth(2).unwrap_or("");
    let new: Vec<String> = uids
        .split(',')
        .map(|uid| (uid.parse::<u32>().unwrap() + 1000).to_string())
        .collect();
    format!("[COPYUID 777 {uids} {}]", new.join(","))
}

async fn scripted_server(mut io: tokio::io::DuplexStream, script: Script) -> Vec<String> {
    let mut seen = Vec::new();
    let mut buf = vec![0u8; 4096];
    loop {
        let n = io.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            return seen;
        }
        let raw = String::from_utf8_lossy(&buf[..n]).trim().to_string();
        let (tag, command) = raw.split_once(' ').unwrap();
        let moves = command.starts_with("UID COPY") || command.starts_with("UID MOVE");
        let refused = script.refuse.iter().any(|r| command.contains(r));
        let answer = match (refused, moves) {
            (true, true) if script.copyuid_first => {
                format!("* OK {} done\r\n{tag} NO refused\r\n", copyuid(command))
            }
            (true, _) => format!("{tag} NO refused\r\n"),
            (false, true) if script.copyuid_first => {
                format!("* OK {} done\r\n{tag} OK done\r\n", copyuid(command))
            }
            (false, true) => format!("{tag} OK {} done\r\n", copyuid(command)),
            (false, false) if command.starts_with("SELECT") => {
                format!("* 1 EXISTS\r\n* OK [UIDVALIDITY 100] valid\r\n{tag} OK done\r\n")
            }
            (false, false) => format!("{tag} OK done\r\n"),
        };
        seen.push(command.to_string());
        io.write_all(answer.as_bytes()).await.unwrap();
    }
}

fn folder(name: &str, kind: FolderKind) -> RemoteFolder {
    RemoteFolder {
        remote_id: name.to_string(),
        name: name.to_string(),
        kind,
        parent: None,
    }
}

fn standard_folders() -> DiscoveredFolders {
    DiscoveredFolders::new(vec![
        folder("Trash", FolderKind::Trash),
        folder("Archive", FolderKind::Archive),
    ])
}

/// One thread per id; each message sits in the mailbox its id names.
fn threads(ids: &[(&str, FolderKind)]) -> Vec<ThreadTarget> {
    ids.iter()
        .map(|(id, kind)| ThreadTarget {
            thread_id: format!("thread:{id}"),
            messages: vec![TargetMessage {
                id: id.to_string(),
                folder: Some(*kind),
                folder_remote: id.split(':').next().map(str::to_string),
                unread: true,
                ..Default::default()
            }],
        })
        .collect()
}

const WITH_MOVE: ImapCapabilities = ImapCapabilities {
    move_support: true,
    uidplus_support: true,
    idle_support: false,
    starttls_support: false,
};
const COPY_ONLY: ImapCapabilities = ImapCapabilities {
    move_support: false,
    uidplus_support: true,
    idle_support: false,
    starttls_support: false,
};

/// Run `change` on `targets` against a scripted server: what it reported and what it sent.
async fn run(
    caps: ImapCapabilities,
    folders: DiscoveredFolders,
    script: Script,
    targets: &[(&str, FolderKind)],
    change: Change,
) -> (crate::provider::Applied, Vec<String>) {
    let (mut session, server_io) = setup_mock_session().await;
    let server = tokio::spawn(scripted_server(server_io, script));
    let applied = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        apply_change(&mut session, &caps, &folders, &threads(targets), &change),
    )
    .await
    .expect("the action answers");
    drop(session);
    (applied, server.await.unwrap())
}

fn pair(old: &str, new: &str) -> (String, String) {
    (old.to_string(), new.to_string())
}

const INBOX_42: &[(&str, FolderKind)] = &[("INBOX:100:42", FolderKind::Inbox)];

#[tokio::test]
async fn labels_are_refused_before_any_command() {
    let change = Change::Labels {
        add: vec!["label1".to_string()],
        remove: vec![],
    };
    let (applied, seen) = run(WITH_MOVE, standard_folders(), ANSWER_ALL, INBOX_42, change).await;
    assert_eq!(applied.result.unwrap_err().class(), ErrorClass::Permanent);
    assert!(applied.moves.is_empty() && seen.is_empty(), "{seen:?}");
}

#[tokio::test]
async fn marking_read_stores_the_seen_flag_on_the_uid() {
    let change = Change::Read { on: true };
    let (applied, seen) = run(WITH_MOVE, standard_folders(), ANSWER_ALL, INBOX_42, change).await;
    assert_eq!(applied, crate::provider::Applied::moved(Vec::new()));
    assert_eq!(
        seen,
        ["SELECT \"INBOX\"", "UID STORE 42 +FLAGS.SILENT (\\Seen)"]
    );
}

/// A tagged `NO` to a flag change is an error, not a quiet success.
#[tokio::test]
async fn a_refused_flag_change_is_reported() {
    let change = Change::Star { on: true };
    let (applied, _) = run(
        WITH_MOVE,
        standard_folders(),
        refusing(&["UID STORE"]),
        INBOX_42,
        change,
    )
    .await;
    assert!(
        matches!(applied.result, Err(ProviderError::Permanent { .. })),
        "{applied:?}"
    );
}

#[tokio::test]
async fn a_move_with_the_extension_reports_the_new_uid_from_copyuid() {
    for copyuid_first in [false, true] {
        let script = Script {
            refuse: &[],
            copyuid_first,
        };
        let (applied, seen) = run(
            WITH_MOVE,
            standard_folders(),
            script,
            INBOX_42,
            Change::Archive,
        )
        .await;
        assert_eq!(applied.result, Ok(()));
        assert_eq!(applied.moves, [pair("INBOX:100:42", "Archive:777:1042")]);
        assert_eq!(seen, ["SELECT \"INBOX\"", "UID MOVE 42 \"Archive\""]);
    }
}

/// #313: the Archive mailbox is named to the server as the server spells it, not as shown.
#[tokio::test]
async fn an_archive_goes_to_the_mailbox_by_its_wire_name() {
    let archive = RemoteFolder {
        name: "Ablage Büro".to_string(),
        ..folder("Ablage B&APw-ro", FolderKind::Archive)
    };
    let folders = DiscoveredFolders::new(vec![archive]);

    let (applied, seen) = run(WITH_MOVE, folders, ANSWER_ALL, INBOX_42, Change::Archive).await;

    assert_eq!(applied.result, Ok(()));
    assert_eq!(
        seen,
        ["SELECT \"INBOX\"", "UID MOVE 42 \"Ablage B&APw-ro\""]
    );
}

#[tokio::test]
async fn a_move_without_the_extension_copies_flags_and_expunges_only_its_uids() {
    let (applied, seen) = run(
        COPY_ONLY,
        standard_folders(),
        ANSWER_ALL,
        INBOX_42,
        Change::Trash,
    )
    .await;
    assert_eq!(applied.result, Ok(()));
    assert_eq!(applied.moves, [pair("INBOX:100:42", "Trash:777:1042")]);
    assert_eq!(
        seen,
        [
            "SELECT \"INBOX\"",
            "UID COPY 42 \"Trash\"",
            "UID STORE 42 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 42"
        ]
    );
}

/// Second review, must fix 6: the copy was made, so its new id is reported with the error.
/// Without it the store keeps the old UID and a retry copies the message again.
#[tokio::test]
async fn a_copy_whose_delete_is_refused_still_reports_the_copy() {
    for (refused, expunged) in [("UID STORE", false), ("UID EXPUNGE", true)] {
        let script = Script {
            refuse: if expunged {
                &["UID EXPUNGE"]
            } else {
                &["UID STORE"]
            },
            copyuid_first: false,
        };
        let (applied, seen) = run(
            COPY_ONLY,
            standard_folders(),
            script,
            INBOX_42,
            Change::Trash,
        )
        .await;
        assert!(applied.result.is_err(), "{refused}: {applied:?}");
        assert_eq!(
            applied.moves,
            [pair("INBOX:100:42", "Trash:777:1042")],
            "{refused}"
        );
        assert_eq!(
            seen.iter().any(|c| c.starts_with("UID EXPUNGE")),
            expunged,
            "{refused}: {seen:?}"
        );
    }
}

/// Second review, must fix 6: a later mailbox failing does not drop the moves already made.
#[tokio::test]
async fn moves_made_before_a_later_mailbox_fails_are_reported() {
    let targets = [
        ("Alpha:100:1", FolderKind::User),
        ("Beta:100:2", FolderKind::User),
        ("Gamma:100:3", FolderKind::User),
    ];
    let change = Change::Move {
        to: "Dest".to_string(),
    };
    let (applied, seen) = run(
        WITH_MOVE,
        standard_folders(),
        refusing(&["SELECT \"Beta\""]),
        &targets,
        change,
    )
    .await;
    assert!(applied.result.is_err(), "{applied:?}");
    assert_eq!(applied.moves, [pair("Alpha:100:1", "Dest:777:1001")]);
    assert_eq!(
        seen,
        ["SELECT \"Alpha\"", "UID MOVE 1 \"Dest\"", "SELECT \"Beta\""],
        "mailboxes in name order, stopping at the failure"
    );
}

/// The server's `NO` comes after its untagged `COPYUID` line: the move did not happen.
#[tokio::test]
async fn a_move_refused_after_its_copyuid_line_is_an_error_with_no_moves() {
    let script = Script {
        refuse: &["UID MOVE"],
        copyuid_first: true,
    };
    let (applied, _) = run(
        WITH_MOVE,
        standard_folders(),
        script,
        INBOX_42,
        Change::Archive,
    )
    .await;
    assert!(
        matches!(applied.result, Err(ProviderError::Permanent { .. })),
        "{applied:?}"
    );
    assert!(applied.moves.is_empty(), "{applied:?}");
}

/// A retry after a recorded copy finds the mail already where it was going: nothing to do,
/// and above all no copy of it beside itself.
#[tokio::test]
async fn mail_already_in_its_destination_is_left_alone() {
    let in_trash = [("Trash:100:5", FolderKind::User)];
    let to_trash = Change::Move {
        to: "Trash".to_string(),
    };
    let mut target = threads(&in_trash);
    target[0].messages[0].folder_remote = None;
    let (mut session, server_io) = setup_mock_session().await;
    let server = tokio::spawn(scripted_server(server_io, ANSWER_ALL));
    let applied = apply_change(
        &mut session,
        &COPY_ONLY,
        &standard_folders(),
        &target,
        &to_trash,
    )
    .await;
    drop(session);
    assert_eq!(applied, crate::provider::Applied::moved(Vec::new()));
    let seen = server.await.unwrap();
    assert!(!seen.iter().any(|c| c.starts_with("UID")), "{seen:?}");

    let in_archive = [("Archive:100:5", FolderKind::Inbox)];
    let (applied, seen) = run(
        WITH_MOVE,
        standard_folders(),
        ANSWER_ALL,
        &in_archive,
        Change::Archive,
    )
    .await;
    assert_eq!(applied, crate::provider::Applied::moved(Vec::new()));
    assert!(!seen.iter().any(|c| c.starts_with("UID")), "{seen:?}");
}

#[tokio::test]
async fn a_move_with_neither_extension_is_refused_before_it_copies() {
    let neither = ImapCapabilities::default();
    let (applied, seen) = run(
        neither,
        standard_folders(),
        ANSWER_ALL,
        INBOX_42,
        Change::Trash,
    )
    .await;
    assert!(
        matches!(applied.result, Err(ProviderError::Permanent { .. })),
        "{applied:?}"
    );
    assert_eq!(seen, ["SELECT \"INBOX\""]);
}

#[tokio::test]
async fn a_mailbox_name_is_quoted_and_escaped_in_every_command() {
    let targets = [("My \"Old\" Mail:100:7", FolderKind::User)];
    let change = Change::Move {
        to: "Sent Items\\2025".to_string(),
    };
    let (applied, seen) = run(COPY_ONLY, standard_folders(), ANSWER_ALL, &targets, change).await;
    assert_eq!(applied.result, Ok(()));
    assert_eq!(seen[1], "UID COPY 7 \"Sent Items\\\\2025\"");
}

/// A server may answer with any range it likes; one far larger than what Rail asked to move
/// is not expanded (4 billion ids), and the move reports no ids.
#[tokio::test]
async fn a_copyuid_range_larger_than_the_request_is_not_expanded() {
    let (mut session, mut io) = setup_mock_session().await;
    let server = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];
        for answer in [
            "* OK [UIDVALIDITY 100] valid\r\n{tag} OK done\r\n",
            "{tag} OK [COPYUID 777 1:4294967295 1:4294967295] done\r\n",
        ] {
            let n = io.read(&mut buf).await.unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let tag = raw.split_whitespace().next().unwrap();
            let answer = answer.replace("{tag}", tag);
            io.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    let applied = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        apply_change(
            &mut session,
            &WITH_MOVE,
            &standard_folders(),
            &threads(INBOX_42),
            &Change::Archive,
        ),
    )
    .await
    .expect("answers at once");
    assert_eq!(applied, crate::provider::Applied::moved(Vec::new()));
    server.await.unwrap();
}

/// First review, must fix 4: the stored id is from before a UIDVALIDITY reset. Its UID now
/// names some other message, so nothing is done to it.
#[tokio::test]
async fn an_id_from_another_uidvalidity_is_acted_on_by_no_command() {
    let stale = [("INBOX:99:42", FolderKind::Inbox)];
    for change in [
        Change::Trash,
        Change::Archive,
        Change::Read { on: true },
        Change::Move {
            to: "Archive".to_string(),
        },
    ] {
        let (applied, seen) = run(
            WITH_MOVE,
            standard_folders(),
            ANSWER_ALL,
            &stale,
            change.clone(),
        )
        .await;
        assert_eq!(
            applied,
            crate::provider::Applied::failed(ProviderError::CursorExpired),
            "{change:?}"
        );
        assert_eq!(seen, ["SELECT \"INBOX\""], "{change:?}");
    }
}

/// First review, must fix 5: with no Trash folder the mail would have to be deleted for
/// good, and with no Archive folder nothing would happen while the store recorded a change.
/// Both are refused, and nothing is sent after the mailbox is opened.
#[tokio::test]
async fn trash_and_archive_without_their_folder_are_refused() {
    let no_folders = || DiscoveredFolders::new(Vec::new());
    for change in [Change::Trash, Change::Archive] {
        let (applied, seen) = run(
            WITH_MOVE,
            no_folders(),
            ANSWER_ALL,
            INBOX_42,
            change.clone(),
        )
        .await;
        assert!(
            matches!(applied.result, Err(ProviderError::Permanent { .. })),
            "{change:?}: {applied:?}"
        );
        assert!(applied.moves.is_empty());
        assert_eq!(seen, ["SELECT \"INBOX\""], "{change:?}");
    }
}

/// What a move makes of a server that answers `SELECT` and then, to the copy or move, sends
/// `reply` (nothing at all when empty) and keeps the connection open without a tagged answer.
async fn unanswered(caps: ImapCapabilities, reply: &'static str) -> crate::provider::Applied {
    let (mut session, mut io) = setup_mock_session().await;
    let server = tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        let n = io.read(&mut buf).await.unwrap();
        let select = String::from_utf8_lossy(&buf[..n]).to_string();
        let tag = select.split_whitespace().next().unwrap();
        let selected = format!("* OK [UIDVALIDITY 100] valid\r\n{tag} OK done\r\n");
        io.write_all(selected.as_bytes()).await.unwrap();
        let _ = io.read(&mut buf).await;
        io.write_all(reply.as_bytes()).await.unwrap();
        // The copy is made; its tagged answer never comes.
        let _ = io.read(&mut buf).await;
    });
    let applied = tokio::time::timeout(
        super::client::IMAP_COMMAND_BUDGET * 2,
        apply_change(
            &mut session,
            &caps,
            &standard_folders(),
            &threads(INBOX_42),
            &Change::Trash,
        ),
    )
    .await
    .expect("the action gives up");
    drop(session);
    server.await.unwrap();
    applied
}

/// Review round 1, S1: without MOVE, a `UID COPY` the server may have made (no tagged answer
/// within the budget, or a `BYE` in its place) must not come back as a transient failure: the
/// outbox would send the same copy again and leave two copies. It fails for good instead.
#[tokio::test(start_paused = true)]
async fn a_copy_with_an_unknown_outcome_is_not_offered_for_retry() {
    for reply in ["", "* BYE going down\r\n"] {
        let applied = unanswered(COPY_ONLY, reply).await;
        let error = applied.result.expect_err("no answer is no success");
        assert_eq!(error.class(), ErrorClass::Permanent, "{reply:?}: {error:?}");
        assert_eq!(
            error.to_string(),
            "the IMAP server did not confirm the copy, so Rail will not repeat it",
            "{reply:?}"
        );
        assert!(applied.moves.is_empty(), "{reply:?}");
    }
}

/// A `UID MOVE` without an answer stays transient: sent again, it finds the mail already
/// gone from its source and moves nothing twice.
#[tokio::test(start_paused = true)]
async fn a_move_with_an_unknown_outcome_is_still_tried_again() {
    let applied = unanswered(WITH_MOVE, "").await;
    let error = applied.result.expect_err("no answer is no success");
    assert_eq!(error.class(), ErrorClass::Transient, "{error:?}");
}

/// Review round 1, S5: a tagged `NO` the server marks as its own trouble (RFC 5530) is tried
/// again, on the move and on the copy; before, it failed the action for good. A `BAD` is a
/// refusal whatever code it carries.
#[tokio::test]
async fn a_temporary_refusal_of_a_move_or_a_copy_is_transient() {
    use super::test_server::{ok, refused, selected};
    let unavailable: fn() -> String = || "{tag} NO [UNAVAILABLE] later\r\n".into();
    let in_use: fn() -> String = || "{tag} NO [INUSE] later\r\n".into();
    let bad: fn() -> String = || "{tag} BAD [UNAVAILABLE] later\r\n".into();
    let cases = [
        (WITH_MOVE, "UID MOVE", unavailable, ErrorClass::Transient),
        (WITH_MOVE, "UID MOVE", in_use, ErrorClass::Transient),
        (COPY_ONLY, "UID COPY", unavailable, ErrorClass::Transient),
        (COPY_ONLY, "UID COPY", in_use, ErrorClass::Transient),
        (WITH_MOVE, "UID MOVE", bad, ErrorClass::Permanent),
        (COPY_ONLY, "UID COPY", bad, ErrorClass::Permanent),
    ];
    for (caps, what, refusal, class) in cases {
        let otherwise = |command: &str| match command.starts_with("SELECT") {
            true => selected(100),
            false => ok(),
        };
        let (applied, seen) = refused(what, refusal, otherwise, async |session| {
            let (folders, targets) = (standard_folders(), threads(INBOX_42));
            apply_change(session, &caps, &folders, &targets, &Change::Trash).await
        })
        .await;
        let error = applied.result.expect_err("a refusal is no success");
        assert_eq!(error.class(), class, "{what}: {error:?}");
        assert!(error.detail().is_some_and(|d| d.contains("later")));
        assert!(applied.moves.is_empty(), "{what}");
        assert_eq!(
            seen.len(),
            2,
            "{what}: nothing follows the refusal: {seen:?}"
        );
    }
}

const INBOX_42_43: &[(&str, FolderKind)] = &[
    ("INBOX:100:42", FolderKind::Inbox),
    ("INBOX:100:43", FolderKind::Inbox),
];

/// A copy-then-delete of UIDs 42 and 43 on a server whose `UID COPY` answers with `copy_code`
/// and whose `UID SEARCH` answers `search`.
async fn copy_answered(copy_code: &str, search: String) -> (crate::provider::Applied, Vec<String>) {
    use super::test_server::{ok, selected, serve, session, within};
    let (mut session, io) = session().await;
    let copy = format!("{{tag}} OK {copy_code}done\r\n");
    let server = tokio::spawn(serve(io, move |command| {
        match command.split(' ').nth(1).unwrap_or(command) {
            "COPY" => copy.clone(),
            "SEARCH" => search.clone(),
            _ if command.starts_with("SELECT") => selected(100),
            _ => ok(),
        }
    }));
    let targets = threads(INBOX_42_43);
    let folders = standard_folders();
    let applied = within(apply_change(
        &mut session,
        &COPY_ONLY,
        &folders,
        &targets,
        &Change::Trash,
    ))
    .await;
    drop(session);
    (applied, server.await.unwrap())
}

const REMOVES_42_ONLY: [&str; 3] = [
    "UID SEARCH UID 42,43",
    "UID STORE 42 +FLAGS.SILENT (\\Deleted)",
    "UID EXPUNGE 42",
];

/// #334: RFC 3501 makes `COPY` all or nothing, but a server that copies part and says so in
/// `COPYUID` must not lose the rest: only the originals it confirmed are removed. The other
/// is reported unless the server, asked before any delete, says it is gone and the confirmed
/// one is there: an answer that is refused, missing, or names neither is not believed.
#[tokio::test]
async fn a_copy_confirmed_in_part_removes_only_the_confirmed_originals() {
    use super::test_server::{found, ok};
    for search in [found(&[42, 43]), found(&[]), ok()] {
        let (applied, seen) = copy_answered("[COPYUID 777 42 1042] ", search.clone()).await;
        assert_eq!(seen[2..], REMOVES_42_ONLY, "{search}: 43 stays");
        assert_eq!(applied.moves, [pair("INBOX:100:42", "Trash:777:1042")]);
        let error = applied.result.expect_err("part of the move was not made");
        assert_eq!(error.class(), ErrorClass::Permanent, "{search}: {error:?}");
        assert_eq!(
            error.to_string(),
            "the IMAP server did not confirm the copy, so Rail will not repeat it"
        );
    }
}

/// The question itself failing (refused, or the mailbox reset under it so that its UIDs are
/// another mailbox's) leaves the session and the UIDs unknown: the copy is reported and
/// nothing at all is removed.
#[tokio::test]
async fn a_copy_confirmed_in_part_removes_nothing_when_the_check_fails() {
    let reset = "* OK [UIDVALIDITY 101] reset\r\n* SEARCH 42\r\n{tag} OK done\r\n";
    for search in [super::test_server::no(), reset.to_string()] {
        let (applied, seen) = copy_answered("[COPYUID 777 42 1042] ", search.clone()).await;
        assert_eq!(seen[2..], ["UID SEARCH UID 42,43"], "{search}");
        assert_eq!(applied.moves, [pair("INBOX:100:42", "Trash:777:1042")]);
        let error = applied.result.expect_err("the move was not confirmed");
        assert_eq!(error.class(), ErrorClass::Permanent, "{search}: {error:?}");
    }
}

/// Review of #334, S1: a `UID COPY` skips a UID that is no longer there (another client
/// deleted it), and `COPYUID` then names the rest. That move was made in full.
#[tokio::test]
async fn a_copy_that_skipped_a_message_already_gone_is_a_whole_move() {
    let (applied, seen) =
        copy_answered("[COPYUID 777 42 1042] ", super::test_server::found(&[42])).await;
    assert_eq!(seen[2..], REMOVES_42_ONLY);
    let moved = vec![pair("INBOX:100:42", "Trash:777:1042")];
    assert_eq!(applied, crate::provider::Applied::moved(moved));
}

/// #334: a `COPYUID` that names none of the messages asked for confirms none of them.
#[tokio::test]
async fn a_copyuid_naming_other_messages_removes_nothing() {
    let (applied, seen) = copy_answered("[COPYUID 777 8,9 1008,1009] ", String::new()).await;
    assert_eq!(seen, ["SELECT \"INBOX\"", "UID COPY 42,43 \"Trash\""]);
    assert!(applied.result.is_err(), "{applied:?}");
    assert!(applied.moves.is_empty(), "{applied:?}");
}

/// #334: without a `COPYUID` the tagged `OK` is all there is to go by, as before.
#[tokio::test]
async fn a_copy_without_copyuid_still_removes_every_original() {
    let (applied, seen) = copy_answered("", String::new()).await;
    assert_eq!(applied, crate::provider::Applied::moved(Vec::new()));
    assert_eq!(
        seen[2..],
        [
            "UID STORE 42,43 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 42,43"
        ]
    );
}

/// #334: a `COPYUID` Rail cannot read (sets of different sizes, a range far larger than the
/// request) is not the same as none: it confirms nothing, so nothing is removed.
#[tokio::test]
async fn a_copyuid_rail_cannot_use_removes_nothing() {
    for code in [
        "[COPYUID 777 42,43 1042] ",
        "[COPYUID 777 1:4294967295 1:4294967295] ",
    ] {
        let (applied, seen) = copy_answered(code, String::new()).await;
        assert_eq!(
            seen,
            ["SELECT \"INBOX\"", "UID COPY 42,43 \"Trash\""],
            "{code}"
        );
        let error = applied.result.expect_err("nothing was confirmed");
        assert_eq!(error.class(), ErrorClass::Permanent, "{code}: {error:?}");
        assert!(applied.moves.is_empty(), "{code}");
    }
}
