//! How one element's `style`, `bgcolor`, `color` and `hidden` are read (`paint`).

use super::*;

/// `read` on an element that `display: contents` leaves shown, as most are.
fn read(
    bgcolor: Option<&str>,
    color: Option<&str>,
    style: Option<&str>,
    hidden: bool,
) -> Option<(Option<Rgb>, Option<Rgb>, bool)> {
    super::read(bgcolor, color, style, hidden, Unboxed::Children).map(|(paint, _)| paint)
}

/// `read` of a style every browser reads alike.
fn decoded(
    bgcolor: Option<&str>,
    color: Option<&str>,
    style: Option<&str>,
    hidden: bool,
) -> (Option<Rgb>, Option<Rgb>, bool) {
    read(bgcolor, color, style, hidden).expect("a readable style")
}

#[test]
fn solid_colors_obey_priority_and_only_match_whole_values() {
    let attrs = br##" bgcolor="#123456" color=Teal style="background:#AbC; color:RGB(1, 23, 255)!IMPORTANT; color:red" >"##;
    assert_eq!(
        properties(attrs),
        (Some([170, 187, 204]), Some([1, 23, 255]), false)
    );
    for invalid in [
        "#12",
        "#12345678",
        "rgb(0,0,256)",
        "rgb(0,0,1,0)",
        "url(red)",
        "#fff url(x)",
        "transparent",
        "#é",
    ] {
        assert_eq!(solid(invalid), None);
    }
}

#[test]
fn punctuation_in_css_data_cannot_insert_declarations() {
    let attrs = br#" style="font-family:&quot;x;color:red;&quot;; background:url(data:a;color:blue;); /* ;color:lime; */ x:0; color:white" >"#;
    assert_eq!(properties(attrs), (None, Some([255; 3]), false));
    for style in [
        br#" style="font-family:'abc;color:red;" "#.as_slice(),
        br#" style="background:url(test;color:red;" "#,
        br#" style="x:([)];color:red;" "#,
        br#" style="x:/*;color:red;" "#,
        br#" style="x:a\;color:red;" "#,
    ] {
        assert_eq!(properties(style), (None, None, false));
    }
}

/// A browser reads a CSS comment as nothing between two tokens, wherever it stands.
#[test]
fn css_comments_are_read_as_a_browser_reads_them() {
    for style in [
        "/* preheader */ display:none",
        "/* x */ display:none",
        "display/* x */:none",
        "display:/* x */none",
        "display:none/* x */",
        "display: /* a */ none /* b */ !/* c */important; display:block",
        "color:red;/* x */display:none;/* y */",
        "display:none; /* never closed",
        // A comment the attribute ends in is still only a comment.
        "display:none/* x",
        "display:none /*",
        "color:red; display : none !important /* x",
    ] {
        assert!(decoded(None, None, Some(style), false).2, "{style}");
    }
    for style in [
        // An unclosed comment swallows the rest of the attribute.
        "/* never closed display:none",
        "/* x display:none",
        "color:red; /* display:none",
        // A comment separates two tokens: these are no `display: none`.
        "dis/**/play:none",
        "display:no/**/ne",
        "/* display:none */",
        "font-family:'/*'; display:block; x:'*/'",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style}");
    }
    let paint = decoded(
        None,
        None,
        Some("/* a */color/* b */:/* c */#fff/* d */"),
        false,
    );
    assert_eq!(paint, (None, Some([255; 3]), false));
    let paint = decoded(
        None,
        None,
        Some("background:/**/red; color:bl/**/ue"),
        false,
    );
    assert_eq!(paint, (Some([255, 0, 0]), None, false));
}

