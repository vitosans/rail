//! Issue #314: mail removed on the server is reported gone, and only from a listing Rail can
//! trust whole.

use std::sync::Mutex;

use super::removals::{
    CONFIRM_GROUP, LISTING_GAP, LISTING_UNCONFIRMED, RemovalChecks, check_due, removed,
};
use super::sync::{ImapSyncCursor, sync_changes_for};
use super::test_server::{
    HANG_UP, REFUSALS, found, is_refusal, ok, refused, serve, session, within,
};
use crate::provider::{ProviderError, SyncCursor};

/// The reply to `EXAMINE` of a mailbox in this state.
fn examined(exists: usize, uidvalidity: u32, uid_next: u32) -> String {
    format!(
        "* {exists} EXISTS\r\n* OK [UIDVALIDITY {uidvalidity}] valid\r\n* OK [UIDNEXT {uid_next}] next\r\n{{tag}} OK done\r\n"
    )
}

/// The records a `UID FETCH low:high (UID)` gets from a mailbox of (sequence number, UID).
fn records(command: &str, mailbox: &[(u32, u32)]) -> String {
    let range = command
        .strip_prefix("UID FETCH ")
        .and_then(|rest| rest.strip_suffix(" (UID)"))
        .expect("a UID listing");
    let (low, high) = range.split_once(':').unwrap();
    let (low, high): (u32, u32) = (low.parse().unwrap(), high.parse().unwrap());
    (mailbox.iter())
        .filter(|(_, uid)| (low..=high).contains(uid))
        .map(|(sequence, uid)| format!("* {sequence} FETCH (UID {uid})\r\n"))
        .collect()
}

/// The reply to `UID SEARCH UID a,b,c` from that mailbox: the UIDs asked for that it has.
fn searched(command: &str, mailbox: &[(u32, u32)]) -> String {
    let set = command
        .strip_prefix("UID SEARCH UID ")
        .expect("a UID search");
    let asked: Vec<u32> = set.split(',').map(|uid| uid.parse().unwrap()).collect();
    let has = mailbox.iter().map(|(_, uid)| *uid);
    found(&has.filter(|uid| asked.contains(uid)).collect::<Vec<_>>())
}

fn held(uids: &[u32]) -> Vec<String> {
    uids.iter().map(|uid| format!("INBOX:100:{uid}")).collect()
}

fn cursor() -> ImapSyncCursor {
    ImapSyncCursor::new("INBOX", 100, 9)
}

type Checked = (Result<Vec<String>, ProviderError>, Vec<String>);

/// What a check of `held` makes of a server whose INBOX (UIDVALIDITY 100, `uid_next`) holds
/// `mailbox`, as (sequence number, UID); and the commands after `EXAMINE`.
async fn check_with(
    checks: &Mutex<RemovalChecks>,
    mailbox: &'static [(u32, u32)],
    uid_next: u32,
    held: &[String],
) -> Checked {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, move |command| {
        if command.starts_with("EXAMINE") {
            examined(mailbox.len(), 100, uid_next)
        } else if command.starts_with("UID SEARCH") {
            searched(command, mailbox)
        } else {
            format!("{}{}", records(command, mailbox), ok())
        }
    }));
    let result = within(removed(&mut session, checks, &cursor(), held)).await;
    drop(session);
    let commands = server.await.unwrap();
    assert!(commands[0].starts_with("EXAMINE"), "{commands:?}");
    (result, commands[1..].to_vec())
}

async fn check(mailbox: &'static [(u32, u32)], held_uids: &[u32]) -> Checked {
    let checks = Mutex::new(RemovalChecks::default());
    check_with(&checks, mailbox, 50, &held(held_uids)).await
}

#[tokio::test]
async fn mail_the_server_no_longer_lists_is_reported_gone() {
    let (gone, commands) = check(&[(1, 4), (2, 6)], &[4, 5, 6]).await;
    assert_eq!(gone.unwrap(), ["INBOX:100:5"]);
    assert_eq!(commands, ["UID FETCH 4:6 (UID)", "UID SEARCH UID 4,5"]);

    let (gone, _) = check(&[(1, 4), (2, 5), (3, 6), (4, 7)], &[4, 5, 6]).await;
    assert_eq!(gone.unwrap(), Vec::<String>::new());
}

