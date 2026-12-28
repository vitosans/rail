//! The tree a browser builds of an HTML body, as far as the rich reader needs it: each node's
//! children in order, an element's name and the attributes Rail reads (paint and `hidden`, an
//! `a`'s address, an `img`), and the text. `html5ever` builds it; nothing else tokenizes the
//! rich text, so a piece of text is in one node, and that node is hidden or it is not.
//!
//! `parse` gives no tree, only the reason (`Fallback`), when the result could not be trusted:
//!
//! - a cap is passed. Bytes: `MAX_BYTES`, the stored body's own cap. Attributes, as the
//!   squares of the tags' counts summed over the body: `guard::crowded`, before the parse;
//!   and more than `guard::MAX_ATTRIBUTES` parsed on one formatting tag (`guard::thin`).
//!   Nodes, depth and work (`MAX_NODES`, `MAX_DEPTH`, `MAX_WORK`): the parser is fed `PIECE`
//!   bytes at a time and stopped after the piece that passed one, so what a hostile body can
//!   cost is the caps plus one piece, and plus the text the parser holds back in a table:
//!   that is replayed, token by token, inside the one call for the tag after it, which the
//!   sink cannot interrupt (linear in the body's size);
//! - the parser panics (caught here; only that it happened and the body's length are logged);
//! - the parser is known to differ from browsers at a tag (`guard::deviates`), or browsers
//!   differ among themselves on an element's `style` (`paint::read`).
//!
//! Nothing here recurses on depth.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use html5ever::tree_builder::{
    ElemName, ElementFlags, NodeOrText, QuirksMode, Tracer, TreeBuilder, TreeBuilderOpts, TreeSink,
};
use html5ever::{Attribute, LocalName, Namespace, QualName, TokenizerResult, ns};

use super::guard::{self, Risk};
use super::reference::encode_invisible;
use super::{Fallback, Image, image, paint};
use crate::provider::gmail::body::MAX_BODY_BYTES;
use crate::provider::links::MAX_LINK_BYTES;

pub(super) const DOCUMENT: u32 = 0;
/// A formatting start tag spends one unit of work for this many elements the builder holds:
/// walking them is cheap beside the comparing, and deep ordinary mail must not pay for it.
const TRACE_SHARE: usize = 8;
/// Stands for every comment and processing instruction: never attached, never read.
const SPARE: u32 = 1;
const NONE: u32 = u32::MAX;
/// A longer body is not parsed: no stored body is longer.
const MAX_BYTES: usize = MAX_BODY_BYTES;
/// The parser is asked after each piece this long whether a cap was passed.
const PIECE: usize = 256;
/// Deeper than mail goes (nested layout tables reach a few hundred). It bounds what one tag
/// can cost the parser, which searches its open elements for most of them.
const MAX_DEPTH: u16 = 512;
/// Nodes kept: 10 MiB of layout-table mail makes about 265 000.
const MAX_NODES: usize = 1 << 20;
/// Steps the parser and this module may take over a body's nodes: 10 MiB of layout-table
/// mail takes about 3.7 million.
const MAX_WORK: u64 = 1 << 25;

type Rgb = [u8; 3];

pub(super) enum Kind {
    /// The document, a `template`'s content, or `SPARE`.
    Root,
    Text(String),
    Element(Box<Element>),
}

pub(super) struct Element {
    pub(super) name: QualName,
    /// Its own background, text colour and hidden state, before inheritance.
    pub(super) paint: (Option<Rgb>, Option<Rgb>, bool),
    /// Its winning inline display, for an `inherit` on it or below it.
    pub(super) display: paint::Winning,
    /// An HTML `a`'s address, decoded and trimmed, format characters percent-encoded.
    pub(super) href: Option<String>,
    /// An HTML `img` with an address.
    pub(super) image: Option<Image>,
    integration_point: bool,
    risk: Risk,
    /// How many attributes its tag had.
    attributes: u16,
    /// Its `style` is one browsers do not read alike (`paint::read`): the body falls back.
    unread: bool,
}

pub(super) struct Node {
    parent: u32,
    pub(super) children: Vec<u32>,
    pub(super) kind: Kind,
    depth: u16,
    /// Still open where the body ends.
    pub(super) open: bool,
}

