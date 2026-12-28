use image::{Rgb, RgbImage};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect, widgets::Paragraph};
use ratatui_image::picker::ProtocolType;
use tokio::sync::Semaphore;

use super::super::lines::RowPicture;
use super::super::pictures::{DecodedPicture, Source};
use super::super::pictures_tests::reader_with_pictures;
use super::{LineKind, Reader, ReaderLine, Tone};
use crate::tui::classic_kitty::Layer;

const AREA: Rect = Rect::new(2, 1, 9, 2);

fn pictures(mode: ProtocolType) -> Reader {
    let mut reader = reader_with_pictures(2);
    let picker = reader.picker.as_mut().unwrap();
    picker.set_protocol_type(mode);
    let cell = picker.font_size();
    let (width, height) = (u32::from(cell.width) * 3, u32::from(cell.height) * 3);
    for n in 0..2 {
        let image = RgbImage::from_fn(width, height, |_, y| {
            let stripe = (y / u32::from(cell.height)) as u8 * 90;
            if n == 0 {
                Rgb([255, stripe, 0])
            } else {
                Rgb([0, stripe, 255])
            }
        });
        reader.picture_read(
            4,
            Source::Inline(format!("p{n}@x")),
            Some(DecodedPicture {
                image: image.into(),
                natural: (width, height),
            }),
        );
    }
    // Message 4 is drawn rich: its markers stand for the rich body's own links.
    let body = reader.rich_bodies.get_mut(&4).unwrap();
    std::rc::Rc::make_mut(body)
        .links
        .push("https://example.org/".into());
    reader
}

fn rows() -> Vec<ReaderLine> {
    (0..3)
        .map(|row| {
            let mut line = ReaderLine::one(
                LineKind::Body { message: 3 },
                "    [1]   ".into(),
                Tone::Plain,
            );
            for (picture, x) in [(0, 1), (1, 7)] {
                line.images.push(RowPicture {
                    picture,
                    x,
                    row,
                    cols: 3,
                    rows: 3,
                });
            }
            line
        })
        .collect()
}

fn draw(reader: &Reader, lines: &[ReaderLine], area: Rect, scroll: usize) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(12, 4)).unwrap();
    terminal
        .draw(|frame| {
            frame.render_widget(
                Paragraph::new("............\n............\n............\n............"),
                frame.area(),
            );
            reader.draw_pictures(frame, area, lines, scroll);
            reader.link_cells(frame.buffer_mut(), area, &lines[scroll..]);
        })
        .unwrap()
        .buffer
        .clone()
}

async fn encoded(mode: ProtocolType, slots: &'static Semaphore) -> (Reader, Vec<ReaderLine>) {
    let mut reader = pictures(mode);
    let lines = rows();
    draw(&reader, &lines, AREA, 0);
    let jobs = reader.picture_encodings_for(slots, mode == ProtocolType::Kitty);
    assert_eq!(
        jobs.len(),
        2,
        "each picture on the same row must request an encoding"
    );
    for job in jobs {
        reader.picture_encoded(job.encode().await);
    }
    (reader, lines)
}

#[tokio::test]
async fn sliced_pictures_share_a_row_with_a_live_link_and_clip_at_the_pane_edge() {
    static SLOTS: Semaphore = Semaphore::const_new(2);
    let (reader, lines) = encoded(ProtocolType::Halfblocks, &SLOTS).await;
    let first = draw(&reader, &lines, AREA, 0);
    let scrolled = draw(&reader, &lines, AREA, 1);
    for x in [3, 4, 5, 9, 10] {
        assert_ne!(first[(x, 1)], first[(x, 2)], "picture stripes at x={x}");
        assert_eq!(
            scrolled[(x, 1)],
            first[(x, 2)],
            "scroll by one row at x={x}"
        );
    }
    assert_ne!(scrolled[(3, 1)], scrolled[(9, 1)], "distinct pictures");
    assert!(scrolled[(6, 1)].symbol().contains("https://example.org/"));
    for pos in [(2, 1), (11, 1), (3, 0), (9, 3)] {
        assert_eq!(
            scrolled[pos].symbol(),
            ".",
            "outside the pictures at {pos:?}"
        );
    }
    let narrow = draw(&reader, &lines, Rect { width: 2, ..AREA }, 1);
    assert_eq!(narrow[(3, 1)], scrolled[(3, 1)]);
    for x in 4..12 {
        assert_eq!(narrow[(x, 1)].symbol(), ".", "outside narrow pane at x={x}");
    }
}

#[tokio::test]
async fn classic_pictures_use_distinct_screen_columns_and_clip_the_source_pixels() {
    static SLOTS: Semaphore = Semaphore::const_new(2);
    let (reader, lines) = encoded(ProtocolType::Kitty, &SLOTS).await;
    draw(&reader, &lines, AREA, 1);
    let placements = reader.classic_placements();
    assert_eq!(placements.len(), 2);
    let mut bytes = Vec::new();
    Layer::default().draw(&mut bytes, &placements).unwrap();
    let commands = String::from_utf8(bytes).unwrap();
    let cell = reader.picker.as_ref().unwrap().font_size();
    for (column, cols) in [(4, 3), (10, 2)] {
        let (_, rest) = commands.split_once(&format!("\x1b[2;{column}H")).unwrap();
        let (placement, _) = rest.split_once("\x1b\\").unwrap();
        assert!(placement.starts_with("\x1b_Ga=p,"));
        assert!(
            placement.contains(&format!(
                "x=0,y={},w={},h={},c={cols},r=2,",
                cell.height,
                cols * cell.width,
                2 * cell.height
            )),
            "{placement}"
        );
    }
    draw(&reader, &lines, Rect { width: 2, ..AREA }, 1);
    assert_eq!(
        reader.classic_placements().len(),
        1,
        "the second column is offscreen"
    );
}
