//! Public terminal controls for the complete journey; no product state mutation.

use super::{Terminal, ui};

fn focused(frame: &str) -> &str {
    frame
        .lines()
        .find_map(|line| {
            let (prefix, value) = line.split_once("> ")?;
            let value = if prefix.ends_with('│') {
                value.rsplit_once('│')?.0
            } else {
                value
            };
            Some(value.trim_end())
        })
        .unwrap_or("")
}

#[test]
fn focused_control_stays_inside_the_dialog_border() {
    for (frame, label) in [
        (
            "✎ Drafts │> Apply to: This conversation  │ 2023-11-14",
            "Apply to: This conversation",
        ),
        ("✕ Trash  │> Cancel  │ 2023-11-14", "Cancel"),
        (
            "✎ Drafts │> Keep │ together  │ 2023-11-14",
            "Keep │ together",
        ),
        ("─────────│> Remove  │", "Remove"),
        ("✎ Drafts │> Incomplete control", ""),
    ] {
        assert_eq!(focused(frame), label, "{frame}");
    }
}

#[test]
fn focused_control_preserves_compact_labels_and_unavailable_state() {
    for (frame, label) in [
        ("> Save  \n  Cancel", "Save"),
        ("> Keep │ together  ", "Keep │ together"),
        ("> Keep │  ", "Keep │"),
        ("> Save (unavailable)  ", "Save (unavailable)"),
        ("  Save\n  Cancel", ""),
    ] {
        assert_eq!(focused(frame), label, "{frame}");
    }
}

fn selected_scope(frame: &str) -> &str {
    frame
        .lines()
        .find_map(|line| line.split_once("Rail │ ").map(|(_, value)| value))
        .and_then(|value| value.split_once(" · ").map(|(name, _)| name))
        .unwrap_or("")
}

pub(super) async fn scope(terminal: &mut Terminal, name: &str) {
    ui::inbox(terminal).await;
    for _ in 0..3 {
        let previous = selected_scope(&terminal.frame()).to_owned();
        ui::palette(terminal, "Next split inbox").await;
        let frame = terminal
            .wait("next visible split selected", |frame| {
                !frame.contains("Command palette")
                    && !selected_scope(frame).is_empty()
                    && selected_scope(frame) != previous
            })
            .await;
        if ui::active_scope(&frame, name) {
            return;
        }
    }
    panic!("requested synthetic split was not reachable through public navigation");
}

pub(super) async fn focus(terminal: &mut Terminal, label: &str) {
    for _ in 0..32 {
        let previous = focused(&terminal.frame()).to_owned();
        if previous == label {
            return;
        }
        terminal.keys(b"\t");
        terminal
            .wait("next visible dialog control focused", |frame| {
                focused(frame) != previous
            })
            .await;
    }
    terminal.capture("unreachable-dialog-control");
    panic!("requested public dialog control {label:?} was not focusable");
}

pub(super) async fn activate(terminal: &mut Terminal, label: &str) {
    focus(terminal, label).await;
    terminal.keys(b"\r");
}

pub(super) async fn close_manager(terminal: &mut Terminal) {
    terminal
        .wait("authoritative command returns to manager", |frame| {
            frame.contains("Manage splits") && !frame.contains("Saving or loading")
        })
        .await;
    terminal.keys(b"\x1b");
    terminal
        .wait("mail restored after manager", |frame| {
            !frame.contains("Manage splits") && !selected_scope(frame).is_empty()
        })
        .await;
}

async fn replace_focused(terminal: &mut Terminal, previous: &str, next: &str) {
    assert!(previous.is_ascii() && !previous.contains('\n'));
    terminal
        .wait("editor field focused with its previous value", |frame| {
            focused(frame) == previous
        })
        .await;
    if previous == next {
        return;
    }
    terminal.keys(b"\x1b[F");
    terminal.keys(&vec![0x7f; previous.len()]);
    terminal.keys(next.as_bytes());
    terminal
        .wait(
            "focused editor field contains the complete change",
            |frame| focused(frame) == next,
        )
        .await;
}

