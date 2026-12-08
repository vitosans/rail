//! `rail calendar note`: what `<WHEN>` reads as, how a note is named in each line, the
//! decisions of the flows, as pure functions, and what the docs and `--help` say of notes.

use std::io;
use std::path::Path;

use clap::CommandFactory;
use color_eyre::eyre::eyre;
use jiff::civil::{Date, date};
use rail_core::ops::notes::digest;
use rail_core::ops::{MAX_NOTE_BYTES, NOTE_TOO_LARGE, NoteBody, OpError, Untrusted};

use super::*;
use crate::cli::Cli;
use crate::cmd::account::error_text;
use crate::cmd::calendar::invitations::tests::docs_page;
use crate::tui::note_file::LEFTOVER_MARGIN;

#[path = "notes_file_input_tests.rs"]
mod file_input;

/// Wednesday 2 December 2026.
const DEC_2: Date = date(2026, 12, 2);
/// What a signal, or a declined question, says before a save was sent.
const KEPT: &str = "nothing was saved; what you wrote opens the next time you edit this note";

/// `text` read on `today`, its error as text.
fn read_on(text: &str, today: Date) -> Result<When, String> {
    parse_when(text, || Ok(today)).map_err(|error| error.to_string())
}

/// `text` read where the system zone has no name: only a day form needs one.
fn read_without_a_zone(text: &str) -> Result<When, String> {
    let no_name = || Err(eyre!("the system time zone has no IANA name"));
    parse_when(text, no_name).map_err(|error| error.to_string())
}

fn summary(text: &str) -> Untrusted<String> {
    Untrusted::new(text.to_string())
}

#[test]
fn digits_or_a_hash_and_digits_are_an_event_and_need_no_zone() {
    assert_eq!(read_without_a_zone("812"), Ok(When::Event(812)));
    assert_eq!(read_without_a_zone("#812"), Ok(When::Event(812)));
}

#[test]
fn a_lowercase_k_and_digits_are_a_kept_note_and_need_no_zone() {
    assert_eq!(read_without_a_zone("k5"), Ok(When::Note(5)));
    assert_eq!(read_without_a_zone("k0"), Ok(When::Note(0)));
}

/// As `show 0` is: no stored event has a number below one, so it is refused before any request,
/// in the daemon's words. A note id of 0 is left to the daemon.
#[test]
fn an_event_number_below_one_is_refused_in_the_daemons_words() {
    for zero in ["0", "#0", "000"] {
        let refused = Err("no calendar event #0".to_string());
        assert_eq!(read_without_a_zone(zero), refused, "{zero}");
    }
}

#[test]
fn anything_else_is_a_day_as_the_go_to_prompt_reads_it() {
    let nov_30 = date(2026, 11, 30);
    assert_eq!(read_on("2026-12-02", nov_30), Ok(When::Day(DEC_2)));
    let past = Ok(When::Day(date(2025, 1, 7)));
    assert_eq!(read_on("2025-01-07", nov_30), past);
    assert_eq!(read_on("today", DEC_2), Ok(When::Day(DEC_2)));
    assert_eq!(read_on("dec 2", nov_30), Ok(When::Day(DEC_2)));
}

/// A day without a year is the next one, today included.
#[test]
fn a_day_without_a_year_is_the_next_one() {
    assert_eq!(read_on("dec 2", DEC_2), Ok(When::Day(DEC_2)));
    let next = read_on("dec 2", date(2026, 12, 3));
    assert_eq!(next, Ok(When::Day(date(2027, 12, 2))));
}

#[test]
fn a_day_form_where_the_zone_has_no_name_says_so() {
    let refused = Err("the system time zone has no IANA name".to_string());
    assert_eq!(read_without_a_zone("today"), refused);
}

/// An uppercase `K` is not a note id, a number past `i64` not an event, and neither is a day.
#[test]
fn what_reads_as_none_of_the_three_is_refused_with_the_input() {
    let texts = [
        "K5",
        "99999999999999999999",
        "k",
        "#",
        "k5x",
        "812a",
        "next month",
    ];
    for text in texts {
        let words = format!("not a day, an event id or a note id: {text}");
        assert_eq!(read_on(text, DEC_2), Err(words));
    }
}

