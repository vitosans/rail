//! Notes through a real daemon: the write rule, the checks a request meets first, a kept note
//! reached by its own id, and a span's list with its order and its byte budget. The store is
//! seeded before the daemon starts, as the other calendar handler tests do.

use jiff::Timestamp;
use jiff::civil::{Date, date};

use super::calendar_notes::gone;
use super::calendar_outbox_tests::{daemon, standup};
use super::calendar_read_tests::{LOS_ANGELES, WORK, account, events, local, reads, span};
use crate::auth::unix_now;
use crate::calendar::model::{CalendarWindow, RemoteEvent};
use crate::daemon::{DaemonClient, MAX_FRAME_BYTES, retry_safe};
use crate::ops::notes::{NOT_SENT_YET, digest};
use crate::ops::op::{CalendarDisable, CalendarNote, CalendarNoteSet, CalendarNotes};
use crate::ops::{
    CalendarDisableRequest, CalendarEventsRequest, CalendarNoteRequest, CalendarNotesRequest,
    DayNoteLine, ErrorCode, EventNoteLine, MAX_LINE_CHARS, MAX_NOTE_BYTES, NOTE_LINE_CHARS,
    NOTE_TOO_LARGE, NoteBase, NoteBody, NoteSetOutcome, NoteSetRequest, NoteTarget, NoteWhen,
    NotesReply, OpError, names,
};
use crate::provider::mock::calendar::{all_day_event, own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::notes::{NoteKey, NoteWrite};

const TEXT: &str = "Bring the sheet.";
const HOME: &str = "home@example.com";
/// The stand-up's summary, as the mock names an event.
const STANDUP_TITLE: &str = "Event standup";
const NOT_A_DAY: &str = "the day is not a date written YYYY-MM-DD";
/// The day most tests list, a Monday, in Los Angeles.
pub(super) const MONDAY: (&str, &str) = ("2026-11-02", "2026-11-03");
/// How many notes the budget test seeds.
const NOTES: usize = 1_000;
/// When a test's seeded notes were written (Unix seconds).
const SEEDED_AT: i64 = 1_790_000_000;

pub(super) fn monday() -> Date {
    date(2026, 11, 2)
}

async fn set(
    client: &DaemonClient,
    target: NoteTarget,
    text: &str,
    base: NoteBase,
) -> Result<NoteSetOutcome, OpError> {
    let request = NoteSetRequest {
        target,
        text: text.into(),
        base,
    };
    Ok(client.call::<CalendarNoteSet>(&request).await?.outcome)
}

async fn read(client: &DaemonClient, target: NoteTarget) -> Result<Option<NoteBody>, OpError> {
    let request = CalendarNoteRequest { target };
    Ok(client.call::<CalendarNote>(&request).await?.note)
}

pub(super) async fn list(
    client: &DaemonClient,
    (from, to): (&str, &str),
) -> Result<NotesReply, OpError> {
    let request = CalendarNotesRequest {
        from: from.into(),
        to: to.into(),
        time_zone: LOS_ANGELES.into(),
    };
    client.call::<CalendarNotes>(&request).await
}

fn base(text: &str) -> NoteBase {
    NoteBase::Digest {
        digest: digest(text),
    }
}

fn saved(text: &str) -> NoteSetOutcome {
    NoteSetOutcome::Saved {
        digest: digest(text),
    }
}

fn refusal(error: &OpError) -> (ErrorCode, &str) {
    (error.code, error.message.as_str())
}

fn day(day: &str) -> NoteTarget {
    NoteTarget::Day { day: day.into() }
}

/// Write `text` as the note of `target` straight into the store, before the daemon starts.
pub(super) fn seed_note(store: &mut Store, target: NoteKey, text: &str) {
    let write = NoteWrite {
        target,
        text: text.into(),
        base: NoteBase::Empty,
    };
    store.note_write(&write, SEEDED_AT).unwrap();
}

/// The store id of the event `remote`.
fn event_id(store: &Store, remote: &str) -> i64 {
    let sql = "SELECT id FROM events WHERE remote_id = ?1";
    store.conn().query_row(sql, [remote], |r| r.get(0)).unwrap()
}

/// `text` as the note of the event `remote`, written before the daemon starts.
pub(super) fn seed_event_note(store: &mut Store, remote: &str, text: &str) {
    let id = event_id(store, remote);
    seed_note(store, NoteKey::Event(id), text);
}

/// A daemon whose store holds only the stand-up; its id.
async fn with_standup() -> (super::calendar_outbox_tests::Running, i64) {
    daemon(vec![standup(Vec::new())], |_, seeded| seeded.standup).await
}

#[tokio::test]
async fn a_save_answers_saved_stale_or_removed_by_its_base() {
    let (running, id) = with_standup().await;
    let client = &running.client;
    let event = || NoteTarget::Event { id };
    let first = set(client, event(), TEXT, NoteBase::Empty).await.unwrap();
    assert_eq!(first, saved(TEXT));
    let body = read(client, event()).await.unwrap().unwrap();
    let title = body.summary.as_ref().map(|s| s.get().as_str());
    assert_eq!((body.text.as_str(), title), (TEXT, Some(STANDUP_TITLE)));
    assert_eq!(body.digest, digest(TEXT));
    let stale = NoteSetOutcome::Stale {
        current: Some(body.clone()),
    };
    let answers = [
        ("mine", base("older"), stale.clone(), "a stale base"),
        ("", base("older"), stale, "a stale removal removes nothing"),
        (TEXT, base("older"), saved(TEXT), "equal text: a resend"),
    ];
    for (text, base, expected, why) in answers {
        assert_eq!(
            set(client, event(), text, base).await.unwrap(),
            expected,
            "{why}"
        );
    }
    assert_eq!(
        read(client, event()).await.unwrap(),
        Some(body),
        "nothing changed"
    );
    let overwritten = set(client, event(), "second", NoteBase::Any).await.unwrap();
    assert_eq!(overwritten, saved("second"));
    let removed = set(client, event(), "", base("second")).await.unwrap();
    assert_eq!(removed, NoteSetOutcome::Removed);
    let none = set(client, event(), "", NoteBase::Empty).await.unwrap();
    assert_eq!(none, NoteSetOutcome::Removed, "there was none");
    let meanwhile = set(client, event(), "mine", base("second")).await.unwrap();
    assert_eq!(meanwhile, NoteSetOutcome::Stale { current: None });
    assert_eq!(read(client, event()).await.unwrap(), None);
}

#[tokio::test]
async fn a_text_is_normalised_and_a_size_or_a_day_is_refused_in_its_words() {
    let (running, _) = with_standup().await;
    let client = &running.client;
    let typed = "\u{feff}Agenda\r\nfirst\rsecond\r\n\n  ";
    let stored = "Agenda\nfirst\nsecond";
    let first = set(client, day(MONDAY.0), typed, NoteBase::Empty).await;
    assert_eq!(first.unwrap(), saved(stored));
    let note = read(client, day(MONDAY.0)).await.unwrap().unwrap();
    assert_eq!(
        (note.text.as_str(), note.note_id, note.summary),
        (stored, None, None)
    );
    let full = "a".repeat(MAX_NOTE_BYTES);
    let over = set(client, day(MONDAY.1), &format!("{full}b"), NoteBase::Any).await;
    let too_large = (ErrorCode::InvalidInput, NOTE_TOO_LARGE);
    assert_eq!(refusal(&over.unwrap_err()), too_large);
    let at_most = set(client, day(MONDAY.1), &full, NoteBase::Empty).await;
    assert_eq!(at_most.unwrap(), saved(&full));
    let words = (ErrorCode::InvalidInput, NOT_A_DAY);
    for bad in ["2026-2-3", "0000-01-01", "10000-01-01"] {
        let read_refused = read(client, day(bad)).await.unwrap_err();
        assert_eq!(refusal(&read_refused), words, "{bad}");
        let set_refused = set(client, day(bad), TEXT, NoteBase::Any)
            .await
            .unwrap_err();
        assert_eq!(refusal(&set_refused), words, "{bad}");
    }
}

#[tokio::test]
async fn an_event_not_sent_yet_or_on_a_calendar_that_is_off_is_refused() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let nine = local(monday(), 9, 0);
    let (reads, home_event) = reads(&accounts, |seeder| {
        let work = vec![timed_event("standup", nine, nine + 1_800)];
        seeder.calendar_of(("work", WORK), "primary", work);
        let home = vec![timed_event("dentist", nine, nine + 3_600)];
        let calendar = seeder.calendar_of(("home", HOME), "primary", home);
        seeder.event_id(calendar, "dentist")
    })
    .await;
    let client = &reads.client;
    let missing = format!("no calendar event #{home_event}");
    let refused = [
        (-3, (ErrorCode::InvalidInput, NOT_SENT_YET)),
        (home_event, (ErrorCode::NotFound, missing.as_str())),
    ];
    for (id, words) in refused {
        let event = || NoteTarget::Event { id };
        let read_refused = read(client, event()).await.unwrap_err();
        assert_eq!(refusal(&read_refused), words, "{id}");
        let set_refused = set(client, event(), TEXT, NoteBase::Empty)
            .await
            .unwrap_err();
        assert_eq!(refusal(&set_refused), words, "{id}");
    }
}