/// A CSS escape is decoded before a name or a value is compared, as a browser does:
/// it can spell `display`, and it can make a name that only looks like one Rail reads.
#[test]
fn css_escapes_are_decoded_before_names_and_values_are_compared() {
    for style in [
        "d\\69splay:none",
        "d\\000069splay:none",
        "d\\69 splay:none",
        "display:n\\6fne",
        "display:\\6e one",
        "displa\\y:none",
        "d\\69splay:none/*",
        "D\\49SPLAY : N\\4f NE !\\69mportant; display:block",
    ] {
        assert!(decoded(None, None, Some(style), false).2, "{style}");
    }
    for style in [
        // `\c` is a form feed: an unknown property, which a browser ignores.
        "ba\\ckground-repeat:no-repeat",
        "ba\\ckground-repeat:no-repeat; d\\isplay:block",
        "displa\\0y:none",
        "d\\D800splay:none",
        "d\\110000splay:none",
        "display\\:none",
        "display:none\\",
        "font-family:'\\5FAE'; color:red",
        "x:a\\;color:red;",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style}");
    }
    let paint = decoded(
        None,
        None,
        Some("ba\\ckground:red; c\\6flor:\\72 ed"),
        false,
    );
    assert_eq!(paint, (None, Some([255, 0, 0]), false));
    // The same decoding, seen through a name: U+FFFD for zero, a surrogate, a code point
    // past the last and a backslash the style ends in; one white space ends an escape.
    for (style, hidden) in [
        (
            "display:none;x\\0 \\d800 \\110000 y:0;\\64\r\nisplay\\3a\tx:0",
            true,
        ),
        ("display:none;\\000064isplay:block", false),
        ("display:none;\\0000640isplay:block", true),
        ("display:none;display:block\\", true),
    ] {
        assert_eq!(
            decoded(None, None, Some(style), false).2,
            hidden,
            "{style:?}"
        );
    }
}

/// Only CSS white space is trimmed (a no-break space is part of a keyword), and what an
/// escape decodes to is never trimmed and never the `!` of `!important`. Each second
/// declaration here is invalid in a browser, so the first one stands.
#[test]
fn only_css_white_space_is_trimmed_and_never_what_an_escape_decoded_to() {
    for second in [
        "display:/**/\u{a0}block",
        "display:block\u{a0}",
        "\u{a0}display:block",
        "display\u{2003}:block",
        "display:block !important\u{a0}",
        "display:block !\u{a0}important",
        "\\20 display:block",
        "display\\20 :block",
        "display:block\\20 ",
        "display:\\20 block",
        "display:block\\!important",
        "display:block \\!important",
        "display:block !important\\20 ",
    ] {
        let style = format!("display:none;{second}");
        assert!(decoded(None, None, Some(&style), false).2, "{style:?}");
    }
    for style in [
        "display:none;\t\n\r\x0c display \x0c:\n block \t! \r important \n",
        "\u{a0}display:none",
        "display:none\u{a0}",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style:?}");
    }
}

/// What `!important` and a keyword with something after it do in a browser.
#[test]
fn priority_and_whole_values_decide_which_display_stands() {
    for style in [
        "display:none !important; display:block",
        "display:block; display:none",
        "display:none; display:block foo",
        "display:none; display:block none",
        "display:none; display:block !important foo",
        "display:none; display:block !important !important",
        "display:none; display:block !",
        "display:none; display: \"block\"",
        "display:none; *display:block",
        "display:none; x display:block",
        "display:block !important; display:none !important",
    ] {
        assert!(decoded(None, None, Some(style), false).2, "{style}");
    }
    for style in [
        "display:none; display:block !important",
        "display:block !important; display:none",
        "display:block; display:none foo",
        "display:block; display:none none",
        "display:block; display:\"none\"",
        "display:block; x display:none",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style}");
    }
}

/// Where a declaration ends is decided as CSS decides it: an unquoted `url(` runs to its
/// `)` with no comment or string inside, a string ends at a line break, and a closing
/// bracket that matches nothing is only a bad token.
#[test]
fn declarations_end_where_css_ends_them() {
    for style in [
        "background:url(https://example.org/*);display:none",
        "background:URL( https://example.org/*x );display:none",
        "background:\\75rl(a/*b);display:none",
        "background:url(a\\)/*);display:none",
        "background:url('a/*');display:none",
        "background:url(a'b);display:none",
        "color:red);display:none",
        "color:red];display:none",
        "x:(a]b);display:none",
        "font-family:'abc\n;display:none",
        "font-family:\"abc\r;display:none",
        "x:#url(/* ) */);display:none",
        "background:my-url(/* ) */);display:none",
        // Only an identifier that is `url` starts a URL: in these the comment is one,
        // and swallows `display:block`.
        "display:none;background:my-url(/*);display:block;x:*/)",
        "display:none;background:#url(/*);display:block;x:*/)",
    ] {
        assert!(decoded(None, None, Some(style), false).2, "{style:?}");
    }
    for style in [
        "background:url(a;display:none",
        // The comment a wrong reading sees here would swallow `display:block`.
        "display:none;background:url(a/*);display:block;x:(*/)",
        "x:(;display:none",
        "x:[(;display:none]",
        "x:';display:none",
        "font-family:'a\\\n;display:none",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style:?}");
    }
    let paint = decoded(
        None,
        None,
        Some("background:url(x/*.png) #fff;color:red)"),
        false,
    );
    assert_eq!(paint, (None, None, false));
    let paint = decoded(None, None, Some("background:url(x/*.png);color:red"), false);
    assert_eq!(paint, (None, Some([255, 0, 0]), false));
}

