//! The calendar's view keys: `d` opens Day and `A` opens Agenda in every preset, beside `m` for
//! Month and `w` for Week; `y` answers the chosen event in the grid and the inspector, and the
//! invitation in mail's reader, where a `[keys]` entry giving it to another action clashes;
//! `n` adds an event in the grid and the inspector, `e` edits the chosen one and `x` deletes
//! it, while `Delete` stays free unless `[keys]` gives it; `a` writes a note in both.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::config::KeymapPreset;

use super::*;

const PATH: &str = "/home/me/.config/rail/config.toml";

fn preset_map(preset: KeymapPreset) -> Keymap {
    let text = format!("[general]\nkeymap = \"{}\"\n", preset.as_str());
    let path = Path::new(PATH);
    let config = rail_core::config::parse(&text, path).expect("valid TOML");
    Keymap::from_config(&config.keys, config.general.keymap, &text, path)
        .unwrap_or_else(|e| panic!("{}: {e}", preset.as_str()))
}

/// The id of the action `key` resolves to in `view`, if it resolves to one.
fn resolved_id(map: &Keymap, view: View, key: KeyEvent) -> Option<&'static str> {
    let mut chord = Chord::default();
    match map.resolve(&[view, View::Global], &mut chord, key) {
        Resolved::Action(action) => Some(action.id()),
        Resolved::Pending | Resolved::Unbound => None,
    }
}

fn char_key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

#[test]
fn d_opens_the_day_and_shift_a_the_agenda_in_every_presets_calendar_view() {
    let keys = [
        ('d', "calendar.day"),
        ('A', "calendar.agenda"),
        ('m', "calendar.month"),
        ('w', "calendar.week"),
    ];
    for &preset in KeymapPreset::ALL {
        let map = preset_map(preset);
        for (key, id) in keys {
            assert_eq!(
                resolved_id(&map, View::Calendar, char_key(key)),
                Some(id),
                "{} {key}",
                preset.as_str()
            );
        }
    }
}

/// `y` in the reader clashes with a `[keys]` entry giving it to another reader action, a list
/// action that also works in the reader included, and not with a list action that does not.
#[test]
fn y_for_another_reader_action_is_a_clash_and_for_a_list_only_action_is_not() {
    let built = |entry: &str| {
        let text = format!("[keys]\n{entry}\n");
        let path = Path::new(PATH);
        let config = rail_core::config::parse(&text, path).expect("valid TOML");
        Keymap::from_config(&config.keys, config.general.keymap, &text, path)
    };
    let clashing = [
        "\"reader.headers\" = \"y\"",
        "\"list.archive\" = \"y\"",
        "\"list.reply\" = \"y\"",
    ];
    for entry in clashing {
        let error = built(entry)
            .err()
            .unwrap_or_else(|| panic!("{entry} built"));
        let message = error.to_string();
        assert!(message.contains("calendar.answer"), "{message}");
    }
    assert!(built("\"list.down\" = \"y\"").is_ok());
}

/// Every preset builds with `y` in the grid, the inspector and mail's reader (a clash would
/// refuse it).
#[test]
fn y_answers_in_the_grid_the_inspector_and_the_reader_in_every_preset() {
    for &preset in KeymapPreset::ALL {
        let map = preset_map(preset);
        for view in [View::Calendar, View::Event, View::Reader] {
            assert_eq!(
                resolved_id(&map, view, char_key('y')),
                Some("calendar.answer"),
                "{} {view:?}",
                preset.as_str()
            );
        }
    }
}

/// `e` edits the chosen event and `x` deletes it, in the grid and the inspector in every
/// preset; the same keys held with Ctrl or Alt do neither, and `Delete` does nothing there.
#[test]
fn e_edits_and_x_deletes_in_the_grid_and_the_inspector_in_every_preset() {
    let plain = [
        (char_key('e'), "calendar.edit"),
        (char_key('x'), "calendar.delete"),
    ];
    let delete = KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE);
    for &preset in KeymapPreset::ALL {
        let map = preset_map(preset);
        for view in [View::Calendar, View::Event] {
            for (key, id) in plain {
                assert_eq!(
                    resolved_id(&map, view, key),
                    Some(id),
                    "{} {view:?} {key:?}",
                    preset.as_str()
                );
                for held in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
                    let found = resolved_id(&map, view, KeyEvent::new(key.code, held));
                    assert_ne!(found, Some(id), "{} {view:?} {held:?}", preset.as_str());
                }
            }
            let found = resolved_id(&map, view, delete);
            assert_eq!(found, None, "{} {view:?} Delete", preset.as_str());
        }
    }
}

/// `[keys]` can give `Delete` to `calendar.delete` in the grid and the inspector, in place of
/// `x`.
#[test]
fn a_keys_entry_gives_delete_to_calendar_delete_in_the_grid_and_the_inspector() {
    let text = "[keys]\n\"calendar.delete\" = \"delete\"\n";
    let path = Path::new(PATH);
    let config = rail_core::config::parse(text, path).expect("valid TOML");
    let map = Keymap::from_config(&config.keys, config.general.keymap, text, path).unwrap();
    let delete = KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE);
    for view in [View::Calendar, View::Event] {
        let found = resolved_id(&map, view, delete);
        assert_eq!(found, Some("calendar.delete"), "{view:?}");
        assert_eq!(resolved_id(&map, view, char_key('x')), None, "{view:?} x");
    }
}

/// `a` writes a note in the grid and the inspector in every preset: no preset gives it to
/// another action there, as EMACS's `a` attaches in Compose and GMAIL's replies to all in the
/// list.
#[test]
fn a_writes_a_note_in_the_grid_and_the_inspector_in_every_preset() {
    for &preset in KeymapPreset::ALL {
        let map = preset_map(preset);
        for view in [View::Calendar, View::Event] {
            assert_eq!(
                resolved_id(&map, view, char_key('a')),
                Some("calendar.note"),
                "{} {view:?}",
                preset.as_str()
            );
        }
    }
}

/// `[keys]` giving `a` to another calendar action clashes with `calendar.note`, and so does
/// `list.refresh` on `a` (it also works on the calendar screen) under a preset that leaves the
/// reader's `a` free, as MUTT's does. docs/keys.md quotes the first message.
#[test]
fn a_for_another_calendar_action_or_list_refresh_clashes_with_calendar_note() {
    let refused = |text: &str| {
        let path = Path::new(PATH);
        let config = rail_core::config::parse(text, path).expect("valid TOML");
        let built = Keymap::from_config(&config.keys, config.general.keymap, text, path);
        built.err().map(|error| error.to_string())
    };
    let new = refused("[keys]\n\"calendar.new\" = \"a\"\n");
    let refresh = refused("[general]\nkeymap = \"mutt\"\n[keys]\n\"list.refresh\" = \"a\"\n");

    let clash = |line: usize, action: &str| {
        format!(
            "{PATH}:{line}: [keys] \"{action}\" (a) and \"calendar.note\" (a) cannot share a key in \
             the calendar view"
        )
    };
    assert_eq!(new, Some(clash(2, "calendar.new")));
    assert_eq!(refresh, Some(clash(4, "list.refresh")));
}

/// `n` adds an event in the grid and the inspector in every preset.
#[test]
fn n_adds_an_event_in_the_grid_and_the_inspector_in_every_preset() {
    for &preset in KeymapPreset::ALL {
        let map = preset_map(preset);
        for view in [View::Calendar, View::Event] {
            assert_eq!(
                resolved_id(&map, view, char_key('n')),
                Some("calendar.new"),
                "{} {view:?}",
                preset.as_str()
            );
        }
    }
}
