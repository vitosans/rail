//! A fetched HTML newsletter, opened and resized through the mail screen.

use crossterm::event::KeyCode;
use image::{Rgba, RgbaImage};
use rail_core::ops::AttachmentImageResponse;
use rail_core::provider::Body;
use rail_core::provider::html::html_styled;
use rail_core::store::Store;
use rail_core::sync::Batch;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::{BASE_MS, FakeCall, Fixture, cursor_to, draw, fetch_calls, fixture, keys, press};
use crate::tui::app::Msg;
use crate::tui::screen::Screen;
use crate::tui::test_util::settle;
use crate::tui::text::width;
use crate::tui::theme::Theme;

const NEWSLETTER: &str = include_str!("newsletter.html");

async fn open_newsletter() -> Fixture {
    let mut f = fixture(false).await;
    let paths = f.paths.clone();
    *f.fake.on_fetch.lock().unwrap() = Some(Box::new(move |ids| {
        let bodies = ids
            .iter()
            .map(|id| {
                let mut body = Body::default();
                if id == "m3" {
                    let styled = html_styled(NEWSLETTER);
                    body.text = styled.runs.into_iter().map(|run| run.text).collect();
                    body.html = Some(NEWSLETTER.into());
                    body.links = styled.links;
                    body.vouched_domains = vec!["example.com".into()];
                } else {
                    body.text = format!("body of {id}");
                }
                (id.clone(), body)
            })
            .collect();
        Store::open(&paths.db_file())
            .unwrap()
            .apply(
                &Batch {
                    bodies,
                    ..Batch::new(1)
                },
                BASE_MS / 1000,
            )
            .unwrap();
    }));
    press(&mut f, KeyCode::Enter).await;
    assert!(
        matches!(&fetch_calls(&f)[..], [FakeCall::Fetch { ids, .. }] if ids.iter().any(|id| id == "m3"))
    );
    f
}

fn frame(f: &Fixture, cols: u16, rows: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
    terminal
        .draw(|frame| f.screen.view(frame, &Theme::default()))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn locate(frame: &Buffer, text: &str) -> (u16, u16) {
    let area = frame.area;
    for y in area.rows().map(|row| row.y) {
        let row: Vec<_> = (0..area.width).map(|x| frame[(x, y)].symbol()).collect();
        if let Some(x) = row
            .windows(text.len())
            .position(|cells| cells.concat() == text)
        {
            return (u16::try_from(x).unwrap(), y);
        }
    }
    panic!("missing {text:?} in {frame:?}");
}

const PICTURES: [(&str, [u8; 3]); 3] = [
    ("crest", [170, 20, 40]),
    ("badge", [20, 170, 40]),
    ("map", [20, 40, 170]),
];

fn serve_pictures(f: &Fixture) {
    for (name, [red, green, blue]) in PICTURES {
        let path = f._tmp.path().join(format!("{name}.png"));
        RgbaImage::from_pixel(32, 16, Rgba([red, green, blue, 255]))
            .save(&path)
            .unwrap();
        f.fake.image_answers.lock().unwrap().insert(
            format!("https://pictures.example/{name}.png"),
            Ok(AttachmentImageResponse {
                path: path.display().to_string(),
                mime_type: "image/png".into(),
            }),
        );
    }
}

/// The picture encoder is dispatched on the tick following a frame. Wait for all three
/// bitmaps to arrive in the actual terminal buffer.
async fn picture_positions(f: &mut Fixture) -> (Buffer, [(u16, u16); 3]) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let view = frame(f, 90, 24);
            let positions = PICTURES.map(|(_, [r, g, b])| {
                let color = Color::Rgb(r, g, b);
                view.area
                    .positions()
                    .find(|pos| view[*pos].bg == color)
                    .map(|pos| (pos.x, pos.y))
            });
            if let [Some(crest), Some(badge), Some(map)] = positions {
                return (view, [crest, badge, map]);
            }
            let effects = f.screen.update(Msg::Tick);
            settle(&mut f.screen, effects).await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("all visible newsletter pictures draw after approval")
}