#[tokio::test]
async fn a_kept_note_is_read_and_written_by_its_id_while_its_calendar_is_off() {
    let (running, id) = with_standup().await;
    let client = &running.client;
    let event = || NoteTarget::Event { id };
    set(client, event(), TEXT, NoteBase::Empty).await.unwrap();
    let note_id = read(client, event())
        .await
        .unwrap()
        .unwrap()
        .note_id
        .unwrap();
    let off = CalendarDisableRequest {
        account: "work".into(),
    };
    client.call::<CalendarDisable>(&off).await.unwrap();
    let kept = || NoteTarget::Note { id: note_id };
    let written = set(client, kept(), "kept", base(TEXT)).await.unwrap();
    assert_eq!(written, saved("kept"));
    let note = read(client, kept()).await.unwrap().unwrap();
    let title = note.summary.as_ref().map(|s| s.get().as_str());
    assert_eq!(
        (note.text.as_str(), note.note_id, title),
        ("kept", Some(note_id), Some(STANDUP_TITLE))
    );
    let gone = read(client, event()).await.unwrap_err();
    assert_eq!(
        gone.code,
        ErrorCode::NotFound,
        "its event is not readable now"
    );
    let listed = list(client, MONDAY).await.unwrap();
    let line = |l: &EventNoteLine| (l.note_id, l.event_id, l.first_line.clone(), l.when.clone());
    let nine = NoteWhen::Timed {
        starts_at: local(monday(), 9, 0),
    };
    let lines: Vec<_> = listed.events.iter().map(line).collect();
    assert_eq!(
        lines,
        [(note_id, None, "kept".to_string(), nine)],
        "a kept note"
    );
}

