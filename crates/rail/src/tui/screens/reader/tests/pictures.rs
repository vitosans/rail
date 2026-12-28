//! Pictures through the mail screen: an open HTML message's `cid:` picture asked of the daemon
//! once, its rows kept and drawn, and `:images` hiding it, saved to `config.toml`; a remote
//! picture held back until `i` loads the thread's, `I` trusts its sender, or `:remote-images`
//! loads them always.

use crossterm::event::KeyCode;
use image::RgbaImage;
use rail_core::error::ErrorClass;
use rail_core::ops::{AttachmentImageResponse, ErrorCode, OpError};
use rail_core::store::Store;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

use super::{Fixture, fixture, keys, open_toms_card, press, store_bodies_on_fetch, write_bodies};
use crate::tui::app::Msg;
use crate::tui::data::FakeCall;
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::screens::reader::LineKind;
use crate::tui::screens::reader::pictures::MAX_PICTURES_PER_READER;
use crate::tui::test_util::{key, settle};
use crate::tui::theme::Theme;

/// m1 shows a 160 by 64 picture under its first paragraph, whose bytes the fake daemon has.
async fn with_a_picture() -> (Fixture, tempfile::TempDir) {
    let f = fixture(false).await;
    store_bodies_on_fetch(&f);
    let html = r#"<p>Hi Dana,</p><img src="cid:logo@x" alt="Logo" width="160" height="64">
                  <p>Thanks,<br>Tom</p>"#;
    Store::open(&f.paths.db_file())
        .unwrap()
        .conn()
        .execute(
            "UPDATE messages SET body_html = ?1 WHERE remote_id = 'm1'",
            [html],
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("logo.png");
    RgbaImage::from_pixel(32, 16, image::Rgba([200, 30, 30, 255]))
        .save(&png)
        .unwrap();
    f.fake.image_answers.lock().unwrap().insert(
        "logo@x".into(),
        Ok(AttachmentImageResponse {
            path: png.display().to_string(),
            mime_type: "image/png".into(),
        }),
    );
    (f, dir)
}

fn image_calls(f: &Fixture) -> Vec<FakeCall> {
    f.fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, FakeCall::AttachmentImage { .. }))
        .cloned()
        .collect()
}

fn picture_rows(f: &Fixture) -> usize {
    f.screen
        .reader()
        .unwrap()
        .lines(80)
        .iter()
        .filter(|l| matches!(l.kind, LineKind::Picture { .. }))
        .count()
}

async fn run_images(f: &mut Fixture) {
    press(f, KeyCode::Char(':')).await;
    keys(f, "images").await;
    press(f, KeyCode::Enter).await;
}

/// A real screen frame measures the available size. The next update dispatches the encoder;
/// user navigation must still work while its completion is outstanding.
async fn assert_red_picture(f: &mut Fixture) {
    let mut terminal = Terminal::new(TestBackend::new(200, 60)).unwrap();
    terminal
        .draw(|frame| f.screen.view(frame, &Theme::default()))
        .unwrap();
    let work = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let work = f.screen.update(Msg::Tick);
            if !work.is_empty() {
                return work;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a visible image must acquire a background encoding slot");
    let before = f.screen.reader().unwrap().cursor;
    let navigation = f.screen.update(Msg::Key(key(KeyCode::Down)));
    let after = f.screen.reader().unwrap().cursor;
    assert_ne!(
        before, after,
        "the reader processes input before encoding completes"
    );
    settle(&mut f.screen, navigation).await;
    settle(&mut f.screen, work).await;
    terminal
        .draw(|frame| f.screen.view(frame, &Theme::default()))
        .unwrap();
    let red = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|cell| cell.bg == Color::Rgb(200, 30, 30))
        .count();
    assert!(red >= 40, "{red} cells in the picture's colour");
}

