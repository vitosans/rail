//! Frame layout records the visible picture sizes. Encoding runs on the blocking pool, and an
//! encoding is kept while its message is open and the pane keeps its width, within
//! `MAX_KEPT_ENCODINGS`, so scrolling a picture off screen and back encodes nothing.
//! A completion belongs to one request even when the reader closes or changes its picker.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use ratatui::layout::{Rect, Size};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;
use ratatui_image::{FilterType, Resize};
use tokio::sync::{Semaphore, SemaphorePermit};

use super::Reader;
use super::pictures::{
    DecodedPicture, Failure, MAX_PICTURES_IN_FLIGHT, MAX_PICTURES_PER_READER, Picture, Source,
};
use crate::tui::classic_kitty::{Bitmap, Placement as ClassicPlacement, in_zellij_kitty};

// Old blocking work can finish after its reader closes. All reader sessions share these slots.
static ENCODERS: Semaphore = Semaphore::const_new(MAX_PICTURES_IN_FLIGHT);

/// The most encodings one reader keeps, the ones on screen first: a picture scrolled off screen
/// and back is then drawn without being encoded again. Counted, not weighed, because a
/// `SlicedProtocol` does not say how many bytes it holds. One for each picture a reader asks
/// for (`MAX_PICTURES_PER_READER`), so a whole message's pictures at the pane's width fit;
/// none is larger than the pane's width by `MAX_PICTURE_ROWS`.
const MAX_KEPT_ENCODINGS: usize = MAX_PICTURES_PER_READER;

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
    ready: HashMap<Placement, Kept>,
    /// Counts the looks at what is on screen: an encoding's `seen` is the last it was in.
    look: u64,
    /// The pane's width at the last look. Pictures are sized to it, so at another width the
    /// encodings off screen fit nothing.
    width: u16,
}

/// An encoding, and the last look it was on screen in.
struct Kept {
    protocol: PictureProtocol,
    seen: u64,
}

impl Protocols {
    /// Keep the encodings on screen and, up to `MAX_KEPT_ENCODINGS` in all, those last on
    /// screen most recently: none of a message not in `open`, and none from off screen once
    /// the pane's `width` has changed. Work in flight for a size no longer on screen is let go.
    /// An encoding that lands between two looks is counted at the next one.
    fn prune(&mut self, open: &HashSet<i64>, width: u16) {
        let visible = self.visible.get_mut();
        self.look += 1;
        let look = self.look;
        let resized = std::mem::replace(&mut self.width, width) != width;
        for (placement, kept) in &mut self.ready {
            if visible.contains(placement) {
                kept.seen = look;
            }
        }
        self.ready.retain(|placement, kept| {
            kept.seen == look || (!resized && open.contains(&placement.message))
        });
        while self.ready.len() > MAX_KEPT_ENCODINGS {
            let oldest = self.ready.iter().filter(|(_, kept)| kept.seen != look);
            let Some(oldest) = oldest.min_by_key(|(_, kept)| kept.seen) else {
                break;
            };
            let oldest = oldest.0.clone();
            self.ready.remove(&oldest);
        }
        self.pending
            .retain(|placement, _| visible.contains(placement));
    }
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
        let kept = self.protocols.ready.get(&placement)?;
        Some(&kept.protocol)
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
        let open = self.detail.messages.iter().zip(&self.expanded);
        let open = open.filter(|(_, open)| **open).map(|(m, _)| m.id).collect();
        let cache = &mut self.protocols;
        cache.prune(&open, self.size.get().0);
        let mut work = Vec::new();
        for placement in cache.visible.get_mut().iter() {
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
                    let seen = cache.look;
                    cache
                        .ready
                        .insert(answer.placement, Kept { protocol, seen });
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
    async fn repeated_source_at_two_sizes_keeps_both_encodings_off_screen_and_back() {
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
        assert_eq!(draw(&reader), first, "drawn from the kept encodings");
        assert!(reader.picture_encodings_for(&SLOTS, true).is_empty());
    }

    /// One picture encoded at each of `widths`, a frame per width: all but the last are then
    /// off screen.
    async fn encoded_at(
        reader: &mut Reader,
        slots: &'static Semaphore,
        widths: impl Iterator<Item = u16>,
    ) {
        for width in widths {
            reader.begin_picture_frame();
            assert!(reader.protocol(3, 0, width, 3).is_none());
            let job = reader.picture_encodings_in(slots).remove(0);
            reader.picture_encoded(job.encode().await);
        }
    }

    fn kept(reader: &mut Reader, width: u16) -> bool {
        reader.begin_picture_frame();
        reader.protocol(3, 0, width, 3).is_some()
    }

    #[tokio::test]
    async fn off_screen_encodings_are_kept_up_to_the_bound_the_oldest_dropped_first() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let mut reader = ready_reader(ProtocolType::Halfblocks);
        let last = 10 + MAX_KEPT_ENCODINGS as u16 + 1;
        encoded_at(&mut reader, &SLOTS, 10..=last).await;
        // The screen looks again after every event, an encoding's arrival among them.
        assert!(reader.picture_encodings_in(&SLOTS).is_empty());
        assert_eq!(reader.protocols.ready.len(), MAX_KEPT_ENCODINGS);
        assert!(!kept(&mut reader, 10), "the one longest off screen went");
        assert!(kept(&mut reader, last - 1));
        assert!(kept(&mut reader, last));
    }

    #[tokio::test]
    async fn off_screen_encodings_go_when_their_message_closes_or_the_pane_changes_width() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let mut resized = ready_reader(ProtocolType::Halfblocks);
        encoded_at(&mut resized, &SLOTS, 10..=12).await;
        resized.size.set((40, 20));
        assert!(resized.picture_encodings_in(&SLOTS).is_empty());
        assert_eq!(resized.protocols.ready.len(), 1, "the one on screen stays");
        assert!(kept(&mut resized, 12));

        let mut closed = ready_reader(ProtocolType::Halfblocks);
        encoded_at(&mut closed, &SLOTS, 10..=12).await;
        closed.expanded[3] = false;
        closed.begin_picture_frame();
        assert!(closed.picture_encodings_in(&SLOTS).is_empty());
        assert!(closed.protocols.ready.is_empty());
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