#[tokio::test]
async fn a_removed_note_id_answers_removed_again_and_refuses_text() {
    let (running, id) = with_standup().await;
    let client = &running.client;
    set(client, NoteTarget::Event { id }, TEXT, NoteBase::Empty)
        .await
        .unwrap();
    let note = read(client, NoteTarget::Event { id })
        .await
        .unwrap()
        .unwrap();
    let note_id = note.note_id.unwrap();
    let kept = || NoteTarget::Note { id: note_id };
    for attempt in ["the removal", "its resend"] {
        let removed = set(client, kept(), "", base(TEXT)).await.unwrap();
        assert_eq!(removed, NoteSetOutcome::Removed, "{attempt}");
    }
    let words = format!("no note k{note_id}");
    let refused = set(client, kept(), "again", NoteBase::Any)
        .await
        .unwrap_err();
    assert_eq!(refusal(&refused), (ErrorCode::NotFound, words.as_str()));
    let unread = read(client, kept()).await.unwrap_err();
    assert_eq!(refusal(&unread), (ErrorCode::NotFound, words.as_str()));
}

/// Only an event's note needs the config, to know that the event's calendar is on: a day note
/// and a kept note are read and written while config.toml cannot be read.
#[tokio::test]
async fn a_day_note_and_a_kept_note_need_no_readable_config() {
    let (running, id) = with_standup().await;
    let client = &running.client;
    set(client, day(MONDAY.0), TEXT, NoteBase::Empty)
        .await
        .unwrap();
    set(client, NoteTarget::Event { id }, TEXT, NoteBase::Empty)
        .await
        .unwrap();
    let event_note = read(client, NoteTarget::Event { id }).await.unwrap();
    let note_id = event_note.and_then(|note| note.note_id).unwrap();
    let off = CalendarDisableRequest {
        account: "work".into(),
    };
    client.call::<CalendarDisable>(&off).await.unwrap();
    std::fs::write(running.paths.config_file(), "[general\nsecrets = ").unwrap();
    for target in [day(MONDAY.0), NoteTarget::Note { id: note_id }] {
        let note = read(client, target.clone()).await.unwrap().unwrap();
        assert_eq!(note.text, TEXT, "{target:?}");
        let written = set(client, target.clone(), "later", base(TEXT)).await;
        assert_eq!(written.unwrap(), saved("later"), "{target:?}");
    }
}