/// Browsers disagree on one thing: whether what follows a `{}` block, with no `;`
/// between, is a declaration of its own. Where that would set something Rail reads,
/// the style cannot be read; everywhere else the block is only a bad declaration.
#[test]
fn a_declaration_right_after_a_brace_block_makes_the_style_unreadable() {
    for style in [
        "x{} display:none",
        "color:red{} display:none",
        "{a} color:red",
        "display:none; x{y} display:block",
        "x{}/* c */background:#fff",
    ] {
        assert_eq!(read(None, None, Some(style), false), None, "{style}");
    }
    for (style, hidden) in [
        ("{{a}} {{b}}", false),
        ("color:{c}; display:none", true),
        ("x{}; display:none", true),
        ("x{display:none}", false),
        ("x{} display:bogus", false),
        ("x{} font-size:1px", false),
        ("display:none; x{} display:none", true),
        ("x{display:none", false),
        ("x} display:none", false),
        ("x:({}) y; display:none", true),
    ] {
        let paint = read(None, None, Some(style), false);
        assert_eq!(paint.map(|p| p.2), Some(hidden), "{style}");
    }
}

/// A keyword only newer browsers know leaves an earlier `none` standing in the others.
/// A column box draws none of its content unless something makes a block of it (a
/// float, a position, a flex parent), which Rail does not read: no reading at all.
#[test]
fn a_display_not_known_everywhere_does_not_unhide_and_a_column_is_unreadable() {
    for style in [
        "display:none; display:flow",
        "display:none; display:block flow",
        "display:none; display:-webkit-box",
        "display:table-column; display:none",
        "display:none !important; display:table-column",
    ] {
        assert!(decoded(None, None, Some(style), false).2, "{style}");
    }
    for style in [
        "display:flow",
        "display:none; display:flow-root",
        "display:contents",
        "display:table-column; display:block",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style}");
    }
    // A browser that knows `revert-layer` shows these, one that does not hides them.
    for style in [
        "display:none; display:revert-layer",
        "display:none; display:Revert-Layer !important; display:block x",
        "display:block; display:none; display:revert-layer",
    ] {
        assert_eq!(read(None, None, Some(style), false), None, "{style}");
    }
    for (style, hidden) in [
        ("display:revert-layer", false),
        ("display:block; display:revert-layer", false),
        ("display:none !important; display:revert-layer", true),
        ("display:none; display:revert-layer; display:none", true),
        ("display:none; display:revert-layer; display:block", false),
        ("display:none; display:revert-layer x", true),
        ("display:none; display:revert", false),
        ("display:none; display:initial", false),
        ("display:none; display:unset", false),
    ] {
        let paint = read(None, None, Some(style), false);
        assert_eq!(paint.map(|p| p.2), Some(hidden), "{style}");
    }
    for style in [
        "display:table-column",
        "display:TABLE-COLUMN-GROUP",
        "display:none; display:table-column",
        "display:block; display:table-column; float:left",
    ] {
        assert_eq!(read(None, None, Some(style), false), None, "{style}");
    }
    // `contents` is a value of its own: what it does is the element's to say.
    for (style, on_a_control, on_svg) in [
        ("display:contents", Some(true), None),
        ("display:none; display:CONTENTS", Some(true), None),
        (
            "display:contents !important; display:block",
            Some(true),
            None,
        ),
        ("display:contents; display:block", Some(false), Some(false)),
        ("display:contents; display:none", Some(true), Some(true)),
        ("display:contents foo", Some(false), Some(false)),
    ] {
        let hidden =
            |contents| super::read(None, None, Some(style), false, contents).map(|p| p.0.2);
        assert_eq!(
            hidden(Unboxed::Children),
            Some(style.ends_with("none")),
            "{style}"
        );
        assert_eq!(hidden(Unboxed::Nothing), on_a_control, "{style}");
        assert_eq!(hidden(Unboxed::Unknown), on_svg, "{style}");
    }
    // `inherit` is a winning value of its own, which the tree resolves: here it only shows.
    for (style, winning, hidden) in [
        ("display:inherit", Winning::Inherit, false),
        ("display:none; display:Inherit", Winning::Inherit, false),
        (
            "display:none; display:inherit !important; display:block",
            Winning::Inherit,
            false,
        ),
        ("display:inherit; display:block", Winning::Other, false),
        ("display:inherit; display:none", Winning::Other, true),
        ("display:none; display:inherit x", Winning::Other, true),
        (
            "display:inherit; display:contents",
            Winning::Contents,
            false,
        ),
        ("", Winning::Other, false),
    ] {
        for contents in [Unboxed::Children, Unboxed::Nothing] {
            let read = super::read(None, None, Some(style), false, contents);
            let hidden = hidden || (winning == Winning::Contents && contents == Unboxed::Nothing);
            // A hidden element is not walked: it hands nothing down.
            let winning = if hidden { Winning::Other } else { winning };
            assert_eq!(read, Some(((None, None, hidden), winning)), "{style}");
        }
    }
    let hidden = super::read(None, None, Some("display:contents"), true, Unboxed::Unknown);
    assert_eq!(hidden.map(|read| read.0), Some((None, None, true)));
    // The `hidden` attribute hides whatever the style says, as before.
    let hidden = read(None, None, Some("display:table-column"), true);
    assert_eq!(hidden, Some((None, None, true)));
}

