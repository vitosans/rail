//! A `head` element's content, skipped as a browser reads it: up to its end tag, the first text
//! that is not white space, or the first start tag that cannot stand in it.

use super::{Scanner, find, is_space};

/// Hidden elements that can stand inside `head` and hold text that looks like tags.
const HIDDEN_IN_HEAD: &[&[u8]] = &[
    b"script",
    b"style",
    b"title",
    b"template",
    b"noscript",
    b"noframes",
];
/// Empty elements that can stand inside `head` without ending it.
const IN_HEAD: &[&[u8]] = &[b"meta", b"link", b"base"];

/// What one piece of markup inside `head` does.
enum HeadStep {
    /// `head` goes on from here.
    Inside(usize),
    /// `head` has ended; normal text resumes here.
    Leave(usize),
}

impl Scanner<'_> {
    /// Where normal text resumes after a `head` whose content starts at `at`. As in a
    /// browser, `head` ends at its end tag, at the first text that is not white space, and at
    /// any start tag that cannot stand in it (`body`, `p`, ...); the elements that can are
    /// skipped whole. Every step moves forward, so this stays linear.
    pub(super) fn skip_head(&self, mut at: usize) -> usize {
        while at < self.bytes.len() {
            let b = self.bytes[at];
            if is_space(b) {
                at += 1;
                continue;
            }
            if b != b'<' {
                return at;
            }
            match self.head_markup(at) {
                HeadStep::Inside(next) => at = next,
                HeadStep::Leave(resume) => return resume,
            }
        }
        at
    }

    /// One piece of markup at `open` inside `head`.
    fn head_markup(&self, open: usize) -> HeadStep {
        let rest = &self.bytes[open..];
        if rest.starts_with(b"<!--") {
            return HeadStep::Inside(
                find(self.bytes, open + 2, b"-->").map_or(self.bytes.len(), |e| e + 3),
            );
        }
        if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            return HeadStep::Inside(self.tag_end(open + 2, open));
        }
        if self.is_end_tag(open, b"head") {
            return HeadStep::Leave(self.tag_end(open + 2 + b"head".len(), open));
        }
        if rest.get(1) == Some(&b'/') {
            return HeadStep::Inside(self.tag_end(open + 2, open));
        }
        if !rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
            return HeadStep::Leave(open);
        }
        let (name, after_name) = self.name(open + 1, open);
        let end = self.tag_end(after_name, open);
        match name.get() {
            Some(inner) if HIDDEN_IN_HEAD.contains(&inner) => {
                HeadStep::Inside(self.skip_hidden(end, inner))
            }
            Some(other) if IN_HEAD.contains(&other) => HeadStep::Inside(end),
            _ => HeadStep::Leave(open),
        }
    }
}
