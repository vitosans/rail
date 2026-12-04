//! The answer box's invitation form: its rows (the organizer in place of the calendar, no scope
//! switch, the notes and the recipient or warning block), its height, each part's theme role,
//! and the order rows go in on a short screen: the address and the hint last of all, the
//! lead-in from the top, and a stored event's line outlasting the email's summary.

use crossterm::event::KeyCode;
use rail_core::calendar::model::Answer;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Style};

use super::{AnswerBox, Command, InvitationForm, ModalOutcome, RecipientBlock};
use crate::tui::test_util::{key, render_lines};
use crate::tui::text::wrap;
use crate::tui::theme::Theme;

const SUMMARY: &str = "Budget sync";
const WHEN: &str = "Wed 8 Oct 2025, 08:30 to 09:00";
const ORGANIZER: &str = "Organizer: sam@example.com";
const ANSWER: &str = "Your answer: none in Rail yet";
const KEYS: &str = "a accept   t tentative   d decline";
const NOTE_KEYS: &str = "A, T or D: the same, with a note";
const LEAD: [&str; 2] = [
    "If Google Calendar does not have this event, Rail",
    "emails your answer to:",
];
const ADDRESS: &str = "sam@example.com";
/// Too long for one row and without a space, so it wraps by columns.
const LONG_ADDRESS: &str =
    "quarterly-planning-and-budget-review-group-for-the-whole-region@calendar.example.com";
const WARNING: &str = "Microsoft 365 has not put this invitation on your calendar. Rail may \
                       not be able to answer it.";
const STORED: &str = "On your calendar: Wed 8 Oct 2025, 09:30 to 10:00  Q3 budget review";
const UNVERIFIED: &str = "The organizer's address was not verified by the receiving server; \
                          check the meeting before answering.";
const HINT: &str = "Esc cancel";
/// 56 wide, so 54 columns of text.
const BOX_WIDTH: u16 = 56;
const TEXT_COLS: usize = 54;
/// The Google box's height: 7 rows, the lead-in's 2, the address, a blank row, the hint and
/// the border.
const GOOGLE_HEIGHT: u16 = 14;
/// With no block and no notes: rows 1 to 7, a blank row, the hint and the border.
const BARE_HEIGHT: u16 = 11;

fn form(notes: &[&str], block: Option<RecipientBlock>) -> AnswerBox {
    AnswerBox::invitation(InvitationForm {
        summary: SUMMARY.to_string(),
        when: Some(WHEN.to_string()),
        organizer: Some(ORGANIZER.to_string()),
        answer: ANSWER.to_string(),
        notes: notes.iter().map(|note| (*note).to_string()).collect(),
        block,
    })
}

fn google(address: &str) -> AnswerBox {
    form(&[], Some(RecipientBlock::Email(address.to_string())))
}

fn drawn(answer_box: &AnswerBox, width: u16, height: u16) -> Vec<String> {
    render_lines(width, height, |frame| {
        answer_box.render(frame, frame.area(), &Theme::default());
    })
}

/// The box drawn alone, 56 wide, its rows inside the border with the border cut off.
fn inside(answer_box: &AnswerBox, height: u16) -> Vec<String> {
    drawn(answer_box, BOX_WIDTH, height)
        .iter()
        .skip(1)
        .take(usize::from(height.saturating_sub(2)))
        .map(|row| row.trim_matches('│').trim_end().to_string())
        .collect()
}

/// How tall the box draws itself on a screen with room to spare.
fn height_of(answer_box: &AnswerBox) -> usize {
    let rows = drawn(answer_box, BOX_WIDTH, 40);
    let top = rows.iter().position(|row| row.starts_with('┌')).unwrap();
    let bottom = rows.iter().position(|row| row.starts_with('└')).unwrap();
    bottom - top + 1
}

fn buffer(answer_box: &AnswerBox, height: u16, theme: &Theme) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(BOX_WIDTH, height)).unwrap();
    terminal
        .draw(|frame| answer_box.render(frame, frame.area(), theme))
        .unwrap();
    terminal.backend().buffer().clone()
}

/// True when every row of `wanted` is drawn, whole, in `rows`.
fn all_drawn(rows: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|row| rows.contains(row))
}

