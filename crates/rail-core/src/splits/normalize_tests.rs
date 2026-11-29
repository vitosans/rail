use super::*;

#[test]
fn split_d06_sender_case_plus_and_dots_are_preserved() {
    let sender = normalize_sender("  Billing Team <First.Last+INVOICES@EXAMPLE.Test>  ").unwrap();
    assert_eq!(sender.address, "first.last+invoices@example.test");
    assert_eq!(sender.domain, "example.test");
    assert_ne!(sender, normalize_sender("firstlast@example.test").unwrap());
    assert_ne!(sender, normalize_sender("first.last@example.test").unwrap());
}

#[test]
fn split_d06_domains_are_idna_and_exact() {
    let sender = normalize_sender("User@BÜCHER.example").unwrap();
    assert_eq!(sender.address, "user@xn--bcher-kva.example");
    assert_eq!(sender.domain, "xn--bcher-kva.example");
    assert_eq!(
        sender,
        normalize_sender("user@xn--bcher-kva.example").unwrap()
    );
    assert_ne!(
        normalize_sender("user@example.test").unwrap().domain,
        normalize_sender("user@sub.example.test").unwrap().domain
    );
}

#[test]
fn split_d06_invalid_and_multiple_from_cannot_be_an_anchor() {
    for raw in [
        "",
        " ",
        "not an address",
        "user@",
        "@example.test",
        "a@example.test, b@example.test",
        "a@example.test, a@example.test",
        "Team: a@example.test;",
        "a@example.test\r\nBcc: b@example.test",
        "a@example.test\0",
        "a@@example.test",
        "a@bad..example",
        "a@-bad.example",
        "a@example.test/path",
        "a@[127.0.0.1]",
        "a@ex%61mple.test",
        "Name <a@example.test",
        "a..b@example.test",
        ".a@example.test",
        "a.@example.test",
    ] {
        assert!(
            normalize_sender(raw).is_err(),
            "D06 invalid synthetic header {raw:?}"
        );
    }
}

#[test]
fn split_normalization_errors_and_debug_do_not_disclose_addresses() {
    let marker = "private-marker@example.test";
    let sender = normalize_sender(marker).unwrap();
    assert!(!format!("{sender:?}").contains(marker));
    let error = normalize_sender(&format!("{marker}, other@example.test")).unwrap_err();
    assert!(!format!("{error:?} {error}").contains(marker));
}

#[test]
fn split_d06_control_characters_cannot_be_trimmed_into_a_valid_anchor() {
    for raw in [
        "\nprivate-marker@example.test",
        "private-marker@example.test\r\n",
        "\tprivate-marker@example.test",
        "private-marker@example.test\u{0085}",
    ] {
        assert!(
            normalize_sender(raw).is_err(),
            "control-bearing From must not establish an anchor"
        );
    }
}
