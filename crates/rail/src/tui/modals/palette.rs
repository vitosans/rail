//! The `:` palette: every command, account and label, fuzzy-matched with `nucleo-matcher` as
//! you type, each with the key bound to it.

use crossterm::event::{KeyCode, KeyEvent};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};
use rail_core::config::FieldKeys;
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{Command, ModalOutcome, boxed};
use crate::tui::data::ScopeChoice;
use crate::tui::keys::Action;
use crate::tui::text::{escape, input_row, pad, width, wrap};
use crate::tui::theme::Theme;
use crate::tui::widgets::text_input::TextInput;

/// Rows of matches shown.
const SHOWN: usize = 12;
/// The palette's width, its border included.
const PALETTE_WIDTH: u16 = 70;

/// What an entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Action(Action),
    Errors,
    /// `:theme`: the colour scheme picker.
    Theme,
    /// `:accent`: the accent slot picker.
    Accent,
    /// `:keymap`: the key preset picker.
    Keymap,
    /// `:hints`: turn the key hints off or on.
    Hints,
    /// `:clock`: show or hide the time of day in the header.
    Clock,
    /// `:time`: 24-hour or 12-hour times.
    Time,
    /// `:thread-order`: the reader's older messages oldest or newest first.
    ThreadOrder,
    /// `:dim-read`: dim the dot, subject or all text of read threads.
    DimRead,
    /// `:field-keys`: switch how text fields edit.
    FieldKeys,
    Scope(ScopeChoice),
    /// Write a new message (`c`).
    Compose,
    /// `:drafts`: the drafts picker.
    Drafts,
    /// `:save-search`: name the filter in force and save it.
    SaveSearch,
    /// `rename-search <name>`: rename the saved search this entry showed. The name travels
    /// with the position because the entries are built once, when the palette opens, and a
    /// write's answer can replace the list while it is up — so a position alone would reach
    /// whatever has since moved into it, or nothing.
    RenameSearch {
        index: usize,
        name: String,
    },
    /// `remove-search <name>`: remove the saved search this entry showed, carried for the
    /// reason `RenameSearch` gives.
    RemoveSearch {
        index: usize,
        name: String,
    },
    /// `:search-counts`: show or hide the unread count beside each saved search.
    SearchCounts,
    /// `:rich-html`: draw HTML bodies with their styles or as plain text.
    RichHtml,
    /// `:images`: draw rich bodies' pictures or leave them out.
    Images,
    /// `:remote-images`: fetch remote pictures always, or only when a thread's are loaded.
    RemoteImages,
    /// The calendar's `calendar-on <account>`: sign in with the calendar permissions.
    CalendarOn {
        account: String,
    },
    /// The calendar's `calendar-off <account>`: ask, then turn the account's calendar off.
    CalendarOff {
        account: String,
    },
}

/// One entry: what it shows (raw: label names are outside text), what it is matched by, and
/// the key bound to it (empty when none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub text: String,
    pub search: String,
    pub key: String,
    pub target: Target,
}

impl PaletteEntry {
    fn line(&self, cols: usize, selected: bool, theme: &Theme) -> Line<'static> {
        let style = if selected { theme.selected } else { theme.text };
        let key = escape(&self.key);
        let room = cols.saturating_sub(width(&key) + 1);
        let label = escape(&self.text);
        if key == "(unbound)" && width(&label) > room {
            return Line::styled(pad(&label, cols), style);
        }
        Line::from(vec![
            Span::styled(pad(&label, room), style),
            Span::raw(" "),
            Span::styled(key, theme.muted),
        ])
    }
}

struct Candidate<'a> {
    index: usize,
    text: &'a str,
}

impl AsRef<str> for Candidate<'_> {
    fn as_ref(&self) -> &str {
        self.text
    }
}

pub struct Palette {
    entries: Vec<PaletteEntry>,
    input: TextInput,
    matcher: Matcher,
    /// Indices of the matching entries, best first.
    shown: Vec<usize>,
    /// Pin the original entry across background changes. A hidden selection cannot run.
    /// Without a pinned entry, typing selects the first match as it becomes available.
    selected: Option<usize>,
    unavailable: Vec<Target>,
}

impl Palette {
    /// The editing keys of the line, handed over before each key.
    pub(crate) fn use_field_keys(&mut self, keys: FieldKeys) {
        self.input.set_keys(keys);
    }

    pub fn new(entries: Vec<PaletteEntry>) -> Self {
        let shown = (0..entries.len()).collect();
        Self {
            entries,
            input: TextInput::default(),
            matcher: Matcher::new(Config::DEFAULT),
            shown,
            selected: None,
            unavailable: Vec::new(),
        }
    }

    pub fn shown(&self) -> Vec<&PaletteEntry> {
        self.shown
            .iter()
            .filter_map(|&i| self.entries.get(i))
            .collect()
    }

    pub(crate) fn set_unavailable(&mut self, unavailable: Vec<Target>) {
        if self.unavailable != unavailable {
            self.selected = self.selected.or_else(|| self.shown.first().copied());
            self.unavailable = unavailable;
            self.refilter();
        }
    }

    fn selected_row(&self) -> Option<usize> {
        match self.selected {
            Some(index) => self.shown.iter().position(|&entry| entry == index),
            None => (!self.shown.is_empty()).then_some(0),
        }
    }

