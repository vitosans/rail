//! Two checks that keep the rich view honest about `html5ever` 0.40.1.
//!
//! **Before the parse** (`crowded`): the tokenizer compares every attribute of a tag with each
//! one before it, before any callback could refuse the tag. So the HTML is first read once,
//! as the tokenizer would read a tag from every `<` that can start one, whatever state the
//! real tokenizer is in there; more than `MAX_ATTRIBUTES` in any of them is a cap passed.
//!
//! **During the parse** (`deviates`): the parser differs from browsers in three known ways.
//! Each is checked on every tag met while such an element is open, against the parser's own
//! stack of open elements.
//!
//! 1. Its "special" elements lack `search`, MathML `mi`, `mo`, `mn`, `ms`, `mtext` and SVG
//!    `foreignObject`, `desc`, `title`. A browser never lets a tag reach through one of them;
//!    the parser does. With one open (the topmost is "the wall"), the message deviates when
//!    - an end tag, or a start tag `a` or `nobr`, names an element whose nearest match is
//!      open below the wall (for `h1` to `h6`, any heading);
//!    - a start tag `li`, `dd` or `dt` finds its kind open below the wall and neither its
//!      kind nor a list, table or sectioning container above it.
//!
//!    Tags that stay above the wall are safe, so well-nested content is.
//! 2. MathML `annotation-xml` is missing from the special elements and from the scopes: any
//!    tag but its own end tag deviates while one is open.
//! 3. There is no "in select" mode: while a `select` is open, any tag but `option`,
//!    `optgroup`, `hr` and `</select>` deviates.

use html5ever::tokenizer::{Tag, TagKind};
use html5ever::{QualName, ns};

/// Attributes one tag may have: mail's fullest tags have a few dozen.
pub(super) const MAX_ATTRIBUTES: u32 = 128;

/// How an element stands among the parser's known differences from browsers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Risk {
    None,
    /// Special to a browser, not to the parser.
    Wall,
    Annotation,
    Select,
}

pub(super) fn risk(name: &QualName) -> Risk {
    let local = &*name.local;
    if name.ns == ns!(html) {
        return match local {
            "search" => Risk::Wall,
            "select" => Risk::Select,
            _ => Risk::None,
        };
    }
    let math = name.ns == ns!(mathml);
    match local {
        "mi" | "mo" | "mn" | "ms" | "mtext" if math => Risk::Wall,
        "annotation-xml" if math => Risk::Annotation,
        "foreignObject" | "desc" | "title" if name.ns == ns!(svg) => Risk::Wall,
        _ => Risk::None,
    }
}

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
/// Special elements, to browser and parser alike, that stop the search a `li`, `dd` or `dt`
/// start tag makes. None is a formatting element, `head` or `form`, so each is on the stack.
const CONTAINERS: &[&str] = &[
    "ul",
    "ol",
    "dl",
    "menu",
    "li",
    "dd",
    "dt",
    "table",
    "td",
    "th",
    "blockquote",
    "section",
    "article",
    "center",
    "fieldset",
];

/// An element the parser holds: its handle and name, and its risk.
pub(super) type Held<'a> = (u32, &'a QualName, Risk);

/// Whether `tag` meets one of the parser's differences, given what the parser holds before
/// it: the open elements from the root up, then its formatting elements and other pointers
/// (`TreeBuilder::trace_handles`). `None` when no risky element is open.
pub(super) fn deviates(tag: &Tag, held: &[Held<'_>]) -> Option<bool> {
    let (end, name) = (tag.kind == TagKind::EndTag, &*tag.name);
    let open = |risk| held.iter().any(|h| h.2 == risk);
    let wall = held.iter().rposition(|h| h.2 == Risk::Wall);
    let (annotation, select) = (open(Risk::Annotation), open(Risk::Select));
    if wall.is_none() && !annotation && !select {
        return None;
    }
    let in_select =
        matches!(name, "option" | "optgroup") || name == if end { "select" } else { "hr" };
    if (annotation && !(end && name == "annotation-xml")) || (select && !in_select) {
        return Some(true);
    }
    let Some(wall) = wall else {
        return Some(false);
    };
    let named = |h: &Held<'_>, names: &[&str]| {
        names
            .iter()
            .any(|n| str::eq_ignore_ascii_case(&h.1.local, n))
    };
    let kinds: &[&str] = match name {
        "li" if !end => &["li"],
        "dd" | "dt" if !end => &["dd", "dt"],
        _ if !end && !matches!(name, "a" | "nobr") => return Some(false),
        _ if HEADINGS.contains(&name) => HEADINGS,
        _ => &[name],
    };
    if !end && !matches!(name, "a" | "nobr") {
        let stops = |h: &Held<'_>| h.1.ns == ns!(html) && (named(h, kinds) || named(h, CONTAINERS));
        let above = held[wall + 1..].iter().any(stops);
        return Some(!above && held[..wall].iter().any(|h| named(h, kinds)));
    }
    // The nearest match: the last formatting element of that name, or the topmost open one.
    let nearest = held.iter().rev().find(|h| named(h, kinds));
    let first = nearest.and_then(|n| held.iter().position(|h| h.0 == n.0));
    Some(first.is_some_and(|at| at < wall))
}

