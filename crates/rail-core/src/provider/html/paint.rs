//! Solid colors and explicit hiding on one element.
//!
//! An inline `style` is read by `cssparser`, the CSS Syntax parser Firefox uses: it makes the
//! tokens (comments, strings, escapes, `url(`, white space), pairs the brackets and says
//! where each declaration starts and ends. Rail decides only what a declaration means: which
//! `display` keywords hide or show, which colors are solid, and which of two declarations
//! stands (`Reader::parse_value`).
//!
//! Browsers part a style differently in two places, and `cssparser` gives one answer for
//! each. So the style is read once for every way a browser in use reads it (`readings`), and
//! where two readings differ there is no reading at all (`read` gives `None`):
//! - a declaration right after a `{}` block is the rest of a bad declaration, or one of its
//!   own for a browser that knows nested rules;
//! - a `}` that closes nothing is skipped, or swallows the declaration it stands in, or ends
//!   the style.
//!
//! Nor is there a reading for an element displayed as a table column, which is drawn or not
//! by rules Rail does not read.

#[cfg(test)]
use super::{attribute, decode_value, lookup_attribute};

use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, Token, parse_important,
};

type Rgb = [u8; 3];

/// An element's own background, text color and hidden state.
pub(super) type Paint = (Option<Rgb>, Option<Rgb>, bool);

/// A property's value, and whether it is `!important`.
type Property<T> = (Option<T>, bool);

/// The element's background, text color and hidden state, before inheritance, read from a
/// tag as written.
#[cfg(test)]
pub(super) fn properties(attributes: &[u8]) -> (Option<Rgb>, Option<Rgb>, bool) {
    let text = |name| attribute(attributes, name).and_then(|bytes| std::str::from_utf8(bytes).ok());
    let style = attribute(attributes, b"style").and_then(decode_value);
    let hidden = lookup_attribute(attributes, b"hidden", true).is_some();
    let (bgcolor, color) = (text(b"bgcolor"), text(b"color"));
    let read = read(bgcolor, color, style.as_deref(), hidden, Unboxed::Children);
    read.expect("a readable style").0
}

/// The winning inline `display`, as far as an element's children need it to resolve their
/// own `inherit`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Winning {
    #[default]
    Other,
    Contents,
    /// The parent's: the walk over the finished tree, which knows the parent, resolves it.
    Inherit,
}

/// What `display: contents` makes of an element, which depends on what the element is.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Unboxed {
    /// Its children are drawn as if it were not there.
    Children,
    /// Nothing is drawn: there `contents` computes to `none`.
    Nothing,
    /// Which of the two is not known to Rail.
    Unknown,
}

/// The same from attribute values already decoded: `bgcolor`, `color`, `style`, and whether
/// there is a `hidden` attribute; with it the winning display the children may inherit. `None` when Rail cannot say what a browser draws: browsers
/// do not agree on what the style says (`readings`), or its display is a column's
/// (`Display::Column`), or is `contents` on an element of which `contents` cannot say, or
/// is what a function gives (`Declared::computed`), or goes by whether the browser knows
/// `revert-layer` (`Declared::rolled`).
pub(super) fn read(
    bgcolor: Option<&str>,
    color: Option<&str>,
    style: Option<&str>,
    hidden: bool,
    contents: Unboxed,
) -> Option<(Paint, Winning)> {
    let style = style.unwrap_or_default();
    let attributes = Declared {
        background: (bgcolor.and_then(solid), false),
        foreground: (color.and_then(solid), false),
        display: (None, false),
        rolled: (None, false),
        computed: false,
    };
    let declared = attributes.with(style, false);
    let alike = readings(style)
        .iter()
        .all(|(style, nested)| attributes.with(style, *nested) == declared);
    // What a display that won makes of the element: hidden or not, and what its children
    // inherit. `None` where Rail cannot say. A hidden element hands nothing down.
    let outcome = |display: Option<Display>| match (display, contents) {
        _ if hidden => Some((true, Winning::Other)),
        (Some(Display::None), _) | (Some(Display::Contents), Unboxed::Nothing) => {
            Some((true, Winning::Other))
        }
        (Some(Display::Column), _) | (Some(Display::Contents), Unboxed::Unknown) => None,
        (Some(Display::Contents), Unboxed::Children) => Some((false, Winning::Contents)),
        // The parent's display: shown here, and hidden by the walk where the parent hands
        // down a `contents` that draws nothing of this element.
        (Some(Display::Inherit), _) => Some((false, Winning::Inherit)),
        (Some(Display::Shown) | None, _) => Some((false, Winning::Other)),
    };
    // A browser that knows `revert-layer` and one that does not must draw the same.
    let (ignored, rolled) = (outcome(declared.display.0), outcome(declared.rolled.0));
    if !alike || (!hidden && declared.computed) || ignored != rolled {
        return None;
    }
    let (hidden, winning) = ignored?;
    let paint = (declared.background.0, declared.foreground.0, hidden);
    Some((paint, winning))
}

