use super::read::*;
use crate::provider::types::Window;

#[test]
fn test_unix_to_imap_date() {
    assert_eq!(unix_to_imap_date(0), "01-Jan-1970");
    assert_eq!(unix_to_imap_date(1704067200), "01-Jan-2024");
    assert_eq!(unix_to_imap_date(1709164800), "29-Feb-2024");
    assert_eq!(unix_to_imap_date(1709251200), "01-Mar-2024");
    assert_eq!(unix_to_imap_date(1735689600), "01-Jan-2025");
}

#[test]
fn test_build_search_query() {
    let empty_win = Window::default();
    assert_eq!(build_search_query(&empty_win), "ALL");

    let after_win = Window {
        after_ms: Some(1_704_067_200_000),
        before_ms: None,
    };
    // Padded -1 day so RFC 3501 date-only SINCE never drops boundary-day mail across timezones.
    assert_eq!(build_search_query(&after_win), "SINCE 31-Dec-2023");

    let range_win = Window {
        after_ms: Some(1_704_067_200_000),
        before_ms: Some(1_709_251_200_000),
    };
    // Padded -1 day / +2 days so BEFORE (strictly earlier than calendar date) includes the boundary day.
    assert_eq!(
        build_search_query(&range_win),
        "SINCE 31-Dec-2023 BEFORE 03-Mar-2024"
    );
}

#[test]
fn test_parse_envelope_headers() {
    let raw_header = b"From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: Test Subject\r\n\
Message-ID: <msg001@example.com>\r\n\
Date: Mon, 1 Jan 2024 12:00:00 +0000\r\n\
\r\n";

    let fetched = Fetched {
        uid: 42,
        internal_date_ms: 1_704_110_400_000,
        size: 1024,
        is_read: true,
        is_starred: true,
        is_draft: false,
    };
    let env = parse_envelope("INBOX", 12345, &fetched, raw_header).expect("should parse envelope");

    assert_eq!(env.remote_id.as_str(), "INBOX:12345:42");
    assert_eq!(env.subject, "Test Subject");
    assert_eq!(env.from.len(), 1);
    assert_eq!(env.from[0].name.as_deref(), Some("Alice"));
    assert_eq!(env.from[0].address, "alice@example.com");
    assert_eq!(env.to.len(), 1);
    assert_eq!(env.to[0].address, "bob@example.com");
    assert_eq!(env.message_id.as_deref(), Some("msg001@example.com"));
    assert!(env.is_read);
    assert!(env.is_starred);
    assert!(!env.is_draft);
    assert_eq!(env.size, 1024);
    assert_eq!(env.folders, vec!["INBOX"]);
}

#[test]
fn test_parse_body_plain_and_html() {
    let plain_msg = b"From: a@b.c\r\n\
To: d@e.f\r\n\
Subject: Plain\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hello plain world! Visit https://example.com for more info.\r\n";

    let body = parse_body(plain_msg).expect("should parse plain body");
    assert!(body.text.contains("Hello plain world!"));
    assert!(body.html.is_none());
    assert!(!body.truncated);
    assert!(!body.links.is_empty());
    assert!(body.links[0].contains("example.com"));

    let html_msg = b"From: a@b.c\r\n\
To: d@e.f\r\n\
Subject: HTML\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<html><body><p>Hello <b>bold</b> <a href=\"https://example.org\">link</a></p></body></html>\r\n";

    let html_body = parse_body(html_msg).expect("should parse html body");
    assert!(html_body.text.contains("Hello"));
    assert!(html_body.html.is_some());
    assert!(!html_body.links.is_empty());
    assert_eq!(html_body.links[0], "https://example.org");
}