#[test]
fn the_google_form_names_the_organizer_and_where_an_emailed_answer_goes() {
    let rows = inside(&google(ADDRESS), GOOGLE_HEIGHT);
    let expected = [
        SUMMARY, WHEN, ORGANIZER, ANSWER, "", KEYS, NOTE_KEYS, LEAD[0], LEAD[1], ADDRESS, "", HINT,
    ];
    assert_eq!(rows, expected);
    assert_eq!(height_of(&google(ADDRESS)), usize::from(GOOGLE_HEIGHT));
}

#[test]
fn with_no_block_and_no_notes_the_box_is_eleven_rows() {
    let bare = form(&[], None);
    let rows = inside(&bare, BARE_HEIGHT);
    let expected = [
        SUMMARY, WHEN, ORGANIZER, ANSWER, "", KEYS, NOTE_KEYS, "", HINT,
    ];
    assert_eq!(rows, expected);
    assert_eq!(height_of(&bare), usize::from(BARE_HEIGHT));
}

#[test]
fn a_warning_and_the_notes_wrap_at_the_boxs_text_columns() {
    let warned = form(
        &[STORED, UNVERIFIED],
        Some(RecipientBlock::Warning(WARNING.into())),
    );
    let notes: Vec<String> = [STORED, UNVERIFIED]
        .iter()
        .flat_map(|note| wrap(note, TEXT_COLS))
        .collect();
    let warning = wrap(WARNING, TEXT_COLS);
    let height = height_of(&warned);
    assert_eq!(height, 11 + notes.len() + warning.len());
    let rows = inside(&warned, u16::try_from(height).unwrap());
    assert_eq!(rows[7..7 + notes.len()], notes[..]);
    assert_eq!(rows[7 + notes.len()..rows.len() - 2], warning[..]);
}

#[test]
fn a_long_address_wraps_whole_and_is_never_cut() {
    let long = google(LONG_ADDRESS);
    let height = height_of(&long);
    let rows = inside(&long, u16::try_from(height).unwrap());
    let address = &rows[9..rows.len() - 2];
    assert_eq!(address.len(), 2, "{rows:?}");
    assert_eq!(address.concat(), LONG_ADDRESS);
}

#[test]
fn s_does_nothing_and_the_keys_answer_what_the_invitation_covers() {
    let mut invitation = google(ADDRESS);
    let before = inside(&invitation, GOOGLE_HEIGHT);
    assert_eq!(invitation.key(key(KeyCode::Char('s'))), ModalOutcome::Stay);
    assert_eq!(inside(&invitation, GOOGLE_HEIGHT), before, "no scope row");
    let accept = Command::Answer {
        answer: Answer::Accepted,
        series: false,
        note: None,
    };
    let outcome = invitation.key(key(KeyCode::Char('a')));
    assert_eq!(outcome, ModalOutcome::Run(accept));
    let noted = Command::AnswerNote {
        answer: Answer::Declined,
        series: false,
    };
    assert_eq!(
        invitation.key(key(KeyCode::Char('D'))),
        ModalOutcome::Run(noted)
    );
    assert_eq!(invitation.key(key(KeyCode::Esc)), ModalOutcome::Close);
}

/// The text role is given a colour of its own, so a part drawn with no style at all cannot
/// pass for it.
#[test]
fn the_recipient_rows_are_text_and_the_notes_muted() {
    let theme = Theme {
        text: Style::new().fg(Color::Green),
        ..Theme::default()
    };
    let muted = theme.muted.fg.unwrap();
    let google = buffer(&google(ADDRESS), GOOGLE_HEIGHT, &theme);
    // Inside the border: the summary is row 1, the lead-in rows 8 and 9, the address row 10.
    for y in [1, 8, 9, 10] {
        assert_eq!(google[(1, y)].fg, Color::Green, "row {y}");
    }
    for y in [2, 3, 4, 12] {
        assert_eq!(google[(1, y)].fg, muted, "row {y}");
    }
    let noted = form(&[UNVERIFIED], None);
    let height = u16::try_from(height_of(&noted)).unwrap();
    let noted = buffer(&noted, height, &theme);
    assert_eq!(noted[(1, 8)].fg, muted, "the note");
    assert_eq!(noted[(1, 9)].fg, muted, "its second row");
}

