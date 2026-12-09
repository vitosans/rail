use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rail_core::splits::ConfigRevision;

use super::{Command, Modal, ModalOutcome, SplitCleanup};
use crate::tui::test_util::{ctrl, key, render_lines};
use crate::tui::theme::Theme;

fn modal() -> Modal {
    Modal::SplitCleanup(SplitCleanup::new(ConfigRevision::from_bytes(b"disabled")))
}

#[test]
fn cleanup_requires_a_selection_and_an_explicit_press() {
    let mut m = modal();
    assert_eq!(m.key(key(KeyCode::Char('y'))), ModalOutcome::Stay);
    assert_eq!(m.key(key(KeyCode::Char('k'))), ModalOutcome::Stay);
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let event = KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, kind);
        assert_eq!(m.key(event), ModalOutcome::Stay);
    }
    assert_eq!(m.key(ctrl('y')), ModalOutcome::Stay);
    assert_eq!(m.key(key(KeyCode::Enter)), ModalOutcome::Stay);
    assert_eq!(m.key(key(KeyCode::Esc)), ModalOutcome::Close);
}

#[test]
fn cleanup_carries_only_the_selected_items_and_the_shown_revision() {
    for (keys, delete_key, delete_data) in [
        ("k", true, false),
        ("d", false, true),
        ("dk", true, true),
        ("kdk", false, true),
    ] {
        let mut m = modal();
        for ch in keys.chars() {
            assert_eq!(m.key(key(KeyCode::Char(ch))), ModalOutcome::Stay);
        }
        assert_eq!(
            m.key(key(KeyCode::Char('y'))),
            ModalOutcome::Run(Command::CleanSplits {
                expected_revision: ConfigRevision::from_bytes(b"disabled"),
                delete_key,
                delete_data,
            })
        );
    }
}

#[test]
fn cleanup_renders_scope_choices_and_cancellation_at_mail_sizes() {
    let mut m = modal();
    m.key(key(KeyCode::Char('d')));
    for (width, height) in [(90, 24), (150, 40), (40, 12), (0, 0), (1, 3), (2, 1)] {
        let rows = render_lines(width, height, |frame| {
            m.render(frame, frame.area(), &Theme::default());
        })
        .join("\n");
        if width >= 90 {
            assert!(rows.contains("Hosted sorting is off"));
            assert!(rows.contains("k [ ]"));
            assert!(rows.contains("d [x]"));
            assert!(rows.contains("all accounts"));
            assert!(rows.contains("Esc"));
        }
    }
}