/// The finished tree: node `DOCUMENT` is the root, and only what hangs off it is the page.
pub(super) struct Tree(pub(super) Vec<Node>);

struct Sink {
    nodes: RefCell<Vec<Node>>,
    work: Cell<u64>,
    stopped: Cell<Option<Fallback>>,
    /// A risky element (`guard::Risk`) may be open: tags are checked until none is.
    watching: Cell<bool>,
    /// The body has ended: what the parser pops now was still open.
    ending: Cell<bool>,
}

impl Sink {
    fn spend(&self, steps: usize) {
        self.work.set(self.work.get() + steps as u64);
        if self.work.get() > MAX_WORK {
            self.stop(Fallback::Cap);
        }
    }

    /// The first reason to stop is the one reported.
    fn stop(&self, why: Fallback) {
        self.stopped.set(self.stopped.get().or(Some(why)));
    }

    fn node(&self, nodes: &mut Vec<Node>, kind: Kind) -> u32 {
        if nodes.len() >= MAX_NODES {
            self.stop(Fallback::Cap);
        }
        nodes.push(Node {
            parent: NONE,
            children: Vec::new(),
            kind,
            depth: 0,
            open: false,
        });
        nodes.len() as u32 - 1
    }

    /// Put `child` among `parent`'s children, before the one at `index` or last. Text beside
    /// text joins it.
    fn insert(&self, parent: u32, index: Option<usize>, child: NodeOrText<u32>) {
        let mut nodes = self.nodes.borrow_mut();
        let at = index.unwrap_or(nodes[parent as usize].children.len());
        let child = match child {
            NodeOrText::AppendNode(SPARE) => return,
            NodeOrText::AppendNode(node) => node,
            NodeOrText::AppendText(text) => {
                let before = at
                    .checked_sub(1)
                    .map(|i| nodes[parent as usize].children[i]);
                if let Some(before) = before
                    && let Kind::Text(known) = &mut nodes[before as usize].kind
                {
                    known.push_str(&text);
                    return;
                }
                self.node(&mut nodes, Kind::Text(text.to_string()))
            }
        };
        self.spend(2);
        nodes[parent as usize].children.insert(at, child);
        nodes[child as usize].parent = parent;
        self.deepen(&mut nodes, parent, vec![child]);
    }

    /// Give `moved`, now children of `parent`, and all below them their depth, and stop past
    /// `MAX_DEPTH`. A node the parser moves brings its subtree, and a template's content
    /// lies one below its template, so neither starts the count again.
    fn deepen(&self, nodes: &mut [Node], parent: u32, moved: Vec<u32>) {
        let mut todo: Vec<(u32, u32)> = moved.into_iter().map(|node| (parent, node)).collect();
        while let Some((parent, node)) = todo.pop() {
            let depth = nodes[parent as usize].depth.saturating_add(1);
            if depth > MAX_DEPTH {
                return self.stop(Fallback::Cap);
            }
            nodes[node as usize].depth = depth;
            self.spend(1);
            // A content root is the node made right after its template (`create_element`).
            let content = nodes.get(node as usize + 1);
            let content = content.is_some_and(|next| matches!(next.kind, Kind::Root));
            todo.extend(content.then_some((node, node + 1)));
            let below = nodes[node as usize].children.iter();
            todo.extend(below.map(|&below| (node, below)));
        }
    }

    /// `node`'s parent and its place among the children, searched from the end, where the
    /// parser's moves happen.
    fn place(&self, node: u32) -> Option<(u32, usize)> {
        let nodes = self.nodes.borrow();
        let parent = nodes.get(node as usize).map(|n| n.parent)?;
        let siblings = &nodes.get(parent as usize)?.children;
        let index = siblings.iter().rposition(|&c| c == node)?;
        self.spend(siblings.len() - index);
        Some((parent, index))
    }

