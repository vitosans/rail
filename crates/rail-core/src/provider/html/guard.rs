//! Two checks that keep the rich view honest about `html5ever` 0.40.1.
//!
//! **Before the parse** (`crowded`): the tokenizer compares every attribute of a tag with each
//! one before it, before any callback could refuse the tag: a tag of `n` attributes costs
//! about `n * n / 2` comparisons. So the HTML is first read once, as the tokenizer would read
//! a tag from every `<` that can start one, whatever state the real tokenizer is in there,
//! and the squares of the counts are summed over the body. Past `ATTRIBUTE_BUDGET` is a cap
//! passed. Because the real state is not known, the words of a quoted value count as
//! attributes too: real mail has tags with hundreds of words in an `alt` or a `style`, which
//! a cap on one tag refused and the budget lets through.
//!
//! **At each parsed tag** (`thin`): past the tokenizer, the tree builder copies and sorts a
//! formatting tag's attributes again for every later formatting tag of its name and for
//! every paragraph it is carried into. Here the count is exact, so a tag with more than
//! `MAX_ATTRIBUTES` parsed attributes (in real mail, a value whose quote ended early) is
//! either a formatting tag, which is a cap passed, or loses the attributes neither Rail nor
//! the tree builder reads, which changes nothing in the tree.
//!
//! The comparing itself is charged to the work cap (`tree::Sink::weigh`): every formatting
//! start tag spends the attributes of the elements of its name the builder holds, so many
//! formatting tags that each stay under the cap cannot multiply the cost either.
//!
//! **During the parse** (`deviates`): the parser differs from browsers in four known ways.
//! Each is checked on every tag met while such an element is open, against the parser's own
//! stack of open elements; the third on the tag that would make it.
//!
//! 1. Its "special" elements lack `search`, MathML `mi`, `mo`, `mn`, `ms`, `mtext` and SVG
//!    `foreignObject`, `desc`, `title`. A browser never lets a tag reach through one of them;
//!    the parser does. With one open (the topmost is "the wall"), the message deviates when
//!    - an end tag, or a start tag `a` or `nobr`, names an element whose nearest match is
//!      open below the wall (for `h1` to `h6`, any heading). The nearest match is looked
//!      for twice, among the HTML elements and among those of any namespace, and either
//!      one below the wall deviates;
//!    - a start tag `li`, `dd` or `dt` finds its kind open below the wall and neither its
//!      kind nor a list, table or sectioning container above it.
//!
//!    Tags that stay above the wall are safe, so well-nested content is.
//! 2. MathML `annotation-xml` is missing from the special elements and from the scopes: any
//!    tag but its own end tag deviates while one is open.
//! 3. A `template` start tag with `shadowrootmode` `open` or `closed` makes a shadow root in
//!    a browser, where the host's own children are drawn in the root's `slot`. The parser
//!    builds an ordinary template: such a tag deviates wherever it stands (`shadow`).
//! 4. There is no "in select" mode: while a `select` is open, any tag but `option`,
//!    `optgroup`, `hr` and `</select>` deviates.

use html5ever::tokenizer::{Tag, TagKind};
use html5ever::{QualName, ns};

/// What the tokenizer's duplicate check may cost over a whole body: the sum of the squares
/// of its tags' attribute counts. One tag alone may hold 11,585; 10 MiB of ordinary mail
/// (a tag of ten attributes every hundred bytes) spends about a tenth of it.
pub(super) const ATTRIBUTE_BUDGET: u64 = 1 << 27;

/// Parsed attributes a tag keeps whole: mail's fullest tags have a few dozen.
pub(super) const MAX_ATTRIBUTES: usize = 64;
/// The attributes Rail reads (paint, `hidden`, a `dialog`'s `open`, `popover`, a link's
/// address, a picture) and the ones the tree builder's rules look at.
const READ: &[&str] = &[
    "style", "bgcolor", "color", "hidden", "open", "popover", "href", "src", "alt", "width",
    "height", "type", "encoding", "face", "size",
];
/// The formatting elements: the tree builder compares their attributes to tell them apart,
/// so theirs cannot be dropped.
pub(super) const FORMATTING: &[&str] = &[
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];

/// Whether `tag` starts a declarative shadow root: a `template` whose `shadowrootmode` is
/// `open` or `closed` in any case. Asked before `thin`, which could drop the attribute.
pub(super) fn shadow(tag: &Tag) -> bool {
    let mode = |a: &html5ever::Attribute| {
        &*a.name.local == "shadowrootmode"
            && ["open", "closed"]
                .iter()
                .any(|mode| a.value.eq_ignore_ascii_case(mode))
    };
    tag.kind == TagKind::StartTag && &*tag.name == "template" && tag.attrs.iter().any(mode)
}

