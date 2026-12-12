//! The slot glyph's precedence in both sets, the one-column width of every glyph, the note
//! glyph, and the slot colour: the calendar's own with 24-bit colour, the account's otherwise or
//! when malformed.

use rail_core::calendar::model::{EventStatus, Response};
use rail_core::config::Icons;
use ratatui::style::Color;
use unicode_width::UnicodeWidthStr;

use super::fixtures::all_day;
use super::glyphs::{GridGlyphs, slot_color};
use crate::tui::theme::choice::ColorDepth;

fn slot(icons: Icons, response: Response, status: EventStatus) -> &'static str {
    let event = all_day(1, "2025-10-01", "2025-10-02", "Event");
    let event = rail_core::ops::EventSummary {
        my_response: response,
        status,
        ..event
    };
    GridGlyphs::of(icons).slot(&event)
}

#[test]
fn needs_reply_comes_first_then_tentative_then_declined_or_cancelled_then_the_dot() {
    let table = [
        (Response::NeedsAction, EventStatus::Cancelled, "?", "?"),
        (Response::Tentative, EventStatus::Cancelled, "◐", "/"),
        (Response::Declined, EventStatus::Confirmed, "✗", "x"),
        (Response::Accepted, EventStatus::Cancelled, "✗", "x"),
        (Response::Accepted, EventStatus::Confirmed, "●", "*"),
        (Response::Organizer, EventStatus::Tentative, "●", "*"),
        (Response::None, EventStatus::Confirmed, "●", "*"),
    ];
    for (response, status, unicode, ascii) in table {
        assert_eq!(
            slot(Icons::Unicode, response, status),
            unicode,
            "{response:?} {status:?}"
        );
        assert_eq!(
            slot(Icons::Ascii, response, status),
            ascii,
            "{response:?} {status:?}"
        );
    }
}

fn all(icons: Icons) -> [&'static str; 5] {
    let glyphs = GridGlyphs::of(icons);
    [
        glyphs.dot,
        glyphs.needs_reply,
        glyphs.tentative,
        glyphs.declined,
        glyphs.cursor,
    ]
}

#[test]
fn every_glyph_is_one_column_and_ascii_avoids_the_rule_and_state_characters() {
    for icons in [Icons::Unicode, Icons::Ascii] {
        for glyph in all(icons) {
            assert_eq!(glyph.width(), 1, "{glyph:?}");
        }
    }
    assert_eq!(GridGlyphs::of(Icons::Unicode).cursor, "▸");
    for glyph in all(Icons::Ascii) {
        assert!(glyph.is_ascii(), "{glyph:?}");
        assert!(!["~", "!", "|", "-", "+"].contains(&glyph), "{glyph:?}");
    }
}

/// The note mark is mail's draft glyph in Unicode and `=` in ASCII, which no other grid glyph,
/// rule or state character uses.
#[test]
fn the_note_glyph_is_a_pencil_in_unicode_and_an_equals_sign_in_ascii() {
    let unicode = GridGlyphs::of(Icons::Unicode).note;
    let ascii = GridGlyphs::of(Icons::Ascii).note;

    assert_eq!((unicode, ascii), ("✎", "="));
    assert_eq!((unicode.width(), ascii.width()), (1, 1));
    assert!(!all(Icons::Ascii).contains(&ascii));
}

#[test]
fn the_slot_takes_the_calendar_colour_only_with_24_bit_colour() {
    let account = Color::Indexed(4);
    assert_eq!(
        slot_color(Some("#1a73e8"), ColorDepth::TrueColor, account),
        Color::Rgb(0x1a, 0x73, 0xe8)
    );
    assert_eq!(
        slot_color(Some("#1a73e8"), ColorDepth::Ansi, account),
        account
    );
    assert_eq!(slot_color(None, ColorDepth::TrueColor, account), account);
    for malformed in ["1a73e8", "#1a73e", "#1a73e8ff", "#gggggg", "blue"] {
        assert_eq!(
            slot_color(Some(malformed), ColorDepth::TrueColor, account),
            account,
            "{malformed}"
        );
    }
}
