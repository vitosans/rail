//! Responsive setup form. Focus scrolls to every control; Page Up/Down reads the copy.

use rail_core::config::{Icons, SecretsBackend};
use rail_core::ops::splits::{SplitApplyState, SplitPauseReason, SplitSetupMode};
use rail_core::splits::setup::{SetupBusy, SetupStep};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Clear, HighlightSpacing, List, ListItem, Paragraph};

use super::jev_setup::{Focus, JevSetupScreen};
use crate::tui::theme::Theme;
use crate::tui::widgets::text_input::TextInput;
use crate::tui::{modals, text};

/// A bounded reading width keeps disclosure legible on wide terminals.
const MODAL_COLUMNS: u16 = 94;
const MODAL_ROWS: u16 = 34;
const COMPACT_COLUMNS: u16 = 60;
const COMPACT_ROWS: u16 = 18;
const MARK_COLUMNS: u16 = 2;

struct Row {
    text: String,
    style: Style,
    focus: Option<Focus>,
    cursor: Option<usize>,
}

impl JevSetupScreen {
    pub fn render(&self, frame: &mut Frame, theme: &Theme, icons: Icons) {
        let area = frame.area();
        if area.width == 0 || area.height == 0 {
            return;
        }
        let compact = area.width <= COMPACT_COLUMNS || area.height <= COMPACT_ROWS;
        let inner = self.container(frame, theme, compact);
        let [heading, body, hints] = Layout::vertical([
            Constraint::Length(u16::from(inner.height >= 4)),
            Constraint::Min(0),
            Constraint::Length(u16::from(inner.height >= 6)),
        ])
        .areas(inner);
        frame.render_widget(
            Paragraph::new(Line::styled(
                text::fit(self.heading(), usize::from(heading.width)),
                theme.accent,
            )),
            heading,
        );
        let rows = self.rows(body.width.saturating_sub(MARK_COLUMNS), theme, icons);
        self.draw_rows(frame, body, rows, theme, icons);
        let help = if compact {
            "Esc back | Tab/Enter | PgUp/PgDn"
        } else {
            "Tab focus  Enter choose  PgUp/PgDn scroll  Esc back/cancel"
        };
        frame.render_widget(
            Paragraph::new(Line::styled(
                text::fit(help, usize::from(hints.width)),
                theme.muted,
            )),
            hints,
        );
    }

    fn container(&self, frame: &mut Frame, theme: &Theme, compact: bool) -> Rect {
        let area = frame.area();
        if compact {
            frame.render_widget(Clear, area);
            modals::paint_background(frame, area, theme);
            area
        } else {
            let title = match self.model.mode() {
                SplitSetupMode::Initial => "Set up split inboxes",
                SplitSetupMode::Repair => "Repair Jev setup",
                SplitSetupMode::Settings => "Jev setup settings",
            };
            modals::boxed(
                frame,
                area.inner(Margin::new(1, 1)),
                MODAL_COLUMNS,
                MODAL_ROWS,
                title,
                theme,
            )
        }
    }