/// An empty mailbox, listed whole, is a valid answer: everything held is gone.
#[tokio::test]
async fn an_emptied_mailbox_reports_everything_held_as_gone() {
    let (gone, _) = check(&[], &[4, 5]).await;
    assert_eq!(gone.unwrap(), ["INBOX:100:4", "INBOX:100:5"]);
}

/// Mail Rail moved carries its new mailbox's id, and an id of an older UIDVALIDITY belongs to
/// the resync: neither is INBOX's to report.
#[tokio::test]
async fn ids_of_another_mailbox_or_uidvalidity_are_not_looked_at() {
    let checks = Mutex::new(RemovalChecks::default());
    let others: Vec<String> = ["Archive:100:5", "INBOX:99:5", "INBOX:100:0", "odd"]
        .map(String::from)
        .to_vec();
    let (gone, commands) = check_with(&checks, &[], 50, &others).await;
    assert_eq!(gone.unwrap(), Vec::<String>::new());
    assert_eq!(commands, Vec::<String>::new());

    // Nothing of this mailbox held (all of it archived, say) is a clean listing: the next
    // pass over an unchanged mailbox asks nothing.
    delta(&checks, 0, 50).await;
    assert!(!due(&checks));
}

/// One command spans at most 1,000 UIDs and starts and ends at a held one, so a sparse
/// mailbox costs no listing of the mail between.
#[tokio::test]
async fn the_listing_is_asked_in_bounded_pages_around_what_is_held() {
    let (gone, commands) = check(&[(1, 1), (2, 1001)], &[1, 500, 1000, 1001, 5000]).await;
    assert_eq!(
        gone.unwrap(),
        ["INBOX:100:500", "INBOX:100:1000", "INBOX:100:5000"]
    );
    assert_eq!(
        commands,
        [
            "UID FETCH 1:1000 (UID)",
            "UID FETCH 1001:1001 (UID)",
            "UID FETCH 5000:5000 (UID)",
            "UID SEARCH UID 1,500,1000,5000"
        ]
    );
}

/// A server may report a flag change at any time: a record without a UID, one for a UID
/// outside the range, and a second record for the same message are not gaps and not mail.
#[tokio::test]
async fn flag_updates_inside_a_listing_are_not_part_of_it() {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |command| {
        if command.starts_with("EXAMINE") {
            return examined(3, 100, 50);
        } else if command.starts_with("UID SEARCH") {
            return found(&[4]);
        }
        let noise = "* 9 FETCH (FLAGS (\\Seen))\r\n* 7 FETCH (UID 77 FLAGS ())\r\n";
        format!(
            "* 1 FETCH (UID 4)\r\n{noise}* 1 FETCH (UID 4 FLAGS (\\Seen))\r\n* 2 FETCH (UID 6)\r\n{}",
            ok()
        )
    }));
    let checks = Mutex::new(RemovalChecks::default());
    let gone = within(removed(&mut session, &checks, &cursor(), &held(&[4, 5, 6]))).await;
    drop(session);
    server.await.unwrap();
    assert_eq!(gone.unwrap(), ["INBOX:100:5"]);
}

/// A refused listing is an error, never "the mailbox is empty".
#[tokio::test]
async fn a_refused_listing_removes_nothing() {
    for refusal in REFUSALS {
        let (gone, commands) = refused(
            "UID FETCH",
            refusal,
            |_| examined(2, 100, 50),
            async |session| {
                let checks = Mutex::new(RemovalChecks::default());
                removed(session, &checks, &cursor(), &held(&[4, 5])).await
            },
        )
        .await;
        assert!(is_refusal(&gone), "{gone:?}");
        assert_eq!(commands.len(), 2);
    }
}

/// The second page is refused after the first found mail gone: the answer is not whole, so
/// not even the first page's finding is reported.
#[tokio::test]
async fn a_listing_refused_part_way_removes_nothing() {
    // The delta saw the mailbox as the listing will: only a listing wrongly remembered as
    // clean could make the next check not due.
    let checks = Mutex::new(RemovalChecks::default());
    delta(&checks, 0, 50).await;
    let (gone, commands) = refused(
        "UID FETCH 2000",
        super::test_server::no,
        |command| match command.starts_with("EXAMINE") {
            true => examined(0, 100, 50),
            false => ok(),
        },
        async |session| removed(session, &checks, &cursor(), &held(&[4, 2000])).await,
    )
    .await;
    assert!(is_refusal(&gone), "{gone:?}");
    assert!(due(&checks), "a failed listing is not remembered as clean");
    assert_eq!(commands.len(), 3);
}