#[test]
fn on_a_short_screen_the_address_and_the_hint_go_last() {
    let google = google(ADDRESS);
    let twelve = [
        SUMMARY, WHEN, ORGANIZER, ANSWER, KEYS, LEAD[0], LEAD[1], ADDRESS, "", HINT,
    ];
    assert_eq!(inside(&google, 12), twelve, "row 7 and row 5 go first");
    assert_eq!(inside(&google, 6), [LEAD[0], LEAD[1], ADDRESS, HINT]);
    assert_eq!(
        inside(&google, 5),
        [LEAD[1], ADDRESS, HINT],
        "the lead-in from the top"
    );
    assert_eq!(inside(&google, 4), [ADDRESS, HINT]);
    assert_eq!(inside(&google, 3), [HINT]);
}

/// At every height of `answer_box`, the hint is the last row, and while any row above the
/// address `of` is drawn, every row of the address is drawn whole.
fn assert_address_never_left_out(answer_box: &AnswerBox, of: &str) {
    let address = wrap(of, TEXT_COLS);
    // One of the address's rows, whole or cut short with `…`.
    let of_address = |row: &&String| {
        let cut = row.strip_suffix('…');
        (address.iter()).any(|whole| whole == *row || cut.is_some_and(|c| whole.starts_with(c)))
    };
    let full = u16::try_from(height_of(answer_box)).unwrap();
    for height in 3..=full {
        let rows = inside(answer_box, height);
        assert_eq!(rows.last().map(String::as_str), Some(HINT), "{height}");
        let others = (rows.iter()).filter(|row| !row.is_empty() && *row != HINT);
        let above = others.filter(|row| !of_address(row)).count();
        if above > 0 {
            assert!(all_drawn(&rows, &address), "{height}: {rows:?}");
        }
    }
}

/// The address is never left out while a row above it is drawn, at every height and with an
/// address that takes two rows.
#[test]
fn an_address_is_never_left_out_while_any_row_above_it_is_drawn() {
    assert_address_never_left_out(&google(LONG_ADDRESS), LONG_ADDRESS);
}

/// With the unverified warning as a note, the notes go before the address does.
#[test]
fn with_a_note_the_address_is_kept_and_the_note_cut() {
    let noted = form(&[UNVERIFIED], Some(RecipientBlock::Email(ADDRESS.into())));
    let note = wrap(UNVERIFIED, TEXT_COLS);
    let five = [format!("{}…", note[0]), ADDRESS.into(), HINT.into()];
    assert_eq!(inside(&noted, 5), five);
    assert_eq!(inside(&noted, 4), [ADDRESS, HINT]);
    assert_address_never_left_out(&noted, ADDRESS);
}

/// Below the room for every row, the plain Google box leaves out its answer, then when it is,
/// the organizer, the blank row above the hint, the summary and the keys, in that order.
#[test]
fn the_google_box_leaves_out_its_rows_in_order() {
    /// `head`, the lead-in and the address, the blank row when `gap`, and the hint.
    fn rows(head: &[&'static str], gap: bool) -> Vec<&'static str> {
        let gap: &[&str] = if gap { &[""] } else { &[] };
        [head, &[LEAD[0], LEAD[1], ADDRESS], gap, &[HINT]].concat()
    }
    let google = google(ADDRESS);
    assert_eq!(
        inside(&google, 11),
        rows(&[SUMMARY, WHEN, ORGANIZER, KEYS], true)
    );
    assert_eq!(inside(&google, 10), rows(&[SUMMARY, ORGANIZER, KEYS], true));
    assert_eq!(inside(&google, 9), rows(&[SUMMARY, KEYS], true));
    assert_eq!(inside(&google, 8), rows(&[SUMMARY, KEYS], false));
    assert_eq!(inside(&google, 7), rows(&[KEYS], false));
}

/// A failed answer's words are longer than a row: its row is cut with `…`, never wrapped, so
/// the box keeps its height.
#[test]
fn a_long_answer_keeps_one_row_cut_with_an_ellipsis() {
    let failed = "Your answer: accepted (not sent, see :errors in the calendar)";
    let answered = AnswerBox::invitation(InvitationForm {
        summary: SUMMARY.to_string(),
        when: Some(WHEN.to_string()),
        organizer: Some(ORGANIZER.to_string()),
        answer: failed.to_string(),
        notes: Vec::new(),
        block: Some(RecipientBlock::Email(ADDRESS.to_string())),
    });
    assert_eq!(height_of(&answered), usize::from(GOOGLE_HEIGHT));
    let rows = inside(&answered, GOOGLE_HEIGHT);
    assert!(rows[3].ends_with('…'), "{rows:?}");
    assert!(
        failed.starts_with(rows[3].trim_end_matches('…')),
        "{rows:?}"
    );
    assert_eq!(rows[4], "", "{rows:?}");
}

/// Below the address's own height, it is cut as a confirmation cuts.
#[test]
fn with_room_for_less_than_the_address_its_last_row_shown_ends_in_an_ellipsis() {
    let rows = inside(&google(LONG_ADDRESS), 4);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].ends_with('…'), "{rows:?}");
    assert!(LONG_ADDRESS.starts_with(rows[0].trim_end_matches('…')));
    assert_eq!(rows[1], HINT);
}

