//! Frame layout records the visible picture sizes. Encoding runs on the blocking pool.
//! A completion belongs to one request even when the reader closes or changes its picker.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use ratatui::layout::{Rect, Size};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;
use ratatui_image::{FilterType, Resize};
use tokio::sync::{Semaphore, SemaphorePermit};

use super::Reader;
use super::pictures::{DecodedPicture, Failure, MAX_PICTURES_IN_FLIGHT, Picture, Source};
use crate::tui::classic_kitty::{Bitmap, Placement as ClassicPlacement, in_zellij_kitty};

// Old blocking work can finish after its reader closes. All reader sessions share these slots.
static ENCODERS: Semaphore = Semaphore::const_new(MAX_PICTURES_IN_FLIGHT);

#[derive(Clone, Eq, Hash, PartialEq)]
struct Placement {
    message: i64,
    source: Source,
    size: Size,
}

#[derive(Default)]
pub(super) struct Protocols {
    visible: RefCell<Vec<Placement>>,
    classic: RefCell<Vec<ClassicPlacement>>,
    pending: HashMap<Placement, Arc<()>>,
    ready: HashMap<Placement, PictureProtocol>,
}

pub(super) enum PictureProtocol {
    Sliced(SlicedProtocol),
    Classic(Arc<Bitmap>),
}

pub(crate) struct PictureEncoding {
    permit: SemaphorePermit<'static>,
    placement: Placement,
    token: Weak<()>,
    picker: Picker,
    decoded: Weak<DecodedPicture>,
    classic: bool,
}

pub(crate) struct EncodedPicture {
    placement: Placement,
    token: Weak<()>,
    protocol: Option<PictureProtocol>,
}

impl PictureEncoding {
    pub(crate) async fn encode(self) -> EncodedPicture {
        let size = self.placement.size;
        let owner = self.token.clone();
        let protocol = tokio::task::spawn_blocking(move || {
            let _permit = self.permit;
            let _owner = owner.upgrade()?;
            let decoded = self.decoded.upgrade()?;
            let mut picker = self.picker;
            if self.classic {
                let cell = picker.font_size();
                if let Some(bitmap) =
                    Bitmap::encode(&decoded.image, size, (cell.width, cell.height))
                {
                    return Some(PictureProtocol::Classic(bitmap));
                }
                picker.set_protocol_type(ProtocolType::Halfblocks);
            }
            let encode = |picker: &Picker| {
                SlicedProtocol::new_with_resize(
                    picker,
                    decoded.image.clone(),
                    size,
                    Resize::Scale(Some(FilterType::Triangle)),
                )
            };
            match encode(&picker) {
                Ok(protocol) => Some(protocol),
                Err(_) if picker.protocol_type() != ProtocolType::Halfblocks => {
                    encode(&Picker::halfblocks()).ok()
                }
                Err(_) => None,
            }
            .map(PictureProtocol::Sliced)
        })
        .await
        .ok()
        .flatten();
        EncodedPicture {
            placement: self.placement,
            token: self.token,
            protocol,
        }
    }
}

impl Reader {
    pub(super) fn begin_picture_frame(&self) {
        self.protocols.visible.borrow_mut().clear();
        self.protocols.classic.borrow_mut().clear();
    }

    pub(super) fn place_classic_picture(&self, bitmap: &Arc<Bitmap>, area: Rect, top: i16) {
        if let Some(placement) = ClassicPlacement::clipped(Arc::clone(bitmap), area, top) {
            self.protocols.classic.borrow_mut().push(placement);
        }
    }

    /// Consume bitmap placements from this reader draw for the terminal's graphics layer.
    pub(crate) fn classic_placements(&self) -> Vec<ClassicPlacement> {
        self.protocols.classic.take()
    }

    /// Look up a terminal encoding without copying pixels or doing any scaling.
    pub(super) fn protocol(
        &self,
        message: usize,
        picture: usize,
        cols: u16,
        rows: u16,
    ) -> Option<&PictureProtocol> {
        let id = self.detail.messages.get(message)?.id;
        let inline = self.rich_bodies.get(&id)?.pictures.get(picture)?;
        let placement = Placement {
            message: id,
            source: inline.source.clone(),
            size: Size::new(cols, rows),
        };
        let mut visible = self.protocols.visible.borrow_mut();
        if !visible.contains(&placement) {
            visible.push(placement.clone());
        }
        self.protocols.ready.get(&placement)
    }

