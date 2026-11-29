use super::*;

pub(super) struct RouteScript {
    pub(super) frames: std::collections::VecDeque<String>,
    pub(super) keys: Vec<Vec<u8>>,
}

impl RouteTerminal for RouteScript {
    async fn observe(&mut self, before: &str, wait: RouteWait) -> String {
        while let Some(frame) = self.frames.pop_front() {
            if route_observed(&frame, before, wait) {
                return frame;
            }
        }
        std::future::pending().await
    }

    fn send(&mut self, keys: &[u8]) {
        self.keys.push(keys.to_vec());
    }
}

pub(super) fn route_frame(focus: &str, required: bool) -> String {
    let mark = |name| if name == focus { "> " } else { "  " };
    let (preview, action) = if required {
        ("Preview required before applying this rule.", "Preview")
    } else {
        ("Preview: 3 conversations affected.", "Move")
    };
    format!(
        "✉  All inboxes┌ Move to split ───────────────────────────────────────────────────────────────────────────┐    2023-11-14\n\
         ★  Starred    │From: Billing                                                                             │    2023-11-14\n\
         ✎  Drafts     │Find destination                                                                          │    2023-11-14\n\
         ➤  Sent       │{}Needs reply                                                                             │    2023-11-14\n\
         ✕  Trash      │[selected] Needs reply                                                                    │\n\
         ──────────────│{}Apply to: Always for example.test                                                       │\n\
         SPLITS        │{preview}│\n\
         ✉  Billing    │{}Cancel                                                                                  │\n\
         ✉  Needs reply│{}{action}│\n\
                       └──────────────────────────────────────────────────────────────────────────────────────────┘",
        mark("Needs reply"),
        mark("Apply to: Always for example.test"),
        mark("Cancel"),
        mark(action),
    )
}

pub(super) async fn scripted_route(
    frames: Vec<String>,
) -> (Result<(), &'static str>, Vec<Vec<u8>>, usize) {
    let mut terminal = RouteScript {
        frames: frames.into(),
        keys: Vec::new(),
    };
    let mut checks = 0;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let result = route_confirmation(&mut terminal, 3, deadline, || checks += 1).await;
    (result, terminal.keys, checks)
}

struct RecordedRoute {
    script: RouteScript,
    observed_keys: Vec<usize>,
}

impl RecordedRoute {
    fn new(frames: Vec<String>) -> Self {
        Self {
            script: RouteScript {
                frames: frames.into(),
                keys: Vec::new(),
            },
            observed_keys: Vec::new(),
        }
    }
}

impl RouteTerminal for RecordedRoute {
    async fn observe(&mut self, before: &str, wait: RouteWait) -> String {
        let frame = self.script.observe(before, wait).await;
        self.observed_keys.push(self.script.keys.len());
        frame
    }

    fn send(&mut self, keys: &[u8]) {
        self.script.send(keys);
    }
}

fn refresh_frame() -> String {
    "✉  All inboxes┌ Move to split ───────────────────────────────────────────────────────────────────────────┐    2023-11-14
★  Starred    │From: Billing                                                                             │    2023-11-14
✎  Drafts     │Find destination                                                                          │    2023-11-14
➤  Sent       │  Needs reply                                                                             │    2023-11-14
✕  Trash      │[selected] Needs reply                                                                    │
──────────────│  Apply to: Always for example.test                                                       │
SPLITS        │Preview required before applying this rule.                                               │
✉  Unsorted   │Other split choices stay as they are.                                                     │
✉  Billing    │> Cancel                                                                                  │
✉  Needs reply│Refreshing split choices... Esc returns to mail.                                          │
ACCOUNTS      │  Preview (unavailable)                                                                   │
▾  R  reader  │Tab: scope/actions   Enter: choose   Esc: back                                            │
              │                                                                                          │
              └──────────────────────────────────────────────────────────────────────────────────────────┘"
        .to_owned()
}

