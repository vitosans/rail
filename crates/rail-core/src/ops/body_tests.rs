//! `body.fetch`'s request check: the ids every provider produces pass, the rest are refused.

use super::{BodyFetchRequest, ErrorCode, MAX_MESSAGE_ID_BYTES};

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

/// The bound is exact, to the byte. What else is refused, the order of the answers and their
/// number are checked through the daemon (`daemon::body_tests`).
#[test]
fn an_id_one_byte_over_the_bound_is_refused() {
    let long = "a".repeat(MAX_MESSAGE_ID_BYTES + 1);
    let error = request(&[&long]).checked_ids().unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}
