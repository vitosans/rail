//! Focus-following modal viewport. Row budgets collapse before controls do.

use rail_core::config::Icons;
use rail_core::ops::splits::{SplitFeatureState, SplitPauseReason};
use rail_core::splits::SplitScope;
use ratatui::{Frame, layout::Rect, widgets::Clear};

use super::TeachUndo;
use super::{EditorField, Page, Refresh, RouteFocus, SplitUi, routing};
use crate::tui::{clock::Clock, modals, text, theme::Theme};

#[path = "splits_teach_bulk_view.rs"]
mod bulk;
#[path = "splits_view/manage.rs"]
mod manage;
#[path = "splits_teach_modal.rs"]
mod modal;
#[path = "splits_view_rows.rs"]
mod rows;
#[path = "splits_teach_view.rs"]
mod teach;
use modal::TeachModal;
use rows::{Row, control, draw_rows, field_error, input_rows, plain, wrapped};

const MODAL_WIDTH: u16 = 92;
const MODAL_HEIGHT: u16 = 36;
const COMPACT_COLUMNS: u16 = 60;
const COMPACT_ROWS: u16 = 18;

pub(in crate::tui::screens::mail) fn draw_opening_bulk(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    count: usize,
) {
    if area.is_empty() {
        return;
    }
    let modal = TeachModal::new(area, "Teach selected conversations");
    let mut rows = Vec::new();
    if modal.compact {
        plain(&mut rows, modal.title, theme.accent);
    }
    wrapped(
        &mut rows,
        &format!("Loading split choices for {count} selected conversations…"),
        modal.width,
        theme.text,
    );
    plain(&mut rows, "Esc Close", theme.muted);
    modal.draw(frame, theme, rows);
}

fn modal_area(frame: &mut Frame, area: Rect, theme: &Theme, title: &str) -> (Rect, bool) {
    let compact = area.width <= COMPACT_COLUMNS || area.height <= COMPACT_ROWS;
    let inner = if compact {
        frame.render_widget(Clear, area);
        modals::paint_background(frame, area, theme);
        area
    } else {
        modals::boxed(
            frame,
            area,
            MODAL_WIDTH.min(area.width.saturating_sub(2)),
            MODAL_HEIGHT.min(area.height.saturating_sub(2)),
            title,
            theme,
        )
    };
    (inner, compact)
}

impl SplitUi {
    pub fn view_at(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        icons: Icons,
        clock: &Clock,
        undo: TeachUndo,
    ) {
        self.mark_proposal_displayed(false);
        self.begin_bulk_frame(area);
        if area.width == 0 || area.height == 0 {
            return;
        }
        if matches!(self.page, Page::Teach | Page::TeachBulk) {
            let modal = TeachModal::new(area, self.title());
            if self.page == Page::Teach {
                self.draw_teach(frame, modal, theme, icons, undo);
            } else {
                self.draw_bulk(frame, modal, theme, icons, undo);
            }
            return;
        }
        let (inner, compact) = modal_area(frame, area, theme, self.title());
        if inner.is_empty() {
            return;
        }
        let mut rows = Vec::new();
        if compact && inner.height >= 3 {
            plain(&mut rows, self.title(), theme.accent);
        }
        if let Some(error) = self.error {
            wrapped(&mut rows, error, inner.width as usize, theme.error);
        }
        if !matches!(self.page, Page::Route) {
            self.readiness_rows(&mut rows, theme);
        }
        if matches!(self.page, Page::Manage) {
            self.status_rows(&mut rows, inner, theme, clock);
        }
        self.page_rows(&mut rows, inner.width as usize, theme, icons);
        draw_rows(frame, inner, rows);
    }

    fn readiness_rows(&self, rows: &mut Vec<Row>, theme: &Theme) {
        if self.pending.is_some() {
            plain(
                rows,
                "Saving or loading... Esc returns to mail.",
                theme.muted,
            );
        }
        if self.refresh == Refresh::Required && self.refresh_failed {
            plain(rows, "Split choices could not be refreshed.", theme.error);
            plain(rows, "Return to mail, then open", theme.muted);
            plain(rows, "Manage splits to try again.", theme.muted);
        } else if self.refresh.blocks(self.page == Page::Editor) {
            plain(
                rows,
                "Refreshing split choices... Esc returns to mail.",
                theme.muted,
            );
        }
    }