#[test]
fn test_parse_body_with_attachments_and_extraction() {
    let raw_mime = b"MIME-Version: 1.0\r\n\
From: sender@example.com\r\n\
To: recipient@example.com\r\n\
Subject: Mixed Content\r\n\
Content-Type: multipart/mixed; boundary=\"BOUNDARY\"\r\n\
\r\n\
--BOUNDARY\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Message text here.\r\n\
--BOUNDARY\r\n\
Content-Type: text/plain; name=\"note.txt\"\r\n\
Content-Disposition: attachment; filename=\"note.txt\"\r\n\
\r\n\
Attachment content here.\r\n\
--BOUNDARY--\r\n";

    let body = parse_body(raw_mime).expect("should parse multipart message");
    assert!(body.text.contains("Message text here."));
    assert_eq!(body.attachments.len(), 1);
    assert_eq!(body.attachments[0].filename, "note.txt");
    assert_eq!(body.attachments[0].part_id, "0");

    let att_bytes = extract_attachment(raw_mime, "0").expect("should extract by index");
    assert_eq!(att_bytes, b"Attachment content here.");

    let att_by_name = extract_attachment(raw_mime, "note.txt").expect("should extract by name");
    assert_eq!(att_by_name, b"Attachment content here.");
}

/// Brief 2, F3: a generic IMAP server names no authentication service Rail can trust, so an
/// `Authentication-Results` header may be the sender's own. It vouches for nothing: a
/// forged "pass" must not load remote pictures for an allowlisted domain.
#[test]
fn an_authentication_results_header_vouches_for_no_domain() {
    let raw = b"Authentication-Results: mx.example.com; dmarc=pass header.from=example.com; dkim=pass header.d=example.com\r\n\
From: boss@example.com\r\n\
Subject: hello\r\n\
Content-Type: text/plain\r\n\
\r\n\
hi\r\n";
    let body = parse_body(raw).unwrap();
    assert_eq!(body.vouched_domains, Vec::<String>::new());
}

#[test]
fn plain_text_message_with_html_attachment_keeps_its_body_and_strips_controls() {
    let raw = b"From: alice@example.com\r\n\
Subject: report\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hello \x1b[31mworld\r\n\
--b1\r\n\
Content-Type: text/html; name=\"report.html\"\r\n\
Content-Disposition: attachment; filename=\"report.html\"\r\n\
\r\n\
<p>attached</p>\r\n\
--b1--\r\n";
    let body = parse_body(raw).unwrap();
    assert!(
        body.text.contains("Hello"),
        "body text must not be empty: {:?}",
        body.text
    );
    assert!(
        !body.text.contains('\x1b'),
        "ESC control char must be stripped"
    );
    assert!(
        body.html.is_none(),
        "attached html file is not the message body"
    );
    assert_eq!(body.attachments.len(), 1);
}

#[test]
fn parse_envelope_rejects_far_future_spoofed_date_header() {
    let raw = b"From: Alice <alice@example.com>\r\n\
Subject: Future\r\n\
Date: Thu, 1 Jan 2099 00:00:00 +0000\r\n\
\r\n";
    let fetched = Fetched {
        uid: 1,
        internal_date_ms: 1_704_110_400_000,
        ..Fetched::default()
    };
    let env = parse_envelope("INBOX", 1, &fetched, raw).unwrap();
    assert_eq!(env.date, 1_704_110_400);
}

mod wire {
    //! `search` and `list` against the scripted server.

    use super::super::read::{list_messages, search_messages};
    use super::super::test_server::{found, ok, selected, serve, session, within};
    use crate::provider::{IdPage, PageToken, ProviderError, Window};

    /// A mailbox with UIDVALIDITY `validity` (none when 0) whose searches find `uids`.
    fn mailbox(validity: u32, uids: &'static [u32]) -> impl FnMut(&str) -> String + Send {
        move |command| {
            if command.starts_with("EXAMINE") && validity == 0 {
                ok()
            } else if command.starts_with("EXAMINE") {
                selected(validity)
            } else {
                found(uids)
            }
        }
    }