    fn refilter(&mut self) {
        let entries = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| !self.unavailable.contains(&entry.target));
        let query = self.input.value();
        self.shown = if query.trim().is_empty() {
            entries.map(|(index, _)| index).collect()
        } else {
            let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
            let candidates = entries.map(|(index, e)| Candidate {
                index,
                text: &e.search,
            });
            pattern
                .match_list(candidates, &mut self.matcher)
                .into_iter()
                .map(|(candidate, _)| candidate.index)
                .collect()
        };
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        match key.code {
            KeyCode::Esc if !self.input.takes_esc() => ModalOutcome::Close,
            KeyCode::Down => {
                let row = self.selected_row().map_or(0, |row| row + 1);
                self.selected = self
                    .shown
                    .get(row.min(self.shown.len().saturating_sub(1)))
                    .copied()
                    .or(self.selected);
                ModalOutcome::Stay
            }
            KeyCode::Up => {
                let row = self.selected_row().unwrap_or(0).saturating_sub(1);
                self.selected = self.shown.get(row).copied().or(self.selected);
                ModalOutcome::Stay
            }
            KeyCode::Enter => self
                .selected_row()
                .and_then(|row| self.shown.get(row))
                .and_then(|&i| self.entries.get(i))
                .map_or(ModalOutcome::Stay, |e| {
                    ModalOutcome::Run(Command::Palette(e.target.clone()))
                }),
            _ => {
                if self.input.handle_key(key) {
                    self.selected = None;
                    self.refilter();
                }
                ModalOutcome::Stay
            }
        }
    }

    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let height = u16::try_from(SHOWN + 4).unwrap_or(u16::MAX);
        let inner = boxed(frame, area, PALETTE_WIDTH, height, "Command palette", theme);
        let cols = usize::from(inner.width);
        let (typed, column) = input_row(":", self.input.value(), self.input.cursor(), cols);
        let mut lines = vec![Line::styled(typed, theme.accent), Line::default()];
        let selected = self.selected_row();
        let entries = self.shown();
        if selected
            .and_then(|row| entries.get(row))
            .is_some_and(|entry| entry.target == Target::Action(Action::SplitToggle))
        {
            // Leave room for the action itself, even in a short terminal.
            let available = usize::from(inner.height).saturating_sub(lines.len() + 1);
            let notice = wrap(crate::tui::HOSTED_SPLIT_NOTICE, cols);
            lines.extend(
                notice
                    .into_iter()
                    .take(available)
                    .map(|s| Line::styled(s, theme.text)),
            );
        }
        let visible = usize::from(inner.height)
            .saturating_sub(lines.len())
            .min(SHOWN);
        let first = (selected.unwrap_or(0) + 1).saturating_sub(visible);
        for (row, entry) in entries.into_iter().enumerate().skip(first).take(visible) {
            lines.push(entry.line(cols, Some(row) == selected, theme));
        }
        if self.shown.is_empty() {
            lines.push(Line::styled("Nothing matches.", theme.muted));
        }
        frame.render_widget(Paragraph::new(lines), inner);
        if cols > 0 && inner.height > 0 {
            let x = inner
                .x
                .saturating_add(u16::try_from(column).unwrap_or(u16::MAX));
            frame.set_cursor_position(Position::new(x, inner.y));
        }
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use crate::tui::test_util::key;

    fn palette_with(targets: impl IntoIterator<Item = Target>) -> Palette {
        Palette::new(
            targets
                .into_iter()
                .map(|target| PaletteEntry {
                    text: String::new(),
                    search: String::new(),
                    key: String::new(),
                    target,
                })
                .collect(),
        )
    }

    #[test]
    fn split_palette_empty_navigation_keeps_the_previous_target() {
        let mut palette = palette_with([
            Target::Action(Action::SplitMove),
            Target::Action(Action::SplitReset),
        ]);
        palette.key(key(KeyCode::Down));
        palette.set_unavailable(vec![
            Target::Action(Action::SplitMove),
            Target::Action(Action::SplitReset),
        ]);
        palette.key(key(KeyCode::Down));
        palette.key(key(KeyCode::Up));
        palette.set_unavailable(vec![Target::Action(Action::SplitReset)]);
        assert_eq!(palette.key(key(KeyCode::Enter)), ModalOutcome::Stay);
        palette.key(key(KeyCode::Up));
        assert_eq!(
            palette.key(key(KeyCode::Enter)),
            ModalOutcome::Run(Command::Palette(Target::Action(Action::SplitMove)))
        );
    }

    #[test]
    fn split_palette_refresh_preserves_identity_and_never_retargets_enter() {
        let saved = Target::RemoveSearch {
            index: 2,
            name: "receipts".into(),
        };
        let targets = [
            Target::Action(Action::SplitMove),
            Target::Action(Action::SplitReset),
            saved.clone(),
        ];
        let mut palette = palette_with(targets);
        let run = |target| ModalOutcome::Run(Command::Palette(target));
        palette.key(key(KeyCode::Down));
        palette.set_unavailable(vec![Target::Action(Action::SplitMove)]);
        assert_eq!(
            palette.key(key(KeyCode::Enter)),
            run(Target::Action(Action::SplitReset))
        );
        palette.set_unavailable(vec![
            Target::Action(Action::SplitMove),
            Target::Action(Action::SplitReset),
        ]);
        assert_eq!(palette.shown()[0].target, saved);
        assert_eq!(palette.key(key(KeyCode::Enter)), ModalOutcome::Stay);
        palette.set_unavailable(Vec::new());
        assert_eq!(
            palette.key(key(KeyCode::Enter)),
            run(Target::Action(Action::SplitReset))
        );
        palette.set_unavailable(vec![Target::Action(Action::SplitReset)]);
        assert_eq!(palette.key(key(KeyCode::Enter)), ModalOutcome::Stay);
        palette.key(key(KeyCode::Down));
        assert_eq!(
            palette.key(key(KeyCode::Enter)),
            run(Target::Action(Action::SplitMove))
        );
    }
}