#[test]
fn the_refused_input_is_escaped() {
    let refused = read_on("a\u{1b}[2Jb", DEC_2);

    let words = "not a day, an event id or a note id: a\\u{1b}[2Jb";
    assert_eq!(refused, Err(words.to_string()));
}

/// One `#` may lead an event's number; a second is not part of it.
#[test]
fn a_second_hash_is_not_an_event() {
    let words = "not a day, an event id or a note id: ##812";

    assert_eq!(read_on("##812", DEC_2), Err(words.to_string()));
}

/// An event's number is digits alone: a sign, which a number may carry, is not one.
#[test]
fn a_signed_number_is_not_an_event() {
    let words = "not a day, an event id or a note id: +812";

    assert_eq!(read_on("+812", DEC_2), Err(words.to_string()));
}

#[test]
fn the_canonical_forms_are_the_date_the_number_and_k_with_the_id() {
    assert_eq!(canonical(When::Day(DEC_2)), "2026-12-02");
    assert_eq!(canonical(When::Event(812)), "812");
    assert_eq!(canonical(When::Note(5)), "k5");
}

#[test]
fn a_days_note_is_named_by_its_day() {
    let day = label(When::Day(DEC_2), None);

    assert_eq!(day.name(), "the note for Wed 2026-12-02");
    assert_eq!(day.saved(), "Saved the note for Wed 2026-12-02.");
    assert_eq!(day.removed(), "Removed the note for Wed 2026-12-02.");
    assert_eq!(day.question(), "Remove the note for Wed 2026-12-02? [y/N] ");
    assert_eq!(day.no_note(), "there is no note for Wed 2026-12-02");
}

#[test]
fn an_events_note_is_named_by_its_summary_and_number() {
    let event = label(When::Event(812), Some(&summary("Budget sync")));

    assert_eq!(event.name(), "your note on \"Budget sync\" (#812)");
    assert_eq!(event.saved(), "Saved your note on \"Budget sync\" (#812).");
    assert_eq!(
        event.removed(),
        "Removed your note on \"Budget sync\" (#812)."
    );
    let question = "Remove your note on \"Budget sync\" (#812)? [y/N] ";
    assert_eq!(event.question(), question);
    assert_eq!(
        event.no_note(),
        "there is no note on \"Budget sync\" (#812)"
    );
}

#[test]
fn a_kept_note_is_named_by_its_summary_and_id() {
    let kept = label(When::Note(5), Some(&summary("Weekly sync")));

    assert_eq!(kept.name(), "your note on \"Weekly sync\" (k5)");
    assert_eq!(kept.saved(), "Saved your note on \"Weekly sync\" (k5).");
    assert_eq!(kept.removed(), "Removed your note on \"Weekly sync\" (k5).");
    assert_eq!(
        kept.question(),
        "Remove your note on \"Weekly sync\" (k5)? [y/N] "
    );
}

/// A summary is escaped and cut to 40 characters, and an empty or absent one is `(no title)`.
#[test]
fn a_summary_is_escaped_cut_and_titled_when_empty() {
    let long = "A".repeat(60);
    let cut = format!("your note on \"{}…\" (#812)", "A".repeat(39));

    assert_eq!(label(When::Event(812), Some(&summary(&long))).name(), cut);
    let escaped = label(When::Event(812), Some(&summary("Sync\u{1b}[2J\u{202e}"))).name();
    assert_eq!(escaped, "your note on \"Sync\\u{1b}[2J\\u{202e}\" (#812)");
    let untitled = "your note on \"(no title)\" (k5)";
    assert_eq!(label(When::Note(5), Some(&summary(""))).name(), untitled);
    assert_eq!(label(When::Note(5), None).name(), untitled);
}