#[tokio::test]
async fn an_open_messages_picture_is_asked_for_once_and_drawn_in_its_rows() {
    let (mut f, _dir) = with_a_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(
        image_calls(&f),
        [FakeCall::AttachmentImage {
            account: "work".into(),
            message_id: "m1".into(),
            content_id: "logo@x".into(),
        }]
    );
    // 160 by 64 CSS pixels in the half-block picker's 10 by 20 cells: 20 columns, 4 rows.
    assert_eq!(picture_rows(&f), 4);
    assert_red_picture(&mut f).await;

    // Closing and opening the card again asks for nothing new.
    press(&mut f, KeyCode::Tab).await;
    press(&mut f, KeyCode::Tab).await;
    assert_eq!(image_calls(&f).len(), 1);
}

#[tokio::test]
async fn colon_images_hides_and_shows_the_pictures_and_saves_the_choice() {
    let (mut f, _dir) = with_a_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(picture_rows(&f), 4);

    run_images(&mut f).await;
    assert!(f.screen.status_line().contains("images: off"));
    assert_eq!(picture_rows(&f), 0);
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(text.contains("images = false"), "{text}");

    run_images(&mut f).await;
    assert_eq!(picture_rows(&f), 4, "drawn again from what was read");
    assert_eq!(image_calls(&f).len(), 1);
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(!text.contains("images"), "{text}");
}

#[tokio::test]
async fn a_mail_with_many_pictures_has_only_the_readers_cap_asked_for() {
    let (mut f, _dir) = with_a_picture().await;
    let many = MAX_PICTURES_PER_READER + 8;
    let html: String = (0..many)
        .map(|i| format!(r#"<p>{i}</p><img src="cid:p{i}@x" width="160" height="64">"#))
        .collect();
    Store::open(&f.paths.db_file())
        .unwrap()
        .conn()
        .execute(
            "UPDATE messages SET body_html = ?1 WHERE remote_id = 'm1'",
            [html],
        )
        .unwrap();
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    // Each answer lets the next one be asked for, until the cap.
    assert_eq!(image_calls(&f).len(), MAX_PICTURES_PER_READER);
}

const SALE: &str = "https://cdn.example.com/sale.png";
const PRIVATE_BANNER: &str = "https://other.example.test/banner.png";

/// m1 shows a remote 160 by 64 picture, whose bytes the fake daemon has, Tom's domain vouched
/// for by the receiving server.
async fn with_a_remote_picture() -> (Fixture, tempfile::TempDir) {
    with_a_remote_picture_vouched(r#"["example.com"]"#).await
}

/// As `with_a_remote_picture`, the vouched domains column set to `vouched` (JSON, or NULL).
async fn with_a_remote_picture_vouched(vouched: &str) -> (Fixture, tempfile::TempDir) {
    let (f, dir) = with_a_picture().await;
    let html = format!(
        r#"<p>Hi Dana,</p><img src="{SALE}" alt="Sale" width="160" height="64"><p>Tom</p>"#
    );
    Store::open(&f.paths.db_file())
        .unwrap()
        .conn()
        .execute(
            "UPDATE messages SET body_html = ?1, vouched_domains = ?2 WHERE remote_id = 'm1'",
            [Some(html), (vouched != "NULL").then(|| vouched.to_string())],
        )
        .unwrap();
    let answer = f.fake.image_answers.lock().unwrap()["logo@x"].clone();
    f.fake
        .image_answers
        .lock()
        .unwrap()
        .insert(SALE.into(), answer);
    (f, dir)
}

fn remote_calls(f: &Fixture) -> Vec<FakeCall> {
    f.fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, FakeCall::RemoteImage(_)))
        .cloned()
        .collect()
}

fn time_out_sale(f: &Fixture) -> AttachmentImageResponse {
    let timeout = OpError::new(ErrorCode::Network, ErrorClass::Transient, "timed out");
    f.fake
        .image_answers
        .lock()
        .unwrap()
        .insert(SALE.into(), Err(timeout))
        .unwrap()
        .unwrap()
}

fn has_hint(f: &Fixture) -> bool {
    f.screen.reader().unwrap().lines(80).iter().any(|l| {
        l.text()
            == "Remote pictures are not shown; i loads them, I always for this sender or domain."
    })
}

#[tokio::test]
async fn a_remote_picture_waits_for_i_and_is_then_fetched_once_and_drawn() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(remote_calls(&f), [], "nothing fetched before the key");
    assert!(has_hint(&f));
    assert_eq!(picture_rows(&f), 0);

    press(&mut f, KeyCode::Char('i')).await;
    assert_eq!(remote_calls(&f), [FakeCall::RemoteImage(SALE.into())]);
    assert!(!has_hint(&f));
    assert_eq!(picture_rows(&f), 4);

    press(&mut f, KeyCode::Char('i')).await;
    assert_eq!(remote_calls(&f).len(), 1, "loaded once");
    assert_red_picture(&mut f).await;
}