/// Bound what `tag` costs the tree builder. `false` when it cannot be: a formatting tag with
/// more than `MAX_ATTRIBUTES`. Any other such tag keeps only the attributes in `READ`.
pub(super) fn thin(tag: &mut Tag) -> bool {
    if tag.attrs.len() <= MAX_ATTRIBUTES {
        return true;
    }
    if FORMATTING.contains(&&*tag.name) {
        return false;
    }
    tag.attrs
        .retain(|a| a.name.ns == ns!() && READ.contains(&&*a.name.local));
    true
}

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
    // The parser's body rules match HTML elements only, so the nearest HTML one is asked
    // for on its own: a namesake in another namespace above it (the wall itself can be one)
    // must not hide that it lies below the wall. The nearest of any namespace is asked for
    // as before, for the end tags the parser matches in foreign content.
    let below = |eligible: &dyn Fn(&Held<'_>) -> bool| {
        let nearest = held.iter().rev().find(|h| eligible(h));
        let first = nearest.and_then(|n| held.iter().position(|h| h.0 == n.0));
        first.is_some_and(|at| at < wall)
    };
    Some(below(&|h| named(h, kinds)) || below(&|h| h.1.ns == ns!(html) && named(h, kinds)))
}

/// Whether the tags of `html` have more attributes than `ATTRIBUTE_BUDGET` allows.
/// Linear: every possible tag is followed at once, as the most attributes any of them has in
/// each of the tokenizer's ten tag states. Where tags end (at a `>`, or with the body), the
/// most any of them had is spent, squared: the tag the real tokenizer reads there is one of
/// them, so what is spent is never less than what the real tags cost.
pub(super) fn crowded(html: &[u8]) -> bool {
    let mut live: [Option<u32>; STATES] = [None; STATES];
    let (mut at, mut starts, mut any) = (0, usize::MAX, false);
    let mut spent = 0u64;
    let square = |count: u32| u64::from(count) * u64::from(count);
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
        let mut ended = 0;
        any = false;
        for (state, count) in live.iter().enumerate() {
            let Some(count) = *count else { continue };
            let Some((to, more)) = step(state, byte) else {
                ended = ended.max(count);
                continue;
            };
            let count = count.saturating_add(u32::from(more));
            next[to] = Some(next[to].map_or(count, |known: u32| known.max(count)));
            any = true;
        }
        spent += square(ended);
        if spent > ATTRIBUTE_BUDGET {
            return true;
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
    // A tag the body ends in was checked attribute by attribute all the same.
    let unended = live.iter().flatten().max().copied().unwrap_or(0);
    spent + square(unended) > ATTRIBUTE_BUDGET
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

#[cfg(test)]
mod tests {
    use html5ever::tendril::StrTendril;
    use html5ever::{Attribute, LocalName};

    use super::*;

    fn tag(name: &str, attributes: &[&str]) -> Tag {
        let attribute = |name: &&str| Attribute {
            name: QualName::new(None, ns!(), LocalName::from(*name)),
            value: StrTendril::from("v"),
        };
        Tag {
            kind: TagKind::StartTag,
            name: LocalName::from(name),
            self_closing: false,
            attrs: attributes.iter().map(attribute).collect(),
            had_duplicate_attributes: false,
        }
    }

    fn names(tag: &Tag) -> Vec<&str> {
        tag.attrs.iter().map(|a| &*a.name.local).collect()
    }

    #[test]
    fn a_crowded_tag_keeps_only_what_is_read_and_a_formatting_one_is_refused() {
        let crowd: Vec<String> = (0..MAX_ATTRIBUTES - 2).map(|n| format!("w{n}")).collect();
        let mut with: Vec<&str> = vec!["style", "hidden"];
        with.extend(crowd.iter().map(String::as_str));
        // At the cap nothing is dropped, on any tag.
        for name in ["td", "b"] {
            let mut full = tag(name, &with);
            assert!(thin(&mut full));
            assert_eq!(full.attrs.len(), MAX_ATTRIBUTES);
        }
        // One more: every attribute Rail or the tree builder reads stays, in order.
        with.splice(
            1..1,
            READ.iter()
                .copied()
                .filter(|n| !matches!(*n, "style" | "hidden")),
        );
        with.push("class");
        let mut over = tag("td", &with);
        assert!(thin(&mut over));
        let mut kept = vec!["style"];
        kept.extend(
            READ.iter()
                .copied()
                .filter(|n| !matches!(*n, "style" | "hidden")),
        );
        kept.push("hidden");
        assert_eq!(names(&over), kept);
        assert!(!thin(&mut tag("b", &with)));
        assert!(!thin(&mut tag("font", &with)));
    }
}
