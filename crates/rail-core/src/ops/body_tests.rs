//! `body.fetch`'s request check: the ids every provider produces pass, the rest are refused.

use super::{BodyFetchRequest, ErrorCode, MAX_BODY_FETCH, MAX_MESSAGE_ID_BYTES};

fn request(ids: &[&str]) -> BodyFetchRequest {
    BodyFetchRequest {
        account: "work".into(),
        message_ids: ids.iter().map(|id| (*id).to_string()).collect(),
    }
}

/// #312: an IMAP id is `mailbox:uidvalidity:uid`, and a mailbox name holds what the server
/// allows; a Graph id is URL-safe base64 that may end `=`.
#[test]
fn every_providers_message_id_is_accepted() {
    let ids = [
        "INBOX:1798391786:15",
        "Sent Items:7:3",
        "Work/2026 & co. (old):12:4294967295",
        "qa289 B&APw-ro &ZeVnLA-:5:1",
        "18c2f0a9b7d3e611",
        "AAMkAGI2THVSAAA=",
        "AQMkADAwATM0MDAAMS1iNTcwLWI2NTEtMDACLTAwCgBGAAAD_x-y",
    ];
    assert_eq!(request(&ids).checked_ids().unwrap(), ids);
    let longest = "a".repeat(MAX_MESSAGE_ID_BYTES);
    let accepted = request(&[&longest]).checked_ids().unwrap();
    assert_eq!(accepted, [longest.as_str()]);
}

#[test]
fn an_id_that_is_empty_too_long_or_invisible_is_refused_without_echo() {
    let long = "a".repeat(MAX_MESSAGE_ID_BYTES + 1);
    let bad = [
        "",
        long.as_str(),
        "INBOX:1:2\r\nA1 LOGOUT",
        "INBOX\u{0}:1:2",
        "\u{1b}[2J",
        "bell\u{7}",
        "zero\u{200b}width:1:2",
    ];
    for id in bad {
        let error = request(&["INBOX:1:1", id]).checked_ids().unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{id:?}");
        assert!(id.is_empty() || !error.to_string().contains(id), "{error}");
    }
}

#[test]
fn ids_are_answered_once_each_and_at_most_fifty() {
    let ids = request(&["INBOX:1:2", "INBOX:1:3", "INBOX:1:2"]);
    assert_eq!(ids.checked_ids().unwrap(), ["INBOX:1:2", "INBOX:1:3"]);
    let many: Vec<String> = (0..=MAX_BODY_FETCH)
        .map(|n| format!("INBOX:1:{n}"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let error = request(&many).checked_ids().unwrap_err();
    assert!(error.message.contains("at most 50"), "{error}");
}