    pub(crate) fn picture_encodings(&mut self) -> Vec<PictureEncoding> {
        self.picture_encodings_in(&ENCODERS)
    }

    pub(super) fn picture_encodings_in(
        &mut self,
        slots: &'static Semaphore,
    ) -> Vec<PictureEncoding> {
        self.picture_encodings_for(slots, in_zellij_kitty())
    }

    pub(super) fn picture_encodings_for(
        &mut self,
        slots: &'static Semaphore,
        zellij_kitty: bool,
    ) -> Vec<PictureEncoding> {
        let Some(picker) = self.picker.as_ref().filter(|_| self.rich) else {
            return Vec::new();
        };
        let cache = &mut self.protocols;
        let visible = cache.visible.get_mut();
        cache.ready.retain(|key, _| visible.contains(key));
        cache.pending.retain(|key, _| visible.contains(key));
        let mut work = Vec::new();
        for placement in visible.iter() {
            if cache.pending.len() >= MAX_PICTURES_IN_FLIGHT {
                break;
            }
            if cache.ready.contains_key(placement) || cache.pending.contains_key(placement) {
                continue;
            }
            let key = (placement.message, placement.source.clone());
            let Some(Picture::Ready(decoded)) = self.pictures.get(&key) else {
                continue;
            };
            // Reconsider the latest visible sizes on the next event instead of queueing
            // a waiter for a reader or terminal size that may no longer exist.
            let Ok(permit) = slots.try_acquire() else {
                break;
            };
            let token = Arc::new(());
            work.push(PictureEncoding {
                permit,
                placement: placement.clone(),
                token: Arc::downgrade(&token),
                picker: picker.clone(),
                classic: zellij_kitty && picker.protocol_type() == ProtocolType::Kitty,
                decoded: Arc::downgrade(decoded),
            });
            cache.pending.insert(placement.clone(), token);
        }
        work
    }

