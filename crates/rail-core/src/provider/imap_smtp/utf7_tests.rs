use super::utf7::{decoded, shown_name};

/// RFC 3501 section 5.1.3's own example, and the mailbox of #313.
#[test]
fn modified_utf7_is_decoded() {
    let cases = [
        ("~peter/mail/&U,BTFw-/&ZeVnLIqe-", "~peter/mail/台北/日本語"),
        ("qa289 B&APw-ro &ZeVnLA-", "qa289 Büro 日本"),
        ("Entw&APw-rfe", "Entwürfe"),
        ("Tom &- Jerry", "Tom & Jerry"),
        ("&-&-", "&&"),
        ("&APw-&-", "ü&"),
        ("&U,BTFw-&-&ZeVnLIqe-", "台北&日本語"),
        ("INBOX", "INBOX"),
        ("Sent Items", "Sent Items"),
        ("", ""),
    ];
    for (wire, name) in cases {
        assert_eq!(decoded(wire).as_deref(), Some(name), "{wire:?}");
    }
}

/// A character outside the Basic Multilingual Plane is two UTF-16 units.
#[test]
fn a_surrogate_pair_is_one_character() {
    assert_eq!(decoded("Fun &2D3eAA-").as_deref(), Some("Fun \u{1f600}"));
    assert_eq!(decoded("&2D0-"), None, "half a pair");
    assert_eq!(decoded("&3gDYPQ-"), None, "the halves the wrong way round");
}

/// A name that does not decode cleanly is shown as the server sent it.
#[test]
fn a_name_that_does_not_decode_is_shown_as_it_is() {
    let bad = [
        "&Jjo!",              // RFC 3501's example of a shift that never ends
        "R&D",                // a bare ampersand
        "&A-",                // six bits are no UTF-16 unit
        "&AP-",               // twelve bits neither
        "&APx-",              // bits left over that are not zero
        "&AP/8-",             // `/` is not in the modified alphabet
        "&AP w-",             // nor is a space
        "&AAo-",              // decodes to a line feed
        "&AFM-ent", // `S` shifted: printable ASCII stands for itself, so this is not `Sent`
        "&ACY-",    // an ampersand is `&-`, never shifted
        "&APwAUw-", // printable ASCII inside a longer run
        "&U,BTFw-&ZeVnLIqe-", // two shifts with nothing between them are one shift
        "B\u{fc}ro", // not ASCII: this server does not send modified UTF-7
        "tab\there", // a control character sent as it is
    ];
    for wire in bad {
        assert_eq!(decoded(wire), None, "{wire:?}");
        assert_eq!(shown_name(wire), wire);
    }
    assert_eq!(shown_name("B&APw-ro"), "Büro");
}
