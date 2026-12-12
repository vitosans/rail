//! The compatibility mode a browser reads a mail in, which its doctype sets before anything else
//! in it. Of what quirks mode changes in parsing, one rule moves text in or out of an element:
//! a `table` start tag does not close an open paragraph (`layout::elements::implied_ends`).
//! Limited-quirks mode parses as standards mode does.

use super::{MAX_TAG_BYTES, find, is_space};

/// Public identifiers that set quirks mode when matched whole.
const QUIRKS_PUBLIC: &[&[u8]] = &[
    b"-//W3O//DTD W3 HTML Strict 3.0//EN//",
    b"-/W3C/DTD HTML 4.0 Transitional/EN",
    b"HTML",
];
/// The system identifier that sets quirks mode.
const QUIRKS_SYSTEM: &[u8] = b"http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd";
/// Public identifier prefixes that set quirks mode.
const QUIRKS_PUBLIC_PREFIXES: &[&[u8]] = &[
    b"+//Silmaril//dtd html Pro v0r11 19970101//",
    b"-//AS//DTD HTML 3.0 asWedit + extensions//",
    b"-//AdvaSoft Ltd//DTD HTML 3.0 asWedit + extensions//",
    b"-//IETF//DTD HTML 2.0 Level 1//",
    b"-//IETF//DTD HTML 2.0 Level 2//",
    b"-//IETF//DTD HTML 2.0 Strict Level 1//",
    b"-//IETF//DTD HTML 2.0 Strict Level 2//",
    b"-//IETF//DTD HTML 2.0 Strict//",
    b"-//IETF//DTD HTML 2.0//",
    b"-//IETF//DTD HTML 2.1E//",
    b"-//IETF//DTD HTML 3.0//",
    b"-//IETF//DTD HTML 3.2 Final//",
    b"-//IETF//DTD HTML 3.2//",
    b"-//IETF//DTD HTML 3//",
    b"-//IETF//DTD HTML Level 0//",
    b"-//IETF//DTD HTML Level 1//",
    b"-//IETF//DTD HTML Level 2//",
    b"-//IETF//DTD HTML Level 3//",
    b"-//IETF//DTD HTML Strict Level 0//",
    b"-//IETF//DTD HTML Strict Level 1//",
    b"-//IETF//DTD HTML Strict Level 2//",
    b"-//IETF//DTD HTML Strict Level 3//",
    b"-//IETF//DTD HTML Strict//",
    b"-//IETF//DTD HTML//",
    b"-//Metrius//DTD Metrius Presentational//",
    b"-//Microsoft//DTD Internet Explorer 2.0 HTML Strict//",
    b"-//Microsoft//DTD Internet Explorer 2.0 HTML//",
    b"-//Microsoft//DTD Internet Explorer 2.0 Tables//",
    b"-//Microsoft//DTD Internet Explorer 3.0 HTML Strict//",
    b"-//Microsoft//DTD Internet Explorer 3.0 HTML//",
    b"-//Microsoft//DTD Internet Explorer 3.0 Tables//",
    b"-//Netscape Comm. Corp.//DTD HTML//",
    b"-//Netscape Comm. Corp.//DTD Strict HTML//",
    b"-//O'Reilly and Associates//DTD HTML 2.0//",
    b"-//O'Reilly and Associates//DTD HTML Extended 1.0//",
    b"-//O'Reilly and Associates//DTD HTML Extended Relaxed 1.0//",
    b"-//SQ//DTD HTML 2.0 HoTMetaL + extensions//",
    b"-//SoftQuad Software//DTD HoTMetaL PRO 6.0::19990601::extensions to HTML 4.0//",
    b"-//SoftQuad//DTD HoTMetaL PRO 4.0::19971010::extensions to HTML 4.0//",
    b"-//Spyglass//DTD HTML 2.0 Extended//",
    b"-//Sun Microsystems Corp.//DTD HotJava HTML//",
    b"-//Sun Microsystems Corp.//DTD HotJava Strict HTML//",
    b"-//W3C//DTD HTML 3 1995-03-24//",
    b"-//W3C//DTD HTML 3.2 Draft//",
    b"-//W3C//DTD HTML 3.2 Final//",
    b"-//W3C//DTD HTML 3.2//",
    b"-//W3C//DTD HTML 3.2S Draft//",
    b"-//W3C//DTD HTML 4.0 Frameset//",
    b"-//W3C//DTD HTML 4.0 Transitional//",
    b"-//W3C//DTD HTML Experimental 19960712//",
    b"-//W3C//DTD HTML Experimental 970421//",
    b"-//W3C//DTD W3 HTML//",
    b"-//W3O//DTD W3 HTML 3.0//",
    b"-//WebTechs//DTD Mozilla HTML 2.0//",
    b"-//WebTechs//DTD Mozilla HTML//",
];
/// Public identifier prefixes that set quirks mode with no system identifier, or an empty one.
const QUIRKS_WITHOUT_SYSTEM: &[&[u8]] = &[
    b"-//W3C//DTD HTML 4.01 Frameset//",
    b"-//W3C//DTD HTML 4.01 Transitional//",
];
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();
const DOCTYPE: &[u8] = b"<!doctype";