pub(super) async fn edit(
    terminal: &mut Terminal,
    old_name: &str,
    new_name: &str,
    old_question: &str,
    new_question: &str,
) {
    scope(terminal, old_name).await;
    ui::palette(terminal, "Edit this split inbox").await;
    terminal
        .wait("existing editor draft loaded", |frame| {
            frame.contains("Edit split") && frame.contains(old_name) && frame.contains(old_question)
        })
        .await;
    replace_focused(terminal, old_name, new_name).await;
    terminal.keys(b"\t");
    replace_focused(terminal, old_question, new_question).await;
    // From Question in the collapsed editor, Tab visits Advanced and then Save.
    terminal.keys(b"\t\t");
    terminal
        .wait("edited draft is ready on the Save control", |frame| {
            focused(frame) == "Save"
                && frame.contains("Edit split")
                && frame.contains(new_name)
                && frame.contains(new_question)
                && !frame.contains("Saving or loading")
                && !frame.contains("Refreshing split choices")
        })
        .await;
    terminal.keys(b"\r");
    close_manager(terminal).await;
}

async fn preview_sender(terminal: &mut Terminal) {
    focus(terminal, "Apply to: This conversation").await;
    terminal.keys(b"\x1b[C");
    let frame = terminal
        .wait("sender scope ready before preview", |frame| {
            focused(frame) == "Apply to: Always for sender@example.test"
                && frame.contains("[selected] Needs reply")
                && !frame.contains("Saving or loading")
                && !frame.contains("Refreshing split choices")
                && !frame.contains("Preview (unavailable)")
                && !frame.contains("Move (unavailable)")
        })
        .await;
    if frame.contains("Preview required before applying this rule.") {
        activate(terminal, "Preview").await;
    }
    terminal
        .wait("actual sender preview", |frame| {
            frame.contains("Always for sender@example.test")
                && frame.contains("Preview: 2 conversations affected.")
                && !frame.contains("Saving or loading")
                && !frame.contains("Refreshing split choices")
        })
        .await;
}

pub(super) async fn move_oldest(terminal: &mut Terminal, sender: bool) {
    scope(terminal, "Billing").await;
    terminal.keys(b"\x1b[F");
    ui::palette(terminal, "Move to split").await;
    terminal
        .wait("public move dialog captures Billing source", |frame| {
            frame.contains("From: Billing") && frame.contains("Apply to: This conversation")
        })
        .await;
    terminal.keys(b"Needs reply");
    terminal
        .wait("complete destination query before choosing", |frame| {
            focused(frame) == "Needs reply"
        })
        .await;
    terminal.keys(b"\x1b[B");
    terminal
        .wait("explicit destination selected", |frame| {
            frame.contains("[selected] Needs reply")
        })
        .await;
    if sender {
        preview_sender(terminal).await;
    }
    terminal.capture(if sender {
        "sender-move-preview"
    } else {
        "conversation-move"
    });
    activate(terminal, "Move").await;
    close_manager(terminal).await;
}

pub(super) async fn remove_oldest(terminal: &mut Terminal) {
    scope(terminal, "Needs reply").await;
    terminal.keys(b"\x1b[F");
    ui::palette(terminal, "Remove from this split").await;
    terminal
        .wait("public remove uses conversation scope", |frame| {
            frame.contains("Remove from split")
                && frame.contains("From: Needs reply")
                && frame.contains("Apply to: This conversation")
        })
        .await;
    activate(terminal, "Remove").await;
    close_manager(terminal).await;
}

pub(super) async fn rules_for_oldest(terminal: &mut Terminal, name: &str) {
    scope(terminal, name).await;
    terminal.keys(b"\x1b[F");
    ui::palette(terminal, "Reset conversation split choices").await;
    terminal
        .wait("public reset dialog has authoritative rules", |frame| {
            !frame.contains("Command palette")
                && frame.contains("Reset conversation choices")
                && !frame.contains("Saving or loading")
        })
        .await;
}

pub(super) async fn manager_select(terminal: &mut Terminal, name: &str) {
    ui::palette(terminal, "Manage split inboxes").await;
    let frame = terminal
        .wait("manager definitions visible", |frame| {
            frame.contains("Manage splits") && frame.contains(name)
        })
        .await;
    if focused(&frame).starts_with(&format!("{name} ")) {
        return;
    }
    let selected = frame.lines().position(|line| line.contains("> ")).unwrap();
    let target = frame
        .lines()
        .position(|line| line.contains(name) && line.contains("Enabled"))
        .expect("named enabled manager row");
    let arrow = if target < selected {
        b"\x1b[A"
    } else {
        b"\x1b[B"
    };
    terminal.keys(arrow);
    terminal
        .wait("named manager row focused", |frame| {
            focused(frame).starts_with(&format!("{name} "))
        })
        .await;
}