    fn heading(&self) -> &'static str {
        match self.model.step() {
            SetupStep::Loading => "JEV SETUP",
            SetupStep::Consent => "1  DATA AND ACCOUNTS",
            SetupStep::Connect => "2  CONNECT JEV",
            SetupStep::Review => "3  REVIEW",
            SetupStep::Done => "SETUP SAVED",
            SetupStep::Closed => "SETUP CLOSED",
        }
    }

    fn draw_rows(
        &self,
        frame: &mut Frame,
        area: Rect,
        rows: Vec<Row>,
        theme: &Theme,
        icons: Icons,
    ) {
        self.row_count.set(rows.len());
        self.page_rows.set(area.height);
        let selected = rows.iter().position(|row| row.focus == Some(self.focus));
        let cursor = selected.and_then(|index| rows[index].cursor.map(|column| (index, column)));
        let items: Vec<_> = rows
            .into_iter()
            .map(|row| {
                let focused = row.focus == Some(self.focus) && !self.manual_scroll.get();
                ListItem::new(Line::styled(
                    row.text,
                    if focused { theme.selected } else { row.style },
                ))
            })
            .collect();
        let marker = match icons {
            Icons::Ascii => "> ",
            Icons::Unicode => "› ",
        };
        let list = List::new(items)
            .highlight_symbol(marker)
            .highlight_spacing(HighlightSpacing::Always)
            .highlight_style(theme.selected);
        let mut state = self.list.borrow_mut();
        let max_offset = self
            .row_count
            .get()
            .saturating_sub(usize::from(area.height));
        let offset = state.offset().min(max_offset);
        *state.offset_mut() = offset;
        if !self.manual_scroll.get() {
            state.select(selected);
        }
        frame.render_stateful_widget(list, area, &mut state);
        self.draw_cursor(frame, area, cursor, state.offset());
    }

    fn draw_cursor(
        &self,
        frame: &mut Frame,
        area: Rect,
        cursor: Option<(usize, usize)>,
        offset: usize,
    ) {
        if !self.captures_text() || self.manual_scroll.get() {
            return;
        }
        let Some((index, column)) = cursor else {
            return;
        };
        let y = index.saturating_sub(offset);
        let x = MARK_COLUMNS.saturating_add(u16::try_from(column).unwrap_or(u16::MAX));
        if index >= offset && y < usize::from(area.height) && x < area.width {
            frame.set_cursor_position((area.x + x, area.y + u16::try_from(y).unwrap_or(0)));
        }
    }

    fn rows(&self, width: u16, theme: &Theme, icons: Icons) -> Vec<Row> {
        let mut rows = Vec::new();
        match self.model.step() {
            SetupStep::Loading => paragraph(&mut rows, "Loading setup...", width, theme.muted),
            SetupStep::Consent => self.consent_rows(&mut rows, width, theme),
            SetupStep::Connect => self.connect_rows(&mut rows, width, theme, icons),
            SetupStep::Review => self.review_rows(&mut rows, width, theme),
            SetupStep::Done => self.done_rows(&mut rows, width, theme),
            SetupStep::Closed => paragraph(&mut rows, "Return to your mail.", width, theme.text),
        }
        self.status_rows(&mut rows, width, theme);
        for focus in self.controls() {
            if !rows.iter().any(|row| row.focus == Some(focus)) {
                let label = self.action_label(focus);
                let busy =
                    self.model.busy().is_some() && !matches!(focus, Focus::Cancel | Focus::Back);
                let disabled = busy || (focus == Focus::Primary && !self.model.can_continue());
                let label = if disabled {
                    format!("[{label}] (unavailable)")
                } else {
                    format!("[{label}]")
                };
                control(
                    &mut rows,
                    &label,
                    focus,
                    width,
                    if disabled { theme.muted } else { theme.text },
                );
            }
        }
        rows
    }

    fn consent_rows(&self, rows: &mut Vec<Row>, width: u16, theme: &Theme) {
        if self.model.enables_splits() {
            paragraph(
                rows,
                "Split inboxes send the content of your email to TypeSafe, a third-party service, to be classified. It is off unless you turn it on.",
                width,
                theme.text,
            );
            paragraph(
                rows,
                "Select the accounts this approval covers.",
                width,
                theme.muted,
            );
        } else {
            paragraph(
                rows,
                "Hosted sorting is off. Choose which accounts to save locally.",
                width,
                theme.text,
            );
        }
        if self.model.draft().available_accounts.is_empty() {
            paragraph(
                rows,
                "No accounts are configured. Add an account before enabling split inboxes.",
                width,
                theme.muted,
            );
        }
        for (index, account) in self.model.draft().available_accounts.iter().enumerate() {
            let mark = if self.model.draft().accounts.contains(&account.address) {
                "[x]"
            } else {
                "[ ]"
            };
            let first_row = rows.len();
            paragraph(
                rows,
                &format!("{mark} {}", account.address),
                width,
                theme.text,
            );
            for row in &mut rows[first_row..] {
                row.focus = Some(Focus::Account(index));
            }
        }
        if self.model.enables_splits() {
            disclosure(rows, width, theme);
        }
    }

    fn connect_rows(&self, rows: &mut Vec<Row>, width: u16, theme: &Theme, icons: Icons) {
        let backend = match self.model.draft().backend {
            SecretsBackend::Keyring => "OS keyring",
            SecretsBackend::File => "Private file",
            SecretsBackend::OnePassword => "1Password",
        };
        control(
            rows,
            &format!("Key storage: {backend}"),
            Focus::Backend,
            width,
            theme.text,
        );
        self.key_rows(rows, width, theme, icons);
        paragraph(
            rows,
            "Verify connection checks authentication only. No email or model evaluation is sent.",
            width,
            theme.muted,
        );
        if self.model.key_ready() {
            paragraph(
                rows,
                "Credential ready for this session. Review to finish setup.",
                width,
                theme.accent,
            );
        } else if self.model.can_reuse_key() {
            paragraph(
                rows,
                "A saved credential is available. Reuse is an explicit choice; it is not a fresh authentication check.",
                width,
                theme.muted,
            );
        }
    }

    fn key_rows(&self, rows: &mut Vec<Row>, width: u16, theme: &Theme, icons: Icons) {
        paragraph(
            rows,
            "API KEY",
            width,
            theme.muted.add_modifier(Modifier::BOLD),
        );
        let mask = match icons {
            Icons::Ascii => "*",
            Icons::Unicode => "•",
        };
        let masked = mask.repeat(self.key_input.value().chars().count());
        input(
            rows,
            &masked,
            &self.key_input,
            Focus::Key,
            width,
            theme.text,
        );
    }

    fn review_rows(&self, rows: &mut Vec<Row>, width: u16, theme: &Theme) {
        paragraph(
            rows,
            "SELECTED ACCOUNTS",
            width,
            theme.muted.add_modifier(Modifier::BOLD),
        );
        for account in &self.model.draft().accounts {
            paragraph(rows, account, width, theme.text);
        }
        paragraph(
            rows,
            "REQUEST LIMIT PER UTC DAY",
            width,
            theme.muted.add_modifier(Modifier::BOLD),
        );
        input(
            rows,
            self.limit_input.value(),
            &self.limit_input,
            Focus::Limit,
            width,
            theme.text,
        );
        paragraph(
            rows,
            "Enter 1 to 10000 or Unlimited. Retries count. Jev fees may apply.",
            width,
            theme.muted,
        );
        let summary = if self.model.enables_splits() {
            "TypeSafe's Jev (api.typesafe.ai) will classify mail from the accounts above. You can disable hosted sorting in the command palette at any time."
        } else {
            "Saving keeps hosted sorting off. Your account choices and request limit stay on this device."
        };
        paragraph(rows, summary, width, theme.text);
    }

    fn done_rows(&self, rows: &mut Vec<Row>, width: u16, theme: &Theme) {
        let message = if !self.model.enables_splits() {
            "Settings saved. Split inboxes are disabled."
        } else if self.model.saved_pause().is_some()
            || self.model.commit_state() == Some(SplitApplyState::SavedPendingReconcile)
        {
            match self.model.saved_pause() {
                None | Some(SplitPauseReason::ReconcilePending) => {
                    "Settings saved. Rail is preparing your split inboxes. You can read mail now."
                }
                Some(SplitPauseReason::BudgetPaused) => {
                    "Settings saved. Jev reached the daily request limit. You can read mail now."
                }
                Some(SplitPauseReason::ProviderUnavailable) => {
                    "Settings saved. Jev is temporarily unavailable. Rail will retry automatically."
                }
                Some(SplitPauseReason::AuthFailed | SplitPauseReason::CredentialUnavailable) => {
                    "Settings saved. The Jev credential needs attention. You can read mail now."
                }
                Some(_) => "Settings saved. Split routing is paused. You can read mail now.",
            }
        } else if self.model.mode() == SplitSetupMode::Settings {
            "Jev setup settings are saved."
        } else {
            "Split inboxes are ready"
        };
        paragraph(rows, message, width, theme.accent);
    }

    fn status_rows(&self, rows: &mut Vec<Row>, width: u16, theme: &Theme) {
        if let Some(busy) = self.model.busy() {
            let label = match busy {
                SetupBusy::Starting => "Loading current settings...",
                SetupBusy::Verifying => "Verifying connection (authentication only)...",
                SetupBusy::Saving => "Saving setup... Waiting for the result.",
                SetupBusy::Cancelling => "Cancelling setup and cleaning the temporary key...",
                SetupBusy::Reloading => "Reloading the current configuration...",
            };
            paragraph(rows, label, width, theme.muted);
        }
        if let Some(error) = self.model.error() {
            paragraph(
                rows,
                &format!("Error: {}", error.message()),
                width,
                theme.error,
            );
        }
        if let Some(warning) = self.input_warning {
            paragraph(rows, warning, width, theme.error);
        }
        if let Some(warning) = self.model.cleanup_warning() {
            paragraph(
                rows,
                &format!(
                    "Temporary key needs local cleanup: {}",
                    warning.credential_ref
                ),
                width,
                theme.error,
            );
        }
    }

    fn action_label(&self, focus: Focus) -> &'static str {
        match focus {
            Focus::Reuse => "Use saved credential",
            Focus::Verify => "Verify connection",
            Focus::Back => "Back",
            Focus::Cancel => "Cancel",
            Focus::Retry => "Reload / Retry",
            Focus::Create => "Create a split",
            Focus::Read => "Start reading",
            Focus::Primary
                if self.model.step() == SetupStep::Review
                    && self.model.mode() == SplitSetupMode::Settings =>
            {
                "Save setup settings"
            }
            Focus::Primary if self.model.step() == SetupStep::Review => "Enable split inboxes",
            Focus::Primary
                if self.model.step() == SetupStep::Consent && self.model.enables_splits() =>
            {
                "I agree for selected accounts"
            }
            Focus::Primary => "Continue",
            Focus::Account(_) | Focus::Backend | Focus::Key | Focus::Limit => "",
        }
    }
}

