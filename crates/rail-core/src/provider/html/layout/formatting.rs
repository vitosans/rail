//! The formatting elements (`a`, `b`, `font`, `i` and the rest of `FORMATTING`) as a browser
//! keeps them, in its list of active formatting elements: a formatting end tag misnested across
//! a block runs the adoption agency, which ends the element outside the block and leaves the
//! block open; an element a block closed implicitly opens again before the text after it; a
//! table cell, object or marquee puts a marker in the list, which keeps what came before out of
//! its reach; and no more than three identical elements are kept.
//!
//! A browser also moves what it has already read; Rail writes text once, so text keeps the
//! presentation it had when read, and only what follows takes the new structure.
//!
//! An element opened again carries only its visibility, not its paint: mail leaves footer and
//! preheader tags open, and carrying their colour on would paint the body the reader opened
//! the message for (`paint_left_open_in_a_formatting_element_ends_with_its_block`). Text a
//! browser hides stays hidden.
//!
//! Text or an element directly in a table, outside its cells, a browser moves before the table,
//! into the formatting elements it opens again there. Rail moves nothing out of a table, so it
//! opens nothing there either: what stands there hides when an element opened again would hide
//! it, up to the next part of the table (`Layout::fostered`).

use std::collections::HashSet;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};

use super::super::attribute_pairs;
use super::elements::{FORMATTING, is_special, is_table_part};
use super::foreign::{Namespace, Point};
use super::{Declared, Layout, Scope};

/// Identical formatting elements a section of the list keeps, as in browsers: a fourth drops
/// the earliest of the three.
const IDENTICAL: usize = 3;
/// Formatting elements a section of the list keeps: past it the earliest is dropped, as an
/// identical one would be, and the scan freezes if that one hides, so that text cannot show
/// that a browser would hide.
const MAX_SECTION: usize = 16;
/// The adoption agency's rounds, as in browsers: one end tag moves its element past this many
/// blocks at most.
const ROUNDS: usize = 8;
/// The formatting elements between the one ended and the block that the adoption agency copies
/// around the block, as in browsers: the nearest to the block.
const COPIED: usize = 3;
/// The scopes the scan may open again for formatting elements in one mail, reopened or moved
/// by the adoption agency. Past it the scan freezes (`Layout::frozen`), so a mail that makes it
/// reopen the same elements again and again costs time linear in its length.
const MAX_REOPENED: usize = 1 << 20;
/// The target a formatting end tag that finds no element of its name in the list closes as,
/// as in browsers any other end tag does: no special element left open lets it past.
const ANY_OTHER: &[u8] = b"";

/// An entry of a browser's list of active formatting elements.
pub(super) enum Entry {
    /// A table cell or caption, object, marquee or applet opened: the entries before it are
    /// out of reach until it closes.
    Marker,
    Element(Element),
}

#[derive(Clone, Copy)]
pub(super) struct Element {
    tag: &'static [u8],
    declared: Declared,
    /// Its name and attributes, as `ark` sums them.
    ark: u64,
    /// Its scope, while it is open.
    at: Option<usize>,
}

/// What the adoption agency leaves of the stack from the formatting element's scope up, and of
/// the last section of the list.
struct Plan {
    /// The scopes that stay open, in order, each as the scope it copies, and the element of
    /// `elements` it is in the list, if it is.
    nodes: Vec<(usize, Option<usize>)>,
    /// The last section's elements, and copies made of them. Each element's scope is kept only
    /// below the formatting element's: the others open again.
    elements: Vec<Element>,
    /// The last section, as `elements` indices in order.
    order: Vec<usize>,
}

/// Whether the adoption agency stops at `scope`: a special HTML element, or an integration
/// point in SVG or `MathML`.
fn is_block(scope: &Scope) -> bool {
    match scope.namespace {
        Namespace::Html => {
            is_special(scope.key.bytes()) || matches!(scope.key.bytes(), b"caption" | b"colgroup")
        }
        _ => scope.point != Point::None,
    }
}

