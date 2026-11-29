//! Modal-local keys never enter the global keymap. Esc remains available while busy.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use rail_core::config::FieldKeys;
use rail_core::ops::splits::SplitDeleteRequest;
use rail_core::splits::{SplitId, SplitScope};

use super::{EditorField, Page, RouteFocus, SplitCommand, SplitUi, UiOutcome};

fn pending_teach_key(command: &SplitCommand, key: KeyCode) -> bool {
    match command {
        SplitCommand::TeachRead(_) => true,
        SplitCommand::TeachApply(_) | SplitCommand::TeachFeedback(_) => {
            matches!(
                key,
                KeyCode::Down | KeyCode::Up | KeyCode::Tab | KeyCode::BackTab
            )
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManageAction {
    New,
    Edit,
    Toggle,
    Up,
    Down,
    Delete,
}

impl SplitUi {
    pub fn page(&self) -> Page {
        self.page
    }

    pub fn select(&mut self, id: SplitId) -> bool {
        if !self.snapshot.definitions.iter().any(|split| split.id == id) {
            return false;
        }
        self.selected = Some(id);
        true
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn key(&mut self, key: KeyEvent) -> UiOutcome {
        if self.closed || key.kind == KeyEventKind::Release {
            return UiOutcome::default();
        }
        if key.code == KeyCode::Esc {
            if self.page == Page::Teach && self.close_example_prompt() {
                return UiOutcome::default();
            }
            if self.pending.is_none() && self.field_escape(key) {
                return UiOutcome::default();
            }
            return self.escape();
        }
        if self.page == Page::TeachBulk {
            return self.bulk_key(key);
        }
        if let Some(work) = &self.pending {
            return if self.page == Page::Teach && pending_teach_key(&work.command, key.code) {
                self.teach_key(key)
            } else {
                UiOutcome::default()
            };
        }
        match self.page {
            Page::Manage => self.manage_key(key),
            Page::ChooseCriterion => {
                self.creation_key(key.code);
                UiOutcome::default()
            }
            Page::Editor => self.editor_key(key),
            Page::Route => self.route_key(key),
            Page::Teach => self.teach_key(key),
            Page::TeachBulk => self.bulk_key(key),
            Page::Rules => self.rules_key(key),
            Page::Delete { id, confirm } => self.delete_key(key, id, confirm),
            Page::Discard { discard } => self.discard_key(key, discard),
        }
    }

    fn discard_key(&mut self, key: KeyEvent, discard: bool) -> UiOutcome {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                self.page = Page::Discard { discard: !discard }
            }
            KeyCode::Enter => {
                self.page = if discard { Page::Manage } else { Page::Editor };
                if discard {
                    self.editor = None;
                }
            }
            _ => {}
        }
        UiOutcome::default()
    }

    fn field_escape(&mut self, key: KeyEvent) -> bool {
        match self.page {
            Page::Editor => self
                .editor
                .as_mut()
                .is_some_and(|editor| editor.take_escape(key)),
            Page::Route => {
                let Some(route) = self.route.as_mut().filter(|route| {
                    route.focus == RouteFocus::Destination && route.query.takes_esc()
                }) else {
                    return false;
                };
                route.query.handle_key(key);
                true
            }
            _ => false,
        }
    }

    fn escape(&mut self) -> UiOutcome {
        if self.pending.is_some() {
            return self.close();
        }
        match self.page {
            Page::Editor if self.editor.as_ref().is_some_and(|editor| editor.dirty()) => {
                self.page = Page::Discard { discard: false }
            }
            Page::Discard { .. } => self.page = Page::Editor,
            Page::Manage | Page::ChooseCriterion | Page::Teach | Page::TeachBulk => {
                return self.close();
            }
            Page::Rules if self.teach.is_some() => {
                self.page = Page::Teach;
                return UiOutcome {
                    effect: self.refresh_teach(),
                    ..UiOutcome::default()
                };
            }
            _ => {
                self.page = Page::Manage;
                self.editor = None;
                self.route = None;
                self.rules = None;
            }
        }
        UiOutcome::default()
    }

    fn close(&mut self) -> UiOutcome {
        self.closed = true;
        self.pending = None;
        UiOutcome {
            close: true,
            ..UiOutcome::default()
        }
    }

    pub fn paste(&mut self, value: &str) -> UiOutcome {
        if self.pending.is_some() || self.closed {
            return UiOutcome::default();
        }
        match self.page {
            Page::Editor => {
                if let Some(editor) = &mut self.editor {
                    editor.paste(value, self.field_keys);
                }
            }
            Page::Route => {
                if let Some(route) = &mut self.route
                    && route.focus == RouteFocus::Destination
                {
                    route.query.set_keys(FieldKeys::Basic);
                    for character in value.chars().filter(|c| !c.is_control()) {
                        route
                            .query
                            .handle_key(KeyEvent::from(KeyCode::Char(character)));
                    }
                    route.query.set_keys(self.field_keys);
                    route.destination = None;
                    route.preview = None;
                }
            }
            _ => {}
        }
        UiOutcome::default()
    }

    fn manage_fields(&self) -> Vec<usize> {
        let at = self.selected.and_then(|id| {
            self.snapshot
                .definitions
                .iter()
                .position(|split| split.id == id)
        });
        (0..=7)
            .filter(|field| match field {
                0 | 2 | 3 | 6 => at.is_some(),
                1 => self.snapshot.definitions.len() < 20,
                4 => at.is_some_and(|at| at > 0),
                5 => at.is_some_and(|at| at + 1 < self.snapshot.definitions.len()),
                _ => true,
            })
            .collect()
    }

    fn manage_key(&mut self, key: KeyEvent) -> UiOutcome {
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            let fields = self.manage_fields();
            self.manage_focus = step(&fields, self.manage_focus, key.code == KeyCode::BackTab);
        } else if self.manage_focus == 0 && matches!(key.code, KeyCode::Up | KeyCode::Down) {
            let definitions = &self.snapshot.definitions;
            if let Some(at) = definitions
                .iter()
                .position(|split| Some(split.id) == self.selected)
            {
                let next = if key.code == KeyCode::Up {
                    at.saturating_sub(1)
                } else {
                    (at + 1).min(definitions.len() - 1)
                };
                self.selected = Some(definitions[next].id);
            }
        } else if key.code == KeyCode::Enter {
            let action = match self.manage_focus {
                0 | 2 => ManageAction::Edit,
                1 => ManageAction::New,
                3 => ManageAction::Toggle,
                4 => ManageAction::Up,
                5 => ManageAction::Down,
                6 => ManageAction::Delete,
                _ => return self.close(),
            };
            return UiOutcome {
                effect: self.manage(action),
                ..UiOutcome::default()
            };
        }
        UiOutcome::default()
    }

    fn editor_key(&mut self, key: KeyEvent) -> UiOutcome {
        let Some(editor) = &mut self.editor else {
            return UiOutcome::default();
        };
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => editor.step(key.code == KeyCode::BackTab),
            KeyCode::Enter => match editor.focus {
                EditorField::Save => {
                    return UiOutcome {
                        effect: self.save_editor(),
                        ..UiOutcome::default()
                    };
                }
                EditorField::Cancel => return self.escape(),
                EditorField::Advanced => editor.advanced = !editor.advanced,
                EditorField::Remove => editor.remove = !editor.remove,
                EditorField::Hide => editor.hide = !editor.hide,
                _ => editor.edit_key(key),
            },
            KeyCode::Char(' ')
                if matches!(
                    editor.focus,
                    EditorField::Remove | EditorField::Hide | EditorField::Advanced
                ) =>
            {
                return self.editor_key(KeyEvent::from(KeyCode::Enter));
            }
            _ => editor.edit_key(key),
        }
        UiOutcome::default()
    }

    fn route_key(&mut self, key: KeyEvent) -> UiOutcome {
        let Some(route) = &mut self.route else {
            return UiOutcome::default();
        };
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            route.step(key.code == KeyCode::BackTab);
            return UiOutcome::default();
        }
        match route.focus {
            RouteFocus::Destination => destination_key(route, &self.snapshot, key),
            RouteFocus::Scope
                if matches!(key.code, KeyCode::Left | KeyCode::Right | KeyCode::Enter) =>
            {
                route.step_scope(key.code == KeyCode::Left);
                if route.scope != SplitScope::Conversation {
                    return UiOutcome {
                        effect: self.preview_route(),
                        ..UiOutcome::default()
                    };
                }
            }
            RouteFocus::Cancel if key.code == KeyCode::Enter => return self.escape(),
            RouteFocus::Submit if key.code == KeyCode::Enter => {
                return UiOutcome {
                    effect: if self.route_needs_preview() {
                        self.preview_route()
                    } else {
                        self.submit_route()
                    },
                    ..UiOutcome::default()
                };
            }
            _ => {}
        }
        UiOutcome::default()
    }

    fn delete_key(
        &mut self,
        key: KeyEvent,
        id: rail_core::splits::SplitId,
        confirm: bool,
    ) -> UiOutcome {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                self.page = Page::Delete {
                    id,
                    confirm: !confirm,
                }
            }
            KeyCode::Enter if confirm => {
                if !self.snapshot.definitions.iter().any(|split| split.id == id) {
                    self.error = Some("This split was already deleted.");
                    return UiOutcome::default();
                }
                return UiOutcome {
                    effect: self.send(SplitCommand::Delete(SplitDeleteRequest {
                        split_id: id,
                        expected_revision: self.snapshot.revision.clone(),
                    })),
                    ..UiOutcome::default()
                };
            }
            KeyCode::Enter => self.page = Page::Manage,
            _ => {}
        }
        UiOutcome::default()
    }

    fn rules_key(&mut self, key: KeyEvent) -> UiOutcome {
        if self.rules.is_none() {
            return UiOutcome::default();
        }
        if !self.snapshot.local_routing_ready() {
            return if key.code == KeyCode::Enter {
                self.escape()
            } else {
                UiOutcome::default()
            };
        }
        let rules = self.resettable_rules();
        let count = rules.len() + 2;
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.rules_focus = (self.rules_focus + 1) % count,
            KeyCode::BackTab | KeyCode::Up => {
                self.rules_focus = (self.rules_focus + count - 1) % count
            }
            KeyCode::Enter if self.rules_focus == count - 1 => return self.escape(),
            KeyCode::Enter if self.rules_focus == 0 => {
                return UiOutcome {
                    effect: self.reset_rules(None, SplitScope::Conversation),
                    ..UiOutcome::default()
                };
            }
            KeyCode::Enter => {
                let rule = rules[self.rules_focus - 1];
                return UiOutcome {
                    effect: self.reset_rules(Some(rule.split_id), rule.scope),
                    ..UiOutcome::default()
                };
            }
            _ => {}
        }
        UiOutcome::default()
    }
}

fn destination_key(
    route: &mut super::RouteDraft,
    snapshot: &rail_core::ops::splits::SplitListResponse,
    key: KeyEvent,
) {
    match key.code {
        KeyCode::Up | KeyCode::Down => route.step_destination(snapshot, key.code == KeyCode::Up),
        KeyCode::Enter => {
            if route.destination.is_none() {
                route.step_destination(snapshot, false);
            }
            if route.destination.is_some() {
                route.focus = RouteFocus::Submit;
            }
        }
        _ => {
            route.query.handle_key(key);
            route.preview = None;
            let candidates = route.candidates(snapshot);
            if !candidates.iter().any(|id| Some(*id) == route.destination) {
                route.destination = candidates.first().copied();
            }
        }
    }
}

fn step(fields: &[usize], current: usize, backwards: bool) -> usize {
    let at = fields
        .iter()
        .position(|field| *field == current)
        .unwrap_or(0);
    fields[if backwards {
        (at + fields.len() - 1) % fields.len()
    } else {
        (at + 1) % fields.len()
    }]
}
