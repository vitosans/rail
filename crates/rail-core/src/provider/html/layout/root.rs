//! The `html` and `body` elements, which a browser opens once. A later start tag of either
//! opens nothing and gives the element each attribute it lacks, so one that adds a `hidden`
//! attribute, or a style that hides where the element had none, hides all of the mail, what
//! came before that tag too.

use super::super::{lookup_attribute, paint};

/// What the start tags of `html`, or of `body`, gave the element so far, as far as it hides.
#[derive(Default)]
pub(super) struct Root {
    /// Whether a start tag of it was read.
    opened: bool,
    /// Whether one had a `hidden` attribute.
    hidden: bool,
    /// Whether the first with a `style` attribute declared a style that hides; with a `hidden`
    /// attribute as well, the element hides either way.
    style: Option<bool>,
}

impl Root {
    /// Give the element the attributes `attrs` of a start tag that it lacks; whether this is
    /// its first start tag.
    pub(super) fn add(&mut self, attrs: &[u8]) -> bool {
        self.hidden |= lookup_attribute(attrs, b"hidden", true).is_some();
        if self.style.is_none() && lookup_attribute(attrs, b"style", true).is_some() {
            self.style = Some(paint::properties(attrs).2);
        }
        !std::mem::replace(&mut self.opened, true)
    }

    /// Whether the element hides, and with it all of the mail.
    pub(super) fn hides(&self) -> bool {
        self.hidden || self.style == Some(true)
    }
}
