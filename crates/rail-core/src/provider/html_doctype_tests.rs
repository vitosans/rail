//! The compatibility mode a browser reads a mail in, set by its doctype, and the one parsing
//! rule it changes that moves text in or out of a hidden element: in quirks mode a `table` does
//! not close an open paragraph. Every case was checked against a browser.

use super::html::html_styled;

/// A hidden paragraph left open before a table, and text inside and after that table.
const PARAGRAPH_THEN_TABLE: &str = "<p hidden>a1<table><tr><td>b1</td></tr></table>c1";

/// Whether the text inside the table and the text after it are hidden, after `prolog`.
fn hidden_after(prolog: &str) -> [bool; 2] {
    let rich = html_styled(&format!("{prolog}{PARAGRAPH_THEN_TABLE}"));
    ["b1", "c1"].map(|word| {
        rich.runs
            .iter()
            .find(|r| r.text.contains(word))
            .unwrap_or_else(|| panic!("no run holds {word} after {prolog}"))
            .style
            .hidden
    })
}

/// No doctype, a doctype after anything but white space, comments and declarations, a name
/// other than `html`, a doctype a browser flags as broken, and the legacy identifiers the HTML
/// standard lists all put a mail in quirks mode, where the table stays in the paragraph.
#[test]
fn a_table_stays_in_an_open_paragraph_in_quirks_mode() {
    for prolog in [
        "",
        "<html><!DOCTYPE html>",
        "x<!DOCTYPE html>",
        "<?xml a=\"1>2\"?><!DOCTYPE html>",
        "<!DOCTYPE html5>",
        "<!DOCTYPE html bogus>",
        "<!DOCTYPE>",
        "<!DOCTYPE html SYSTEM>",
        "<!DOCTYPE html PUBLIC>",
        "<!DOCTYPE html PUBLIC \"x\" junk>",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN>",
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\">",
        "<!doctype html public '-//w3c//dtd html 4.01 transitional//en'>",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\" \"\">",
        "<!DOCTYPE html PUBLIC \"HTML\">",
        "<!DOCTYPE html PUBLIC \"-//IETF//DTD HTML 2.0//EN\">",
        "<!DOCTYPE html SYSTEM \"http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd\">",
        "<!DOCTYPE html SYSTEM \"HTTP://WWW.IBM.COM/data/dtd/v11/ibmxhtml1-transitional.dtd\">",
    ] {
        assert_eq!(hidden_after(prolog), [true, true], "{prolog}");
    }
}

/// A standards or limited-quirks doctype, after at most a byte-order mark, white space,
/// comments and declarations, lets the table close the paragraph, so what follows shows.
#[test]
fn a_table_closes_an_open_paragraph_under_a_standards_doctype() {
    for prolog in [
        "<!DOCTYPE html>",
        "<!DOCTYPE HTML>",
        "<!DOCTYPEhtml>",
        "  \n<!doctype HTML>",
        "\u{feff}<!DOCTYPE html>",
        "<!-- x --><!DOCTYPE html>",
        "<!-- a -- b --><!DOCTYPE html>",
        "<!foo><!DOCTYPE html>",
        "<!DOCTYPE html><!DOCTYPE html PUBLIC \"HTML\">",
        "<!DOCTYPE html SYSTEM \"about:legacy-compat\">",
        "<!DOCTYPE html SYSTEM 'about:legacy-compat'>",
        "<!DOCTYPE html PUBLIC\"x\">",
        "<!DOCTYPE html PUBLIC \"x\" \"y\" junk>",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\">",
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 \
         Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">",
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\" \
         \"http://www.w3.org/TR/html4/loose.dtd\">",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD HTML 4.01 Frameset//EN\" \"x\">",
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\" \
         \"http://www.w3.org/TR/html4/strict.dtd\">",
    ] {
        assert_eq!(hidden_after(prolog), [false, false], "{prolog}");
    }
}
