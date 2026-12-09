//! Jev setup input/focus adapter. The caller executes returned typed effects.

use std::cell::{Cell, RefCell};
use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rail_core::config::{FieldKeys, SecretsBackend};
use rail_core::ops::splits::SplitListResponse;
use rail_core::paths::Paths;
use rail_core::splits::hosted_consent;
use rail_core::splits::setup::{
    SetupBusy, SetupEffect, SetupEvent, SetupFailure, SetupInput, SetupStep, SetupWizard,
};
use ratatui::widgets::ListState;

use crate::tui::widgets::text_input::TextInput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Focus {
    Account(usize),
    Backend,
    Key,
    Reuse,
    Verify,
    Limit,
    Back,
    Cancel,
    Primary,
    Retry,
    Create,
    Read,
}

/// Local navigation only. The containing mail screen stays mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupNavigation {
    Read,
    CreateSplit,
}

pub struct JevSetupScreen {
    pub(super) model: SetupWizard,
    pub(super) focus: Focus,
    pub(super) key_input: TextInput,
    pub(super) limit_input: TextInput,
    pub(super) list: RefCell<ListState>,
    pub(super) manual_scroll: Cell<bool>,
    pub(super) row_count: Cell<usize>,
    pub(super) page_rows: Cell<u16>,
    pub(super) input_warning: Option<&'static str>,
    field_keys: FieldKeys,
    navigation: Option<SetupNavigation>,
    paths: Paths,
    #[cfg(test)]
    _test_profile: Option<tempfile::TempDir>,
}

impl fmt::Debug for JevSetupScreen {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JevSetupScreen")
            .field("step", &self.model.step())
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

impl JevSetupScreen {
    pub fn new(model: SetupWizard, paths: Paths) -> Self {
        let mut key_input = TextInput::default();
        key_input.set_masked(true);
        let mut screen = Self {
            model,
            focus: Focus::Cancel,
            key_input,
            limit_input: TextInput::default(),
            list: RefCell::new(ListState::default()),
            manual_scroll: Cell::new(false),
            row_count: Cell::new(0),
            page_rows: Cell::new(1),
            input_warning: None,
            field_keys: FieldKeys::default(),
            navigation: None,
            paths,
            #[cfg(test)]
            _test_profile: None,
        };
        screen.sync_inputs();
        screen
    }

    #[cfg(test)]
    pub(super) fn for_test(model: SetupWizard) -> Self {
        let profile = tempfile::tempdir().unwrap();
        let mut screen = Self::new(model, Paths::all_in(profile.path()));
        screen._test_profile = Some(profile);
        screen
    }

    pub fn start(&mut self) -> Vec<SetupEffect> {
        self.dispatch(SetupInput::Start)
    }

    pub fn model(&self) -> &SetupWizard {
        &self.model
    }

    pub(super) fn observe_saved_status(&mut self, snapshot: &SplitListResponse) {
        self.model.observe_saved_status(snapshot);
        if self.focus == Focus::Create && !self.controls().contains(&Focus::Create) {
            self.focus = Focus::Read;
        }
    }

    /// Apply `general.field_keys`, including changes while the form is open.
    pub fn set_field_keys(&mut self, keys: FieldKeys) {
        self.field_keys = keys;
        self.key_input.set_keys(keys);
        self.limit_input.set_keys(keys);
    }

    pub fn take_navigation(&mut self) -> Option<SetupNavigation> {
        self.navigation.take()
    }

    pub fn captures_text(&self) -> bool {
        self.model.busy().is_none()
            && matches!(self.focus, Focus::Key | Focus::Limit)
            && (self.focus != Focus::Key || !self.model.requires_reload())
    }

    pub fn apply(&mut self, event: SetupEvent) -> Vec<SetupEffect> {
        let previous = self.model.step();
        let previous_busy = self.model.busy();
        let disconnected = matches!(event, SetupEvent::Disconnected);
        let effects = self.model.apply(event);
        if !disconnected && previous_busy == self.model.busy() && previous == self.model.step() {
            return effects;
        }
        self.key_input.set_value("");
        self.refresh(previous);
        if previous_busy == Some(SetupBusy::Verifying)
            && self.model.step() == SetupStep::Connect
            && self.model.key_ready()
            && matches!(self.focus, Focus::Key | Focus::Verify | Focus::Reuse)
        {
            self.focus = Focus::Primary;
        }
        effects
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<SetupEffect> {
        if key.kind == KeyEventKind::Release
            || (key.kind == KeyEventKind::Repeat && key.code == KeyCode::Enter)
        {
            return Vec::new();
        }
        if key.code == KeyCode::Esc
            && self.captures_text()
            && self.focused_input().is_some_and(TextInput::takes_esc)
        {
            self.edit_key(key);
            return Vec::new();
        }
        if key.code == KeyCode::Esc
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            self.key_input.set_value("");
            return self.dispatch(SetupInput::Back);
        }
        match key.code {
            KeyCode::Tab => self.move_focus(key.modifiers.contains(KeyModifiers::SHIFT)),
            KeyCode::BackTab => self.move_focus(true),
            KeyCode::PageUp => self.scroll(true),
            KeyCode::PageDown => self.scroll(false),
            KeyCode::Enter if matches!(self.focus, Focus::Back | Focus::Cancel) => {
                return self.activate();
            }
            _ if self.model.busy().is_some() => return Vec::new(),
            KeyCode::Enter => return self.activate(),
            _ if self.edit_key(key) => {}
            KeyCode::Up => self.move_focus(true),
            KeyCode::Down => self.move_focus(false),
            KeyCode::Left | KeyCode::Right if self.focus == Focus::Backend => self.cycle_backend(),
            KeyCode::Char(' ') if matches!(self.focus, Focus::Account(_) | Focus::Backend) => {
                return self.activate();
            }
            _ => {}
        }
        Vec::new()
    }