/// The other ways a browser in use reads `style`, beside `cssparser`'s own with no nested
/// rules: each a text to read and whether nested rules are known. None for a style with no
/// `{` and no `}` that closes nothing.
///
/// - With nested rules a bad declaration that holds a `{}` block ends after the block, not
///   at the next `;`: `x{} display:none` hides.
/// - `cssparser` skips a `}` that closes nothing where a declaration could start. Browsers
///   that take it for a bad token swallow the declaration it stands in, to the next `;`
///   (Chromium does). The style with `?` in its place reads so: to `cssparser` a `?` is a
///   lone delimiter that is part of no value, name or priority. And CSS Syntax ends a style
///   at such a `}` (the style cut short).
fn readings(style: &str) -> Vec<(String, bool)> {
    let strays = stray_braces(style);
    let modes: &[bool] = match style.contains('{') {
        true => &[false, true],
        false if strays.is_none() => &[],
        false => &[false],
    };
    let mut texts = vec![style.to_string()];
    if let Some((swallowed, first)) = strays {
        texts.push(style[..first].to_string());
        texts.push(swallowed);
    }
    let mut readings = Vec::new();
    for text in texts {
        readings.extend(modes.iter().map(|&nested| (text.clone(), nested)));
    }
    readings
}

/// `style` with a `?` for each `}` that closes nothing outside every block, and where the
/// first of them stands. `None` when there is none.
fn stray_braces(style: &str) -> Option<(String, usize)> {
    if !style.contains('}') {
        return None;
    }
    let (mut swallowed, mut copied, mut first) = (String::new(), 0, None);
    let mut parser = Parser::new(style);
    // `next` steps over a whole block, and gives a closing bracket only when it closes none.
    while let Ok(token) = parser.next() {
        if *token == Token::CloseCurlyBracket {
            let at = parser.position().byte_index() - 1;
            swallowed.push_str(&style[copied..at]);
            swallowed.push('?');
            copied = at + 1;
            first.get_or_insert(at);
        }
    }
    swallowed.push_str(&style[copied..]);
    first.map(|first| (swallowed, first))
}

/// What an element's attributes and style declare of the properties Rail reads.
#[derive(Clone, Copy, PartialEq)]
struct Declared {
    background: Property<Rgb>,
    foreground: Property<Rgb>,
    /// The display as a browser that does not know `revert-layer` has it: such a
    /// declaration is ignored, and the one before it stands.
    display: Property<Display>,
    /// The display as a browser that knows `revert-layer` has it: rolled back to its own
    /// sheet's, which shows (what the sheet hides, or makes `contents`, is the tree's to say).
    rolled: Property<Display>,
    /// A `display` declaration holds a function (`var(`, `env(`, `attr(`, any other): a
    /// browser reads the value the function gives, `none` perhaps, and Rail does not know
    /// it. Whatever else is declared, the display is not known.
    computed: bool,
}

impl Declared {
    /// These with `style`'s declarations after them, read with or without nested rules.
    fn with(self, style: &str, nested: bool) -> Self {
        let mut reader = Reader {
            declared: self,
            nested,
        };
        let mut parser = Parser::new(style);
        // A declaration `cssparser` or `parse_value` refuses is one a browser ignores.
        RuleBodyParser::new(&mut parser, &mut reader).for_each(drop);
        reader.declared
    }
}