fn disclosure(rows: &mut Vec<Row>, width: u16, theme: &Theme) {
    for line in [
        "TypeSafe hosts Jev at api.typesafe.ai. The key check sends your API key there. Classification sends mail for the selected accounts directly to TypeSafe.",
        "Jev receives up to 24 messages per conversation, including your own sent replies. Each carries a timestamp, sent/received direction, From, To and Cc addresses (up to 20 each for To and Cc), subject and snippet (up to 512 bytes each), and up to 2,048 bytes of plain text. This includes other people's addresses.",
        "Jev also receives your account address, model, conversation completeness, split questions and any extra mail-evidence question. Attachments, HTML markup, raw headers and Bcc are excluded. Excerpts can include quoted or forwarded content.",
        "TypeSafe says it does not train Jev on inputs or outputs. It gives no fixed standard retention period. Rail cannot control what TypeSafe retains.",
        "Privacy policy: https://typesafe.ai/legal/privacy-policy",
        "Data use and retention: https://help.typesafe.ai/articles/5974925716",
    ] {
        paragraph(rows, line, width, theme.text);
    }
}

fn paragraph(rows: &mut Vec<Row>, value: &str, width: u16, style: Style) {
    for line in text::wrap(&text::escape(value), usize::from(width)) {
        rows.push(Row {
            text: text::fit(&line, usize::from(width)),
            style,
            focus: None,
            cursor: None,
        });
    }
}

fn control(rows: &mut Vec<Row>, value: &str, focus: Focus, width: u16, style: Style) {
    rows.push(Row {
        text: text::fit(value, usize::from(width)),
        style,
        focus: Some(focus),
        cursor: None,
    });
}

fn input(
    rows: &mut Vec<Row>,
    value: &str,
    input: &TextInput,
    focus: Focus,
    width: u16,
    style: Style,
) {
    let (text, cursor) = text::input_row("", value, input.cursor(), usize::from(width));
    rows.push(Row {
        text,
        style,
        focus: Some(focus),
        cursor: Some(cursor),
    });
}
