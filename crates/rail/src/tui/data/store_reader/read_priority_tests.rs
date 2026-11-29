use std::time::Duration;

use rail_core::paths::Paths;

use super::StoreReader;
use crate::tui::data::MailEvent;
use crate::tui::data::tests::events;
use crate::tui::test_util::{inbox_threads, seed_store};

fn fixture() -> (tempfile::TempDir, StoreReader) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let envelopes: Vec<_> = inbox_threads("w", 1).into_iter().map(|e| (0, e)).collect();
    seed_store(&paths, &[("work", "w@example.com")], &envelopes);
    (tmp, StoreReader::new(paths.db_file()))
}

#[tokio::test]
async fn thread_and_message_bodies_open_while_the_list_connection_is_busy() {
    let (_tmp, reader) = fixture();
    let (entered, busy) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let background = reader.clone();
    let list = tokio::spawn(async move {
        background
            .read(move |_| {
                entered.send(()).unwrap();
                let _ = wait.recv();
                Ok(())
            })
            .await
    });
    busy.await.unwrap();
    let limit = Duration::from_secs(5);
    let thread = events(reader.thread(17, 1), 1, limit).await;
    let [
        MailEvent::Thread {
            seq: 17,
            result: Ok(Some(detail)),
            ..
        },
    ] = thread.as_slice()
    else {
        panic!("thread read blocked or failed: {thread:?}");
    };
    let message = detail.messages[0].id;
    let html = events(reader.html(message), 1, limit).await;
    assert!(matches!(
        html.as_slice(),
        [MailEvent::Html { result: Ok(_), .. }]
    ));
    let rich = events(reader.rich_html(message), 1, limit).await;
    assert!(matches!(
        rich.as_slice(),
        [MailEvent::RichHtml { result: Ok(_), .. }]
    ));
    release.send(()).unwrap();
    list.await.unwrap().unwrap();
}
