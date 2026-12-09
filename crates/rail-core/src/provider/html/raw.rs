//! The elements whose content a browser reads as text up to their own end tag, as its tokenizer
//! does: a tag inside them opens and closes nothing. `xmp` keeps character references as
//! written, `textarea` decodes them, and `plaintext` runs to the end of the mail.

use super::{Scanner, is_space};

/// Elements whose content is text up to their own end tag; `plaintext` has none.
pub(super) const RAW_TEXT: &[&[u8]] = &[b"xmp", b"textarea", b"plaintext"];

impl Scanner<'_> {
    /// The content of raw text element `name`, whose start tag ends at `end`, written as text;
    /// returns where the markup resumes, just past its end tag.
    pub(super) fn raw_text(&mut self, name: &[u8], end: usize) -> usize {
        if name == b"plaintext" {
            // As in browsers, what `plaintext` holds is text read in the body, so the
            // formatting elements a block closed open again before it.
            self.reconstruct();
            self.literal(end, self.bytes.len(), false);
            return self.bytes.len();
        }
        let (content_end, after) = self.raw_end(end, name);
        self.literal(end, content_end, name == b"textarea");
        if content_end < self.bytes.len() {
            let (end_name, after_name) = self.name(content_end + 2, content_end);
            self.layout_tag(&end_name, true, after_name, after);
        }
        after
    }

    /// Where the content of raw text element `name`, starting at `at`, ends: at its end tag or
    /// at the end of the mail; and just past that end tag.
    pub(super) fn raw_end(&self, at: usize, name: &[u8]) -> (usize, usize) {
        let mut at = at;
        while let Some(offset) = self.bytes[at..].iter().position(|&b| b == b'<') {
            let open = at + offset;
            if self.is_end_tag(open, name) {
                return (open, self.tag_end(open + 2 + name.len(), open));
            }
            at = open + 1;
        }
        (self.bytes.len(), self.bytes.len())
    }

    /// `bytes[at..end]` as text whatever it holds, white space collapsed; with `decode`,
    /// character references are decoded. A reference cannot reach past `end`, which is a `<`.
    fn literal(&mut self, mut at: usize, end: usize, decode: bool) {
        while at < end {
            let b = self.bytes[at];
            at = if is_space(b) {
                self.space = true;
                at + 1
            } else if decode && b == b'&' {
                self.reference(at)
            } else {
                let stop = self.bytes[at..end]
                    .iter()
                    .position(|&b| is_space(b) || (decode && b == b'&'))
                    .map_or(end, |p| at + p);
                self.visible(at, stop);
                stop
            };
        }
    }
}