/// Whether text in `scope` is, in browsers, table text: directly in a table, its row group or
/// its row, which they move before the table after opening again what a block closed.
fn in_table_text(scope: &Scope) -> bool {
    scope.namespace == Namespace::Html
        && matches!(
            scope.key.bytes(),
            b"table" | b"tbody" | b"thead" | b"tfoot" | b"tr"
        )
}

/// What Noah's Ark compares of a formatting element named `tag` with attributes `attrs`, as in
/// browsers: its name, and each attribute's lower-cased name and value as written, in any
/// order, a repeated name counting once. Hashed under `keys`, secret to the scan, so that no
/// mail can choose attributes that differ but compare equal.
fn ark(keys: &RandomState, tag: &[u8], attrs: &[u8]) -> u64 {
    let mut names = HashSet::new();
    let (mut sum, mut count) = (0_u64, 0_u64);
    for (name, value) in attribute_pairs(attrs) {
        let mut hasher = keys.build_hasher();
        for &b in name {
            hasher.write_u8(b.to_ascii_lowercase());
        }
        hasher.write_usize(name.len());
        if names.insert(hasher.finish()) {
            value.hash(&mut hasher);
            sum = sum.wrapping_add(hasher.finish());
            count += 1;
        }
    }
    keys.hash_one((tag, sum, count))
}