/// Note 7 of "Retro" holding `text`.
fn body(text: &str) -> NoteBody {
    NoteBody {
        text: text.to_string(),
        digest: digest(text),
        updated_at: 0,
        note_id: Some(7),
        summary: Some(summary("Retro")),
    }
}

/// `--file -` for the note of `when`, with `input` on standard input.
fn piped(input: impl io::Read, when: When) -> Result<String, String> {
    file_note(Path::new("-"), input, when).map_err(|error| error.to_string())
}

/// A standard input that cannot be read.
struct Broken;

impl io::Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("the pipe broke"))
    }
}

#[test]
fn a_pipe_is_read_as_a_note_normalised() {
    let read = piped(&b"\xef\xbb\xbfPlan\r\nAgenda  \n\n"[..], When::Day(DEC_2));

    assert_eq!(read, Ok("Plan\nAgenda".to_string()));
}

/// The cap leaves room for whitespace the size rule trims; a byte past it is refused unread.
#[test]
fn a_full_note_with_trailing_space_is_piped_and_a_byte_past_the_cap_is_refused() {
    let full = format!(
        "{}{}",
        "a".repeat(MAX_NOTE_BYTES),
        " ".repeat(LEFTOVER_MARGIN)
    );
    let refused = Err(NOTE_TOO_LARGE.to_string());

    assert_eq!(
        piped(full.as_bytes(), When::Day(DEC_2)),
        Ok("a".repeat(MAX_NOTE_BYTES))
    );
    let past_the_cap = format!("{full} ");
    assert_eq!(piped(past_the_cap.as_bytes(), When::Day(DEC_2)), refused);
    let a_byte_more = "a".repeat(MAX_NOTE_BYTES + 1);
    assert_eq!(piped(a_byte_more.as_bytes(), When::Day(DEC_2)), refused);
}

#[test]
fn a_pipe_that_is_not_utf8_or_cannot_be_read_is_refused_in_its_words() {
    let not_utf8 = Err("The note is not UTF-8 text.".to_string());

    assert_eq!(piped(&b"Plan \xff"[..], When::Day(DEC_2)), not_utf8);
    let broken = Err("Could not read standard input: the pipe broke".to_string());
    assert_eq!(piped(Broken, When::Day(DEC_2)), broken);
}

#[test]
fn an_empty_text_is_refused_with_the_command_that_removes_the_note() {
    let words = "the file is empty; to remove a note, run `rail calendar note 2026-12-02 --remove` \
                 in a terminal";

    assert_eq!(
        piped(&b" \n\n"[..], When::Day(DEC_2)),
        Err(words.to_string())
    );
    let kept = Err(words.replace("2026-12-02", "k5"));
    assert_eq!(piped(&b""[..], When::Note(5)), kept);
}

#[test]
fn a_path_is_read_back_as_the_editors_file_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.md");
    std::fs::write(&path, "Plan\r\n").unwrap();
    let read = |path: &Path| {
        let unused = &b"from the pipe"[..];
        file_note(path, unused, When::Event(812)).map_err(|error| error.to_string())
    };

    assert_eq!(read(&path), Ok("Plan".to_string()));
    let missing = read(&dir.path().join("missing.md")).unwrap_err();
    assert!(
        missing.starts_with("Could not read the note file: "),
        "{missing}"
    );
    let not_regular = Err("The note file is not a regular file.".to_string());
    assert_eq!(read(dir.path()), not_regular);
}

/// `--print` and `--file -` round-trip: lines, tabs and format characters stay.
#[test]
fn print_keeps_lines_tabs_and_format_characters_and_escapes_other_controls() {
    let text = "Plan\n\tGrüße 😀 \u{202e}\nend\u{1b}[2J\u{7}";

    let printed = "Plan\n\tGrüße 😀 \u{202e}\nend\\u{1b}[2J\\u{7}\n";
    assert_eq!(print_text(text), printed);
}