/// The connection ends inside the answer: the records that came say nothing.
#[tokio::test]
async fn a_connection_lost_inside_a_listing_removes_nothing() {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |command| {
        if command.starts_with("EXAMINE") {
            examined(2, 100, 50)
        } else {
            format!("* 1 FETCH (UID 4)\r\n{HANG_UP}")
        }
    }));
    let checks = Mutex::new(RemovalChecks::default());
    let gone = within(removed(&mut session, &checks, &cursor(), &held(&[4, 5]))).await;
    server.await.unwrap();
    let error = gone.unwrap_err();
    assert!(
        matches!(error, ProviderError::Transient { .. }),
        "{error:?}"
    );
}

/// A new UIDVALIDITY makes every held UID meaningless: the cursor expired, no listing is
/// asked for and nothing is removed here (the resync deals with the old mail).
#[tokio::test]
async fn a_new_uidvalidity_removes_nothing() {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |_| examined(0, 101, 1)));
    let checks = Mutex::new(RemovalChecks::default());
    let gone = within(removed(&mut session, &checks, &cursor(), &held(&[4, 5]))).await;
    drop(session);
    assert!(
        matches!(gone, Err(ProviderError::CursorExpired)),
        "{gone:?}"
    );
    assert_eq!(server.await.unwrap().len(), 1);
}

/// Messages of one UID range have consecutive sequence numbers. A listing that skips one
/// left a message out, so a UID missing from it proves nothing.
#[tokio::test]
async fn a_gap_in_a_listing_removes_nothing() {
    let (gone, _) = check(&[(1, 4), (3, 6)], &[4, 5, 6]).await;
    let error = gone.unwrap_err();
    assert!(
        matches!(error, ProviderError::Transient { .. }),
        "{error:?}"
    );
    assert_eq!(error.to_string(), LISTING_GAP);
}

/// What a check of UIDs 4, 5 and 6 makes of a server (three messages) that answers the
/// listing with `listing` and the search with `search`; and the commands after `EXAMINE`.
async fn check_answers(listing: &'static str, search: String) -> Checked {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, move |command| {
        if command.starts_with("EXAMINE") {
            examined(3, 100, 50)
        } else if command.starts_with("UID SEARCH") {
            search.clone()
        } else {
            format!("{listing}{}", ok())
        }
    }));
    let checks = Mutex::new(RemovalChecks::default());
    let gone = within(removed(&mut session, &checks, &cursor(), &held(&[4, 5, 6]))).await;
    drop(session);
    (gone, server.await.unwrap()[1..].to_vec())
}

const FOUR_AND_FIVE: &str = "* 1 FETCH (UID 4)\r\n* 2 FETCH (UID 5)\r\n";

fn unconfirmed(gone: Result<Vec<String>, ProviderError>) {
    let error = gone.unwrap_err();
    assert!(
        matches!(error, ProviderError::Transient { .. }),
        "{error:?}"
    );
    assert_eq!(error.to_string(), LISTING_UNCONFIRMED);
}

/// A listing that ends early with a tagged `OK` has no gap to see: its last message is only
/// missing. The search finds it, the two answers disagree, and nothing is removed.
#[tokio::test]
async fn a_listing_cut_short_at_its_end_removes_nothing() {
    let (gone, commands) = check_answers(FOUR_AND_FIVE, found(&[6])).await;
    unconfirmed(gone);
    assert_eq!(commands, ["UID FETCH 4:6 (UID)", "UID SEARCH UID 4,6"]);
}

/// A listing with no record at all passes any gap check. The search says the mail exists.
#[tokio::test]
async fn mail_the_search_still_finds_is_not_removed() {
    let (gone, commands) = check_answers("", found(&[5, 4, 6])).await;
    unconfirmed(gone);
    assert_eq!(commands, ["UID FETCH 4:6 (UID)", "UID SEARCH UID 4,5,6"]);

    // One of several is enough to distrust the whole pass.
    let (gone, _) = check_answers("", found(&[5])).await;
    unconfirmed(gone);
}

/// A tagged `OK` without a `SEARCH` response is no answer, and is not "none of them exist".
#[tokio::test]
async fn a_search_that_gives_no_answer_removes_nothing() {
    let (gone, commands) = check_answers(FOUR_AND_FIVE, ok()).await;
    unconfirmed(gone);
    assert_eq!(commands.len(), 2);

    let (gone, _) = check_answers(FOUR_AND_FIVE, found(&[4])).await;
    assert_eq!(gone.unwrap(), ["INBOX:100:6"]);
}