    /// Paste inserts literal non-control text and never dispatches a request.
    pub fn paste(&mut self, value: &str) {
        if !self.captures_text() {
            return;
        }
        let characters = value.chars().filter(|c| !c.is_control());
        let pasted_bytes = characters.clone().map(char::len_utf8).sum::<usize>();
        if pasted_bytes == 0 {
            return;
        }
        if self.focus == Focus::Key
            && self.key_input.value().len().saturating_add(pasted_bytes) > 4096
        {
            self.key_input.set_value("");
            self.model.handle(SetupInput::KeyEdited);
            self.input_warning = Some("API key must be at most 4096 bytes.");
            return;
        }
        if let Some(input) = self.focused_input_mut() {
            input.set_keys(FieldKeys::Basic);
        }
        for character in characters {
            self.edit_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
        }
        let keys = self.field_keys;
        if let Some(input) = self.focused_input_mut() {
            input.set_keys(keys);
        }
    }

    fn focused_input(&self) -> Option<&TextInput> {
        match self.focus {
            Focus::Key => Some(&self.key_input),
            Focus::Limit => Some(&self.limit_input),
            _ => None,
        }
    }

    fn focused_input_mut(&mut self) -> Option<&mut TextInput> {
        match self.focus {
            Focus::Key => Some(&mut self.key_input),
            Focus::Limit => Some(&mut self.limit_input),
            _ => None,
        }
    }

    fn edit_key(&mut self, key: KeyEvent) -> bool {
        if !self.captures_text() {
            return false;
        }
        let changed = match self.focus {
            Focus::Key => self.key_input.handle_key(key),
            Focus::Limit => self.limit_input.handle_key(key),
            _ => false,
        };
        if changed {
            self.input_warning = None;
            match self.focus {
                Focus::Key if !self.key_input.value().is_empty() => {
                    self.model.handle(SetupInput::KeyEdited);
                }
                Focus::Limit => {
                    self.model
                        .handle(SetupInput::DailyLimit(self.limit_input.value().to_owned()));
                }
                _ => {}
            }
        }
        changed
    }

    fn activate(&mut self) -> Vec<SetupEffect> {
        match self.focus {
            Focus::Account(index) => self.dispatch(SetupInput::ToggleAccount(index)),
            Focus::Backend => {
                self.cycle_backend();
                Vec::new()
            }
            Focus::Key | Focus::Verify => {
                self.dispatch(SetupInput::Verify(Some(self.key_input.value().to_owned())))
            }
            Focus::Reuse => self.dispatch(SetupInput::Verify(None)),
            Focus::Limit => {
                self.focus = Focus::Primary;
                Vec::new()
            }
            Focus::Back => self.dispatch(SetupInput::Back),
            Focus::Cancel => self.dispatch(SetupInput::Cancel),
            Focus::Primary => self.continue_setup(),
            Focus::Retry => self.retry(),
            Focus::Create => {
                self.navigation = Some(SetupNavigation::CreateSplit);
                self.dispatch(SetupInput::Cancel)
            }
            Focus::Read => {
                self.navigation = Some(SetupNavigation::Read);
                self.dispatch(SetupInput::Cancel)
            }
        }
    }

    fn continue_setup(&mut self) -> Vec<SetupEffect> {
        let accounts = &self.model.draft().accounts;
        if self.model.step() == SetupStep::Consent
            && self.model.enables_splits()
            && self.model.can_continue()
            && !accounts.is_empty()
        {
            let Some(session) = self.model.session_id() else {
                self.input_warning = Some("Setup expired. Reopen setup to approve the accounts.");
                return Vec::new();
            };
            if hosted_consent::confirm(&self.paths, session, accounts).is_err() {
                self.input_warning =
                    Some("Could not record approval. Check the profile permissions and retry.");
                return Vec::new();
            }
        }
        self.input_warning = None;
        self.dispatch(SetupInput::Continue)
    }