#[test]
fn a_shown_line_escapes_what_hides_or_breaks_and_keeps_a_tab_and_the_users_text() {
    let line = "\tGrüße 😀 \u{1b}[2J \u{202e}x \u{2066}y \u{2028}z";

    let shown = "\tGrüße 😀 \\u{1b}[2J \\u{202e}x \\u{2066}y \\u{2028}z";
    assert_eq!(shown_line(line), shown);
}

#[test]
fn the_terminal_refusals_and_the_decline_say_what_to_do() {
    let editor = "rail calendar note opens your editor, so it needs a terminal; pass --file PATH or \
                  --file - to set the note, or --print to read it";
    let remove = "refusing to remove a note without asking: stdin and stdout are not both a \
                  terminal; nothing was removed\nhint: run `rail calendar note … --remove` yourself \
                  in a terminal";

    assert_eq!(NOTE_EDITOR_NOT_A_TERMINAL, editor);
    assert_eq!(NOTE_REMOVE_NOT_A_TERMINAL, remove);
    assert_eq!(NOTHING_REMOVED, "nothing was removed");
}

#[test]
fn a_removal_answered_removed_is_done() {
    let day = NoteTarget::Day {
        day: "2026-12-02".to_string(),
    };

    let done = removal(Ok(NoteSetOutcome::Removed), &day, None, "2026-12-02");
    assert_eq!(done, Removal::Done);
}

/// `Saved` cannot answer an empty text; it is read as a change too.
#[test]
fn a_removal_that_finds_the_note_changed_says_to_run_it_again() {
    let event = NoteTarget::Event { id: 812 };
    let words = "the note changed while you answered; nothing was removed; run `rail calendar note \
                 812 --remove` again";

    let current = Some(body("Other"));
    let stale = removal(
        Ok(NoteSetOutcome::Stale { current }),
        &event,
        Some(7),
        "812",
    );
    assert_eq!(stale, Removal::Refused(words.to_string()));
    let saved = Ok(NoteSetOutcome::Saved {
        digest: digest("Other"),
    });
    assert_eq!(
        removal(saved, &event, Some(7), "812"),
        Removal::Refused(words.to_string())
    );
}

/// The event left Rail after the read: its note is removed by its own id, once.
#[test]
fn an_events_removal_not_found_is_sent_once_more_to_its_note() {
    let event = NoteTarget::Event { id: 812 };
    let left = Err(OpError::not_found("no calendar event #812"));

    let again = removal(left, &event, Some(7), "812");
    assert_eq!(again, Removal::Again(NoteTarget::Note { id: 7 }));
    let missing = Err(OpError::not_found("no note k7"));
    let refused = removal(missing, &NoteTarget::Note { id: 7 }, Some(7), "812");
    assert_eq!(refused, Removal::Refused("no note k7".to_string()));
}

#[test]
fn another_daemon_error_refuses_a_removal_as_report_words_it() {
    let error = OpError::internal("the store is busy").with_hint("try again");
    let words = error_text(&error);

    let refused = removal(Err(error), &NoteTarget::Note { id: 7 }, Some(7), "k7");
    assert_eq!(refused, Removal::Refused(words));
}

/// Only an event that left Rail sends its removal to the note; any other error refuses it.
#[test]
fn another_daemon_error_refuses_an_events_removal_rather_than_send_it_again() {
    let error = OpError::internal("the store is busy");
    let words = error_text(&error);

    let refused = removal(Err(error), &NoteTarget::Event { id: 812 }, Some(7), "812");
    assert_eq!(refused, Removal::Refused(words));
}

/// A save counts as sent while its request is out; the words say what may have landed.
#[test]
fn a_signal_says_whether_the_save_or_the_removal_may_have_landed() {
    let saved = "the note may already be saved; `rail calendar note k5 --print` shows it";
    let removed =
        "the note may already be removed; `rail calendar note 2026-12-02 --print` shows it";

    assert_eq!(interrupted_words(false, false, "k5"), KEPT);
    assert_eq!(interrupted_words(false, true, "k5"), KEPT);
    assert_eq!(interrupted_words(true, false, "k5"), saved);
    assert_eq!(interrupted_words(true, true, "2026-12-02"), removed);
}

