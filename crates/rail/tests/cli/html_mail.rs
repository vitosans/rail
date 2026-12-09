//! HTML mail in the real binary, in a pseudo-terminal:
//! - a body padded with hundreds of `&zwnj;` between spaces (as marketing mail pads a hero
//!   picture) opens in the reader with neither the references nor rows of spaces for them, even
//!   when its stored text, synced before Rail decoded them, still holds them as written;
//! - text a browser puts in a hidden formatting element it opens again after a paragraph closed
//!   it stays hidden in the reader, even when the stored text shows it.

use std::io::Write;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use super::pty::{Running, collect, screen, script_available, text, wait_for_exit, wait_until};
use super::{StopsDaemon, WORK_FILE_BACKEND, rail_env, write_config};

/// The terminal's width, in columns.
const COLS: usize = 100;
/// The terminal's height, in rows.
const ROWS: usize = 30;
/// References in the padding, about as many as the newsletter that showed them carried.
const PADDING_REFERENCES: usize = 200;
/// The thread's subject, as the list shows it.
const SUBJECT: &str = "Your card offer";
/// The paragraph before the padding.
const OFFER: &str = "Exclusive offer";
/// The link after it, with the marker Rail numbers it with.
const LINK: &str = "Get the card[1]";

/// The statement mail's subject, as the list shows it.
const STATEMENT: &str = "Your statement";
/// The statement mail's first paragraph, shown.
const READY: &str = "Your statement is ready";
/// The preview text inside the hidden `<font>`, before the paragraph's end.
const PREVIEW: &str = "Preview: x";
/// The text after the paragraph's end, which a browser puts in the `<font>` it opens again.
const HIDDEN: &str = "Hidden preview text";
/// The paragraph after the `<font>`'s end tag, shown.
const BALANCE: &str = "Your balance is up to date.";
/// Its link, with the marker Rail numbers it with: only the body read from the HTML has it.
const VIEW: &str = "View statement[1]";

fn padding() -> String {
    "&zwnj; ".repeat(PADDING_REFERENCES)
}

/// A store for `WORK_FILE_BACKEND`'s account holding one inbox thread, `subject`, whose body is
/// `html` with the stored text `text`.
fn seed_thread(dir: &tempfile::TempDir, subject: &str, html: String, text: String) {
    use rail_core::provider::{Body, Envelope, FolderKind, Mailbox, RemoteFolder};
    use rail_core::store::Store;
    use rail_core::sync::Batch;
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut store = Store::open(&data.join("rail.db")).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', 'me@example.com')",
            [],
        )
        .unwrap();
    let envelope = Envelope {
        remote_id: "m1".into(),
        thread_id: "t1".into(),
        subject: subject.into(),
        from: vec![Mailbox {
            name: Some("Bank".into()),
            address: "offers@example.com".into(),
        }],
        date: 1_760_000_000,
        internal_date: 1_760_000_000_000,
        folders: vec!["INBOX".into()],
        ..Envelope::default()
    };
    let body = Body {
        text,
        html: Some(html),
        ..Body::default()
    };
    let batch = Batch {
        folders: Some(vec![RemoteFolder {
            parent: None,
            remote_id: "INBOX".into(),
            name: "Inbox".into(),
            kind: FolderKind::Inbox,
        }]),
        upserts: vec![envelope],
        bodies: vec![("m1".into(), body)],
        ..Batch::new(1)
    };
    store.apply(&batch, 1_760_000_000).unwrap();
}

/// The thread whose HTML body is padded with `&zwnj;`, and whose stored text is the one Rail
/// kept before it decoded them.
fn seed_padded_thread(dir: &tempfile::TempDir) {
    let html = format!(
        "<p>{OFFER}</p><div>{}</div><p><a href=\"https://example.com/card\">Get the card</a></p>",
        padding()
    );
    let text = format!("{OFFER}\n\n{}\n\n{LINK}", padding().trim_end());
    seed_thread(dir, SUBJECT, html, text);
}