    fn retry(&mut self) -> Vec<SetupEffect> {
        let effects = self.dispatch(SetupInput::Retry);
        if effects.is_empty() && self.model.step() == SetupStep::Connect {
            self.focus = Focus::Key;
            self.input_warning = Some("Enter the key again, then Verify connection.");
        }
        effects
    }

    fn dispatch(&mut self, input: SetupInput) -> Vec<SetupEffect> {
        let previous = self.model.step();
        let clear_key = matches!(
            input,
            SetupInput::Verify(_) | SetupInput::Cancel | SetupInput::Back
        );
        let effects = self.model.handle(input);
        if clear_key {
            self.key_input.set_value("");
        }
        self.refresh(previous);
        effects
    }

    fn refresh(&mut self, previous: SetupStep) {
        self.sync_inputs();
        if previous != self.model.step() {
            self.focus = match self.model.step() {
                SetupStep::Consent if !self.model.draft().available_accounts.is_empty() => {
                    Focus::Account(0)
                }
                SetupStep::Connect => Focus::Key,
                SetupStep::Review => Focus::Primary,
                SetupStep::Done => Focus::Read,
                SetupStep::Loading | SetupStep::Consent | SetupStep::Closed => Focus::Cancel,
            };
            *self.list.borrow_mut() = ListState::default();
        }
        self.focus_error();
        self.manual_scroll.set(false);
        if self.model.step() == SetupStep::Closed && self.navigation.is_none() {
            self.navigation = Some(SetupNavigation::Read);
        }
    }

    fn focus_error(&mut self) {
        if self.model.requires_reload() {
            self.focus = Focus::Retry;
            return;
        }
        match self.model.error() {
            Some(
                SetupFailure::InvalidKey
                | SetupFailure::AuthFailed
                | SetupFailure::CredentialUnavailable,
            ) => self.focus = Focus::Key,
            Some(SetupFailure::InvalidLimit) => self.focus = Focus::Limit,
            Some(
                SetupFailure::Conflict | SetupFailure::Disconnected | SetupFailure::CommitUnknown,
            ) => {
                self.focus = Focus::Retry;
            }
            _ => {}
        }
    }

    fn sync_inputs(&mut self) {
        if self.limit_input.value() != self.model.draft().daily_limit {
            self.limit_input.set_value(&self.model.draft().daily_limit);
        }
    }

    pub(super) fn controls(&self) -> Vec<Focus> {
        let mut controls = match self.model.step() {
            SetupStep::Loading => vec![Focus::Cancel],
            SetupStep::Consent => {
                let mut values: Vec<_> = (0..self.model.draft().available_accounts.len())
                    .map(Focus::Account)
                    .collect();
                values.extend([Focus::Cancel, Focus::Primary]);
                values
            }
            SetupStep::Connect => {
                let mut values = vec![Focus::Backend, Focus::Key];
                if self.model.can_reuse_key() {
                    values.push(Focus::Reuse);
                }
                values.extend([Focus::Verify, Focus::Back, Focus::Cancel, Focus::Primary]);
                values
            }
            SetupStep::Review => vec![Focus::Limit, Focus::Back, Focus::Cancel, Focus::Primary],
            SetupStep::Done
                if !self.model.enables_splits()
                    || self.model.saved_pause().is_some()
                    || self.model.commit_state()
                        == Some(rail_core::ops::splits::SplitApplyState::SavedPendingReconcile) =>
            {
                vec![Focus::Read]
            }
            SetupStep::Done => vec![Focus::Create, Focus::Read],
            SetupStep::Closed => Vec::new(),
        };
        if (self.model.error().is_some() || self.model.requires_reload())
            && self.model.step() != SetupStep::Closed
        {
            controls.push(Focus::Retry);
        }
        controls
    }

    fn move_focus(&mut self, backwards: bool) {
        let controls = self.controls();
        if controls.is_empty() {
            return;
        }
        let current = controls
            .iter()
            .position(|focus| focus == &self.focus)
            .unwrap_or(0);
        let next = if backwards {
            (current + controls.len() - 1) % controls.len()
        } else {
            (current + 1) % controls.len()
        };
        self.focus = controls[next];
        self.manual_scroll.set(false);
    }

    fn cycle_backend(&mut self) {
        let next = match self.model.draft().backend {
            SecretsBackend::Keyring => SecretsBackend::File,
            SecretsBackend::File => SecretsBackend::OnePassword,
            SecretsBackend::OnePassword => SecretsBackend::Keyring,
        };
        self.dispatch(SetupInput::Backend(next));
    }

    fn scroll(&mut self, up: bool) {
        let mut state = self.list.borrow_mut();
        let page = usize::from(self.page_rows.get().max(1));
        let last = self.row_count.get().saturating_sub(1);
        let offset = if up {
            state.offset().saturating_sub(page)
        } else {
            state.offset().saturating_add(page).min(last)
        };
        *state.selected_mut() = None;
        *state.offset_mut() = offset;
        self.manual_scroll.set(true);
    }
}

impl Drop for JevSetupScreen {
    fn drop(&mut self) {
        self.key_input.set_value("");
    }
}