#[tokio::test]
async fn a_notes_span_is_refused_in_the_events_words() {
    let (running, _) = with_standup().await;
    let spans = [
        ("2026-11-31", "2026-12-01", LOS_ANGELES),
        ("2026-11-03", "2026-11-02", LOS_ANGELES),
        ("2026-01-01", "2027-02-06", LOS_ANGELES),
        ("2026-11-02", "2026-11-03", "Mars/Olympus_Mons"),
    ];
    for (from, to, zone) in spans {
        let events = CalendarEventsRequest {
            time_zone: zone.into(),
            ..span(from, to)
        };
        let expected = events.checked().unwrap_err();
        let request = CalendarNotesRequest {
            from: from.into(),
            to: to.into(),
            time_zone: zone.into(),
        };
        let refused = running.client.call::<CalendarNotes>(&request).await;
        assert_eq!(refused.unwrap_err(), expected, "{from} {to} {zone}");
    }
}

#[tokio::test]
async fn a_list_brings_the_note_of_an_event_begun_before_it_and_cuts_each_first_line() {
    let offsite = all_day_event("offsite", date(2026, 11, 1), date(2026, 11, 4));
    let long = "é".repeat(NOTE_LINE_CHARS + 5);
    let (running, offsite_id) = daemon(vec![standup(Vec::new()), offsite], |store, _| {
        seed_event_note(store, "offsite", &long);
        seed_note(store, NoteKey::Day(MONDAY.0.into()), "short\n\nsecond");
        event_id(store, "offsite")
    })
    .await;
    let reply = list(&running.client, MONDAY).await.unwrap();
    let day_line = DayNoteLine {
        day: MONDAY.0.into(),
        first_line: "short".into(),
        more: true,
    };
    assert_eq!(reply.days, [day_line]);
    assert_eq!(reply.events.len(), 1, "{:?}", reply.events);
    let line = &reply.events[0];
    let begun = NoteWhen::AllDay {
        start_date: "2026-11-01".into(),
    };
    assert_eq!((line.event_id, &line.when), (Some(offsite_id), &begun));
    assert_eq!(line.summary.get(), "Event offsite");
    let cut = "é".repeat(NOTE_LINE_CHARS);
    assert_eq!((line.first_line.as_str(), line.more), (cut.as_str(), true));
    assert!(!reply.truncated);
}

/// "late" ends past midnight (07:30 UTC on Tuesday), "tuesday" is all day on Tuesday, and
/// "early" starts after midnight. A key on the UTC day would put "late" after "tuesday".
#[tokio::test]
async fn notes_and_events_order_alike_across_a_local_midnight() {
    let tuesday = date(2026, 11, 3);
    let held = vec![
        standup(Vec::new()),
        timed_event("late", local(monday(), 23, 30), local(tuesday, 0, 30)),
        all_day_event("tuesday", tuesday, date(2026, 11, 4)),
        timed_event("early", local(tuesday, 0, 15), local(tuesday, 0, 45)),
    ];
    // Written latest first, so their ids alone would list them the other way round.
    let (running, ()) = daemon(held, |store, _| {
        for remote in ["early", "tuesday", "late"] {
            seed_event_note(store, remote, TEXT);
        }
    })
    .await;
    let days = ("2026-11-02", "2026-11-04");
    let reply = list(&running.client, days).await.unwrap();
    let noted: Vec<&str> = reply
        .events
        .iter()
        .map(|l| l.summary.get().as_str())
        .collect();
    assert_eq!(noted, ["Event late", "Event tuesday", "Event early"]);
    let shown = events(&running.client, &span(days.0, days.1))
        .await
        .unwrap();
    let titles = shown.events.iter().map(|e| e.summary.get().as_str());
    let listed: Vec<&str> = titles.filter(|title| *title != STANDUP_TITLE).collect();
    assert_eq!(listed, noted);
}

#[tokio::test]
async fn a_thousand_notes_on_long_summaries_fill_the_budget_and_say_truncated() {
    let nine = local(monday(), 9, 0);
    let long = |n: usize| {
        let start = nine + i64::try_from(n).unwrap();
        let mut event = timed_event(&format!("e{n}"), start, start + 60);
        event.summary = format!("{n:04}{}", "x".repeat(MAX_LINE_CHARS));
        event
    };
    let mut held = vec![standup(Vec::new())];
    held.extend((0..NOTES).map(long));
    let first_line = "y".repeat(NOTE_LINE_CHARS);
    let (running, ()) = daemon(held, |store, _| {
        for n in 0..NOTES {
            seed_event_note(store, &format!("e{n}"), &first_line);
        }
    })
    .await;
    let reply = list(&running.client, MONDAY).await.unwrap();
    assert!(reply.truncated);
    let kept = reply.events.len();
    assert!(kept > 0 && kept < NOTES, "{kept}");
    let encoded = serde_json::to_vec(&reply).unwrap().len();
    assert!(encoded < MAX_FRAME_BYTES, "{encoded}");
    let first = reply.events[0].summary.get();
    assert!(first.starts_with("0000"), "the earliest are kept");
    assert_eq!(
        first.chars().count(),
        MAX_LINE_CHARS,
        "the summary is cut to one line"
    );
}