#[tokio::test]
async fn allowing_newsletter_images_places_two_bitmaps_and_the_map_beside_text() {
    let mut f = open_newsletter().await;
    serve_pictures(&f);
    press(&mut f, KeyCode::Char('i')).await;
    let (view, [crest, badge, map]) = picture_positions(&mut f).await;
    let title = locate(&view, "North loop");
    assert_eq!(crest.1, badge.1);
    assert!(badge.0 > crest.0 + 45, "the avatar stays at the right");
    assert_eq!(map.1, title.1);
    assert!(map.0 < title.0);
    press(&mut f, KeyCode::Char(':')).await;
    keys(&mut f, "images").await;
    press(&mut f, KeyCode::Enter).await;
    let off = frame(&f, 90, 24);
    locate(&off, "North loop");
    for (_, [r, g, b]) in PICTURES {
        assert!(
            off.content()
                .iter()
                .all(|cell| cell.bg != Color::Rgb(r, g, b))
        );
    }
}

#[tokio::test]
async fn held_newsletter_pictures_share_rows_with_their_neighbors_at_both_mail_sizes() {
    let f = open_newsletter().await;
    for (cols, rows) in [(90, 24), (150, 40)] {
        let view = frame(&f, cols, rows);
        let crest = locate(&view, "[image: Crest]");
        let badge = locate(&view, "[image: Badge]");
        assert_eq!(
            crest.1, badge.1,
            "both header pictures must share a row at {cols}x{rows}"
        );
        assert!(
            badge.0 > crest.0 + cols / 5,
            "the avatar stays at the right"
        );
        let map = locate(&view, "[image: Map]");
        let title = locate(&view, "North loop");
        assert_eq!(
            map.1, title.1,
            "map and description must share a row at {cols}x{rows}"
        );
        assert!(map.0 < title.0);
        let prose = locate(&view, "Follow");
        assert!(
            prose.1 > title.1 && prose.0 == title.0,
            "the description stays in its column"
        );
    }
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, FakeCall::RemoteImage(_)))
    );
}

#[tokio::test]
async fn newsletter_alert_and_link_paint_survives_the_mail_screen() {
    let mut f = open_newsletter().await;
    for (cols, rows) in [(90, 24), (150, 40)] {
        let view = frame(&f, cols, rows);
        let (x, y) = locate(&view, "Route alert");
        assert_eq!(view[(x, y)].bg, Color::Rgb(244, 230, 174));
        assert_eq!(
            view[(x + 12, y)].bg,
            Color::Rgb(244, 230, 174),
            "alert fills its cell beyond the text"
        );
        let pos = locate(&view, "View route[1]");
        let cell = &view[pos];
        assert_eq!(cell.bg, Color::Rgb(36, 79, 56));
        assert!(cell.modifier.contains(Modifier::UNDERLINED));
    }
    cursor_to(&mut f, "View route[1]").await;
    keys(&mut f, "gx").await;
    assert!(draw(&f, 90, 24).contains("https://guide.example/route"));
    assert!(f.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_narrow_newsletter_stacks_its_cells_and_keeps_its_words_in_order() {
    let f = open_newsletter().await;
    let lines = f.screen.reader().unwrap().lines(18);
    let texts: Vec<_> = lines.iter().map(|line| line.text()).collect();
    assert!(texts.iter().all(|line| width(line) <= 18));
    let map = texts
        .iter()
        .position(|line| line.contains("[image: Map]"))
        .unwrap();
    let title = texts
        .iter()
        .position(|line| line.contains("North loop"))
        .unwrap();
    let button = texts
        .iter()
        .position(|line| line.contains("View route[1]"))
        .unwrap();
    assert!(map < title && title < button);
    let words = texts[title + 1..button]
        .iter()
        .flat_map(|line| line.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        words,
        "Follow the marked path past the bridge to the orchard."
    );
    for (cols, rows) in [(18, 24), (4, 3), (1, 1), (0, 0)] {
        assert_eq!(frame(&f, cols, rows).area.width, cols);
    }
}