/// An escape is read whole wherever it stands: its hex digits and the one white space
/// after them are part of the identifier, a backslash before a line break is no escape
/// outside a string and a continuation inside one, and CR LF is one line break.
#[test]
fn escapes_and_line_breaks_are_read_whole_when_a_style_is_parted() {
    for style in [
        "background:\\75 rl(/*);display:none",
        "background:\\000075\trl(/*);display:none",
        "background:u\\72\nl(/*);display:none",
        "background:\\\nurl(/*);display:none",
        "background:\\\r\nurl(/*);display:none",
        // `aburl(` is a function, not a URL: its comment swallows `display:block`.
        "display:none;x:a\\62 url(/*);display:block;y:*/)",
        "x:'a\r\n;display:none",
        // In a string too an escape takes the line break after its digits: the string
        // goes on, and `display:block` is inside it.
        "display:none;x:'\\41\n;display:block;y:'",
        "display:none;x:'\\41\r\n;display:block;y:'",
        "display:none;x:\"\\000041\n;display:block;y:\"",
    ] {
        assert!(decoded(None, None, Some(style), false).2, "{style:?}");
    }
    for style in [
        "font-family:'a\\\r\n;display:none",
        "x:'\\41\n;display:none;y:'",
        "x:'\\41\r\n;display:none;y:'",
        "font-family:'a\\\r;display:none",
        "font-family:'a\\\x0c;display:none",
        "display:none;display:block\r",
        "display:none;\x0c\r\ndisplay\r:\x0cblock",
    ] {
        assert!(!decoded(None, None, Some(style), false).2, "{style:?}");
    }
}

/// An at-rule in a style ends at its `{}` block in every browser: what follows is a
/// declaration of its own, read as one.
#[test]
fn a_declaration_after_an_at_rule_is_read() {
    for (style, hidden) in [
        ("@media x {} display:none", true),
        ("@media x { display:none }", false),
        ("@x; display:none", true),
        ("display:none; @x {} display:block", false),
        ("@x display:none", false),
    ] {
        let paint = read(None, None, Some(style), false);
        assert_eq!(paint.map(|p| p.2), Some(hidden), "{style}");
    }
}

/// A `}` that closes nothing is skipped by some browsers, swallows the declaration it
/// stands in for others, and ends the style for the rest. Where those three readings set
/// different things, the style cannot be read.
#[test]
fn a_closing_brace_that_matches_nothing_makes_the_style_unreadable_where_it_matters() {
    for style in [
        "} display:none",
        "display:none; } display:block",
        "color:red; } color:blue",
        "} display:block !important; display:none",
        "display:none; } display:none !important; display:block",
        "} x; display:none",
        // A browser that takes each `}` for a bad token is left with the important `none`:
        // nothing may stand in for the `}` that makes `}important` a priority.
        "display:block!important;};display:none!important;}display:block!important;\
         display:block}important",
        "display:none; display:block } important",
        "display:none}",
        "display:none; display:block}",
    ] {
        assert_eq!(read(None, None, Some(style), false), None, "{style}");
    }
    for (style, hidden) in [
        ("display:none;}", true),
        ("display:block !important; } display:none", false),
        ("color:red; }", false),
        ("x} display:none", false),
        ("display:none; } font-size:1px", true),
        ("x:(}); display:none", true),
        ("x:'}'; display:none", true),
    ] {
        let paint = read(None, None, Some(style), false);
        assert_eq!(paint.map(|p| p.2), Some(hidden), "{style}");
    }
}