pub(super) async fn delete_bills(terminal: &mut Terminal) {
    manager_select(terminal, "Bills").await;
    activate(terminal, "Delete").await;
    terminal
        .wait("explicit named deletion confirmation", |frame| {
            frame.contains("Delete Bills and its routing rules?")
                && frame.contains("Deletion cannot be undone")
        })
        .await;
    activate(terminal, "Delete split").await;
    close_manager(terminal).await;
}

pub(super) fn rows(frame: &str, subjects: &[u8]) -> bool {
    (0..3)
        .all(|subject| frame.contains(&format!("subject-{subject}")) == subjects.contains(&subject))
}

pub(super) async fn counts(terminal: &mut Terminal, unsorted: &str, splits: &[(&str, &str)]) {
    terminal
        .wait("exact authoritative sidebar counts", |frame| {
            ui::sidebar_ready(frame)
                && ui::sidebar_count(frame, "Unsorted", unsorted)
                && splits
                    .iter()
                    .all(|(name, count)| ui::sidebar_count(frame, name, count))
        })
        .await;
}

#[derive(Clone, Copy)]
enum RouteWait {
    Current,
    Focus(usize),
    Available(usize, bool),
    Preview(usize),
}

trait RouteTerminal {
    async fn observe(&mut self, before: &str, wait: RouteWait) -> String;
    fn send(&mut self, keys: &[u8]);
}

fn route_observed(frame: &str, before: &str, wait: RouteWait) -> bool {
    match wait {
        RouteWait::Current => true,
        RouteWait::Focus(affected) => {
            focused(frame) != focused(before)
                || !matches!(route_control(frame, affected), Ok(RouteControl::Navigate))
        }
        RouteWait::Available(affected, refreshed) => match route_control(frame, affected) {
            Ok(RouteControl::Pending { preview_required }) => refreshed && preview_required,
            _ => true,
        },
        RouteWait::Preview(affected) => !matches!(
            route_control(frame, affected),
            Ok(RouteControl::PreviewInvalidated | RouteControl::Pending { .. })
        ),
    }
}

impl RouteTerminal for Terminal {
    async fn observe(&mut self, before: &str, wait: RouteWait) -> String {
        self.wait("explicit domain route confirmation", |frame| {
            route_observed(frame, before, wait)
        })
        .await
    }

    fn send(&mut self, keys: &[u8]) {
        self.keys(keys);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RouteControl {
    Navigate,
    ReadyMove,
    PreviewInvalidated,
    Pending { preview_required: bool },
}

fn route_rows(frame: &str) -> Result<Vec<&str>, &'static str> {
    if frame.matches("┌ Move to split ").count() != 1 {
        return Err("Move dialog identity is missing or ambiguous");
    }
    let mut lines = frame.lines();
    let title = lines
        .find(|line| line.contains("┌ Move to split "))
        .ok_or("Move dialog is absent or closed")?;
    let (_, title) = title.split_once('┌').ok_or("missing Move dialog corner")?;
    let (title, _) = title
        .split_once('┐')
        .ok_or("incomplete Move dialog title")?;
    if title.trim_matches(|ch| ch == ' ' || ch == '─') != "Move to split" {
        return Err("unexpected Move dialog title");
    }
    let mut rows = Vec::new();
    for line in lines {
        if line.trim_start().starts_with('└') {
            return if line.contains('┘') {
                Ok(rows)
            } else {
                Err("incomplete Move dialog border")
            };
        }
        let (_, row) = line.split_once('│').ok_or("missing Move dialog border")?;
        let (row, _) = row.rsplit_once('│').ok_or("missing Move dialog border")?;
        rows.push(row.trim());
    }
    Err("Move dialog has no closing border")
}

fn route_control(frame: &str, affected: usize) -> Result<RouteControl, &'static str> {
    let rows = route_rows(frame)?;
    let pending = validate_route(&rows, affected)?;
    let focused: Vec<_> = rows
        .iter()
        .filter_map(|row| row.strip_prefix("> "))
        .collect();
    if focused.len() != 1 {
        return Err("Move dialog must have exactly one focused control");
    }
    let focus = focused[0]
        .strip_suffix(" (unavailable)")
        .unwrap_or(focused[0]);
    let control = match focus {
        "Move" => RouteControl::ReadyMove,
        "Preview" => RouteControl::PreviewInvalidated,
        "Needs reply" | "Apply to: Always for example.test" | "Cancel" => RouteControl::Navigate,
        _ => return Err("unexpected Move focus"),
    };
    if pending {
        Ok(RouteControl::Pending {
            preview_required: rows.contains(&"Preview required before applying this rule."),
        })
    } else {
        Ok(control)
    }
}

