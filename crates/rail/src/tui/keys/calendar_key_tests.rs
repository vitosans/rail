//! The calendar's view keys: `d` opens Day and `A` opens Agenda in every preset, beside `m` for
//! Month and `w` for Week; `y` answers the chosen event in the grid and the inspector, and
//! stays free in the reader.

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

/// Every preset builds with `y` in the grid and the inspector (a clash would refuse it), and
/// its reader leaves `y` to nothing.
#[test]
fn y_answers_in_the_grid_and_the_inspector_and_stays_free_in_the_reader_in_every_preset() {
    for &preset in KeymapPreset::ALL {
        let map = preset_map(preset);
        for view in [View::Calendar, View::Event] {
            assert_eq!(
                resolved_id(&map, view, char_key('y')),
                Some("calendar.answer"),
                "{} {view:?}",
                preset.as_str()
            );
        }
        assert_eq!(
            resolved_id(&map, View::Reader, char_key('y')),
            None,
            "{} reader",
            preset.as_str()
        );
    }
}