#[tokio::test]
async fn pressing_i_again_retries_a_failed_remote_picture_and_draws_it() {
    let (mut f, _dir) = with_a_remote_picture().await;
    let image = time_out_sale(&f);
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    press(&mut f, KeyCode::Char('i')).await;
    assert_eq!(picture_rows(&f), 0);
    assert!(f.screen.status_line().contains("Press i to retry."));
    assert!(
        f.screen
            .reader()
            .unwrap()
            .lines(80)
            .iter()
            .any(|line| line.text() == "[image unavailable: Sale]")
    );

    f.fake
        .image_answers
        .lock()
        .unwrap()
        .insert(SALE.into(), Ok(image));
    press(&mut f, KeyCode::Char('i')).await;
    assert_eq!(remote_calls(&f).len(), 2);
    assert_red_picture(&mut f).await;
}

#[tokio::test]
async fn pressing_i_again_does_not_download_a_picture_that_could_not_be_decoded() {
    let (mut f, dir) = with_a_remote_picture().await;
    let not_a_picture = dir.path().join("sale.png");
    std::fs::write(&not_a_picture, b"<html>not a picture</html>").unwrap();
    f.fake.image_answers.lock().unwrap().insert(
        SALE.into(),
        Ok(AttachmentImageResponse {
            path: not_a_picture.display().to_string(),
            mime_type: "image/png".into(),
        }),
    );
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    press(&mut f, KeyCode::Char('i')).await;
    let unavailable = |f: &Fixture| {
        let lines = f.screen.reader().unwrap().lines(80);
        lines
            .iter()
            .any(|line| line.text() == "[image unavailable: Sale]")
    };
    assert!(unavailable(&f));
    assert_eq!(remote_calls(&f).len(), 1);

    press(&mut f, KeyCode::Char('i')).await;
    assert_eq!(remote_calls(&f).len(), 1, "its bytes had arrived");
    assert!(unavailable(&f));
}

#[tokio::test]
async fn shift_i_reported_as_a_base_letter_requires_the_trust_chooser() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    let shifted =
        crossterm::event::KeyEvent::new(KeyCode::Char('i'), crossterm::event::KeyModifiers::SHIFT);
    let effects = f.screen.update(Msg::Key(shifted));
    settle(&mut f.screen, effects).await;
    assert!(chooser_rows(&f)[0].starts_with("tom@example.com"));
    assert!(remote_calls(&f).is_empty());
    press(&mut f, KeyCode::Esc).await;
    assert!(remote_calls(&f).is_empty());
}

#[tokio::test]
async fn a_late_failure_from_a_closed_reader_cannot_replace_the_reopens_request() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    let old_request = f.screen.update(Msg::Key(key(KeyCode::Char('i'))));
    press(&mut f, KeyCode::Char('q')).await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    let current_request = f.screen.update(Msg::Key(key(KeyCode::Char('i'))));
    let image = f.fake.image_answers.lock().unwrap().remove(SALE).unwrap();
    settle(&mut f.screen, old_request).await;
    assert!(
        !f.screen
            .reader()
            .unwrap()
            .lines(80)
            .iter()
            .any(|line| line.text().contains("image unavailable"))
    );
    f.fake
        .image_answers
        .lock()
        .unwrap()
        .insert(SALE.into(), image);
    settle(&mut f.screen, current_request).await;
    assert_red_picture(&mut f).await;
}