fn validate_route(rows: &[&str], affected: usize) -> Result<bool, &'static str> {
    let mut values: Vec<_> = rows
        .iter()
        .map(|row| row.strip_prefix("> ").unwrap_or(row))
        .collect();
    let pending = route_pending(&values)?;
    for value in &mut values {
        if let Some(available) = value.strip_suffix(" (unavailable)") {
            if !pending || !matches!(available, "Move" | "Preview") {
                return Err("Move control is unavailable");
            }
            *value = available;
        }
    }
    for (prefix, required) in [
        ("From: ", "From: Billing"),
        ("[selected] ", "[selected] Needs reply"),
        ("Apply to: ", "Apply to: Always for example.test"),
    ] {
        let matching: Vec<_> = values
            .iter()
            .copied()
            .filter(|value| value.starts_with(prefix))
            .collect();
        if matching != [required] {
            return Err("Move identity, destination or domain changed");
        }
    }
    validate_route_readiness(&values, affected)?;
    Ok(pending)
}

fn route_pending(values: &[&str]) -> Result<bool, &'static str> {
    let known = [
        "",
        "From: Billing",
        "Find destination",
        "Needs reply",
        "[selected] Needs reply",
        "Apply to: Always for example.test",
        "Preview required before applying this rule.",
        "Other split choices stay as they are.",
        "Cancel",
        "Move",
        "Preview",
        "Move (unavailable)",
        "Preview (unavailable)",
        "Tab: scope/actions   Enter: choose   Esc: back",
        "A conversation choice takes priority.",
        "A sender choice takes priority.",
        "Review routing rules for the current result.",
        "Refreshing split choices... Esc returns to mail.",
        "Saving or loading... Esc returns to mail.",
    ];
    if values
        .iter()
        .any(|value| !known.contains(value) && !value.starts_with("Preview:"))
    {
        return Err("unexpected or error row in Move dialog");
    }
    Ok(
        values.contains(&"Refreshing split choices... Esc returns to mail.")
            || values.contains(&"Saving or loading... Esc returns to mail."),
    )
}

fn validate_route_readiness(values: &[&str], affected: usize) -> Result<(), &'static str> {
    let preview = format!("Preview: {affected} conversations affected.");
    let fresh: Vec<_> = values
        .iter()
        .copied()
        .filter(|value| value.starts_with("Preview:"))
        .collect();
    let required = values
        .iter()
        .filter(|value| **value == "Preview required before applying this rule.")
        .count();
    let moves = values.iter().filter(|value| **value == "Move").count();
    let previews = values.iter().filter(|value| **value == "Preview").count();
    if (moves == 1 && previews == 0 && required == 0 && fresh == [preview.as_str()])
        || (moves == 0 && previews == 1 && required == 1 && fresh.is_empty())
    {
        Ok(())
    } else {
        Err("mixed, stale or wrong-count Move readiness")
    }
}

fn route_time(deadline: tokio::time::Instant) -> Result<(), &'static str> {
    if tokio::time::Instant::now() >= deadline {
        Err("absolute Move confirmation deadline exhausted")
    } else {
        Ok(())
    }
}

fn route_send(
    terminal: &mut impl RouteTerminal,
    keys: &[u8],
    deadline: tokio::time::Instant,
) -> Result<(), &'static str> {
    route_time(deadline)?;
    terminal.send(keys);
    route_time(deadline)
}

async fn route_confirmation(
    terminal: &mut impl RouteTerminal,
    affected: usize,
    deadline: tokio::time::Instant,
    unchanged: impl FnMut(),
) -> Result<(), &'static str> {
    tokio::time::timeout_at(
        deadline,
        route_steps(terminal, affected, deadline, unchanged),
    )
    .await
    .map_err(|_| "absolute Move confirmation deadline exhausted")?
}