    fn title(&self) -> &'static str {
        match self.page {
            Page::Manage => "Manage splits",
            Page::ChooseCriterion => "New split inbox",
            Page::Editor => {
                if self.editor.as_ref().is_some_and(|editor| editor.create) {
                    "Create split"
                } else {
                    "Edit split"
                }
            }
            Page::Route => match self.route.as_ref() {
                Some(route) if route.remove_only => "Remove from split",
                Some(route) if route.source.is_some() => "Move to split",
                _ => "Add to split",
            },
            Page::Teach if self.example_prompt_open() => "Teach similar mail",
            Page::Teach => "Teach me",
            Page::TeachBulk => "Teach selected conversations",
            Page::Rules => "Why is this here?",
            Page::Delete { .. } => "Delete split",
            Page::Discard { .. } => "Discard changes?",
        }
    }

    fn page_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        match self.page {
            Page::Manage => self.manage_rows(rows, width, theme, icons),
            Page::ChooseCriterion => {
                rows::creation_rows(rows, self.creation.as_ref(), theme, icons)
            }
            Page::Editor => self.editor_rows(rows, width, theme, icons),
            Page::Route => self.route_rows(rows, width, theme, icons),
            Page::Teach | Page::TeachBulk => {}
            Page::Rules => self.rules_rows(rows, width, theme, icons),
            Page::Delete { id, confirm } => {
                let name = self
                    .snapshot
                    .definitions
                    .iter()
                    .find(|split| split.id == id)
                    .map_or("Deleted split", |split| split.name.as_str());
                wrapped(
                    rows,
                    &format!(
                        "Delete {name} and its routing rules? Messages will stay in your mailboxes."
                    ),
                    width,
                    theme.text,
                );
                wrapped(
                    rows,
                    "Deletion cannot be undone. You can cancel and Disable instead.",
                    width,
                    theme.muted,
                );
                control(rows, "Cancel", !confirm, true, theme, icons);
                control(rows, "Delete split", confirm, true, theme, icons);
            }
            Page::Discard { discard } => {
                wrapped(
                    rows,
                    "Your edited draft has not been saved.",
                    width,
                    theme.text,
                );
                control(rows, "Keep editing", !discard, true, theme, icons);
                control(rows, "Discard changes", discard, true, theme, icons);
            }
        }
    }

    fn editor_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some(editor) = &self.editor else {
            return;
        };
        input_rows(
            rows,
            "Name",
            &editor.name,
            editor.focus == EditorField::Name,
            width,
            theme,
            icons,
        );
        field_error(rows, editor, EditorField::Name, width, theme);
        rows::criterion_rows(rows, editor, width, theme, icons);
        control(
            rows,
            if editor.advanced {
                "Advanced: expanded"
            } else {
                "Advanced: collapsed"
            },
            editor.focus == EditorField::Advanced,
            true,
            theme,
            icons,
        );
        if editor.advanced {
            self.advanced_rows(rows, width, theme, icons);
        }
        self.editor_actions(rows, theme, icons);
    }

    fn editor_actions(&self, rows: &mut Vec<Row>, theme: &Theme, icons: Icons) {
        let Some(editor) = &self.editor else {
            return;
        };
        for (label, field) in [("Save", EditorField::Save), ("Cancel", EditorField::Cancel)] {
            let enabled = field != EditorField::Save || self.can_send(true);
            control(rows, label, editor.focus == field, enabled, theme, icons);
        }
        plain(
            rows,
            if editor.is_local() {
                "Tab: fields   Save: Enter"
            } else {
                "Tab: fields   Enter: newline in criterion   Save: Enter"
            },
            theme.muted,
        );
    }

    fn advanced_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some(editor) = &self.editor else {
            return;
        };
        input_rows(
            rows,
            "Rail filter",
            &editor.filter,
            editor.focus == EditorField::Filter,
            width,
            theme,
            icons,
        );
        field_error(rows, editor, EditorField::Filter, width, theme);
        wrapped(
            rows,
            "Use Rail filters such as from:, subject:, is:unread, before:YYYY-MM-DD. Dates in split rules use UTC.",
            width,
            theme.muted,
        );
        control(
            rows,
            &format!("Remove from Unsorted: {}", yes(editor.remove)),
            editor.focus == EditorField::Remove,
            true,
            theme,
            icons,
        );
        control(
            rows,
            &format!("Hide when empty: {}", yes(editor.hide)),
            editor.focus == EditorField::Hide,
            true,
            theme,
            icons,
        );
    }

    fn route_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some(route) = &self.route else {
            return;
        };
        if let Some(source) = route.source {
            plain(rows, &format!("From: {}", self.name(source)), theme.text);
        }
        if route.threads.len() > 1 {
            plain(
                rows,
                &format!("{} conversations selected", route.threads.len()),
                theme.text,
            );
        }
        if !route.remove_only {
            self.destination_rows(rows, width, theme, icons);
        }
        self.scope_rows(rows, width, theme, icons);
        self.preview_rows(rows, width, theme);
        self.route_actions(rows, width, theme, icons);
    }

    fn destination_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some(route) = &self.route else {
            return;
        };
        input_rows(
            rows,
            "Find destination",
            &route.query,
            route.focus == RouteFocus::Destination,
            width,
            theme,
            icons,
        );
        let candidates = route.candidates(&self.snapshot);
        let selected = candidates
            .iter()
            .position(|id| Some(*id) == route.destination)
            .unwrap_or(0);
        let start = selected
            .saturating_sub(1)
            .min(candidates.len().saturating_sub(3));
        for id in candidates.iter().skip(start).take(3) {
            let selected = Some(*id) == route.destination;
            plain(
                rows,
                &format!(
                    "{} {}",
                    if selected { "[selected]" } else { "[ ]" },
                    self.name(*id)
                ),
                if selected { theme.accent } else { theme.text },
            );
        }
        if candidates.is_empty() {
            plain(rows, "No matching enabled splits.", theme.muted);
        } else if candidates.len() > 3 {
            plain(
                rows,
                &format!("{} destinations. Up/Down to choose.", candidates.len()),
                theme.muted,
            );
        }
    }

    fn scope_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some(route) = &self.route else {
            return;
        };
        let scope = match route.scope {
            SplitScope::Conversation => "This conversation".into(),
            SplitScope::Sender => format!(
                "Always for {}",
                route
                    .anchor
                    .as_ref()
                    .map_or("unavailable", |anchor| &anchor.address)
            ),
            SplitScope::Domain => format!(
                "Always for {}",
                route
                    .anchor
                    .as_ref()
                    .map_or("unavailable", |anchor| &anchor.domain)
            ),
        };
        control(
            rows,
            &format!("Apply to: {scope}"),
            route.focus == RouteFocus::Scope,
            true,
            theme,
            icons,
        );
        if route.threads.len() != 1 || route.anchor.is_none() {
            wrapped(
                rows,
                "Sender and domain choices require one conversation with a routing sender.",
                width,
                theme.muted,
            );
        }
    }

    fn preview_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme) {
        let Some(route) = &self.route else {
            return;
        };
        if let Some((request, preview)) = &route.preview {
            if route
                .request(&self.snapshot)
                .as_ref()
                .is_some_and(|current| routing::same_request(current, request))
                && route.has_current_preview(request, self.known_view_revision)
            {
                wrapped(
                    rows,
                    &format!(
                        "Preview: {} conversations affected.",
                        preview.affected_conversations
                    ),
                    width,
                    theme.text,
                );
                if let Some(reason) = routing::precedence_notice(&preview.selected_outcomes) {
                    wrapped(rows, reason, width, theme.muted);
                }
            }
        } else if route.scope != SplitScope::Conversation {
            plain(
                rows,
                "Preview required before applying this rule.",
                theme.muted,
            );
        }
    }

    fn route_actions(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some(route) = &self.route else {
            return;
        };
        wrapped(
            rows,
            "Other split choices stay as they are.",
            width,
            theme.muted,
        );
        control(
            rows,
            "Cancel",
            route.focus == RouteFocus::Cancel,
            true,
            theme,
            icons,
        );
        // Keep readiness beside Submit in the compact focus-following viewport.
        self.readiness_rows(rows, theme);
        control(
            rows,
            if self.route_needs_preview() {
                "Preview"
            } else if route.remove_only {
                "Remove"
            } else if route.source.is_some() {
                "Move"
            } else {
                "Add"
            },
            route.focus == RouteFocus::Submit,
            !self.closed
                && self.pending.is_none()
                && self.refresh == Refresh::Current
                && route.request(&self.snapshot).is_some(),
            theme,
            icons,
        );
        plain(
            rows,
            "Tab: scope/actions   Enter: choose   Esc: back",
            theme.muted,
        );
    }

    fn rules_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some((_, rules)) = &self.rules else {
            return;
        };
        for (id, resolution) in &rules.resolutions {
            plain(rows, self.name(*id), theme.accent);
            wrapped(
                rows,
                &routing::source_reason(
                    resolution,
                    rules.routing_sender.as_ref(),
                    rules.question_versions.get(id).copied(),
                ),
                width,
                theme.text,
            );
        }
        if rules.resolutions.is_empty() {
            wrapped(
                rows,
                "No split classifications are available.",
                width,
                theme.muted,
            );
        }
        control(
            rows,
            "Reset conversation choices",
            self.rules_focus == 0,
            self.snapshot.local_routing_ready(),
            theme,
            icons,
        );
        wrapped(
            rows,
            "Reset keeps sender and domain rules.",
            width,
            theme.muted,
        );
        self.reset_rows(rows, width, theme, icons);
        plain(
            rows,
            "Tab: choices   Enter: clear named scope   Esc: back",
            theme.muted,
        );
    }

    fn reset_rows(&self, rows: &mut Vec<Row>, width: usize, theme: &Theme, icons: Icons) {
        let Some((_, rules)) = &self.rules else {
            return;
        };
        let resettable = self.resettable_rules();
        for (index, rule) in resettable.iter().enumerate() {
            let scope = match rule.scope {
                SplitScope::Conversation => "conversation",
                SplitScope::Sender => "sender",
                SplitScope::Domain => "domain",
            };
            control(
                rows,
                &format!(
                    "Clear {scope} choice: {} / {}",
                    self.name(rule.split_id),
                    rule.subject
                ),
                self.rules_focus == index + 1,
                true,
                theme,
                icons,
            );
            let next = next_source(rule, &rules.applicable_rules);
            wrapped(rows, &format!("Next source: {next}"), width, theme.muted);
        }
        control(
            rows,
            "Close",
            self.rules_focus == resettable.len() + 1,
            true,
            theme,
            icons,
        );
    }

    fn name(&self, id: rail_core::splits::SplitId) -> &str {
        self.snapshot
            .definitions
            .iter()
            .find(|split| split.id == id)
            .map_or("Unavailable split", |split| split.name.as_str())
    }
}

fn rank(scope: SplitScope) -> u8 {
    match scope {
        SplitScope::Conversation => 0,
        SplitScope::Sender => 1,
        SplitScope::Domain => 2,
    }
}
fn next_source(
    rule: &rail_core::splits::ApplicableRule,
    rules: &[rail_core::splits::ApplicableRule],
) -> String {
    let next = rules
        .iter()
        .filter(|other| other.split_id == rule.split_id && other.scope != rule.scope)
        .min_by_key(|other| rank(other.scope));
    next.map_or_else(
        || "Current filter and Jev evidence".into(),
        |rule| {
            format!(
                "{} rule for {}",
                match rule.scope {
                    SplitScope::Conversation => "Conversation",
                    SplitScope::Sender => "Sender",
                    SplitScope::Domain => "Domain",
                },
                rule.subject
            )
        },
    )
}

fn yes(value: bool) -> &'static str {
    if value { "Yes" } else { "No" }
}