    /// Charge what the builder is about to spend on a formatting start tag: it walks its
    /// formatting elements and, for each of `tag`'s name, copies and sorts both attribute
    /// lists to tell the two apart. What it holds is counted from above: an element both
    /// open and in the formatting list is met twice.
    fn weigh(&self, tag: &html5ever::tokenizer::Tag, builder: &TreeBuilder<u32, Sink>) {
        if tag.kind != TagKind::StartTag || !guard::FORMATTING.contains(&&*tag.name) {
            return;
        }
        let trace = Trace(RefCell::new(Vec::new()));
        builder.trace_handles(&trace);
        let handles = trace.0.into_inner();
        let nodes = self.nodes.borrow();
        let own = tag.attrs.len() + 1;
        let alike = handles
            .iter()
            .filter_map(|&handle| match &nodes[handle as usize].kind {
                Kind::Element(element) if element.name.local == tag.name => {
                    Some(own + usize::from(element.attributes))
                }
                Kind::Element(_) | Kind::Root | Kind::Text(_) => None,
            });
        self.spend(handles.len() / TRACE_SHARE + alike.sum::<usize>());
    }

    /// Check `tag` against the parser's known differences from browsers while a risky
    /// element may be open on `builder`'s stack.
    fn check(&self, tag: &html5ever::tokenizer::Tag, builder: &TreeBuilder<u32, Sink>) {
        if !self.watching.get() {
            return;
        }
        let trace = Trace(RefCell::new(Vec::new()));
        builder.trace_handles(&trace);
        let handles = trace.0.into_inner();
        self.spend(handles.len());
        let nodes = self.nodes.borrow();
        let held = handles
            .iter()
            .filter_map(|&handle| match &nodes[handle as usize].kind {
                Kind::Element(element) => Some((handle, &element.name, element.risk)),
                Kind::Root | Kind::Text(_) => None,
            });
        match guard::deviates(tag, &held.collect::<Vec<_>>()) {
            None => self.watching.set(false),
            Some(true) => self.stop(Fallback::Deviation),
            Some(false) => {}
        }
    }
}

/// Collects what the parser holds (`TreeBuilder::trace_handles`).
struct Trace(RefCell<Vec<u32>>);

impl Tracer for Trace {
    type Handle = u32;

    fn trace_handle(&self, node: &u32) {
        self.0.borrow_mut().push(*node);
    }
}

/// An element's name, or an empty one for a node that has none.
#[derive(Debug)]
struct Name(QualName);

impl ElemName for Name {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

fn element(name: QualName, attrs: &[Attribute], integration_point: bool) -> Element {
    let value = |wanted: &str| {
        let found = attrs
            .iter()
            .find(|a| a.name.ns == ns!() && &*a.name.local == wanted);
        found.map(|a| &*a.value)
    };
    let is = |local: &str| name.ns == ns!(html) && &*name.local == local;
    let address = |v: &str| (v.len() <= 2 * MAX_LINK_BYTES).then(|| v.trim().to_string());
    // A browser's own sheet displays no `dialog` that is not open and no popover, which
    // nothing in mail can open, but a `dialog` that is open: as if they were `hidden`.
    let open = is("dialog") && value("open").is_some();
    let popover = name.ns == ns!(html) && value("popover").is_some();
    let closed = !open && (is("dialog") || popover);
    let paint = own_paint(&value, unboxed(&name), closed);
    let (own, display) = paint.unwrap_or_default();
    Element {
        unread: paint.is_none(),
        paint: own,
        display,
        href: value("href")
            .filter(|_| is("a"))
            .and_then(address)
            .map(encode_invisible),
        image: is("img").then(|| image::read(value)).flatten(),
        integration_point,
        risk: guard::risk(&name),
        attributes: u16::try_from(attrs.len()).unwrap_or(u16::MAX),
        name,
    }
}

/// Elements of which `display: contents` draws nothing (CSS Display 3, appendix B): there
/// it computes to `none`.
const NEVER_UNBOXED: &[&str] = &[
    "br", "wbr", "meter", "progress", "canvas", "embed", "object", "audio", "iframe", "img",
    "video", "frame", "frameset", "input", "textarea", "select",
];

/// What `display: contents` makes of the element called `name`. In SVG and MathML it goes
/// by the element and where it stands, which Rail does not read.
pub(super) fn unboxed(name: &QualName) -> paint::Unboxed {
    if name.ns == ns!(svg) || name.ns == ns!(mathml) {
        paint::Unboxed::Unknown
    } else if name.ns == ns!(html) && NEVER_UNBOXED.contains(&&*name.local) {
        paint::Unboxed::Nothing
    } else {
        paint::Unboxed::Children
    }
}

fn own_paint<'a>(
    value: &impl Fn(&str) -> Option<&'a str>,
    contents: paint::Unboxed,
    closed: bool,
) -> Option<(paint::Paint, paint::Winning)> {
    paint::read(
        value("bgcolor"),
        value("color"),
        value("style"),
        value("hidden").is_some() || closed,
        contents,
    )
}