async fn checked_route(
    terminal: &mut impl RouteTerminal,
    mut frame: String,
    affected: usize,
    deadline: tokio::time::Instant,
    unchanged: &mut impl FnMut(),
) -> Result<(String, RouteControl), &'static str> {
    let mut control = route_control(&frame, affected)?;
    if matches!(
        control,
        RouteControl::ReadyMove | RouteControl::PreviewInvalidated
    ) {
        unchanged();
        route_time(deadline)?;
        frame = terminal.observe("", RouteWait::Current).await;
        route_time(deadline)?;
        control = route_control(&frame, affected)?;
        if control == RouteControl::Navigate {
            return Err("Move focus changed before explicit action");
        }
    }
    Ok((frame, control))
}

async fn route_steps(
    terminal: &mut impl RouteTerminal,
    affected: usize,
    deadline: tokio::time::Instant,
    mut unchanged: impl FnMut(),
) -> Result<(), &'static str> {
    route_time(deadline)?;
    unchanged();
    route_time(deadline)?;
    let mut frame = terminal.observe("", RouteWait::Current).await;
    let (mut tabs, mut refreshed) = (0, false);
    loop {
        route_time(deadline)?;
        let (observed, control) =
            checked_route(terminal, frame, affected, deadline, &mut unchanged).await?;
        frame = observed;
        match control {
            RouteControl::Navigate if tabs < 32 => {
                route_send(terminal, b"\t", deadline)?;
                tabs += 1;
                frame = terminal.observe(&frame, RouteWait::Focus(affected)).await;
            }
            RouteControl::Navigate => return Err("Move exceeded 32 Tab transitions"),
            RouteControl::Pending { preview_required } => {
                if refreshed && preview_required {
                    return Err("Move preview invalidated twice");
                }
                frame = terminal
                    .observe(&frame, RouteWait::Available(affected, refreshed))
                    .await;
            }
            RouteControl::PreviewInvalidated if !refreshed => {
                route_send(terminal, b"\r", deadline)?;
                refreshed = true;
                frame = terminal.observe(&frame, RouteWait::Preview(affected)).await;
                route_time(deadline)?;
                unchanged();
                route_time(deadline)?;
                if route_control(&frame, affected)? != RouteControl::ReadyMove {
                    return Err("fresh Preview did not leave focused Move");
                }
            }
            RouteControl::PreviewInvalidated => return Err("Move preview invalidated twice"),
            RouteControl::ReadyMove => return route_send(terminal, b"\r", deadline),
        }
    }
}

pub(super) async fn confirm_domain_move(
    terminal: &mut Terminal,
    affected: usize,
    deadline: tokio::time::Instant,
    unchanged: impl FnMut(),
) {
    if let Err(reason) = route_confirmation(terminal, affected, deadline, unchanged).await {
        terminal.capture("domain-confirmation-rejected");
        panic!("{reason}");
    }
}

#[path = "splits_e01_route_tests.rs"]
mod route_tests;
use route_tests::{RouteScript, route_frame, scripted_route};

#[tokio::test]
async fn route_submit_invalidation_requires_explicit_preview() {
    let (result, keys, checks) = scripted_route(vec![
        route_frame("Apply to: Always for example.test", false),
        route_frame("Cancel", true),
        route_frame("Preview", true),
        route_frame("Preview", true),
        format!("clock changed\n{}", route_frame("Preview", true)),
        route_frame("Move", false),
        route_frame("Move", false),
    ])
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        keys,
        [
            b"\t".to_vec(),
            b"\t".to_vec(),
            b"\r".to_vec(),
            b"\r".to_vec()
        ]
    );
    assert_eq!(checks, 4);
    let (result, keys, checks) =
        scripted_route(vec![route_frame("Move", false), route_frame("Move", false)]).await;
    assert_eq!(result, Ok(()));
    assert_eq!(keys, [b"\r".to_vec()]);
    assert_eq!(checks, 2);
}

#[tokio::test]
async fn route_submit_rejects_invalid_frames_without_enter() {
    let ready = route_frame("Move", false);
    for bad in [
        String::new(),
        ready.replace('┐', ""),
        ready.replace('┘', ""),
        ready.replace("Move to split", "Manage splits"),
        ready.replace("Move to split", "Move to split other"),
        format!("{ready}\n{ready}"),
        ready.replace("From: Billing", "From: Other"),
        ready.replace("[selected] Needs reply", "[selected] Other"),
        ready.replace("Always for example.test", "This conversation"),
        ready.replace("3 conversations", "2 conversations"),
        ready.replace("> Move", "> Move (unavailable)"),
        ready.replace(
            "Preview: 3 conversations affected.",
            "Preview required before applying this rule.",
        ),
        ready.replace(
            "│  Cancel",
            "│Preview required before applying this rule.│\n│  Cancel",
        ),
        ready.replace("│> Move│", "│  Move│"),
        route_frame("Preview", true).replace("> Preview", "> Preview (unavailable)"),
    ] {
        let (result, keys, _) = scripted_route(vec![bad.clone()]).await;
        assert!(result.is_err(), "{bad}");
        assert!(keys.is_empty(), "invalid observations emit no key: {bad}");
    }
}

