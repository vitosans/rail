//! The reader's rich mode as state: which HTML bodies to ask for, a body arriving under the
//! cursor, `:rich-html`, and whose link list a message's markers stand for.

use std::rc::Rc;

use rail_core::store::view::BodyState;

use super::{LineKind, Reader, ReaderLine, RichBody};

/// Where the cursor is against a message's body lines: line `at` of `of`. `at` reaches past
/// `of` on the message's lines under its body (the attachments line).
type Place = (usize, usize);

impl Reader {
    /// HTML bodies drawn rich (`on`) or plain from now on (`:rich-html`); the cursor goes to the
    /// start of the message it was in, since the lines change under it.
    pub fn set_rich(&mut self, on: bool) {
        if on == self.rich {
            return;
        }
        let message = self.message_near();
        self.rich = on;
        if !on {
            self.protocols = Default::default();
        }
        self.changed();
        self.land(message);
        self.scroll =
            crate::tui::screens::mail::visible_offset(self.scroll, self.cursor, self.page());
    }

    /// In rich mode, the open messages whose HTML part is stored and not asked for yet.
    pub fn rich_wanted(&self) -> Vec<i64> {
        if !self.rich {
            return Vec::new();
        }
        self.detail
            .messages
            .iter()
            .zip(&self.expanded)
            .filter(|(m, open)| **open && m.has_html && matches!(m.body, BodyState::Text { .. }))
            .map(|(m, _)| m.id)
            .filter(|id| !self.rich_asked.contains(id))
            .collect()
    }

    pub fn mark_rich_asked(&mut self, ids: &[i64]) {
        self.rich_asked.extend(ids.iter().copied());
    }

    /// The HTML of message `id` read for rich mode; `None` (no HTML part, or the read failed)
    /// leaves it plain. The rich text has lines of its own, so a cursor in that message's body
    /// goes to the nearest line by position: line `k` of the `n` plain lines to line
    /// `k * (m - 1) / (n - 1)`, rounded, of the `m` rich ones, so the first stays the first
    /// and the last the last. A body with no
    /// rich text (`unavailable`) leaves the plain lines, and the cursor, where they were.
    pub fn rich_read(&mut self, id: i64, body: Option<RichBody>) {
        let Some(mut body) = body else { return };
        let message = self.detail.messages.iter().position(|m| m.id == id);
        if let Some(BodyState::Text { text, .. }) = message.map(|m| &self.detail.messages[m].body) {
            body = body.noting_cut(text);
        }
        let anchor = self.anchor();
        let place = message
            .filter(|_| !body.unavailable)
            .and_then(|m| place(&self.current(), m, self.cursor));
        self.rich_bodies.insert(id, Rc::new(body));
        self.changed();
        let lines = self.current();
        match message.zip(place).and_then(|(m, p)| nearest(&lines, m, p)) {
            Some(at) => self.cursor = at.min(lines.len().saturating_sub(1)),
            None => self.restore(anchor),
        }
        self.scroll =
            crate::tui::screens::mail::visible_offset(self.scroll, self.cursor, self.page());
    }

    /// The addresses message `message`'s markers stand for as it is drawn now: the rich
    /// body's own list where one is drawn, the list stored at sync for a plain body.
    pub(super) fn links_of(&self, message: usize) -> Option<&[String]> {
        let stored = self.detail.messages.get(message)?;
        let rich = self
            .rich
            .then(|| self.rich_bodies.get(&stored.id))
            .flatten()
            .filter(|body| !body.unavailable);
        Some(rich.map_or(stored.links.as_slice(), |body| body.links.as_slice()))
    }
}

/// The lines of `message`'s body: from its first body line to past its last.
fn body_span(lines: &[ReaderLine], message: usize) -> Option<(usize, usize)> {
    let of_body = |line: &ReaderLine| match line.kind {
        LineKind::Body { message: m }
        | LineKind::Fold { message: m, .. }
        | LineKind::Quote { message: m, .. }
        | LineKind::Status { message: m }
        | LineKind::Picture { message: m, .. } => m == message,
        _ => false,
    };
    let first = lines.iter().position(of_body)?;
    let last = lines.iter().rposition(of_body)?;
    Some((first, last + 1))
}

/// The cursor's place in `message`'s body; `None` above the body or in another message.
fn place(lines: &[ReaderLine], message: usize, cursor: usize) -> Option<Place> {
    let (first, end) = body_span(lines, message)?;
    let line = lines.get(cursor)?;
    let inside = cursor >= first && line.kind.message() == Some(message);
    inside.then(|| (cursor - first, end - first))
}

/// The line `place` is nearest to in `message`'s body as it is drawn now.
fn nearest(lines: &[ReaderLine], message: usize, (at, of): Place) -> Option<usize> {
    let (first, end) = body_span(lines, message)?;
    let now = end - first;
    if at >= of {
        return Some(end + (at - of));
    }
    // One line on either side has nowhere to go but the first.
    if of == 1 || now == 1 {
        return Some(first);
    }
    // `at * (now - 1) / (of - 1)`, rounded: the first line to the first, the last to the last.
    let (steps, spans) = (now - 1, of - 1);
    Some(first + (2 * at * steps + spans) / (2 * spans))
}
