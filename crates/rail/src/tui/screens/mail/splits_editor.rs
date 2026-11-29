//! Editor draft and field validation. The daemon revalidates every mutation.

use crossterm::event::{KeyCode, KeyEvent};
use rail_core::config::FieldKeys;
use rail_core::ops::splits::SplitPutRequest;
use rail_core::splits::{LOWER_THRESHOLD, SplitDefinition, SplitId, UPPER_THRESHOLD};

use super::{SplitCommand, SplitEffect, SplitUi};
use crate::tui::widgets::text_input::TextInput;

pub(super) const REVIEW_PEER_EDIT: &str =
    "Split changed elsewhere. Your edits are kept. Review the updated fields before saving.";

impl SplitUi {
    pub fn save_editor(&mut self) -> Option<SplitEffect> {
        if !self.can_send(true) {
            return None;
        }
        let editor = self.editor.as_mut()?;
        if !editor.create {
            let Some(current) = self
                .snapshot
                .definitions
                .iter()
                .find(|split| split.id == editor.id)
            else {
                self.error = Some("This split was deleted. Your draft is still available.");
                return None;
            };
            if editor.review_peer_edit(current) {
                self.error = Some(REVIEW_PEER_EDIT);
                return None;
            }
        }
        let definition = editor.validate(&self.snapshot.definitions)?;
        let create = editor.create;
        self.send(SplitCommand::Put(SplitPutRequest {
            create,
            definition,
            expected_revision: self.snapshot.revision.clone(),
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorField {
    Name,
    Question,
    Advanced,
    Filter,
    Remove,
    Hide,
    Save,
    Cancel,
}

#[derive(Clone)]
pub(crate) struct Editor {
    pub id: SplitId,
    pub create: bool,
    pub name: TextInput,
    pub question: TextInput,
    pub filter: TextInput,
    pub enabled: bool,
    pub remove: bool,
    pub hide: bool,
    pub advanced: bool,
    pub focus: EditorField,
    pub error: Option<(EditorField, &'static str)>,
    /// The message supplies a friendly label name when the new local rule is created.
    local_caption: Option<String>,
    original: SplitDefinition,
    /// A rejected Put already asked the user to review the next authoritative list.
    pub(super) reload_after_conflict: bool,
}

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor")
            .field("create", &self.create)
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

impl Editor {
    pub fn new(existing: Option<SplitDefinition>, keys: FieldKeys) -> Self {
        let create = existing.is_none();
        let definition = existing.unwrap_or_else(|| SplitDefinition {
            id: SplitId::new(),
            name: String::new(),
            question: String::new(),
            filter: String::new(),
            enabled: true,
            hide_empty: false,
            remove_from_unsorted: false,
            lower: LOWER_THRESHOLD,
            upper: UPPER_THRESHOLD,
        });
        let local_caption = (!create && definition.is_filter_only()).then(|| {
            rail_core::store::filter::parse_local(&definition.filter)
                .describe()
                .join(" ")
        });
        Self {
            id: definition.id,
            create,
            name: input(&definition.name, keys),
            question: input(&definition.question, keys),
            filter: input(&definition.filter, keys),
            enabled: definition.enabled,
            remove: definition.remove_from_unsorted,
            hide: definition.hide_empty,
            advanced: false,
            focus: EditorField::Name,
            error: None,
            local_caption,
            original: definition,
            reload_after_conflict: false,
        }
    }

    /// Keep the user's changes while adopting peer edits to every untouched field.
    pub(super) fn review_peer_edit(&mut self, current: &SplitDefinition) -> bool {
        let base = &self.original;
        if base == current {
            return false;
        }
        refresh_text(&mut self.name, &base.name, &current.name);
        refresh_text(&mut self.question, &base.question, &current.question);
        refresh_text(&mut self.filter, &base.filter, &current.filter);
        if self.hide == base.hide_empty {
            self.hide = current.hide_empty;
        }
        if self.remove == base.remove_from_unsorted {
            self.remove = current.remove_from_unsorted;
        }
        self.enabled = current.enabled;
        self.local_caption = (current.is_filter_only() && self.question.value().trim().is_empty())
            .then(|| {
                rail_core::store::filter::parse_local(&current.filter)
                    .describe()
                    .join(" ")
            });
        self.original.clone_from(current);
        self.error = None;
        if self.focus == EditorField::Save || !self.fields().contains(&self.focus) {
            self.focus = EditorField::Name;
        }
        true
    }

    pub(super) fn seed_filter(&mut self, filter: &str, caption: String) {
        self.filter.set_value(filter);
        self.original.filter = filter.to_owned();
        self.local_caption = Some(caption);
    }

    pub(super) fn is_local(&self) -> bool {
        self.local_caption.is_some()
    }

    pub(super) fn local_rule(&self) -> Option<String> {
        self.local_caption.as_ref().map(|caption| {
            if self.filter.value() == self.original.filter {
                caption.clone()
            } else {
                rail_core::store::filter::parse_local(self.filter.value())
                    .describe()
                    .join(" ")
            }
        })
    }

    #[cfg(test)]
    pub fn set(&mut self, field: EditorField, value: &str) {
        if let Some(input) = self.input_mut(field) {
            input.set_value(value);
        }
        self.error = None;
    }

    fn input_mut(&mut self, field: EditorField) -> Option<&mut TextInput> {
        match field {
            EditorField::Name => Some(&mut self.name),
            EditorField::Question => Some(&mut self.question),
            EditorField::Filter => Some(&mut self.filter),
            _ => None,
        }
    }

    pub fn fields(&self) -> Vec<EditorField> {
        use EditorField::*;
        let mut fields = vec![Name];
        if !self.is_local() {
            fields.push(Question);
        }
        fields.push(Advanced);
        if self.advanced {
            fields.extend([Filter, Remove, Hide]);
        }
        fields.extend([Save, Cancel]);
        fields
    }

    pub fn step(&mut self, backwards: bool) {
        let fields = self.fields();
        let at = fields
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        let next = if backwards {
            (at + fields.len() - 1) % fields.len()
        } else {
            (at + 1) % fields.len()
        };
        self.focus = fields[next];
    }

    pub fn edit_key(&mut self, mut key: KeyEvent) {
        if self.focus == EditorField::Question && key.code == KeyCode::Enter {
            key.code = KeyCode::Char('\n');
        }
        if let Some(input) = self.input_mut(self.focus) {
            input.handle_key(key);
        }
        self.error = None;
    }

    /// Let the focused vi field consume its first Escape before modal navigation.
    pub fn take_escape(&mut self, key: KeyEvent) -> bool {
        let Some(input) = self.input_mut(self.focus).filter(|input| input.takes_esc()) else {
            return false;
        };
        input.handle_key(key);
        true
    }

    pub fn paste(&mut self, value: &str, keys: FieldKeys) {
        let multiline = self.focus == EditorField::Question;
        if let Some(input) = self.input_mut(self.focus) {
            input.set_keys(FieldKeys::Basic);
            for character in value
                .chars()
                .filter(|c| !c.is_control() || (multiline && *c == '\n'))
            {
                input.handle_key(KeyEvent::from(KeyCode::Char(character)));
            }
            input.set_keys(keys);
        }
        self.error = None;
    }

    pub fn dirty(&self) -> bool {
        self.name.value() != self.original.name
            || self.question.value() != self.original.question
            || self.filter.value() != self.original.filter
            || self.hide != self.original.hide_empty
            || self.remove != self.original.remove_from_unsorted
    }

    pub fn validate(&mut self, definitions: &[SplitDefinition]) -> Option<SplitDefinition> {
        self.error = self.field_error(definitions);
        if let Some((field, _)) = self.error {
            self.focus = field;
            if field == EditorField::Filter {
                self.advanced = true;
            }
            return None;
        }
        Some(SplitDefinition {
            id: self.id,
            name: self.name.value().trim().into(),
            question: self.question.value().trim().into(),
            filter: self.filter.value().into(),
            enabled: self.enabled,
            hide_empty: self.hide,
            remove_from_unsorted: self.remove,
            lower: self.original.lower,
            upper: self.original.upper,
        })
    }

    fn field_error(&self, definitions: &[SplitDefinition]) -> Option<(EditorField, &'static str)> {
        let name = self.name.value().trim();
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return Some((
                EditorField::Name,
                "Use 1-40 characters without control characters.",
            ));
        }
        if definitions
            .iter()
            .any(|other| other.id != self.id && other.name.to_lowercase() == name.to_lowercase())
        {
            return Some((EditorField::Name, "Another split already has this name."));
        }
        let question = self.question.value().trim();
        if self.is_local() {
            if !rail_core::config::splits::valid_local_filter(self.filter.value()) {
                return Some((EditorField::Filter, "Enter a valid local filter."));
            }
            return None;
        }
        if question.is_empty() || question.len() > 2_000 {
            return Some((
                EditorField::Question,
                "Enter a criterion of 1-2,000 UTF-8 bytes.",
            ));
        }
        if self.filter.value().len() > 1_024
            || rail_core::store::filter::parse(self.filter.value()).truncated
        {
            return Some((
                EditorField::Filter,
                "The Rail filter exceeds its byte or term limit.",
            ));
        }
        None
    }
}

fn refresh_text(input: &mut TextInput, previous: &str, current: &str) {
    if previous != current && input.value() == previous {
        input.set_value(current);
    }
}

fn input(value: &str, keys: FieldKeys) -> TextInput {
    let mut input = TextInput::default();
    input.set_keys(keys);
    input.set_value(value);
    input
}