/// Whether a tag read from some `<` of `html` has more than `MAX_ATTRIBUTES` attributes.
/// Linear: every possible tag is followed at once, as the most attributes any of them has in
/// each of the tokenizer's ten tag states.
pub(super) fn crowded(html: &[u8]) -> bool {
    let mut live: [Option<u32>; STATES] = [None; STATES];
    let (mut at, mut starts, mut any) = (0, usize::MAX, false);
    while at < html.len() {
        if !any && starts != at {
            let Some(next) = html[at..].iter().position(|&b| b == b'<') else {
                return false;
            };
            at += next;
        }
        if starts == at {
            live[NAME] = Some(live[NAME].unwrap_or(0));
        }
        let byte = html[at];
        let mut next = [None; STATES];
        any = false;
        for (state, count) in live.iter().enumerate() {
            let Some(count) = *count else { continue };
            let Some((to, more)) = step(state, byte) else {
                continue;
            };
            let count = count + u32::from(more);
            if count > MAX_ATTRIBUTES {
                return true;
            }
            next[to] = Some(next[to].map_or(count, |known: u32| known.max(count)));
            any = true;
        }
        live = next;
        if byte == b'<' {
            let name = at + 1 + usize::from(html.get(at + 1) == Some(&b'/'));
            if html.get(name).is_some_and(u8::is_ascii_alphabetic) {
                (starts, any) = (name, true);
            }
        }
        at += 1;
    }
    false
}

const STATES: usize = 10;
const NAME: usize = 0;
const BEFORE_NAME: usize = 1;
const ATTRIBUTE: usize = 2;
const AFTER_NAME: usize = 3;
const BEFORE_VALUE: usize = 4;
const DOUBLE: usize = 5;
const SINGLE: usize = 6;
const BARE: usize = 7;
const AFTER_VALUE: usize = 8;
const SLASH: usize = 9;

/// The tokenizer's state after `byte` in tag state `state`, and whether `byte` starts an
/// attribute; `None` when it ends the tag.
fn step(state: usize, byte: u8) -> Option<(usize, bool)> {
    let space = matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c');
    let quoted =
        |quote: u8, inside: usize| (if byte == quote { AFTER_VALUE } else { inside }, false);
    Some(match (state, byte) {
        (DOUBLE, _) => quoted(b'"', DOUBLE),
        (SINGLE, _) => quoted(b'\'', SINGLE),
        (_, b'>') => return None,
        (BEFORE_VALUE, b'"') => (DOUBLE, false),
        (BEFORE_VALUE, b'\'') => (SINGLE, false),
        (BEFORE_VALUE, _) => (if space { BEFORE_VALUE } else { BARE }, false),
        (BARE, _) => (if space { BEFORE_NAME } else { BARE }, false),
        (ATTRIBUTE | AFTER_NAME, b'=') => (BEFORE_VALUE, false),
        (NAME | ATTRIBUTE | AFTER_NAME | AFTER_VALUE | BEFORE_NAME | SLASH, b'/') => (SLASH, false),
        (NAME | AFTER_VALUE | BEFORE_NAME | SLASH, _) if space => (BEFORE_NAME, false),
        (ATTRIBUTE | AFTER_NAME, _) if space => (AFTER_NAME, false),
        (NAME, _) => (NAME, false),
        (ATTRIBUTE, _) => (ATTRIBUTE, false),
        _ => (ATTRIBUTE, true),
    })
}