    pub(crate) fn picture_encoded(&mut self, answer: EncodedPicture) {
        let cache = &mut self.protocols;
        if cache
            .pending
            .get(&answer.placement)
            .is_some_and(|p| Weak::ptr_eq(&Arc::downgrade(p), &answer.token))
        {
            cache.pending.remove(&answer.placement);
            if cache.visible.get_mut().contains(&answer.placement) {
                if let Some(protocol) = answer.protocol {
                    cache.ready.insert(answer.placement, protocol);
                } else {
                    let key = (answer.placement.message, answer.placement.source.clone());
                    self.pictures
                        .insert(key, Picture::Failed(Failure::Unreadable));
                    self.changed();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::Theme;
    use crate::tui::theme::choice::ColorDepth;

    fn ready_reader(protocol: ProtocolType) -> Reader {
        let mut reader = super::super::pictures_tests::reader_with_pictures(1);
        reader.picker.as_mut().unwrap().set_protocol_type(protocol);
        reader.picture_read(
            4,
            Source::Inline("p0@x".into()),
            Ok(DecodedPicture {
                image: image::DynamicImage::new_rgba8(160, 64),
                natural: (160, 64),
            }),
        );
        reader
    }

    fn draw_reader(reader: &Reader, frame: &mut ratatui::Frame<'_>) {
        reader.render(
            frame,
            frame.area(),
            &Theme::default(),
            false,
            true,
            ColorDepth::TrueColor,
        );
    }

    #[tokio::test]
    async fn direct_kitty_and_zellij_halfblocks_keep_their_sliced_renderers() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        for (in_zellij, mode) in [
            (false, ProtocolType::Kitty),
            (true, ProtocolType::Halfblocks),
        ] {
            let mut reader = ready_reader(mode);
            assert!(reader.protocol(3, 0, 20, 4).is_none());
            let job = reader
                .picture_encodings_for(&SLOTS, in_zellij)
                .pop()
                .unwrap();
            assert!(matches!(
                job.encode().await.protocol,
                Some(PictureProtocol::Sliced(_))
            ));
        }
    }

    #[tokio::test]
    async fn zellij_kitty_draws_one_bitmap_per_visible_picture_and_drops_hidden_placements() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let mut reader = ready_reader(ProtocolType::Kitty);
        for (width, height) in [(90, 24), (150, 40), (12, 3)] {
            let row = reader
                .lines(width)
                .iter()
                .position(|line| {
                    matches!(line.kind, super::super::LineKind::Picture { row: 0, .. })
                })
                .unwrap();
            reader.cursor = row;
            reader.scroll = row;
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| draw_reader(&reader, frame)).unwrap();
            for job in reader.picture_encodings_for(&SLOTS, true) {
                reader.picture_encoded(job.encode().await);
            }
            terminal.draw(|frame| draw_reader(&reader, frame)).unwrap();
            let first = reader.classic_placements();
            assert_eq!(first.len(), 1, "{width}x{height}");
            assert!(reader.classic_placements().is_empty(), "one frame only");
            reader.cursor = row + 1;
            reader.scroll = reader.cursor;
            terminal.draw(|frame| draw_reader(&reader, frame)).unwrap();
            let clipped = reader.classic_placements();
            assert_eq!(clipped.len(), 1, "clipped picture stays visible");
            assert_ne!(clipped, first, "scrolling clips the top picture row");
            terminal.draw(|frame| draw_reader(&reader, frame)).unwrap();
            reader.scroll = reader.lines(width).len();
            reader.cursor = reader.scroll;
            terminal.draw(|frame| draw_reader(&reader, frame)).unwrap();
            assert!(
                reader.classic_placements().is_empty(),
                "scrolled past picture"
            );
        }
    }

    #[tokio::test]
    async fn repeated_source_at_two_sizes_reuses_both_encodings_until_offscreen() {
        use super::super::rich::from_html;
        use crate::tui::classic_kitty::Layer;

        static SLOTS: Semaphore = Semaphore::const_new(2);
        let mut reader = ready_reader(ProtocolType::Kitty);
        reader.rich_read(
            4,
            Some(from_html(
                r#"<img src="cid:p0@x" width="160"><img src="cid:p0@x" width="80">"#,
            )),
        );
        reader.scroll = 0;
        reader.cursor = 0;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 40)).unwrap();
        let mut draw = |reader: &Reader| {
            terminal.draw(|frame| draw_reader(reader, frame)).unwrap();
            reader.classic_placements()
        };
        draw(&reader);
        let jobs = reader.picture_encodings_for(&SLOTS, true);
        assert_eq!(jobs.len(), 2);
        for job in jobs {
            reader.picture_encoded(job.encode().await);
        }
        let first = draw(&reader);
        assert_eq!(first.len(), 2);
        let mut layer = Layer::default();
        layer.draw(&mut Vec::new(), &first).unwrap();
        let mut wire = Vec::new();
        layer.draw(&mut wire, &draw(&reader)).unwrap();
        assert!(wire.is_empty());
        assert!(reader.picture_encodings_for(&SLOTS, true).is_empty());
        reader.scroll = reader.lines(90).len();
        reader.cursor = reader.scroll;
        assert!(draw(&reader).is_empty());
        assert!(reader.picture_encodings_for(&SLOTS, true).is_empty());
        reader.scroll = 0;
        reader.cursor = 0;
        assert!(draw(&reader).is_empty());
        assert_eq!(reader.picture_encodings_for(&SLOTS, true).len(), 2);
    }

    #[tokio::test]
    async fn i_retries_a_failed_download_and_leaves_a_picture_whose_encoding_failed() {
        use super::super::rich::from_html;

        static SLOTS: Semaphore = Semaphore::const_new(1);
        let encoded = Source::Remote("https://cdn.example.com/a.png".into());
        let downloaded = Source::Remote("https://cdn.example.com/b.png".into());
        let mut reader = super::super::pictures_tests::reader_with_pictures(0).with_remote(
            true,
            Default::default(),
            String::new(),
        );
        reader.rich_read(
            4,
            Some(from_html(
                r#"<img src="https://cdn.example.com/a.png" width="160" height="64">
                   <img src="https://cdn.example.com/b.png" width="160" height="64">"#,
            )),
        );
        let picture = DecodedPicture {
            image: image::DynamicImage::new_rgba8(160, 64),
            natural: (160, 64),
        };
        reader.picture_read(4, encoded.clone(), Ok(picture));
        reader.picture_read(4, downloaded.clone(), Err(Failure::Download));
        assert!(reader.protocol(3, 0, 20, 4).is_none());
        let mut answer = reader.picture_encodings_in(&SLOTS).remove(0).encode().await;
        answer.protocol = None;
        reader.picture_encoded(answer);

        assert!(
            reader.load_remote(),
            "the failed download is asked for again"
        );
        let wanted: Vec<Source> = reader.pictures_wanted().into_iter().map(|w| w.2).collect();
        assert_eq!(wanted, [downloaded]);
        assert!(matches!(
            reader.pictures.get(&(4, encoded)),
            Some(Picture::Failed(Failure::Unreadable))
        ));
        reader.mark_pictures_asked(&reader.pictures_wanted());
        assert!(
            !reader.load_remote(),
            "nothing left that a download would mend"
        );
    }

    #[tokio::test]
    async fn classic_placements_respect_an_empty_or_one_column_pane() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let mut reader = ready_reader(ProtocolType::Kitty);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(8, 4)).unwrap();
        for (width, height) in [(0, 3), (1, 0), (1, 1), (1, 3)] {
            let area = Rect::new(2, 1, width, height);
            let row = reader
                .lines(width)
                .iter()
                .position(|line| {
                    matches!(line.kind, super::super::LineKind::Picture { row: 0, .. })
                })
                .unwrap();
            reader.cursor = row;
            reader.scroll = row;
            let draw = |frame: &mut ratatui::Frame, reader: &Reader| {
                reader.render(
                    frame,
                    area,
                    &Theme::default(),
                    false,
                    true,
                    ColorDepth::TrueColor,
                );
            };
            terminal.draw(|frame| draw(frame, &reader)).unwrap();
            for job in reader.picture_encodings_for(&SLOTS, true) {
                reader.picture_encoded(job.encode().await);
            }
            terminal.draw(|frame| draw(frame, &reader)).unwrap();
            assert_eq!(
                reader.classic_placements().len(),
                usize::from(width > 0 && height > 0)
            );
        }
    }

    #[tokio::test]
    async fn switching_to_plain_text_releases_encoded_pictures() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let mut reader = ready_reader(ProtocolType::Kitty);
        assert!(reader.protocol(3, 0, 20, 4).is_none());
        let job = reader.picture_encodings_for(&SLOTS, true).pop().unwrap();
        reader.picture_encoded(job.encode().await);
        let Some(PictureProtocol::Classic(bitmap)) = reader.protocol(3, 0, 20, 4) else {
            panic!("expected classic image");
        };
        let pixels = Arc::downgrade(bitmap);
        reader.set_rich(false);
        assert!(pixels.upgrade().is_none());
    }

    #[tokio::test]
    async fn busy_encoders_queue_no_waiters_across_resizes_or_reader_sessions() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let reader = || {
            let mut reader = super::super::pictures_tests::reader_with_pictures(1);
            reader.picture_read(
                4,
                Source::Inline("p0@x".into()),
                Ok(DecodedPicture {
                    image: image::DynamicImage::new_rgba8(32, 32),
                    natural: (32, 32),
                }),
            );
            reader
        };
        let mut first = reader();
        assert!(first.protocol(3, 0, 12, 3).is_none());
        let outstanding = first.picture_encodings_in(&SLOTS).pop().unwrap();
        let pixels = outstanding.decoded.clone();
        drop(first);
        assert!(pixels.upgrade().is_none());
        let mut next = reader();
        for width in 12..=100 {
            next.begin_picture_frame();
            assert!(next.protocol(3, 0, width, 3).is_none());
            assert!(next.picture_encodings_in(&SLOTS).is_empty());
            assert!(next.protocols.pending.is_empty());
        }
        assert!(outstanding.encode().await.protocol.is_none());
        let latest = next.picture_encodings_in(&SLOTS).pop().unwrap();
        assert_eq!(latest.placement.size, Size::new(100, 3));
        assert!(latest.encode().await.protocol.is_some());
    }
}