impl TreeSink for Sink {
    type Handle = u32;
    type Output = Self;
    type ElemName<'a> = Name;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _: std::borrow::Cow<'static, str>) {}

    fn get_document(&self) -> u32 {
        DOCUMENT
    }

    fn elem_name(&self, target: &u32) -> Name {
        self.spend(1);
        let nodes = self.nodes.borrow();
        Name(match &nodes[*target as usize].kind {
            Kind::Element(element) => element.name.clone(),
            Kind::Root | Kind::Text(_) => QualName::new(None, ns!(), LocalName::from("")),
        })
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> u32 {
        // Reading an attribute costs its length, each time the parser makes its element again.
        self.spend(8 + attrs.iter().map(|a| a.value.len()).sum::<usize>() / 16);
        let point = flags.mathml_annotation_xml_integration_point;
        let element = element(name, &attrs, point);
        if element.unread {
            self.stop(Fallback::Deviation);
        }
        if element.risk != Risk::None {
            self.watching.set(true);
        }
        let mut nodes = self.nodes.borrow_mut();
        let node = self.node(&mut nodes, Kind::Element(Box::new(element)));
        if flags.template {
            // Its content: a root of its own, so never part of the page.
            self.node(&mut nodes, Kind::Root);
        }
        node
    }

    fn pop(&self, node: &u32) {
        if self.ending.get() {
            self.nodes.borrow_mut()[*node as usize].open = true;
        }
    }

    fn create_comment(&self, _: StrTendril) -> u32 {
        SPARE
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> u32 {
        SPARE
    }

    fn append(&self, parent: &u32, child: NodeOrText<u32>) {
        self.insert(*parent, None, child);
    }

    fn append_based_on_parent_node(&self, element: &u32, previous: &u32, child: NodeOrText<u32>) {
        match self.place(*element) {
            Some((parent, index)) => self.insert(parent, Some(index), child),
            None => self.insert(*previous, None, child),
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    /// The node made right after a `template` is its content (`create_element`).
    fn get_template_contents(&self, target: &u32) -> u32 {
        target + 1
    }

    fn same_node(&self, x: &u32, y: &u32) -> bool {
        self.spend(1);
        x == y
    }

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &u32, child: NodeOrText<u32>) {
        if let Some((parent, index)) = self.place(*sibling) {
            self.insert(parent, Some(index), child);
        }
    }

    /// A later `<html>` or `<body>` tag adds what the element lacks; `hidden` always counts.
    fn add_attrs_if_missing(&self, target: &u32, attrs: Vec<Attribute>) {
        self.spend(8 + attrs.iter().map(|a| a.value.len()).sum::<usize>() / 16);
        // Read as the target's own: `popover` counts on an HTML element only.
        let name = match &self.nodes.borrow()[*target as usize].kind {
            Kind::Element(element) => element.name.clone(),
            _ => QualName::new(None, ns!(), LocalName::from("")),
        };
        let added = element(name, &attrs, false);
        if added.unread {
            self.stop(Fallback::Deviation);
        }
        let (added, display) = (added.paint, added.display);
        if let Kind::Element(element) = &mut self.nodes.borrow_mut()[*target as usize].kind {
            let paint = &mut element.paint;
            *paint = (paint.0.or(added.0), paint.1.or(added.1), paint.2 || added.2);
            if element.display == paint::Winning::Other {
                element.display = display;
            }
        }
    }

    fn remove_from_parent(&self, target: &u32) {
        if let Some((parent, index)) = self.place(*target) {
            let mut nodes = self.nodes.borrow_mut();
            nodes[parent as usize].children.remove(index);
            nodes[*target as usize].parent = NONE;
        }
    }

    fn reparent_children(&self, node: &u32, new_parent: &u32) {
        let mut nodes = self.nodes.borrow_mut();
        let children = std::mem::take(&mut nodes[*node as usize].children);
        for &child in &children {
            nodes[child as usize].parent = *new_parent;
        }
        nodes[*new_parent as usize].children.extend(&children);
        self.deepen(&mut nodes, *new_parent, children);
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &u32) -> bool {
        let nodes = self.nodes.borrow();
        matches!(&nodes[*handle as usize].kind, Kind::Element(e) if e.integration_point)
    }
}

/// Shows every tag to the sink before the tree builder takes it.
struct Watch(TreeBuilder<u32, Sink>);

impl TokenSink for Watch {
    type Handle = u32;

    fn process_token(&self, mut token: Token, line: u64) -> TokenSinkResult<u32> {
        if let Token::TagToken(tag) = &mut token {
            if guard::shadow(tag) {
                self.0.sink.stop(Fallback::Deviation);
                return TokenSinkResult::Continue;
            }
            if !guard::thin(tag) {
                // Not handed on: the parse stops with this piece.
                self.0.sink.stop(Fallback::Cap);
                return TokenSinkResult::Continue;
            }
            self.0.sink.weigh(tag, &self.0);
            self.0.sink.check(tag, &self.0);
        }
        self.0.process_token(token, line)
    }

    fn end(&self) {
        self.0.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.0
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// The tree of `html`, or why there is none to trust (see the module documentation).
pub(super) fn parse(html: &str) -> Result<Tree, Fallback> {
    if html.len() > MAX_BYTES || guard::crowded(html.as_bytes()) {
        return Err(Fallback::Cap);
    }
    caught(html.len(), || build(html))
}

/// What `parser` gives, or `Fallback::Panic` if it panics. The panic's own words may quote
/// the mail, so only the body's length is logged.
fn caught(bytes: usize, parser: impl FnOnce() -> Result<Tree, Fallback>) -> Result<Tree, Fallback> {
    catch_unwind(AssertUnwindSafe(parser)).unwrap_or_else(|_| {
        tracing::warn!(
            bytes,
            "the HTML parser panicked; the rich view falls back to plain"
        );
        Err(Fallback::Panic)
    })
}

fn build(html: &str) -> Result<Tree, Fallback> {
    let sink = Sink {
        nodes: RefCell::new(Vec::new()),
        work: Cell::new(0),
        stopped: Cell::new(None),
        watching: Cell::new(false),
        ending: Cell::new(false),
    };
    for _ in [DOCUMENT, SPARE] {
        sink.node(&mut sink.nodes.borrow_mut(), Kind::Root);
    }
    // Scripting on, as in the browsers mail is written for: `noscript` content is raw text.
    let options = TreeBuilderOpts {
        scripting_enabled: true,
        ..TreeBuilderOpts::default()
    };
    let tokenizer = Tokenizer::new(Watch(TreeBuilder::new(sink, options)), Default::default());
    let queue = BufferQueue::default();
    let mut fed = 0;
    while fed < html.len() {
        let mut end = html.len().min(fed + PIECE);
        while !html.is_char_boundary(end) {
            end += 1;
        }
        queue.push_back(StrTendril::from_slice(&html[fed..end]));
        // `feed` stops at every `</script>` and is called again.
        while !matches!(tokenizer.feed(&queue), TokenizerResult::Done) {}
        if let Some(why) = tokenizer.sink.0.sink.stopped.get() {
            return Err(why);
        }
        fed = end;
    }
    tokenizer.sink.0.sink.ending.set(true);
    tokenizer.end();
    let sink = tokenizer.sink.0.sink;
    match sink.stopped.get() {
        Some(why) => Err(why),
        None => Ok(Tree(sink.nodes.into_inner())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_in_the_parser_is_a_fallback_not_a_crash() {
        let result = caught(3, || panic!("the parser gave up"));
        assert_eq!(result.err(), Some(Fallback::Panic));
    }
}