#[tokio::test]
async fn route_submit_waits_through_explicit_refresh_without_keys() {
    let mut terminal = RecordedRoute::new(vec![
        refresh_frame(),
        format!("clock changed\n{}", refresh_frame()),
        route_frame("Cancel", true),
        route_frame("Preview", true),
        route_frame("Preview", true),
        refresh_frame().replace("Refreshing split choices", "Saving or loading"),
        route_frame("Move", false),
        route_frame("Move", false),
    ]);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let result = route_confirmation(&mut terminal, 3, deadline, || {}).await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        terminal.script.keys,
        [b"\t".to_vec(), b"\r".to_vec(), b"\r".to_vec()]
    );
    assert_eq!(terminal.observed_keys, [0, 0, 1, 1, 2, 2]);
}

#[tokio::test]
async fn route_submit_rejects_negative_states_during_refresh() {
    let pending = refresh_frame();
    let wrong_count = pending
        .replace(
            "Preview required before applying this rule.",
            "Preview: 2 conversations affected.",
        )
        .replace("Preview (unavailable)", "Move (unavailable)");
    for bad in [
        pending.replace("From: Billing", "From: Other"),
        pending.replace("[selected] Needs reply", "[selected] Other"),
        pending.replace("Always for example.test", "This conversation"),
        wrong_count,
        pending.replace('┘', ""),
        String::from("Manage splits"),
        pending.replace(
            "Other split choices stay as they are.",
            "Route request failed.",
        ),
        pending.replace("Find destination", "From: Other"),
    ] {
        let (result, keys, _) = scripted_route(vec![pending.clone(), bad]).await;
        assert!(result.is_err());
        assert!(keys.is_empty(), "refresh never excuses a negative state");
    }
}

#[tokio::test]
async fn route_submit_refresh_exhausts_original_deadline_without_keys() {
    let mut terminal = RecordedRoute::new(vec![refresh_frame(), refresh_frame()]);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(20);
    let limit = deadline + std::time::Duration::from_millis(20);
    let result =
        tokio::time::timeout_at(limit, route_confirmation(&mut terminal, 3, deadline, || {}))
            .await
            .expect("original Pending deadline must finish inside independent 40ms bound");
    assert_eq!(result, Err("absolute Move confirmation deadline exhausted"));
    assert!(tokio::time::Instant::now() < limit);
    assert!(terminal.script.keys.is_empty());
    assert_eq!(terminal.observed_keys, [0], "driver entered Pending");
    assert!(
        terminal.script.frames.is_empty(),
        "both Pending frames consumed"
    );
}

#[tokio::test]
async fn route_submit_refresh_does_not_hide_second_invalidation() {
    let (result, keys, _) = scripted_route(vec![
        route_frame("Preview", true),
        route_frame("Preview", true),
        route_frame("Move", false),
        refresh_frame(),
    ])
    .await;
    assert_eq!(result, Err("Move preview invalidated twice"));
    assert_eq!(keys, [b"\r".to_vec()], "only the explicit Preview was sent");
}

#[tokio::test]
async fn route_submit_refresh_preserves_navigation_budget() {
    let mut frames = vec![route_frame("Cancel", false)];
    for index in 0..32 {
        frames.push(refresh_frame());
        let focus = if index % 2 == 0 {
            "Needs reply"
        } else {
            "Cancel"
        };
        frames.push(route_frame(focus, false));
    }
    let (result, keys, _) = scripted_route(frames).await;
    assert_eq!(result, Err("Move exceeded 32 Tab transitions"));
    assert_eq!(keys, vec![b"\t".to_vec(); 32]);
}

#[tokio::test]
async fn route_submit_revalidates_refresh_after_nonmutation_checks() {
    let mut terminal = RecordedRoute::new(vec![
        route_frame("Move", false),
        refresh_frame(),
        route_frame("Preview", true),
        route_frame("Preview", true),
        route_frame("Move", false),
        route_frame("Move", false),
    ]);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let result = route_confirmation(&mut terminal, 3, deadline, || {}).await;
    assert_eq!(result, Ok(()));
    assert_eq!(terminal.script.keys, [b"\r".to_vec(), b"\r".to_vec()]);
    assert_eq!(terminal.observed_keys, [0, 0, 0, 0, 1, 1]);
}