#[tokio::test]
async fn colon_remote_images_loads_them_always_and_saves_the_choice() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Char(':')).await;
    keys(&mut f, "remote-images").await;
    press(&mut f, KeyCode::Enter).await;
    assert!(f.screen.status_line().contains("remote images: on"));
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(text.contains("remote_images = true"), "{text}");

    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(remote_calls(&f).len(), 1, "fetched without the key");
    assert!(!has_hint(&f));

    press(&mut f, KeyCode::Char(':')).await;
    keys(&mut f, "remote-images").await;
    press(&mut f, KeyCode::Enter).await;
    assert!(f.screen.status_line().contains("remote images: off"));
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(!text.contains("remote_images"), "{text}");
}

#[tokio::test]
async fn capital_i_trusts_the_sender_for_good_and_again_stops_trusting_them() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(remote_calls(&f), []);

    press(&mut f, KeyCode::Char('I')).await;
    assert_eq!(
        chooser_rows(&f),
        [
            "tom@example.com  (this sender)",
            "@example.com  (everyone at this domain)"
        ]
    );
    assert_eq!(remote_calls(&f), [], "nothing loads until a row is chosen");
    press(&mut f, KeyCode::Enter).await;
    assert!(
        f.screen
            .status_line()
            .contains("remote pictures from tom@example.com: always"),
        "{}",
        f.screen.status_line()
    );
    assert_eq!(remote_calls(&f).len(), 1, "loaded at once");
    assert!(!has_hint(&f));
    assert_red_picture(&mut f).await;
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(
        text.contains(r#"remote_images_from = ["tom@example.com"]"#),
        "{text}"
    );

    // Opened again, Tom's pictures load without a key.
    press(&mut f, KeyCode::Char('q')).await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(remote_calls(&f).len(), 2);

    press(&mut f, KeyCode::Char('I')).await;
    assert!(
        f.screen
            .status_line()
            .contains("tom@example.com: ask first")
    );
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(!text.contains("remote_images_from"), "{text}");
}