/// Reads a style's declarations for `cssparser`, which parts them.
struct Reader {
    declared: Declared,
    /// Whether what is no declaration is tried as a nested rule, ending after its block.
    nested: bool,
}

impl<'i> DeclarationParser<'i> for Reader {
    type Declaration = ();
    type Error = ();

    /// Take the declaration of a property Rail reads if its whole value is one Rail knows,
    /// and refuse every other: nothing is set by a value with anything after it.
    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Result<(), ParseError<()>> {
        let (declared, nested) = (&mut self.declared, self.nested);
        if name.eq_ignore_ascii_case("display") {
            let start = input.state();
            // `next` steps over a function's arguments: this looks at the value's own tokens.
            // With nested rules a `{}` block ends what is then no declaration, and what
            // follows is read on its own: looking past the block would read it twice, and a
            // style of many such blocks once for each.
            while let Ok(token) = input.next() {
                declared.computed |= matches!(token, Token::Function(_));
                if nested && *token == Token::CurlyBracketBlock {
                    break;
                }
            }
            input.reset(&start);
            let keyword = input.expect_ident()?;
            // Only a browser that knows `revert-layer` takes it, for its own sheet's display.
            let layer = keyword.eq_ignore_ascii_case("revert-layer");
            let display = if layer {
                Some(Display::Shown)
            } else {
                shown(keyword)
            };
            let after = input.state();
            set_property(&mut declared.rolled, display, input)?;
            if !layer {
                input.reset(&after);
                set_property(&mut declared.display, display, input)?;
            }
            Ok(())
        } else if name.eq_ignore_ascii_case("color") {
            let color = style_color(input)?;
            set_property(&mut declared.foreground, color, input)
        } else if name.eq_ignore_ascii_case("background-color")
            || name.eq_ignore_ascii_case("background")
        {
            let color = style_color(input)?;
            set_property(&mut declared.background, color, input)
        } else {
            Err(ParseError::unexpected_token())
        }
    }
}

/// No at-rule is read: `cssparser` ends one at its `;` or after its `{}` block.
impl AtRuleParser<'_> for Reader {
    type Prelude = ();
    type AtRule = ();
    type Error = ();
}

/// No nested rule is read either: one ends after its `{}` block, or at a `;` before it.
impl QualifiedRuleParser<'_> for Reader {
    type Prelude = ();
    type QualifiedRule = ();
    type Error = ();
}

impl RuleBodyItemParser<'_, (), ()> for Reader {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        self.nested
    }
}

/// Give `property` the `value` just read from `input`, if it is one Rail knows, nothing but
/// an `!important` follows it, and `!important` allows it.
fn set_property<T>(
    property: &mut Property<T>,
    value: Option<T>,
    input: &mut Parser,
) -> Result<(), ParseError<()>> {
    let important = input.try_parse(parse_important).is_ok();
    input.expect_exhausted()?;
    let value = value.ok_or_else(ParseError::unexpected_token)?;
    if important || !property.1 {
        *property = (Some(value), important);
    }
    Ok(())
}

/// The solid color `input` starts with, as `solid` knows them: a keyword, `#` and three or
/// six hex digits, or `rgb(` with three whole numbers.
fn style_color(input: &mut Parser) -> Result<Option<Rgb>, ParseError<()>> {
    Ok(match input.next()? {
        Token::Ident(name) => named(name),
        Token::Hash(digits) | Token::IDHash(digits) => hex(digits),
        Token::Function(name) if name.eq_ignore_ascii_case("rgb") => {
            input.parse_nested_block(rgb_channels).ok()
        }
        _ => None,
    })
}

/// The three channels inside `rgb(`: each a number with no sign, fraction or exponent, with
/// a comma between two.
fn rgb_channels(input: &mut Parser) -> Result<Rgb, ParseError<()>> {
    let mut rgb = [0; 3];
    for (at, channel) in rgb.iter_mut().enumerate() {
        if at > 0 {
            input.expect_comma()?;
        }
        *channel = match *input.next()? {
            Token::Number {
                has_sign: false,
                int_value: Some(whole),
                ..
            } => u8::try_from(whole).map_err(|_| ParseError::unexpected_token())?,
            _ => return Err(ParseError::unexpected_token()),
        };
    }
    Ok(rgb)
}