impl Layout {
    /// Where the last section of the list starts, past its last marker.
    fn section(&self) -> usize {
        self.entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::Marker))
            .map_or(0, |marker| marker + 1)
    }

    /// The last formatting element named `tag` in the last section of the list.
    fn formatting_entry(&self, tag: &[u8]) -> Option<usize> {
        for (index, entry) in self.entries.iter().enumerate().rev() {
            match entry {
                Entry::Marker => return None,
                Entry::Element(element) if element.tag == tag => return Some(index),
                Entry::Element(_) => {}
            }
        }
        None
    }

    /// Spend `work` of the reopening budget; whether it was left.
    fn spend(&mut self, work: usize) -> bool {
        let reopened = self.reopened.saturating_add(work);
        let left = reopened <= MAX_REOPENED;
        if left {
            self.reopened = reopened;
        }
        left
    }

    /// Freeze the scan (`Layout::frozen`): what follows hides for good if `hides`, if it already
    /// did, or if the list holds a hidden formatting element, which a browser could open again,
    /// or keep open, past end tags the frozen scan no longer reads.
    pub(super) fn freeze(&mut self, hides: bool) {
        let listed = self
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::Element(element) if element.declared.2));
        self.frozen = Some(hides || listed || self.frozen == Some(true));
    }

    /// The list entry at `index` holds the innermost scope.
    fn link(&mut self, index: usize) {
        let top = self.scopes.len() - 1;
        if let Some(Entry::Element(element)) = self.entries.get_mut(index) {
            element.at = Some(top);
            self.scopes[top].formatting = true;
        }
    }

    /// Take the list entry at `index` out of the list.
    fn drop_entry(&mut self, index: usize) {
        if let Entry::Element(Element { at: Some(at), .. }) = self.entries.remove(index)
            && let Some(scope) = self.scopes.get_mut(at)
        {
            scope.formatting = false;
        }
    }

    /// As in browsers, an element named `tag`, HTML when `is_html`, puts a marker in the list
    /// if it is a table cell or caption `in_table`, an object, a marquee or an applet; whether
    /// it did.
    pub(super) fn mark(&mut self, tag: &[u8], is_html: bool, in_table: bool) -> bool {
        let marker = is_html
            && (matches!(tag, b"applet" | b"marquee" | b"object")
                || (matches!(tag, b"td" | b"th" | b"caption") && in_table));
        if marker {
            self.entries.push(Entry::Marker);
        }
        marker
    }

    /// The formatting element at `at` closed: it stays in the list, closed.
    pub(super) fn formatting_closed(&mut self, at: usize) {
        for entry in self.entries.iter_mut().rev() {
            match entry {
                Entry::Marker => return,
                Entry::Element(element) if element.at == Some(at) => {
                    element.at = None;
                    return;
                }
                Entry::Element(_) => {}
            }
        }
    }

    /// A scope that put a marker in the list closed: as in browsers, the list loses every entry
    /// after the marker, and the marker.
    pub(super) fn clear_to_marker(&mut self) {
        while let Some(entry) = self.entries.pop() {
            if matches!(entry, Entry::Marker) {
                return;
            }
        }
    }

    /// The scope at `at` left the stack from under others (`Layout::remove`): the scopes the
    /// last section holds above it move down by one. No marker stands above a form or link that
    /// leaves the stack, so no other section holds one.
    pub(super) fn entries_moved_down(&mut self, at: usize) {
        let section = self.section();
        for entry in &mut self.entries[section..] {
            if let Entry::Element(element) = entry {
                element.at = element
                    .at
                    .filter(|&open| open != at)
                    .map(|open| if open > at { open - 1 } else { open });
            }
        }
    }

    /// Keep the formatting element named `tag`, with attributes `attrs`, just opened as the
    /// innermost scope, in the last section of the list. As in browsers, it drops the earliest
    /// of three identical ones; past `MAX_SECTION` it drops the earliest of all.
    pub(super) fn add_formatting(&mut self, tag: &[u8], attrs: &[u8]) {
        let Some(&tag) = FORMATTING.iter().find(|&&name| name == tag) else {
            return;
        };
        let at = self.scopes.len() - 1;
        let element = Element {
            tag,
            declared: self.scopes[at].declared,
            ark: ark(&self.ark_keys, tag, attrs),
            at: Some(at),
        };
        let section = self.section();
        let held = |entry: &Entry| match entry {
            Entry::Element(held) => Some((held.tag, held.ark)),
            Entry::Marker => None,
        };
        let mut identical = (section..self.entries.len())
            .filter(|&index| held(&self.entries[index]) == Some((tag, element.ark)));
        let earliest = identical.next();
        let count = usize::from(earliest.is_some()) + identical.count();
        if let Some(earliest) = earliest.filter(|_| count >= IDENTICAL) {
            self.drop_entry(earliest);
        } else if self.entries.len() - section >= MAX_SECTION {
            if let Entry::Element(earliest) = &self.entries[section]
                && earliest.declared.2
            {
                self.freeze(true);
            }
            self.drop_entry(section);
        }
        self.entries.push(Entry::Element(element));
        self.scopes[at].formatting = true;
    }

    /// Before text, where the text so far ends at `offset`: as in browsers, open again the
    /// formatting elements a block closed, unless the innermost element is SVG or `MathML` that
    /// reads no HTML (`reopen_formatting`).
    pub(in super::super) fn reconstruct(&mut self, offset: usize) {
        if !self.has_closed_formatting()
            || self
                .scopes
                .last()
                .is_some_and(|top| top.namespace != Namespace::Html && !top.point.holds_html())
        {
            return;
        }
        self.reopen_formatting();
        self.note_hidden(offset);
    }

    /// Whether the list ends with a closed formatting element, one to open again.
    pub(super) fn has_closed_formatting(&self) -> bool {
        matches!(
            self.entries.last(),
            Some(Entry::Element(Element { at: None, .. }))
        )
    }

    /// Where the list's closing run starts: the formatting elements closed since the last marker
    /// or element still open, the ones a browser opens again.
    fn closed_from(&self) -> usize {
        self.entries
            .iter()
            .rposition(|entry| !matches!(entry, Entry::Element(Element { at: None, .. })))
            .map_or(0, |open| open + 1)
    }

    /// Whether a formatting element a browser would open again now hides.
    fn reopening_hides(&self) -> bool {
        self.entries[self.closed_from()..]
            .iter()
            .any(|entry| matches!(entry, Entry::Element(element) if element.declared.2))
    }

    /// Whether what the innermost scope holds goes, in browsers, before the table it stands
    /// directly in, into a hidden formatting element opened again there: text directly in a
    /// table, its row group or its row, outside the cells, or in an element moved so
    /// (`Scope::fostered`).
    pub(super) fn fostered(&self) -> bool {
        self.scopes
            .last()
            .is_some_and(|top| top.fostered || (in_table_text(top) && self.reopening_hides()))
    }

    /// Whether an element named `tag`, HTML when `is_html`, opening now is moved so: unless it
    /// is a part of the table, which a browser keeps in it, closing what it moved before it.
    pub(super) fn fosters(&self, tag: &[u8], is_html: bool) -> bool {
        !(is_html && (is_table_part(tag) || matches!(tag, b"caption" | b"colgroup")))
            && self.fostered()
    }

    /// As in browsers, open again, in order, each formatting element of the last section closed
    /// since the last one still open, hidden if it hid, but unpainted (see the module doc).
    /// Rail moves nothing before a table, so directly in one, or in an element a browser moves
    /// before it, nothing opens: what stands there hides instead (`fostered`). Once frozen,
    /// nothing opens at all.
    pub(super) fn reopen_formatting(&mut self) {
        if !self.has_closed_formatting()
            || self.frozen.is_some()
            || self
                .scopes
                .last()
                .is_some_and(|top| top.fostered || in_table_text(top))
        {
            return;
        }
        let first = self.closed_from();
        if !self.spend(self.entries.len() - first) {
            self.freeze(false);
            return;
        }
        for index in first..self.entries.len() {
            let Entry::Element(element) = self.entries[index] else {
                continue;
            };
            let visibility = (None, None, element.declared.2);
            if !self.open_declared(element.tag, visibility, (Namespace::Html, Point::None)) {
                return;
            }
            self.link(index);
        }
    }

    /// As in browsers, a link start tag first ends a link the last section of the list holds,
    /// through the adoption agency, and takes it out of the list and the stack if that left it.
    pub(super) fn start_link(&mut self) {
        let Some(index) = self.formatting_entry(b"a") else {
            return;
        };
        if self.end_formatting(b"a") {
            return;
        }
        if let Entry::Element(Element { at, .. }) = self.entries[index] {
            self.drop_entry(index);
            if let Some(at) = at {
                self.remove(at);
            }
        }
    }

    /// As in browsers, a `nobr` start tag with one open in scope first ends it, through the
    /// adoption agency.
    pub(super) fn start_nobr(&mut self) {
        self.reopen_formatting();
        if self.find(&[b"nobr"], b"nobr", false).is_some() {
            self.end_formatting(b"nobr");
        }
    }

    /// A formatting end tag `tag`, through the adoption agency as browsers run it; whether it
    /// ended the formatting element the list holds, rather than leaving it alone.
    pub(super) fn end_formatting(&mut self, tag: &[u8]) -> bool {
        // An innermost element of the name the list does not hold closes as any element does.
        if let Some(top) = self.scopes.len().checked_sub(1)
            && self.scopes[top].namespace == Namespace::Html
            && self.scopes[top].key.bytes() == tag
            && !self.scopes[top].formatting
        {
            self.truncate(top);
            return false;
        }
        let Some(index) = self.formatting_entry(tag) else {
            self.pop_matching(&[tag], ANY_OTHER, false);
            return false;
        };
        let Entry::Element(Element { at, .. }) = self.entries[index] else {
            return false;
        };
        let Some(at) = at else {
            self.drop_entry(index);
            return true;
        };
        if self.blocked(at, tag, false) {
            return false;
        }
        if (at + 1..self.scopes.len()).any(|above| is_block(&self.scopes[above])) {
            self.adopt(at);
        } else {
            // No block above it: it closes, and what is open inside it with it.
            self.drop_entry(index);
            self.truncate(at);
        }
        true
    }

    /// Run the adoption agency for the formatting element at `at`, with a block above it, and
    /// open again what it leaves.
    fn adopt(&mut self, at: usize) {
        let plan = self.plan(at);
        if !self.spend(self.scopes.len() - at + plan.nodes.len()) {
            self.freeze(false);
            return;
        }
        self.rebuild(at, plan);
    }

    /// The adoption agency's rounds for the formatting element at `fe`.
    fn plan(&self, fe: usize) -> Plan {
        let section = self.section();
        let mut plan = Plan {
            nodes: Vec::new(),
            elements: Vec::new(),
            order: Vec::new(),
        };
        let mut in_list = vec![None; self.scopes.len() - fe];
        for entry in &self.entries[section..] {
            if let Entry::Element(element) = *entry {
                let id = plan.elements.len();
                let above = element.at.filter(|&open| open >= fe);
                if let Some(slot) = above.and_then(|open| in_list.get_mut(open - fe)) {
                    *slot = Some(id);
                }
                let at = element.at.filter(|_| above.is_none());
                plan.elements.push(Element { at, ..element });
                plan.order.push(id);
            }
        }
        let mut formatting = in_list[0];
        let mut next = fe + 1;
        for _ in 0..ROUNDS {
            let Some(id) = formatting else {
                return plan;
            };
            let Some(block) = (next..self.scopes.len()).find(|&at| is_block(&self.scopes[at]))
            else {
                // No block above it: it closes, and what is open inside it with it.
                plan.order.retain(|&kept| kept != id);
                return plan;
            };
            let bookmark = plan.copy_between(&mut in_list, (fe, next, block));
            plan.nodes.push((block, None));
            formatting = plan.move_after(id, bookmark);
            next = block + 1;
        }
        // The rounds ran out: the last copy stays open above the last block, and so does what
        // stood above that block.
        plan.nodes.push((fe, formatting));
        plan.nodes
            .extend((next..self.scopes.len()).map(|at| (at, in_list[at - fe])));
        plan
    }

    /// Close every scope from the formatting element's at `fe` up, and open again what `plan`
    /// keeps of them, the last section of the list following it.
    fn rebuild(&mut self, fe: usize, plan: Plan) {
        let recipes: Vec<_> = plan
            .nodes
            .iter()
            .map(|&(at, id)| {
                let scope = &self.scopes[at];
                let kind = (scope.namespace, scope.point);
                (
                    scope.key.clone(),
                    scope.declared,
                    kind,
                    scope.form_pointer,
                    id,
                )
            })
            .collect();
        self.truncate(fe);
        let section = self.section();
        self.entries.truncate(section);
        let mut index_of = vec![None; plan.elements.len()];
        for (offset, &id) in plan.order.iter().enumerate() {
            index_of[id] = Some(section + offset);
            self.entries.push(Entry::Element(plan.elements[id]));
        }
        for (key, declared, kind, form_pointer, id) in recipes {
            if !self.open_declared(key.bytes(), declared, kind) {
                return;
            }
            let top = self.scopes.len() - 1;
            self.scopes[top].form_pointer = form_pointer;
            if let Some(index) = id.and_then(|id| index_of[id]) {
                self.link(index);
            }
        }
    }
}