    async fn list(
        validity: u32,
        uids: &'static [u32],
        page: Option<&str>,
    ) -> Result<IdPage, ProviderError> {
        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, mailbox(validity, uids)));
        let token = page.map(|t| PageToken(t.to_string()));
        let window = Window {
            after_ms: None,
            before_ms: None,
        };
        let listed = within(list_messages(
            &mut session,
            "INBOX",
            &window,
            token.as_ref(),
            2,
        ))
        .await;
        drop(session);
        server.await.unwrap();
        listed
    }

    /// Second review, must fix 8: hits carry the UIDVALIDITY the mailbox has now, the one
    /// its stored messages carry, not a value handed in by the caller.
    #[tokio::test]
    async fn search_hits_carry_the_mailboxs_current_uidvalidity() {
        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, mailbox(100, &[7, 9, 8])));
        let hits = within(search_messages(&mut session, "INBOX", "hello", 2))
            .await
            .unwrap();
        drop(session);
        assert_eq!(hits, ["INBOX:100:9", "INBOX:100:8"], "newest first, capped");
        let seen = server.await.unwrap();
        assert_eq!(seen[1], "UID SEARCH TEXT \"hello\"");
    }

    #[tokio::test]
    async fn a_mailbox_without_a_uidvalidity_is_an_error_for_search_and_list() {
        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, mailbox(0, &[7])));
        let hits = within(search_messages(&mut session, "INBOX", "hello", 2)).await;
        drop(session);
        server.await.unwrap();
        assert!(
            matches!(hits, Err(ProviderError::Permanent { .. })),
            "{hits:?}"
        );
        let listed = list(0, &[7], None).await;
        assert!(
            matches!(listed, Err(ProviderError::Permanent { .. })),
            "{listed:?}"
        );
    }

    #[tokio::test]
    async fn a_listing_pages_downwards_and_its_token_names_the_uidvalidity() {
        let first = list(100, &[5, 7, 6], None).await.unwrap();
        assert_eq!(first.ids, ["INBOX:100:7", "INBOX:100:6"]);
        assert_eq!(first.next, Some(PageToken("100.6".into())));

        let second = list(100, &[5, 7, 6], Some("100.6")).await.unwrap();
        assert_eq!(second.ids, ["INBOX:100:5"]);
        assert_eq!(second.next, None);
    }

    /// The next page is "below this UID", not "from this offset": mail that arrived or was
    /// expunged between two pages neither repeats nor skips a message.
    #[tokio::test]
    async fn a_listing_is_not_shifted_by_mail_that_came_or_went_between_pages() {
        let second = list(100, &[3, 4, 5, 9, 10], Some("100.6")).await.unwrap();
        assert_eq!(second.ids, ["INBOX:100:5", "INBOX:100:4"]);
        assert_eq!(second.next, Some(PageToken("100.4".into())));
    }

    /// Second review, must fix 8: a page token from before a UIDVALIDITY reset is refused, so
    /// the backfill lists again from the top; its UIDs would name other messages now.
    #[tokio::test]
    async fn a_page_token_from_another_uidvalidity_is_refused() {
        for token in ["99.6", "2", "100.x", "100.", ".6"] {
            let listed = list(100, &[5, 6, 7], Some(token)).await;
            assert_eq!(listed, Err(ProviderError::PageTokenRejected), "{token}");
        }
    }

    /// First review, must fix 4: a body, an attachment or an envelope asked for by an id
    /// from before a UIDVALIDITY reset is not fetched; its UID names another message now.
    #[tokio::test]
    async fn an_id_from_another_uidvalidity_is_never_fetched() {
        use super::super::read::{fetch_attachment, fetch_body, fetch_envelopes};
        let stale = "INBOX:99:7".to_string();

        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, mailbox(100, &[7])));
        let body = within(fetch_body(&mut session, &stale)).await;
        let part = within(fetch_attachment(&mut session, &stale, "0")).await;
        let page = within(fetch_envelopes(&mut session, std::slice::from_ref(&stale))).await;
        drop(session);

        assert_eq!(body.err(), Some(ProviderError::NotFound));
        assert_eq!(part.err(), Some(ProviderError::NotFound));
        assert_eq!(page.err(), Some(ProviderError::CursorExpired));
        let seen = server.await.unwrap();
        assert!(seen.iter().all(|c| c.starts_with("EXAMINE")), "{seen:?}");
    }

    /// A backfill page: the listing named 103, 102 and 101, the fetch returns 103 and 101,
    /// and a fresh look says whether 102 is `still_there`.
    async fn backfill_page(still_there: bool) -> (Result<Vec<String>, ProviderError>, Vec<String>) {
        use super::super::read::fetch_listed_envelopes;
        use super::super::test_server::envelope_record;
        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, move |command| {
            if command.starts_with("EXAMINE") {
                selected(100)
            } else if command.starts_with("UID SEARCH") {
                found(if still_there { &[102] } else { &[] })
            } else {
                format!("{}{}{}", envelope_record(101), envelope_record(103), ok())
            }
        }));
        let ids: Vec<String> = [103, 102, 101].map(|uid| format!("INBOX:100:{uid}")).into();
        let page = within(fetch_listed_envelopes(&mut session, &ids)).await;
        drop(session);
        let mut got = page.map(|p| {
            p.envelopes
                .into_iter()
                .map(|e| e.remote_id)
                .collect::<Vec<_>>()
        });
        if let Ok(got) = &mut got {
            got.sort();
        }
        (got, server.await.unwrap())
    }

    /// Brief 2, F6: the backfill commits a page and moves its listing on, and the delta
    /// starts above every UID listed. A message the fetch left out while the mailbox still
    /// has it would never be fetched again, so the page is an error, not a short page.
    #[tokio::test]
    async fn a_listed_message_the_fetch_left_out_fails_the_page() {
        let (page, seen) = backfill_page(true).await;
        assert!(
            matches!(page, Err(ProviderError::Transient { .. })),
            "{page:?}"
        );
        assert_eq!(seen.last().map(String::as_str), Some("UID SEARCH UID 102"));
    }

    /// A message expunged between the listing and the fetch is simply gone.
    #[tokio::test]
    async fn a_listed_message_expunged_before_the_fetch_is_left_out() {
        let (page, _) = backfill_page(false).await;
        assert_eq!(page.unwrap(), ["INBOX:100:101", "INBOX:100:103"]);
    }

    /// #289: a refused search is an error for a listing, a search and the backfill's second
    /// look at a message the fetch left out. Before, it read as "no messages": an empty
    /// page, no hits, and a lost message taken for an expunged one.
    #[tokio::test]
    async fn a_refused_search_is_an_error_not_an_empty_answer() {
        use super::super::read::fetch_listed_envelopes;
        use super::super::test_server::{REFUSALS, is_refusal, refused};
        let window = Window {
            after_ms: None,
            before_ms: None,
        };
        let ids = ["INBOX:100:7".to_string(), "INBOX:100:8".to_string()];
        for refusal in REFUSALS {
            let (listed, _) = refused("UID SEARCH", refusal, mailbox(100, &[7]), async |s| {
                list_messages(s, "INBOX", &window, None, 2).await
            })
            .await;
            assert!(is_refusal(&listed), "{listed:?}");
            let (hits, _) = refused("UID SEARCH", refusal, mailbox(100, &[7]), async |s| {
                search_messages(s, "INBOX", "hello", 2).await
            })
            .await;
            assert!(is_refusal(&hits), "{hits:?}");
            let (page, _) = refused("UID SEARCH", refusal, message, async |s| {
                fetch_listed_envelopes(s, &ids).await
            })
            .await;
            assert!(is_refusal(&page), "{page:?}");
        }
    }

    /// `INBOX:100:7`, a 26-byte message: its envelope, its size and its body.
    fn message(command: &str) -> String {
        use super::super::test_server::envelope_record;
        const RAW: &str = "Subject: hi\r\n\r\nhello there";
        if command.starts_with("EXAMINE") {
            selected(100)
        } else if command.contains("BODY.PEEK[HEADER.FIELDS") {
            format!("{}{}", envelope_record(7), ok())
        } else if command.contains("RFC822.SIZE") {
            format!("* 1 FETCH (UID 7 RFC822.SIZE {})\r\n{}", RAW.len(), ok())
        } else {
            let literal = format!("{{{}}}\r\n{RAW}", RAW.len());
            let update = "* 1 FETCH (UID 7 FLAGS (\\Seen))\r\n";
            format!("{update}* 1 FETCH (UID 7 BODY[] {literal})\r\n{}", ok())
        }
    }

    #[tokio::test]
    async fn a_body_is_read_after_its_size() {
        use super::super::read::fetch_body;
        use super::super::test_server::{no, refused};
        let id = "INBOX:100:7".to_string();
        let (body, seen) = refused("nothing", no, message, async |s| {
            fetch_body(s, &id).await.unwrap()
        })
        .await;
        assert_eq!(body.text.trim(), "hello there");
        assert_eq!(
            seen[1..],
            ["UID FETCH 7 (UID RFC822.SIZE)", "UID FETCH 7 (BODY.PEEK[])"]
        );
    }

    /// #289: a refused envelope, size or body fetch is the server's refusal. Before, a
    /// refused envelope fetch read as "none of these exist" and a refused size or body
    /// fetch as "the provider no longer has it".
    #[tokio::test]
    async fn a_refused_fetch_is_an_error_not_a_missing_message() {
        use super::super::read::{fetch_attachment, fetch_body, fetch_envelopes};
        use super::super::test_server::{REFUSALS, is_refusal, refused};
        let id = "INBOX:100:7".to_string();
        for refusal in REFUSALS {
            let (page, _) = refused("BODY.PEEK[HEADER.FIELDS", refusal, message, async |s| {
                fetch_envelopes(s, std::slice::from_ref(&id)).await
            })
            .await;
            assert!(is_refusal(&page), "{page:?}");
            for what in ["RFC822.SIZE", "BODY.PEEK[]"] {
                let (body, _) =
                    refused(what, refusal, message, async |s| fetch_body(s, &id).await).await;
                assert!(is_refusal(&body), "{what}: {body:?}");
                let (part, _) = refused(what, refusal, message, async |s| {
                    fetch_attachment(s, &id, "a.txt").await
                })
                .await;
                assert!(is_refusal(&part), "{what}: {part:?}");
            }
        }
    }

    /// Review of #289, F2: a `NO` the server marks as its own trouble (RFC 5530) is tried
    /// again. As a permanent error a body fetch would store the unreadable-body marker for
    /// good. A bare `NO` or `BAD` stays permanent (the tests above).
    #[tokio::test]
    async fn a_temporary_refusal_of_a_read_is_transient() {
        use super::super::read::fetch_body;
        use super::super::test_server::refused;
        let id = "INBOX:100:7".to_string();
        let unavailable: fn() -> String = || "{tag} NO [UNAVAILABLE] later\r\n".into();
        let in_use: fn() -> String = || "{tag} NO [INUSE] later\r\n".into();
        for (what, refusal) in [("BODY.PEEK[]", unavailable), ("RFC822.SIZE", in_use)] {
            let (body, _) =
                refused(what, refusal, message, async |s| fetch_body(s, &id).await).await;
            let error = body.unwrap_err();
            assert!(
                matches!(error, ProviderError::Transient { .. }),
                "{error:?}"
            );
            assert_eq!(error.to_string(), "the IMAP server cannot answer right now");
            assert!(error.detail().is_some_and(|d| d.contains("later")));
        }
    }
}