/// Each search also names one message the listing found (here UID 4). An answer without it
/// came from a server that answers "nothing" whatever is asked, or the message left
/// meanwhile: either way it does not say the candidates are gone.
#[tokio::test]
async fn a_search_that_misses_the_message_known_present_removes_nothing() {
    let (gone, _) = check_answers(FOUR_AND_FIVE, found(&[])).await;
    unconfirmed(gone);
}

/// A UID nobody asked about shows the answer is not to this question.
#[tokio::test]
async fn a_search_that_names_mail_not_asked_about_removes_nothing() {
    let (gone, _) = check_answers(FOUR_AND_FIVE, found(&[4, 7])).await;
    unconfirmed(gone);

    let (gone, _) = check_answers("", found(&[7])).await;
    unconfirmed(gone);
}

/// When the listing named nothing there is no message known present to ask about: only an
/// explicit empty `SEARCH` response confirms, never the tagged `OK` alone.
#[tokio::test]
async fn with_nothing_listed_only_an_explicit_empty_search_confirms() {
    let (gone, commands) = check_answers("", found(&[])).await;
    assert_eq!(gone.unwrap(), ["INBOX:100:4", "INBOX:100:5", "INBOX:100:6"]);
    assert_eq!(commands, ["UID FETCH 4:6 (UID)", "UID SEARCH UID 4,5,6"]);

    let (gone, _) = check_answers("", ok()).await;
    unconfirmed(gone);
}

/// The mailbox was reset while it was being checked: every UID heard may be of the new one.
#[tokio::test]
async fn a_uidvalidity_that_changes_during_the_check_removes_nothing() {
    const RESET: &str = "* OK [UIDVALIDITY 101] reset\r\n";
    let in_listing: &str = "* OK [UIDVALIDITY 101] reset\r\n* 1 FETCH (UID 4)\r\n";
    let (gone, commands) = check_answers(in_listing, found(&[])).await;
    assert!(
        matches!(gone, Err(ProviderError::CursorExpired)),
        "{gone:?}"
    );
    assert_eq!(commands.len(), 1, "nothing is asked after the reset");

    let (gone, _) = check_answers(FOUR_AND_FIVE, format!("{RESET}{}", found(&[4]))).await;
    assert!(
        matches!(gone, Err(ProviderError::CursorExpired)),
        "{gone:?}"
    );

    // The same UIDVALIDITY said again changes nothing.
    let same = format!("* OK [UIDVALIDITY 100] valid\r\n{}", found(&[4]));
    let (gone, _) = check_answers(FOUR_AND_FIVE, same).await;
    assert_eq!(gone.unwrap(), ["INBOX:100:6"]);
}

/// The search is asked in bounded groups, so no command line grows with the mailbox.
#[tokio::test]
async fn candidates_are_confirmed_in_bounded_groups() {
    let uids: Vec<u32> = (1..=CONFIRM_GROUP as u32 + 1).collect();
    let checks = Mutex::new(RemovalChecks::default());
    let (gone, commands) = check_with(&checks, &[], 50, &held(&uids)).await;
    assert_eq!(gone.unwrap().len(), uids.len());
    assert_eq!(commands.len(), 3, "{commands:?}");
    assert_eq!(commands[2], format!("UID SEARCH UID {}", uids.len()));

    // The message known present is one of the 200.
    let (gone, commands) = check_with(&checks, &[(1, 1)], 50, &held(&uids)).await;
    assert_eq!(gone.unwrap().len(), CONFIRM_GROUP);
    assert_eq!(commands.len(), 3, "{commands:?}");
    assert_eq!(commands[1].split(',').count(), CONFIRM_GROUP);
    assert_eq!(commands[2], format!("UID SEARCH UID 1,{}", uids.len()));
}

/// One delta from `INBOX:100:9` against a mailbox in this state.
async fn delta(checks: &Mutex<RemovalChecks>, exists: usize, uid_next: u32) {
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, move |command| {
        if command.starts_with("EXAMINE") {
            examined(exists, 100, uid_next)
        } else if command.starts_with("UID SEARCH") {
            found(&[])
        } else {
            ok()
        }
    }));
    let cursor = SyncCursor("INBOX:100:9".into());
    within(sync_changes_for(&mut session, checks, &cursor, 10))
        .await
        .unwrap();
    drop(session);
    server.await.unwrap();
}