/// The statement thread: a `<font>` hidden with `display:none` opens in a paragraph whose end
/// closes it, text follows, then the `<font>`'s end tag and a paragraph with a link. Headless
/// Chrome hides the preview and the text after the paragraph (in the `<font>` it opens again)
/// and shows both paragraphs. The stored text, as a plain part often does, shows the hidden text.
fn seed_statement_thread(dir: &tempfile::TempDir) {
    let html = format!(
        "<p>{READY}</p><p><font style=\"display:none\">{PREVIEW}</p>{HIDDEN}</font>\
         <p>{BALANCE} <a href=\"https://example.com/statement\">View statement</a></p>"
    );
    let text = format!("{READY}\n\n{HIDDEN}\n\n{BALANCE} View statement");
    seed_thread(dir, STATEMENT, html, text);
}

/// The first screen row (0 is the top) showing `needle`.
fn row_of(rows: &[String], needle: &str) -> Option<usize> {
    rows.iter().position(|row| row.contains(needle))
}

/// Starts the real binary on `dir` in a `COLS` × `ROWS` pseudo-terminal, waits for `subject` in
/// the thread list and opens it; returns Rail, its keyboard and all it has drawn.
fn open_in_reader(
    dir: &tempfile::TempDir,
    subject: &'static str,
) -> (Running, ChildStdin, Arc<Mutex<Vec<u8>>>) {
    let command = format!(
        "stty cols {COLS} rows {ROWS}; exec '{}'",
        env!("CARGO_BIN_EXE_rail")
    );
    let mut script = Command::new("script");
    rail_env(&mut script, dir)
        .args(["-q", "-e", "-c", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = Running(script.spawn().unwrap());
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    let drawn = output.clone();
    wait_until("the thread in the list", &output, move || {
        text(&drawn).contains(subject)
    });
    keys.write_all(b"\r").unwrap();
    keys.flush().unwrap();
    (child, keys, output)
}

/// Leaves the reader and Rail, and checks Rail exited cleanly.
fn quit(mut child: Running, mut keys: ChildStdin, output: &Mutex<Vec<u8>>) {
    keys.write_all(b"qq").unwrap();
    keys.flush().unwrap();
    let status = wait_for_exit(&mut child, output);
    assert!(status.success(), "{status:?}: {:?}", text(output));
}

#[test]
fn padding_of_zwnj_references_draws_nothing_in_the_reader() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    seed_padded_thread(&dir);
    let (child, keys, output) = open_in_reader(&dir, SUBJECT);

    // The stored text draws first; the body read from the HTML then replaces it.
    let drawn = output.clone();
    wait_until(
        "the link one paragraph gap under the offer",
        &output,
        move || {
            let rows = screen(&text(&drawn), COLS, ROWS);
            matches!(
                (row_of(&rows, OFFER), row_of(&rows, LINK)),
                (Some(offer), Some(link)) if link == offer + 2
            )
        },
    );
    let rows = screen(&text(&output), COLS, ROWS);
    assert!(!rows.iter().any(|row| row.contains("&zwnj;")), "{rows:#?}");
    quit(child, keys, &output);
}

#[test]
fn text_in_a_hidden_font_a_paragraph_closed_stays_hidden_in_the_reader() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    seed_statement_thread(&dir);
    let (child, keys, output) = open_in_reader(&dir, STATEMENT);

    // The stored text draws first; the link's number shows the body read from the HTML has
    // replaced it.
    let drawn = output.clone();
    wait_until("the link read from the HTML", &output, move || {
        row_of(&screen(&text(&drawn), COLS, ROWS), VIEW).is_some()
    });
    let rows = screen(&text(&output), COLS, ROWS);
    for shown in [READY, BALANCE] {
        assert!(row_of(&rows, shown).is_some(), "{shown} missing: {rows:#?}");
    }
    for hidden in [PREVIEW, HIDDEN] {
        assert!(row_of(&rows, hidden).is_none(), "{hidden} shown: {rows:#?}");
    }
    quit(child, keys, &output);
}
