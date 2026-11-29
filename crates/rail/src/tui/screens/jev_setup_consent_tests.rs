use std::collections::BTreeMap;
use std::fs;

use rail_core::paths::Paths;
use rail_core::splits::hosted_consent::{CONSENT_VERSION, PAYLOAD_VERSION};

use super::*;

fn setup_at(paths: &Paths, id: SetupSessionId) -> JevSetupScreen {
    let model = SetupWizard::new(SplitSetupMode::Initial, ConfigRevision::from_bytes(b"test"));
    let mut screen = JevSetupScreen::new(model, paths.clone());
    let effects = screen.start();
    let mut settings = fixture_settings();
    settings.available_accounts[1].address = "work@example.test".into();
    screen.apply(SetupEvent::Response {
        id: effects[0].id,
        reply: SetupReply::Begun(SplitSetupBeginResponse {
            session_id: id,
            current_nonsecret_settings: settings,
        }),
    });
    screen
}

#[test]
fn only_affirmative_consent_records_the_selected_accounts_and_session() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    rail_core::paths::create_private_dir(&paths.runtime_dir).unwrap();
    let id = SetupSessionId::new();
    let mut screen = setup_at(&paths, id);
    assert!(screen.model.draft().accounts.is_empty());
    screen.handle_key(key(KeyCode::Tab));
    assert_eq!(screen.focus, Focus::Account(1));
    assert!(screen.handle_key(key(KeyCode::Char(' '))).is_empty());
    assert!(fs::read_dir(&paths.runtime_dir).unwrap().next().is_none());
    screen.focus = Focus::Primary;
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(screen.model.step(), SetupStep::Connect);
    let records: Vec<_> = fs::read_dir(&paths.runtime_dir)
        .unwrap()
        .map(|entry| fs::read(entry.unwrap().path()).unwrap())
        .collect();
    assert_eq!(records.len(), 1);
    let approval: serde_json::Value = serde_json::from_slice(&records[0]).unwrap();
    assert!(approval["session_id"] == serde_json::json!(id));
    assert_eq!(approval["consent_version"], CONSENT_VERSION);
    assert_eq!(approval["payload_version"], PAYLOAD_VERSION);
    assert!(approval["accounts"] == serde_json::json!(["work@example.test"]));
}

#[test]
fn approval_write_failure_keeps_the_key_check_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(root.path());
    fs::write(&paths.runtime_dir, b"not a directory").unwrap();
    let mut screen = setup_at(&paths, SetupSessionId::new());
    screen.handle_key(key(KeyCode::Char(' ')));
    screen.focus = Focus::Primary;
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(screen.model.step(), SetupStep::Consent);
    assert!(screen.input_warning.is_some());
    assert!(!screen.controls().contains(&Focus::Verify));
}

#[test]
fn disabled_settings_explain_local_choices_without_requesting_hosted_consent() {
    let mut screen = configured(SplitSetupMode::Settings, fixture_settings());
    let render = |screen: &JevSetupScreen| {
        snapshot(100, 35, |frame| {
            screen.render(frame, &Theme::default(), Icons::Ascii)
        })
    };
    let selection = render(&screen);
    assert!(selection.contains("Hosted sorting is off."));
    assert!(selection.contains("[Continue]"));
    assert!(!selection.contains("I agree"));
    screen.focus = Focus::Primary;
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(screen.model.step(), SetupStep::Review);
    let review = render(&screen);
    assert!(review.contains("Saving keeps hosted sorting off."));
    assert!(review.contains("Save setup settings"));
}

/// Read every visible body row by paging the compact terminal in both directions.
fn compact_disclosure() -> String {
    let mut screen = screen();
    let render = |screen: &JevSetupScreen| {
        render_lines(40, 10, |f| {
            screen.render(f, &Theme::default(), Icons::Ascii)
        })
    };
    render(&screen);
    for _ in 0..screen.row_count.get() {
        screen.handle_key(key(KeyCode::PageUp));
    }
    let mut rows = BTreeMap::new();
    for _ in 0..=screen.row_count.get() {
        let page = render(&screen);
        let offset = screen.list.borrow().offset();
        for (index, line) in page[1..9].iter().enumerate() {
            rows.insert(offset + index, line[2..].trim().to_owned());
        }
        if offset + usize::from(screen.page_rows.get()) >= screen.row_count.get() {
            break;
        }
        assert!(screen.handle_key(key(KeyCode::PageDown)).is_empty());
    }
    rows.into_values()
        .collect::<String>()
        .split_whitespace()
        .collect::<String>()
        .to_lowercase()
}

#[test]
fn compact_consent_exposes_vendor_payload_and_terms_before_agreement() {
    let copy = compact_disclosure();
    for required in [
        "TypeSafe",
        "third-party",
        "api.typesafe.ai",
        "24 messages",
        "subject",
        "snippet",
        "2,048 bytes of plain text",
        "From, To and Cc",
        "sent replies",
        "other people's addresses",
        "split questions",
        "mail-evidence question",
        "attachments",
        "HTML",
        "raw headers",
        "Bcc",
        "no fixed standard retention period",
        "https://typesafe.ai/legal/privacy-policy",
        "https://help.typesafe.ai/articles/5974925716",
        "I agree for selected accounts",
    ] {
        let needle = required
            .split_whitespace()
            .collect::<String>()
            .to_lowercase();
        assert!(copy.contains(&needle), "missing disclosure: {required}");
    }
}