#[tokio::test]
async fn capital_i_keeps_a_sender_added_to_the_file_while_rail_was_open() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    let config = f.paths.config_file();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    let by_hand = |list: &str| {
        let text = format!("[general]\nremote_images_from = [{list}] # by hand\n");
        std::fs::write(&config, text).unwrap();
    };
    by_hand(r#""ann@example.com""#);

    press(&mut f, KeyCode::Char('I')).await;
    press(&mut f, KeyCode::Enter).await;
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(
        text.contains(r#"remote_images_from = ["ann@example.com", "tom@example.com"] # by hand"#),
        "{text}"
    );

    by_hand(r#""ann@example.com", "Tom@Example.com", "bob@example.com""#);
    press(&mut f, KeyCode::Char('I')).await;
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(
        text.contains(r#"remote_images_from = ["ann@example.com", "bob@example.com"] # by hand"#),
        "{text}"
    );
}

/// Mail whose From line the receiving server did not vouch for could be forged: `I` trusts the
/// sender and loads this message's pictures, as asked, but the next time it waits with the hint.
#[tokio::test]
async fn capital_i_on_unvouched_mail_loads_it_now_but_not_by_itself_again() {
    let (mut f, _dir) = with_a_remote_picture_vouched("NULL").await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    press(&mut f, KeyCode::Char('I')).await;
    press(&mut f, KeyCode::Enter).await;
    assert!(
        f.screen
            .status_line()
            .contains("remote pictures from tom@example.com: always")
    );
    assert_eq!(remote_calls(&f).len(), 1, "loaded as asked");

    press(&mut f, KeyCode::Char('q')).await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(remote_calls(&f).len(), 1, "not again without the key");
    assert!(has_hint(&f));
}

/// The rows of the open `I` chooser.
fn chooser_rows(f: &Fixture) -> Vec<String> {
    let Some(Modal::Picker(picker)) = f.screen.open_modal() else {
        panic!("no chooser open");
    };
    picker.items().iter().map(|i| i.name.clone()).collect()
}

fn add_other_senders_picture(f: &Fixture) {
    write_bodies(&f.paths, &["m3".into()]);
    Store::open(&f.paths.db_file())
        .unwrap()
        .conn()
        .execute(
            "UPDATE messages SET body_html=?1 WHERE remote_id='m3'",
            [format!(
                r#"<img src="{PRIVATE_BANNER}" width="160" height="64" alt="Private banner">"#
            )],
        )
        .unwrap();
}

#[tokio::test]
async fn trusting_one_sender_keeps_another_open_messages_picture_held() {
    let (mut f, _dir) = with_a_remote_picture().await;
    add_other_senders_picture(&f);
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    press(&mut f, KeyCode::Char('I')).await;
    press(&mut f, KeyCode::Enter).await;
    assert_eq!(remote_calls(&f), [FakeCall::RemoteImage(SALE.into())]);
    assert!(has_hint(&f), "the other sender still needs permission");
    assert_red_picture(&mut f).await;
    press(&mut f, KeyCode::Char('i')).await;
    assert_eq!(
        remote_calls(&f),
        [
            FakeCall::RemoteImage(SALE.into()),
            FakeCall::RemoteImage(PRIVATE_BANNER.into())
        ]
    );
}

#[tokio::test]
async fn a_trusted_senders_timeout_does_not_offer_to_load_the_whole_thread() {
    let (mut f, _dir) = with_a_remote_picture().await;
    add_other_senders_picture(&f);
    time_out_sale(&f);
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    press(&mut f, KeyCode::Char('I')).await;
    press(&mut f, KeyCode::Enter).await;

    let status = f.screen.status_line();
    assert!(status.contains("Could not download a picture."), "{status}");
    assert!(!status.contains("retry"), "{status}");
    assert!(has_hint(&f), "the other sender still needs permission");
    assert_eq!(remote_calls(&f), [FakeCall::RemoteImage(SALE.into())]);
}

#[tokio::test]
async fn capital_i_can_trust_the_whole_domain_and_again_stops_trusting_it() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;

    press(&mut f, KeyCode::Char('I')).await;
    press(&mut f, KeyCode::Down).await;
    press(&mut f, KeyCode::Enter).await;
    assert!(
        f.screen
            .status_line()
            .contains("remote pictures from @example.com: always"),
        "{}",
        f.screen.status_line()
    );
    assert_eq!(remote_calls(&f).len(), 1, "loaded at once");
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(
        text.contains(r#"remote_images_from = ["@example.com"]"#),
        "{text}"
    );

    press(&mut f, KeyCode::Char('q')).await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    assert_eq!(
        remote_calls(&f).len(),
        2,
        "the domain's mail loads by itself"
    );

    // Trusted by domain, `I` stops trusting the domain rather than asking again.
    press(&mut f, KeyCode::Char('I')).await;
    assert!(f.screen.open_modal().is_none());
    assert!(
        f.screen.status_line().contains("@example.com: ask first"),
        "{}",
        f.screen.status_line()
    );
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap();
    assert!(!text.contains("remote_images_from"), "{text}");
}

/// A domain is offered only for mail the receiving server vouched for. Otherwise its row only
/// says why: choosing it trusts nothing and loads nothing.
#[tokio::test]
async fn capital_i_on_unvouched_mail_will_not_trust_its_domain() {
    let (mut f, _dir) = with_a_remote_picture_vouched("NULL").await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;

    press(&mut f, KeyCode::Char('I')).await;
    assert_eq!(
        chooser_rows(&f)[1],
        "@example.com  (not verified for this mail)"
    );
    press(&mut f, KeyCode::Down).await;
    press(&mut f, KeyCode::Enter).await;
    assert!(
        f.screen.status_line().contains("Not trusting @example.com"),
        "{}",
        f.screen.status_line()
    );
    assert_eq!(remote_calls(&f), [], "nothing loaded");
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap_or_default();
    assert!(!text.contains("remote_images_from"), "{text}");
}

#[tokio::test]
async fn esc_closes_the_capital_i_chooser_without_trusting_anyone() {
    let (mut f, _dir) = with_a_remote_picture().await;
    press(&mut f, KeyCode::Enter).await;
    open_toms_card(&mut f).await;
    press(&mut f, KeyCode::Char('I')).await;
    press(&mut f, KeyCode::Esc).await;
    assert!(f.screen.open_modal().is_none());
    assert_eq!(remote_calls(&f), []);
    let text = std::fs::read_to_string(f.paths.config_file()).unwrap_or_default();
    assert!(!text.contains("remote_images_from"), "{text}");
}