/// A warning block is the kept part too: drawn last and cut from the bottom.
#[test]
fn a_warning_is_kept_last_and_cut_from_the_bottom_with_an_ellipsis() {
    let warned = form(&[], Some(RecipientBlock::Warning(WARNING.into())));
    let warning = wrap(WARNING, TEXT_COLS);
    let mut five = warning.clone();
    five.push(HINT.to_string());
    assert_eq!(inside(&warned, 5), five);
    let four = inside(&warned, 4);
    assert_eq!(four[0], format!("{}…", warning[0]));
    assert_eq!(four[1], HINT);
}

/// With a stored event, its line outlasts the email's summary.
#[test]
fn a_stored_events_line_outlasts_the_emails_summary() {
    let hit = form(&[STORED], None);
    let stored = wrap(STORED, TEXT_COLS);
    let full = u16::try_from(height_of(&hit)).unwrap();
    let mut summary_gone_first = false;
    for height in 3..full {
        let rows = inside(&hit, height);
        let has_summary = rows.iter().any(|row| row == SUMMARY);
        if has_summary {
            assert!(all_drawn(&rows, &stored), "{height}: {rows:?}");
        }
        summary_gone_first |= !has_summary && all_drawn(&rows, &stored);
    }
    assert!(
        summary_gone_first,
        "some height drops the summary and keeps the line"
    );
}

#[test]
fn the_form_draws_in_tiny_areas_without_panicking() {
    let long = google(LONG_ADDRESS);
    for (width, height) in [(0, 24), (1, 24), (56, 3), (1, 1), (2, 2), (0, 0)] {
        let rows = drawn(&long, width, height);
        assert_eq!(rows.len(), usize::from(height), "{width}x{height}");
    }
    for (width, height) in [(1, 24), (1, 1), (2, 2)] {
        let text = drawn(&long, width, height).concat();
        let border = |c: char| c == ' ' || "┌┐└┘─│".contains(c);
        assert!(text.chars().all(border), "{width}x{height}: {text:?}");
    }
    assert_eq!(drawn(&long, 2, 2), ["┌┐", "└┘"]);
    let three = drawn(&long, 56, 3);
    assert!(three[1].contains(HINT), "{three:?}");
}

#[test]
fn a_long_organizer_wraps_whole_and_is_never_cut() {
    let organizer = format!("Organizer: {LONG_ADDRESS}");
    let invitation = AnswerBox::invitation(InvitationForm {
        summary: SUMMARY.to_string(),
        when: Some(WHEN.to_string()),
        organizer: Some(organizer.clone()),
        answer: ANSWER.to_string(),
        notes: Vec::new(),
        block: None,
    });
    let wrapped: Vec<String> = (wrap(&organizer, TEXT_COLS).iter())
        .map(|row| row.trim_end().to_string())
        .collect();
    assert!(wrapped.len() > 1, "{wrapped:?}");

    let height = height_of(&invitation);
    let rows = inside(&invitation, u16::try_from(height).unwrap());

    assert_eq!(height, usize::from(BARE_HEIGHT) - 1 + wrapped.len());
    assert_eq!(rows[2..2 + wrapped.len()], wrapped[..], "{rows:?}");
}
