//! Criteria drawn from the one message captured when New split inbox was invoked.

use crossterm::event::KeyCode;
use rail_core::splits::ThreadRef;
use rail_core::store::split_creation::{
    SplitCreationChoice, SplitCreationContext, SplitCreationKind,
};

use super::{Editor, ManageAction, Page, SplitUi};

pub(crate) struct CreationTarget {
    pub thread_id: i64,
    pub account_id: i64,
    /// Local and provider IDs of the exact message at the reader cursor.
    pub message: Option<(i64, String)>,
    pub split_ref: Option<ThreadRef>,
}

pub(super) enum CreationChoices {
    Loading(CreationTarget),
    Ready {
        choices: Vec<SplitCreationChoice>,
        focus: usize,
    },
}

pub(super) fn caption(choice: &SplitCreationChoice) -> String {
    let prefix = match choice.kind {
        SplitCreationKind::Sender => "From",
        SplitCreationKind::Domain => "From anyone at",
        SplitCreationKind::Recipient => "To",
        SplitCreationKind::Subject => "Subject is",
        SplitCreationKind::Label => "Label",
    };
    format!("{prefix} {}", choice.value)
}

impl SplitUi {
    pub(crate) fn open_creation_context(&mut self, target: CreationTarget) -> bool {
        // Reuse the normal entry guard, including the definition limit.
        self.manage(ManageAction::New);
        if self.page != Page::Editor {
            return false;
        }
        self.editor = None;
        self.page = Page::ChooseCriterion;
        if target.message.is_none() && target.split_ref.is_none() {
            self.error = Some("Open this conversation for message-based rules.");
            self.creation = Some(CreationChoices::Ready {
                choices: Vec::new(),
                focus: 0,
            });
            return false;
        }
        self.creation = Some(CreationChoices::Loading(target));
        true
    }

    pub(crate) fn finish_creation_context(&mut self, result: Option<SplitCreationContext>) {
        let Some(CreationChoices::Loading(target)) = &self.creation else {
            return;
        };
        if self.page != Page::ChooseCriterion {
            return;
        }
        let context = result.filter(|row| {
            row.thread_id == target.thread_id
                && row.account_id == target.account_id
                && target.message.as_ref().is_none_or(|(id, remote)| {
                    *id == row.message_id && *remote == row.remote_message_id
                })
                && target
                    .split_ref
                    .as_ref()
                    .is_none_or(|expected| Some(expected) == row.split_ref.as_ref())
        });
        let choices = context.map_or_else(
            || {
                self.error = Some("The selected message is unavailable.");
                Vec::new()
            },
            |row| row.choices,
        );
        self.creation = Some(CreationChoices::Ready { choices, focus: 0 });
    }

    pub(super) fn creation_key(&mut self, key: KeyCode) {
        let Some(CreationChoices::Ready { choices, focus }) = self.creation.as_mut() else {
            return;
        };
        let last = choices.len(); // From scratch is always last.
        match key {
            KeyCode::Up | KeyCode::Char('k') => *focus = focus.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *focus = (*focus + 1).min(last),
            KeyCode::Home => *focus = 0,
            KeyCode::End => *focus = last,
            KeyCode::Tab => *focus = (*focus + 1) % (last + 1),
            KeyCode::BackTab => *focus = (*focus + last) % (last + 1),
            KeyCode::Enter => {
                let mut editor = Editor::new(None, self.field_keys);
                if let Some(choice) = choices.get(*focus) {
                    editor.seed_filter(&choice.filter, caption(choice));
                }
                self.editor = Some(editor);
                self.creation = None;
                self.error = None;
                self.page = Page::Editor;
            }
            _ => {}
        }
    }
}