impl Plan {
    /// One round's inner loop, as in browsers: over the scopes `next..block` between the
    /// formatting element and the block, nearest the block first, `fe` being where the plan's
    /// scopes start. Formatting elements in the list are copied, the nearest `COPIED` at most,
    /// a further one leaving the list; any other element leaves the stack. Returns the element
    /// the copy nearest the block is, after which the formatting element's copy enters the list.
    fn copy_between(
        &mut self,
        in_list: &mut [Option<usize>],
        (fe, next, block): (usize, usize, usize),
    ) -> Option<usize> {
        let mut bookmark = None;
        let mut copied = Vec::new();
        for (counter, at) in (next..block).rev().enumerate() {
            let slot = &mut in_list[at - fe];
            if counter >= COPIED
                && let Some(dropped) = slot.take()
            {
                self.order.retain(|&kept| kept != dropped);
            }
            if let Some(id) = *slot {
                bookmark.get_or_insert(id);
                copied.push((at, Some(id)));
            }
        }
        self.nodes.extend(copied.into_iter().rev());
        bookmark
    }

    /// The formatting element `id` moves into the block just kept, as a copy, which takes its
    /// place in the list, or follows `bookmark` there; returns the copy.
    fn move_after(&mut self, id: usize, bookmark: Option<usize>) -> Option<usize> {
        let place = bookmark.unwrap_or(id);
        let position = self.order.iter().position(|&kept| kept == place)?;
        let position = position + usize::from(bookmark.is_some());
        let copy = self.elements.len();
        self.elements.push(self.elements[id]);
        self.order.insert(position, copy);
        self.order.retain(|&kept| kept != id);
        Some(copy)
    }
}