/// The calendar page explains notes, and what the calendar screen shows of them, in a section of
/// their own before "Turning it off", whose list of what stays names them.
#[test]
fn the_calendar_page_explains_notes_and_that_turning_it_off_keeps_them() {
    let page = docs_page("calendar.md");
    let (notes, off) = (page.find("## Notes "), page.find("## Turning it off "));
    let contents = "- [Notes](#notes) - [Turning it off](#turning-it-off)";

    assert!(page.contains(contents), "the contents lack `{contents}`");
    assert!(
        notes.is_some() && notes < off,
        "no Notes section before Turning it off"
    );
    let section = &page[notes.unwrap_or_default()..off.unwrap_or_default()];
    let words = [
        "rail calendar note <when> [--file <path>|- | --remove | --print]",
        "never sent to Google or Microsoft",
        "`k5`",
        "Save yours over it? [y/N]",
        "opened the text from your last editor session",
        KEPT,
        "**In the calendar screen.**",
        "put `✎` on the line of a day",
    ];
    for words in words {
        assert!(section.contains(words), "the Notes section lacks `{words}`");
    }
    let kept = "your notes; a note on one of its events becomes a kept note";
    assert!(
        page[off.unwrap_or_default()..].contains(kept),
        "Turning it off lacks `{kept}`"
    );
}

/// The Notes section tells how the calendar screen writes a note: `a`, the notices, where a text
/// Rail cannot save stays, the keys that wait for a save, and `z`; the key bar sentences name
/// `a note`, and the README and the changelog say that `a` writes one.
#[test]
fn the_docs_tell_how_the_calendar_screen_writes_a_note() {
    let page = docs_page("calendar.md");
    let (notes, off) = (page.find("## Notes "), page.find("## Turning it off "));
    let section = &page[notes.unwrap_or_default()..off.unwrap_or_default()];
    let words = [
        "**Writing a note in the calendar screen.**",
        "`Esc` then `a`",
        "`added a note to \"Budget sync\"`",
        "followed by ` · z undoes`",
        "Finish the note being saved first.",
        "The event is not in Rail now, so nothing was removed. Edit its note again to remove it.",
        "What you wrote is in …",
        "`too late to undo`",
        "`could not move …: …`",
    ];
    for words in words {
        assert!(section.contains(words), "the Notes section lacks `{words}`");
    }
    let page_words = [
        "`n new`, `a note`, `w week` or `m month`",
        "`J/K event a note g j join q back ? help`",
        "[note saves](#notes)",
    ];
    for words in page_words {
        assert!(page.contains(words), "docs/calendar.md lacks `{words}`");
    }
    let (readme, changelog) = (docs_page("../README.md"), docs_page("../CHANGELOG.md"));
    let writes = "`a` writes one in the calendar screen";
    assert!(readme.contains(writes), "README.md lacks `{writes}`");
    let entry = changelog
        .split(" - **")
        .find(|e| e.starts_with("Private calendar notes.**"));
    let sentence = "`a` writes a note in your editor, and `z` undoes a save.";
    let told = entry.is_some_and(|entry| entry.contains(sentence));
    assert!(told, "the changelog's notes entry lacks `{sentence}`");
}