#[tokio::test]
async fn route_submit_never_replays_preview_or_commits_wrong_count() {
    for bad in [
        format!("next capture\n{}", route_frame("Preview", true)),
        route_frame("Move", false).replace("3 conversations", "2 conversations"),
        String::from("Manage splits"),
    ] {
        let (result, keys, _) = scripted_route(vec![
            route_frame("Preview", true),
            route_frame("Preview", true),
            route_frame("Move", false),
            bad,
        ])
        .await;
        assert!(result.is_err());
        assert_eq!(keys, [b"\r".to_vec()], "only the Preview read was sent");
    }
}

#[tokio::test]
async fn route_submit_preserves_navigation_budget() {
    let mut frames = vec![route_frame("Cancel", false)];
    for index in 0..32 {
        let focus = if index % 2 == 0 {
            "Needs reply"
        } else {
            "Cancel"
        };
        frames.push(route_frame(focus, false));
    }
    let (result, keys, _) = scripted_route(frames.clone()).await;
    assert_eq!(result, Err("Move exceeded 32 Tab transitions"));
    assert_eq!(keys, vec![b"\t".to_vec(); 32]);
    *frames.last_mut().unwrap() = route_frame("Move", false);
    frames.push(route_frame("Move", false));
    let (result, keys, _) = scripted_route(frames).await;
    assert_eq!(result, Ok(()));
    assert_eq!(keys.len(), 33);
    assert_eq!(keys.last().unwrap(), b"\r");
}

#[tokio::test]
async fn route_submit_preserves_absolute_deadline() {
    let mut terminal = RouteScript {
        frames: [route_frame("Move", false)].into(),
        keys: vec![],
    };
    let result = route_confirmation(&mut terminal, 3, tokio::time::Instant::now(), || {}).await;
    assert_eq!(result, Err("absolute Move confirmation deadline exhausted"));
    assert!(terminal.keys.is_empty());
    terminal.frames = [route_frame("Cancel", false)].into();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1);
    let result = route_confirmation(&mut terminal, 3, deadline, || {}).await;
    assert_eq!(result, Err("absolute Move confirmation deadline exhausted"));
    assert!(
        terminal.keys.len() <= 1,
        "deadline never restarts after Tab"
    );
    assert!(terminal.keys.iter().all(|keys| keys == b"\t"));
}

#[tokio::test]
async fn route_submit_reobserves_after_nonmutation_checks() {
    let (result, keys, _) = scripted_route(vec![
        route_frame("Move", false),
        route_frame("Preview", true),
        route_frame("Move", false),
        route_frame("Move", false),
    ])
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(keys, [b"\r".to_vec(), b"\r".to_vec()]);
    for bad in [
        route_frame("Move", false).replace("3 conversations", "2 conversations"),
        route_frame("Move", false).replace("> Move", "> Move (unavailable)"),
        route_frame("Cancel", false),
    ] {
        let (result, keys, _) = scripted_route(vec![route_frame("Move", false), bad]).await;
        assert!(result.is_err());
        assert!(keys.is_empty(), "no Enter from the pre-oracle Move frame");
    }
}

#[tokio::test]
async fn route_submit_rejects_mixed_identity_and_control_rows() {
    let ready = route_frame("Move", false);
    for extra in [
        "From: Other",
        "From: Billing",
        "[selected] Other",
        "[selected] Needs reply",
        "Apply to: This conversation",
        "Apply to: Always for example.test",
        "Preview",
        "> Cancel",
    ] {
        let bad = ready.replace(
            "│Find destination",
            &format!("│{extra}│\n│Find destination"),
        );
        let (result, keys, _) = scripted_route(vec![bad]).await;
        assert!(result.is_err(), "contradictory row: {extra}");
        assert!(keys.is_empty());
    }
}