/// What a `display` Rail knows does to an element's text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Display {
    Shown,
    None,
    /// `table-column` or `table-column-group`: nothing of it is drawn, unless a float, a
    /// position or a flex or grid parent makes a block of it. Rail reads none of those.
    Column,
    /// `contents`: shown or not by what the element is (`Unboxed`).
    Contents,
    /// `inherit`: the parent's display, which Rail knows only as shown or hidden.
    Inherit,
}

/// Honor literal display keywords in source order. Unknown declarations leave the last
/// recognized value in force. `VISIBLE` holds only keywords every browser in use knows:
/// one that some do not (`flow`, two keywords together) would leave an earlier `none`
/// standing there. `revert-layer` is such a one too, and is read both ways
/// (`Declared::rolled`). `initial` and `unset` are `inline`, and `revert` the browser's own
/// sheet's display: all three show, and what that sheet hides the tree hides whatever the
/// style says.
fn shown(value: &str) -> Option<Display> {
    if value.eq_ignore_ascii_case("none") {
        return Some(Display::None);
    }
    if ["table-column", "table-column-group"]
        .iter()
        .any(|s| value.eq_ignore_ascii_case(s))
    {
        return Some(Display::Column);
    }
    if value.eq_ignore_ascii_case("contents") {
        return Some(Display::Contents);
    }
    if value.eq_ignore_ascii_case("inherit") {
        return Some(Display::Inherit);
    }
    const VISIBLE: &[&str] = &[
        "block",
        "inline",
        "inline-block",
        "flow-root",
        "list-item",
        "flex",
        "inline-flex",
        "grid",
        "inline-grid",
        "table",
        "inline-table",
        "table-row",
        "table-cell",
        "table-caption",
        "table-row-group",
        "table-header-group",
        "table-footer-group",
        "initial",
        "unset",
        "revert",
    ];
    VISIBLE
        .iter()
        .any(|s| value.eq_ignore_ascii_case(s))
        .then_some(Display::Shown)
}

/// A solid color as an attribute writes it (`bgcolor`, `color`).
fn solid(value: &str) -> Option<Rgb> {
    let value = value.trim();
    if let Some(digits) = value.strip_prefix('#') {
        return hex(digits);
    }
    if value
        .get(..4)
        .is_some_and(|s| s.eq_ignore_ascii_case("rgb("))
    {
        let mut channels = value[4..].strip_suffix(')')?.split(',');
        let mut channel = || {
            let n = channels.next()?.trim();
            n.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| n.parse::<u8>().ok())?
        };
        let rgb = [channel()?, channel()?, channel()?];
        return channels.next().is_none().then_some(rgb);
    }
    named(value)
}

/// The color three or six hex digits name.
fn hex(digits: &str) -> Option<Rgb> {
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize, len: usize| u8::from_str_radix(&digits[at..at + len], 16).ok();
    match digits.len() {
        3 => Some([
            channel(0, 1)? * 17,
            channel(1, 1)? * 17,
            channel(2, 1)? * 17,
        ]),
        6 => Some([channel(0, 2)?, channel(2, 2)?, channel(4, 2)?]),
        _ => None,
    }
}

fn named(keyword: &str) -> Option<Rgb> {
    NAMED
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(keyword))
        .map(|(_, rgb)| *rgb)
}

/// Basic CSS color keywords and the common gray spelling.
const NAMED: &[(&str, Rgb)] = &[
    ("aqua", [0, 255, 255]),
    ("black", [0, 0, 0]),
    ("blue", [0, 0, 255]),
    ("fuchsia", [255, 0, 255]),
    ("gray", [128, 128, 128]),
    ("grey", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("lime", [0, 255, 0]),
    ("maroon", [128, 0, 0]),
    ("navy", [0, 0, 128]),
    ("olive", [128, 128, 0]),
    ("purple", [128, 0, 128]),
    ("red", [255, 0, 0]),
    ("silver", [192, 192, 192]),
    ("teal", [0, 128, 128]),
    ("white", [255, 255, 255]),
    ("yellow", [255, 255, 0]),
];

#[cfg(test)]
#[path = "paint_tests.rs"]
mod tests;
