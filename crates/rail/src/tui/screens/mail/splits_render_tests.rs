//! Cell-role assertions; these are unit render checks, not terminal screenshots.

use rail_core::config::Icons;
use ratatui::{Terminal, backend::TestBackend, style::Style};

use super::{SplitUi, Theme, feedback_states};
use crate::tui::theme::choice::{Accent, ColorDepth, ThemeChoice};

#[test]
fn split_manager_shows_request_limit_and_reset() {
    let mut paused = super::listing();
    paused.feature_state = rail_core::ops::splits::SplitFeatureState::Paused;
    paused.service_status.pause_reason =
        Some(rail_core::ops::splits::SplitPauseReason::BudgetPaused);
    paused.service_status.requests_started_today = 100;
    paused.service_status.daily_request_limit = 100;
    // Midnight UTC on Sunday is still Saturday afternoon for this user.
    paused.service_status.budget_reset_at = 1_795_305_600;
    let clock = crate::tui::clock::Clock::fixed_with(
        paused.service_status.budget_reset_at - 3600,
        jiff::tz::TimeZone::fixed(jiff::tz::offset(-8)),
        rail_core::config::TimeFormat::H12,
    );
    let manager = SplitUi::new(paused, rail_core::config::FieldKeys::Basic);
    let drawn = crate::tui::test_util::snapshot(90, 24, |frame| {
        manager.view_at(
            frame,
            frame.area(),
            &Theme::default(),
            Icons::Ascii,
            &clock,
            crate::tui::screens::mail::splits::TeachUndo::Unavailable,
        )
    });
    assert!(drawn.contains("100/100 daily requests used"), "{drawn}");
    assert!(drawn.contains("Resets Sat 4:00 pm"), "{drawn}");
}

#[test]
fn split_manager_shows_provider_pause_and_available_retry_time() {
    use crate::tui::test_util::{NOW, snapshot};
    use rail_core::ops::splits::{SplitFeatureState, SplitPauseReason};

    let clock = crate::tui::clock::Clock::fixed(NOW, jiff::tz::TimeZone::UTC);
    for retry_at in [None, Some(NOW + 60)] {
        let mut paused = super::listing();
        paused.feature_state = SplitFeatureState::Paused;
        paused.service_status.pause_reason = Some(SplitPauseReason::RateLimited);
        paused.service_status.daily_request_limit = 0;
        paused.service_status.next_retry_at = retry_at;
        let manager = SplitUi::new(paused, rail_core::config::FieldKeys::Basic);
        for (width, height) in [(90, 24), (150, 40)] {
            let drawn = snapshot(width, height, |frame| {
                manager.view_at(
                    frame,
                    frame.area(),
                    &Theme::default(),
                    Icons::Ascii,
                    &clock,
                    crate::tui::screens::mail::splits::TeachUndo::Unavailable,
                )
            });
            assert!(drawn.contains("Jev requested a pause."), "{drawn}");
            assert_eq!(
                drawn.contains("Sorting resumes Fri 12:41."),
                retry_at.is_some(),
                "{drawn}"
            );
            assert!(!drawn.contains("daily requests used"), "{drawn}");
        }
    }
}

pub(super) fn assert_styled(ui: &SplitUi, theme: &Theme, icons: Icons, width: u16, height: u16) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| ui.view(frame, frame.area(), theme, icons))
        .unwrap();
    if width >= 40 && height >= 10 {
        let marker = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .find(|cell| cell.symbol() == ">")
            .expect("focus marker");
        assert_eq!(Some(marker.fg), theme.selected.fg);
        assert_eq!(Some(marker.bg), theme.selected.bg);
    }
}

#[test]
fn split_u07_feedback_roles_are_visible_in_representative_themes() {
    let mut themes = vec![Theme::default()];
    for name in ["Builtin Light", "Dracula+ High Contrast"] {
        themes.push(Theme::from_choice(
            ThemeChoice {
                scheme: Some(crate::tui::theme::scheme::scheme(name).unwrap()),
                accent: Accent::SchemeDefault,
            },
            ColorDepth::TrueColor,
        ));
    }
    for theme in themes {
        for (state, ui) in feedback_states() {
            let (text, style) = match state {
                "empty" => ("Edit (unavailable)", theme.muted),
                "busy" => ("Saving or loading", theme.muted),
                "error" => ("Could not save", theme.error),
                "paused" => ("Sorting paused", theme.muted),
                _ => continue,
            };
            assert_feedback_sizes(&ui, &theme, text, style);
        }
    }
}

fn assert_feedback_sizes(ui: &SplitUi, theme: &Theme, text: &str, style: Style) {
    for size in [
        (40, 10),
        (60, 18),
        (80, 24),
        (90, 24),
        (120, 40),
        (150, 40),
        (160, 48),
    ] {
        for icons in [Icons::Ascii, Icons::Unicode] {
            assert_label_style(ui, theme, icons, size, text, style);
        }
    }
}

fn assert_label_style(
    ui: &SplitUi,
    theme: &Theme,
    icons: Icons,
    (width, height): (u16, u16),
    text: &str,
    style: Style,
) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| ui.view(frame, frame.area(), theme, icons))
        .unwrap();
    let letters: Vec<_> = text.chars().map(|letter| letter.to_string()).collect();
    let cells = terminal
        .backend()
        .buffer()
        .content
        .chunks(width as usize)
        .flat_map(|row| row.windows(letters.len()))
        .find(|cells| {
            cells
                .iter()
                .zip(&letters)
                .all(|(cell, letter)| cell.symbol() == letter)
        })
        .expect("complete feedback/control label remains visible");
    for cell in cells {
        assert_eq!(
            cell.fg,
            style.fg.expect("explicit feedback foreground role")
        );
        if let Some(background) = style.bg {
            assert_eq!(cell.bg, background);
        }
        assert!(cell.modifier.contains(style.add_modifier));
    }
}
#[test]
fn manager_identifies_every_account_authorized_for_hosted_sorting() {
    let mut state = super::listing();
    state.hosted_accounts = vec!["work@example.test".into(), "home@example.test".into()];
    let manager = SplitUi::new(state, rail_core::config::FieldKeys::Basic);
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (width, height) in [(90, 24), (150, 40)] {
            let lines = crate::tui::test_util::snapshot(width, height, |frame| {
                manager.view(frame, frame.area(), &Theme::default(), icons);
            });
            assert!(lines.contains("Hosted sorting"), "{lines}");
            assert!(lines.contains("work@example.test"), "{lines}");
            assert!(lines.contains("home@example.test"), "{lines}");
        }
    }
}