/// The Notes section tells how `a` opens a kept note: the chooser's title, rows and keys, the save
/// by the note's own number, that `z` cannot undo a kept note's removal, that the box's first row
/// writes the day's note on a day with only kept notes, and that `a` asks nothing before a new
/// range's notes are read or after their read failed; the keys page says `a` asks first, and the
/// changelog's notes entry ends with the kept note.
#[test]
fn the_docs_tell_how_the_calendar_screen_opens_a_kept_note() {
    let page = docs_page("calendar.md");
    let (notes, off) = (page.find("## Notes "), page.find("## Turning it off "));
    let section = &page[notes.unwrap_or_default()..off.unwrap_or_default()];
    let words = [
        "**Kept notes in the calendar screen.**",
        "`Notes on Wed 8 Oct`",
        "`The note for this day (none yet)`",
        "`11:00 Vendor sync (not in Rail now)`",
        "`Enter` edits the chosen row's note",
        "`Esc` or `q` closes the box and reads nothing",
        "`saved your note on \"Vendor sync\"`",
        "and `z` cannot undo its removal",
        "the box's first row writes that note",
        "before Rail has read their notes, `a` writes the day's own note without asking",
        "so `a` writes the day's own note without asking until a read works",
    ];
    for words in words {
        assert!(section.contains(words), "the Notes section lacks `{words}`");
    }
    let (keys, changelog) = (docs_page("keys.md"), docs_page("../CHANGELOG.md"));
    let asks = "on a day with kept notes it asks first which note";
    assert!(keys.contains(asks), "docs/keys.md lacks `{asks}`");
    let entry = changelog
        .split(" - **")
        .find(|e| e.starts_with("Private calendar notes.**"));
    let last = "`z` undoes a save. A note whose event left the calendar stays, marked \
                `(not in Rail now)`, and opens through `a`. See [Calendar](docs/calendar.md#notes).";
    let told = entry.is_some_and(|entry| entry.contains(last));
    assert!(
        told,
        "the changelog's notes entry does not end with `{last}`"
    );
}

/// A `[keys]` entry that gives `a` to another action of the grid or the inspector stops Rail at
/// startup now: the changelog's unreleased Upgrading says what to move, and the keys page quotes
/// the error.
#[test]
fn the_upgrade_notes_tell_what_a_keys_entry_on_a_needs() {
    let (changelog, keys) = (docs_page("../CHANGELOG.md"), docs_page("keys.md"));
    let unreleased = changelog.split("## [").nth(1).unwrap_or_default();
    let upgrading = unreleased.split("### Upgrading").nth(1).unwrap_or_default();
    let clash = "`[keys] \"calendar.new\" (a) and \"calendar.note\" (a) cannot share a key in the \
                 calendar view`";

    let moved = "move `calendar.note` to another key";
    assert!(
        upgrading.contains(moved),
        "the unreleased Upgrading lacks `{moved}`"
    );
    assert!(keys.contains(clash), "docs/keys.md lacks {clash}");
    assert!(
        keys.contains("`\"list.refresh\" = \"a\"`"),
        "docs/keys.md lacks the mutt case"
    );
}

#[test]
fn the_commands_page_has_the_note_row_and_says_which_need_the_zone_and_what_disable_keeps() {
    let page = docs_page("commands.md");

    let words = [
        "| `rail calendar note <when> [--file <path>\\|- \\| --remove \\| --print]` |",
        "its tokens stay. Your notes stay.",
        "`note` with a day",
    ];
    for words in words {
        assert!(page.contains(words), "docs/commands.md lacks `{words}`");
    }
}

#[test]
fn the_readme_and_the_changelog_tell_of_private_notes() {
    let (readme, changelog) = (docs_page("../README.md"), docs_page("../CHANGELOG.md"));
    let sentence = "`rail calendar note` keeps a private note for a day or an event, written in \
                    your editor and never sent.";
    let entry = changelog
        .split(" - **")
        .find(|e| e.starts_with("Private calendar notes.**"));

    assert!(readme.contains(sentence), "README.md lacks `{sentence}`");
    let linked = entry.is_some_and(|entry| entry.contains("(docs/calendar.md#notes)"));
    assert!(
        linked,
        "CHANGELOG.md lacks the entry, or its link to the Notes section"
    );
}

#[test]
fn disable_says_in_its_help_that_your_notes_stay() {
    let cli = Cli::command();
    let calendar = cli.find_subcommand("calendar");
    let disable = calendar.and_then(|calendar| calendar.find_subcommand("disable"));

    let about = (disable.and_then(|disable| disable.get_about())).map(ToString::to_string);
    let words = "delete its stored calendars and events. Its tokens and your notes stay";
    assert!(
        about.as_deref().is_some_and(|about| about.contains(words)),
        "{about:?}"
    );
}