fn due(checks: &Mutex<RemovalChecks>) -> bool {
    checks.lock().unwrap().due()
}

/// The cost bound: a removal lowers EXISTS unless new mail came, and new mail raises UIDNEXT.
/// While both are what a clean listing saw, no listing is due.
#[tokio::test]
async fn a_listing_is_due_only_when_the_mailbox_changed_since_a_clean_one() {
    const TWO: &[(u32, u32)] = &[(1, 4), (2, 5)];
    let checks = Mutex::new(RemovalChecks::default());
    assert!(due(&checks), "nothing is known yet");
    delta(&checks, 2, 50).await;
    assert!(due(&checks), "never listed");

    let (gone, _) = check_with(&checks, TWO, 50, &held(&[4, 5])).await;
    assert_eq!(gone.unwrap(), Vec::<String>::new());
    delta(&checks, 2, 50).await;
    assert!(!due(&checks), "nothing changed since the clean listing");

    delta(&checks, 2, 51).await;
    assert!(
        due(&checks),
        "one arrived and one left: EXISTS alone hides it"
    );
    delta(&checks, 1, 50).await;
    assert!(due(&checks), "one left");

    // A listing that found mail gone is not remembered: the store may not have removed it.
    let (gone, _) = check_with(&checks, &[(1, 4)], 50, &held(&[4, 5])).await;
    assert_eq!(gone.unwrap(), ["INBOX:100:5"]);
    delta(&checks, 1, 50).await;
    assert!(due(&checks));
    let (gone, _) = check_with(&checks, &[(1, 4)], 50, &held(&[4])).await;
    assert_eq!(gone.unwrap(), Vec::<String>::new());
    delta(&checks, 1, 50).await;
    assert!(!due(&checks));
}

/// Without UIDNEXT new mail cannot be told from none, so every pass lists.
#[tokio::test]
async fn a_server_without_uidnext_is_listed_every_pass() {
    let checks = Mutex::new(RemovalChecks::default());
    for _ in 0..2 {
        let (mut session, io) = session().await;
        let bare = "* 0 EXISTS\r\n* OK [UIDVALIDITY 100] valid\r\n{tag} OK done\r\n";
        let server = tokio::spawn(serve(io, move |command| {
            match command.starts_with("EXAMINE") {
                true => bare.to_string(),
                false => found(&[]),
            }
        }));
        let cursor = SyncCursor("INBOX:100:0".into());
        within(sync_changes_for(&mut session, &checks, &cursor, 10))
            .await
            .unwrap();
        within(removed(&mut session, &checks, &self::cursor(), &[]))
            .await
            .unwrap();
        drop(session);
        server.await.unwrap();
        assert!(due(&checks));
    }
}

/// Issue #291: at debug level a pass that removes nothing still leaves a line, so a quiet
/// check can be told from none: one for a listing, one for a skip. Counts and the kind of
/// mailbox only: no mailbox name, no ids.
#[test]
fn a_listing_and_a_skip_each_log_one_debug_line() {
    const TWO: &[(u32, u32)] = &[(1, 4), (2, 5)];
    let ((), log) = crate::test_support::logged(async {
        let checks = Mutex::new(RemovalChecks::default());
        delta(&checks, 2, 50).await;
        assert!(check_due(&checks, &cursor()).is_some());
        let (gone, _) = check_with(&checks, TWO, 50, &held(&[4, 5])).await;
        assert_eq!(gone.unwrap(), Vec::<String>::new());
        delta(&checks, 2, 50).await;
        assert_eq!(check_due(&checks, &cursor()), None);
    });

    let lines = |what: &str| -> Vec<&str> { log.lines().filter(|l| l.contains(what)).collect() };
    let listed = lines("IMAP removal check: listed");
    assert_eq!(listed.len(), 1, "{log}");
    for field in ["DEBUG", "mailbox=\"inbox\"", "held=2", "listed=2", "gone=0"] {
        assert!(listed[0].contains(field), "{field}: {}", listed[0]);
    }
    let skipped = lines("IMAP removal check: skipped, mailbox unchanged");
    assert_eq!(skipped.len(), 1, "{log}");
    assert!(skipped[0].contains("mailbox=\"inbox\""), "{}", skipped[0]);
    assert!(!log.contains("INBOX"), "{log}");
}