/// A browser puts a function's result in its place before it reads `display`, and Rail
/// does not know the result: `var(--x, none)` hides. Such a `display` is unreadable,
/// wherever it stands; in a color the declaration only sets nothing.
#[test]
fn a_function_in_a_display_value_makes_the_style_unreadable() {
    for style in [
        "display:var(--missing,none)",
        "display:VAR(--x)",
        "display:env(x, none)",
        "display:attr(data-d type(*), none)",
        "display:if(media(print): none; else: block)",
        "display:block var(--x)",
        "display:var(--x) !important",
        "display:none; display:var(--x,block)",
        "display:none !important; display:var(--x)",
        "display:var(--x); display:block",
        "d\\69splay : /**/ v\\61r(--x)",
        "display:var(",
        "x{} display:var(--x)",
        "} display:var(--x)",
    ] {
        assert_eq!(read(None, None, Some(style), false), None, "{style}");
    }
    for (style, paint) in [
        ("display:none; x-display:var(--x)", (None, None, true)),
        (
            "display:none; x:var(--x); y:{display:var(--x)}",
            (None, None, true),
        ),
        ("display:(var(--x))", (None, None, false)),
        ("display:url(x)", (None, None, false)),
        (
            "color:red; color:var(--x); background:var(--y, #fff)",
            (None, Some([255, 0, 0]), false),
        ),
    ] {
        assert_eq!(read(None, None, Some(style), false), Some(paint), "{style}");
    }
    // The `hidden` attribute hides whatever the style says, as before.
    let hidden = read(None, None, Some("display:var(--x,block)"), true);
    assert_eq!(hidden, Some((None, None, true)));
}

/// A color in a style is read from CSS tokens: an escape spells a keyword or a hex digit,
/// never a number, only CSS white space is skipped, and a function the style ends in is
/// closed there.
#[test]
fn a_style_color_is_read_from_css_tokens() {
    for (style, color) in [
        ("color:r\\65 d", Some([255, 0, 0])),
        ("color:#\\66 ff", Some([255; 3])),
        ("color:#FFF/**/!important;color:red", Some([255; 3])),
        ("color:rgb( 1 ,/**/2 , 3 )", Some([1, 2, 3])),
        ("color:rgb(1,2,3", Some([1, 2, 3])),
        ("color:\u{a0}red", None),
        ("color:red\u{2003}", None),
        ("color:rgb(\\31,2,3)", None),
        ("color:rgb(1,2,3,)", None),
        ("color:rgb(1 2 3)", None),
        ("color:rgb(+1,2,3)", None),
        ("color:rgb(1.0,2,3)", None),
        ("color:rgb(1e0,2,3)", None),
        ("color:rgb(1,2,3) x", None),
        ("color:red{}", None),
    ] {
        assert_eq!(
            decoded(None, None, Some(style), false).1,
            color,
            "{style:?}"
        );
    }
}

/// Reading a style takes time in line with its length and no stack in line with its
/// nesting, whatever it opens and never closes, and however many declarations it holds.
/// Each style here is 100,000 repeats: read in line with its length that is about a second
/// in a debug build, and read once for each repeat it is hours.
#[test]
fn deep_nesting_in_a_style_costs_no_stack_and_little_time() {
    // The last four are declarations Rail reads with no `;` between them, each of which a
    // browser that knows nested rules ends after its block.
    for open in [
        "(",
        "[",
        "{",
        "rgb(",
        "x{",
        "}",
        "{}",
        "x:(;",
        "display:x{}",
        "display:var(--x){} ",
        "color:x{}",
        "display:none}",
    ] {
        for prefix in ["", "color:", "x "] {
            let style = format!("display:none;{prefix}{}", open.repeat(100_000));
            let started = crate::provider::cpu_clock::CpuClock::start();
            let _ = read(None, None, Some(&style), false);
            let taken = started.elapsed();
            assert!(taken < std::time::Duration::from_secs(5), "{prefix}{open}");
        }
    }
}

#[test]
fn hiding_uses_boolean_attributes_and_the_last_valid_display_declaration() {
    for attrs in [
        b" HIDDEN >".as_slice(),
        b" hidden=hidden style='display:block'>",
        b" style='display:NoNe !IMPORTANT; display:block'>",
        b" style='display:inline; DISPLAY:none;display:bogus'>",
    ] {
        assert!(properties(attrs).2);
    }
    for attrs in [
        b" title=' hidden ' data-hidden=''>".as_slice(),
        b" style='display:none;display:block'>",
        b" style='display:none!important; display:inline!important'>",
        b" style='background:url(a;display:none;);x-display:none'>",
    ] {
        assert!(!properties(attrs).2);
    }
}
