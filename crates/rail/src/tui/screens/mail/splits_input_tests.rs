//! The modal must preserve the configured text widget's Escape and literal-paste contract.

use super::*;
use crate::tui::screens::mail::splits::RouteFocus;
use crate::tui::widgets::text_input::TextInput;

const TEXT_FIELDS: [EditorField; 3] = [
    EditorField::Name,
    EditorField::Question,
    EditorField::Filter,
];

fn text(ui: &mut SplitUi, field: EditorField) -> &mut TextInput {
    let editor = ui.editor_mut().unwrap();
    match field {
        EditorField::Name => &mut editor.name,
        EditorField::Question => &mut editor.question,
        EditorField::Filter => &mut editor.filter,
        _ => panic!("test requires a text field"),
    }
}

fn position_for_paste(input: &mut TextInput, keys: FieldKeys) {
    input.handle_key(key(if keys == FieldKeys::Vi {
        KeyCode::Esc
    } else {
        KeyCode::Left
    }));
    assert_eq!(input.cursor(), 1);
    assert!(!input.takes_esc());
}

fn assert_mode_restored(input: &mut TextInput, keys: FieldKeys) {
    if keys == FieldKeys::Vi {
        assert!(
            input.takes_esc(),
            "literal paste returns vi fields to insert mode"
        );
        input.handle_key(key(KeyCode::Esc));
        assert!(!input.takes_esc());
        let expected: String = input.value().chars().skip(1).collect();
        input.handle_key(key(KeyCode::Char('0')));
        input.handle_key(key(KeyCode::Char('x')));
        assert_eq!(input.value(), expected);
    } else {
        let before = input.cursor();
        input.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert_eq!(
            input.cursor(),
            if keys == FieldKeys::Readline {
                0
            } else {
                before
            }
        );
    }
}

#[test]
fn split_g3_u08_vi_editor_escape_enters_normal_before_discard() {
    for field in TEXT_FIELDS {
        let mut ui = SplitUi::new(listing(), FieldKeys::Vi);
        ui.manage(ManageAction::New);
        let editor = ui.editor_mut().unwrap();
        editor.advanced = true;
        editor.focus = field;
        editor.set(field, "abc");
        assert!(text(&mut ui, field).takes_esc());
        let first = ui.key(key(KeyCode::Esc));
        assert!(!first.close && first.effect.is_none());
        assert_eq!(ui.page(), Page::Editor, "first Escape belongs to the field");
        assert!(!text(&mut ui, field).takes_esc());
        ui.key(key(KeyCode::Char('0')));
        ui.key(key(KeyCode::Char('x')));
        assert_eq!(text(&mut ui, field).value(), "bc");
        ui.key(key(KeyCode::Esc));
        assert_eq!(ui.page(), Page::Discard { discard: false });
    }
}

#[test]
fn split_g3_u08_vi_query_escape_enters_normal_before_back() {
    let mut ui = SplitUi::new(listing(), FieldKeys::Vi);
    assert!(ui.open_route(vec![thread(1)], Some(id(1)), Some(rules())));
    ui.route_mut().unwrap().query.set_value("abc");
    let first = ui.key(key(KeyCode::Esc));
    assert!(!first.close && first.effect.is_none());
    assert_eq!(ui.page(), Page::Route, "first Escape belongs to the query");
    assert!(!ui.route().unwrap().query.takes_esc());
    ui.key(key(KeyCode::Char('x')));
    assert_eq!(ui.route().unwrap().query.value(), "ab");
    ui.key(key(KeyCode::Esc));
    assert_eq!(ui.page(), Page::Manage);
}

#[test]
fn split_g3_u08_vi_busy_escape_closes_on_the_first_key() {
    let mut ui = SplitUi::new(listing(), FieldKeys::Vi);
    ui.manage(ManageAction::Edit);
    ui.editor_mut().unwrap().set(EditorField::Name, "Changed");
    assert!(ui.editor().unwrap().name.takes_esc());
    let pending = ui.save_editor().unwrap();
    assert!(matches!(pending.command, SplitCommand::Put(_)));
    let escaped = ui.key(key(KeyCode::Esc));
    assert!(escaped.close && escaped.effect.is_none());
    assert!(ui.save_editor().is_none());
}

#[test]
fn split_g3_u08_vi_non_text_controls_keep_modal_escape() {
    let mut ui = SplitUi::new(listing(), FieldKeys::Vi);
    ui.manage(ManageAction::New);
    let editor = ui.editor_mut().unwrap();
    editor.set(EditorField::Name, "Draft");
    editor.focus = EditorField::Save;
    assert!(editor.name.takes_esc());
    ui.key(key(KeyCode::Esc));
    assert_eq!(ui.page(), Page::Discard { discard: false });
    let mut ui = SplitUi::new(listing(), FieldKeys::Vi);
    assert!(ui.open_route(vec![thread(1)], Some(id(1)), Some(rules())));
    ui.route_mut().unwrap().focus = RouteFocus::Scope;
    assert!(ui.route().unwrap().query.takes_esc());
    ui.key(key(KeyCode::Esc));
    assert_eq!(ui.page(), Page::Manage);
}

#[test]
fn split_g3_u08_editor_paste_is_literal_at_cursor_in_each_field_mode() {
    for keys in [FieldKeys::Basic, FieldKeys::Readline, FieldKeys::Vi] {
        for field in TEXT_FIELDS {
            let mut ui = SplitUi::new(listing(), keys);
            ui.manage(ManageAction::New);
            let editor = ui.editor_mut().unwrap();
            editor.advanced = true;
            editor.focus = field;
            editor.set(field, "界b");
            position_for_paste(text(&mut ui, field), keys);
            let outcome = ui.paste("x\nq\t\u{1b}z");
            assert!(!outcome.close && outcome.effect.is_none());
            let expected = if field == EditorField::Question {
                "界x\nqzb"
            } else {
                "界xqzb"
            };
            assert_eq!(text(&mut ui, field).value(), expected);
            assert_mode_restored(text(&mut ui, field), keys);
        }
    }
}

#[test]
fn split_g3_u08_query_paste_is_literal_and_retires_destination_in_each_field_mode() {
    for keys in [FieldKeys::Basic, FieldKeys::Readline, FieldKeys::Vi] {
        let mut ui = SplitUi::new(listing(), keys);
        assert!(ui.open_route(vec![thread(1)], Some(id(1)), Some(rules())));
        let route = ui.route_mut().unwrap();
        route.query.set_value("界b");
        route.destination = Some(id(2));
        position_for_paste(&mut route.query, keys);
        let outcome = ui.paste("dx\n:q\t\u{1b}");
        assert!(!outcome.close && outcome.effect.is_none());
        let route = ui.route_mut().unwrap();
        assert_eq!(route.query.value(), "界dx:qb");
        assert_eq!(route.destination, None);
        assert_eq!(route.scope, SplitScope::Conversation);
        assert_eq!(route.threads, vec![thread(1)]);
        assert_mode_restored(&mut route.query, keys);
    }
}