/// Whether a browser reads `bytes` in quirks mode. Its doctype decides, when only a
/// byte-order mark (which a browser's decoder drops), white space, comments and `<!`/`<?`
/// declarations stand before it; anything else first, or no doctype, sets quirks mode. A
/// declaration ends at its first `>`, as in a browser. One pass, each byte read once.
pub(super) fn quirks(bytes: &[u8]) -> bool {
    let mut at = if bytes.starts_with(BYTE_ORDER_MARK) {
        BYTE_ORDER_MARK.len()
    } else {
        0
    };
    loop {
        while bytes.get(at).copied().is_some_and(is_space) {
            at += 1;
        }
        let rest = &bytes[at..];
        let next = if rest.starts_with(b"<!--") {
            find(bytes, at + 2, b"-->").map(|end| end + 3)
        } else if rest
            .get(..DOCTYPE.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(DOCTYPE))
        {
            return doctype(bytes, at + DOCTYPE.len());
        } else if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            find(bytes, at + 2, b">").map(|end| end + 1)
        } else {
            return true;
        };
        // A mail that ends inside a comment or declaration holds nothing to lay out.
        let Some(next) = next else { return true };
        at = next;
    }
}

/// Whether the doctype whose content starts at `from`, past `<!doctype`, sets quirks mode. It
/// ends at its first `>`; one with none within `MAX_TAG_BYTES` sets it, as one the mail ends
/// inside does.
fn doctype(bytes: &[u8], from: usize) -> bool {
    let limit = bytes.len().min(from + MAX_TAG_BYTES);
    let Some(len) = bytes[from..limit].iter().position(|&b| b == b'>') else {
        return true;
    };
    identifiers(&bytes[from..from + len]).is_none_or(|ids| ids.quirks())
}

/// A doctype's public and system identifiers.
struct Identifiers<'a> {
    public: Option<&'a [u8]>,
    system: Option<&'a [u8]>,
}

impl Identifiers<'_> {
    /// Whether these identifiers set quirks mode; ASCII case does not count.
    fn quirks(&self) -> bool {
        let public_is = |list: &[&[u8]]| {
            self.public
                .is_some_and(|id| list.iter().any(|q| id.eq_ignore_ascii_case(q)))
        };
        let public_starts = |list: &[&[u8]]| {
            self.public
                .is_some_and(|id| list.iter().any(|q| starts_with_ignore_case(id, q)))
        };
        let no_system = self.system.is_none_or(<[u8]>::is_empty);
        public_is(QUIRKS_PUBLIC)
            || self
                .system
                .is_some_and(|id| id.eq_ignore_ascii_case(QUIRKS_SYSTEM))
            || public_starts(QUIRKS_PUBLIC_PREFIXES)
            || (no_system && public_starts(QUIRKS_WITHOUT_SYSTEM))
    }
}

/// The identifiers of the doctype whose content between `<!doctype` and `>` is `token`, as a
/// browser's tokenizer reads them; `None` when the name is not `html` or the tokenizer flags
/// the doctype as broken, which sets quirks mode: no name, a keyword other than `PUBLIC` or
/// `SYSTEM`, an identifier missing or unterminated, or anything but a system identifier after
/// a public one. What follows a system identifier is ignored.
fn identifiers(token: &[u8]) -> Option<Identifiers<'_>> {
    let rest = token.trim_ascii_start();
    let name_len = rest.iter().position(|&b| is_space(b)).unwrap_or(rest.len());
    if !rest[..name_len].eq_ignore_ascii_case(b"html") {
        return None;
    }
    let rest = rest[name_len..].trim_ascii_start();
    if rest.is_empty() {
        return Some(Identifiers {
            public: None,
            system: None,
        });
    }
    let (keyword, rest) = rest.split_at_checked(b"public".len())?;
    if keyword.eq_ignore_ascii_case(b"system") {
        let (system, _) = quoted(rest)?;
        return Some(Identifiers {
            public: None,
            system: Some(system),
        });
    }
    if !keyword.eq_ignore_ascii_case(b"public") {
        return None;
    }
    let (public, rest) = quoted(rest)?;
    let rest = rest.trim_ascii_start();
    let system = if rest.is_empty() {
        None
    } else {
        Some(quoted(rest)?.0)
    };
    Some(Identifiers {
        public: Some(public),
        system,
    })
}

/// The identifier quoted at the start of `token`, after any white space, and what follows its
/// closing quote; `None` when no quote opens one or none closes it.
fn quoted(token: &[u8]) -> Option<(&[u8], &[u8])> {
    let (&quote, rest) = token.trim_ascii_start().split_first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let end = rest.iter().position(|&b| b == quote)?;
    Some((&rest[..end], &rest[end + 1..]))
}

fn starts_with_ignore_case(id: &[u8], prefix: &[u8]) -> bool {
    id.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}