#[test]
fn the_note_operations_come_before_image_remote_and_are_retry_safe() {
    let three = [
        names::CALENDAR_NOTES,
        names::CALENDAR_NOTE,
        names::CALENDAR_NOTE_SET,
    ];
    assert_eq!(
        three,
        ["calendar.notes", "calendar.note", "calendar.note.set"]
    );
    assert_eq!(names::ALL.len(), 49);
    assert_eq!(names::ALL[45..48], three);
    assert_eq!(names::ALL.last(), Some(&names::IMAGE_REMOTE));
    assert_eq!(three.map(retry_safe), [true; 3]);
}

#[tokio::test]
async fn a_notes_title_of_its_event_is_cut_to_one_line_when_read_and_when_stale() {
    let long = RemoteEvent {
        summary: "s".repeat(MAX_LINE_CHARS + 10),
        ..standup(Vec::new())
    };
    let (running, id) = daemon(vec![long], |_, seeded| seeded.standup).await;
    let client = &running.client;
    let event = || NoteTarget::Event { id };
    set(client, event(), TEXT, NoteBase::Empty).await.unwrap();
    let cut = Some(format!("{}…", "s".repeat(MAX_LINE_CHARS - 1)));
    let title = |note: &NoteBody| note.summary.as_ref().map(|s| s.get().clone());
    let note = read(client, event()).await.unwrap().unwrap();
    assert_eq!(title(&note), cut, "read");
    let stale = set(client, event(), "mine", base("older")).await.unwrap();
    let NoteSetOutcome::Stale {
        current: Some(current),
    } = stale
    else {
        panic!("a stale base answers the note now: {stale:?}");
    };
    assert_eq!(title(&current), cut, "stale");
}

/// An account the store still holds but the config no longer names: its event is not readable,
/// so its note is listed as kept.
#[tokio::test]
async fn a_note_of_an_account_the_config_does_not_name_is_listed_as_kept() {
    let nine = local(monday(), 9, 0);
    let (running, note_id) = daemon(vec![standup(Vec::new())], |store, _| {
        let sql = "INSERT INTO accounts (name, kind, address) VALUES ('home', 'm365', ?1)";
        store.conn().execute(sql, [HOME]).unwrap();
        let account_id = store.conn().last_insert_rowid();
        let calendars = vec![own_calendar("primary")];
        let list = CalendarWrite::Calendars {
            account_id,
            calendars,
        };
        let CalendarOutcome::Calendars(ids) = store.calendar_write(&list, nine).unwrap() else {
            panic!("a calendars write answers its ids");
        };
        let at = |second: i64| Timestamp::from_second(second).unwrap();
        let events = CalendarWrite::Events {
            calendar_id: ids[0],
            window: CalendarWindow {
                from: at(nine - 3_600),
                to: at(nine + 3_600),
            },
            events: vec![timed_event("dentist", nine, nine + 1_800)],
        };
        store.calendar_write(&events, nine).unwrap();
        let id = event_id(store, "dentist");
        seed_note(store, NoteKey::Event(id), TEXT);
        store.note_of_event(id).unwrap().and_then(|n| n.note_id)
    })
    .await;
    let listed = list(&running.client, MONDAY).await.unwrap();
    let line = |l: &EventNoteLine| (Some(l.note_id), l.event_id, l.account.clone());
    let lines: Vec<_> = listed.events.iter().map(line).collect();
    assert_eq!(lines, [(note_id, None, "home".to_string())]);
}

#[tokio::test]
async fn a_note_is_stamped_with_the_time_the_writer_wrote_it() {
    let (running, id) = with_standup().await;
    let before = unix_now();
    let event = || NoteTarget::Event { id };
    set(&running.client, event(), TEXT, NoteBase::Empty)
        .await
        .unwrap();
    let after = unix_now();
    let note = read(&running.client, event()).await.unwrap().unwrap();
    let stamped = note.updated_at;
    assert!(
        (before..=after).contains(&stamped),
        "{before} <= {stamped} <= {after}"
    );
}

#[test]
fn a_write_whose_event_or_note_went_is_refused_in_the_reads_words() {
    let event = gone(&NoteKey::Event(812));
    assert_eq!(
        refusal(&event),
        (ErrorCode::NotFound, "no calendar event #812")
    );
    let note = gone(&NoteKey::Note(5));
    assert_eq!(refusal(&note), (ErrorCode::NotFound, "no note k5"));
}
