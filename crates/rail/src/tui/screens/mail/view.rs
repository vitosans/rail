//! Drawing the mail screen: the header, the sidebar, the list, the reader pane (a placeholder
//! until a thread is open), each boxed in split mode, and the hint bar. Every outside string
//! goes through `tui::text`.

use rail_core::config::Icons;
use rail_core::provider::Mailbox;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use super::layout::{self, areas};
use super::list_view::{ListLine, frame_lines, list_lines};
use super::{Focus, MailScreen, StoreState};
use super::{header, hints};
use crate::tui::data::ScopeChoice;
use crate::tui::keys::Action;
use crate::tui::modals::Modal;
use crate::tui::text::{escape, outside};
use crate::tui::theme::Theme;

/// The glyphs of one `general.icons` choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    pub bar: &'static str,
    pub account: &'static str,
    /// Replaces the account dot on a selected row.
    pub marked: &'static str,
    /// A read thread's dot in the list.
    pub read: &'static str,
    pub star: &'static str,
    /// Two columns wide in both sets.
    pub attachment: &'static str,
    pub ok: &'static str,
    pub syncing: &'static str,
    pub problem: &'static str,
    /// An expanded message's arrow.
    pub open: &'static str,
    /// A collapsed message's arrow.
    pub closed: &'static str,
    /// Before a draft kept only on this computer, in the Drafts folder.
    pub draft: &'static str,
    /// Between `Rail` and the scope in the header.
    pub separator: &'static str,
    /// Before the header's search slot: the separator, a space, the magnifier (two cells
    /// wide), a space; `| ` in ASCII.
    pub search: &'static str,
    /// The sidebar's mailbox icons, each padded to two cells when drawn.
    pub icon_inbox: &'static str,
    /// The branch for Unsorted and named split inboxes.
    pub icon_split: &'static str,
    pub icon_starred: &'static str,
    /// The Snoozed mailbox: `◷`, or `^` in ASCII (`z` would read as the undo key).
    pub icon_snoozed: &'static str,
    pub icon_drafts: &'static str,
    pub icon_sent: &'static str,
    pub icon_trash: &'static str,
    pub icon_archive: &'static str,
    pub icon_spam: &'static str,
    /// `More folders` and a path with folders under it.
    pub icon_folder: &'static str,
    /// The sidebar's saved-search rows.
    pub icon_search: &'static str,
    /// A sidebar rule's line.
    pub rule: &'static str,
}

impl Glyphs {
    pub fn of(icons: Icons) -> Self {
        match icons {
            Icons::Unicode => Self {
                bar: "▍",
                account: "●",
                marked: "▸",
                read: "·",
                star: "★",
                attachment: "📎",
                ok: "✓",
                syncing: "⟳",
                problem: "!",
                open: "▾",
                closed: "▸",
                draft: "✎",
                separator: "│",
                search: "│ 🔍 ",
                icon_inbox: "✉",
                icon_split: "├",
                icon_starred: "★",
                icon_snoozed: "◷",
                icon_drafts: "✎",
                icon_sent: "➤",
                icon_trash: "✕",
                icon_archive: "▣",
                icon_spam: "⊘",
                icon_folder: "📁",
                icon_search: "🔍",
                rule: "─",
            },
            Icons::Ascii => Self {
                bar: "|",
                account: "*",
                marked: ">",
                read: ".",
                star: "+",
                attachment: "@ ",
                ok: "ok",
                syncing: "~",
                problem: "!",
                open: "v",
                closed: ">",
                draft: "*",
                separator: "|",
                search: "| ",
                icon_inbox: "i",
                icon_split: "Y",
                icon_starred: "*",
                icon_snoozed: "^",
                icon_drafts: "d",
                icon_sent: ">",
                icon_trash: "x",
                icon_archive: "a",
                icon_spam: "s",
                icon_folder: "/",
                icon_search: "?",
                rule: "-",
            },
        }
    }
}

/// The first row on screen: the remembered offset, moved just enough to show `selected`.
pub(crate) fn visible_offset(offset: usize, selected: usize, height: usize) -> usize {
    let height = height.max(1);
    if selected < offset {
        selected
    } else if selected >= offset + height {
        selected + 1 - height
    } else {
        offset
    }
}

/// Columns of the people column in a list `cols` wide.
pub(super) fn people_cols(cols: u16) -> usize {
    usize::from(cols / 4).clamp(12, 24)
}

/// Senders as the list shows them: names, or the part of the address before `@`.
pub(super) fn participants(people: &[Mailbox]) -> String {
    people
        .iter()
        .map(|p| match p.name.as_deref() {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => p.address.split('@').next().unwrap_or_default().to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl MailScreen {
    pub(super) fn render(&self, frame: &mut Frame, theme: &Theme) {
        let area = frame.area();
        let glyphs = Glyphs::of(self.ctx.icons);
        let sidebar = self
            .sidebar_shown
            .unwrap_or_else(|| layout::sidebar_by_default(area.width));
        let split = layout::is_split(area.width, self.ctx.split_threshold);
        let boxed = layout::bordered(area.width, self.ctx.split_threshold);
        let parts = areas(area, sidebar, split, self.hints);
        self.size.set((Self::list_rows(&parts, boxed), area.width));
        // An OSC 8 cell claims the cells after it, so the diff skips them; a modal drawn over
        // them could lose its border. While a modal is open the markers are plain `[n]`.
        let hyperlinks = self.ctx.hyperlinks && self.modal.is_none() && !self.split_overlay_open();
        let header_parts = self.header(layout::header_boxed(parts.header));
        let slot = header::render_header(frame, parts.header, theme, &header_parts);
        self.slot_rect.set(slot);
        if let Some(composer) = &self.compose {
            composer.render(frame, parts.body, theme, &glyphs);
        } else {
            match (self.reader.as_ref(), parts.reader) {
                (Some(reader), Some(pane)) => {
                    self.render_browse(frame, &parts, boxed, theme, &glyphs);
                    let focused = self.focus == Focus::Reader;
                    let inner = self.boxed(frame, pane, boxed, focused, theme);
                    reader.render(frame, inner, theme, hyperlinks, focused, self.ctx.depth);
                }
                (Some(reader), None) => {
                    reader.render(frame, parts.body, theme, hyperlinks, true, self.ctx.depth);
                }
                (None, pane) => {
                    self.render_browse(frame, &parts, boxed, theme, &glyphs);
                    if let Some(pane) = pane {
                        let inner = self.boxed(frame, pane, boxed, false, theme);
                        self.render_pane(frame, inner, theme);
                    }
                }
            }
        }
        hints::render_hints(frame, parts.hints, theme, &self.bar(theme), self.ctx.icons);
        match &self.modal {
            Some(Modal::Filter(line)) => {
                let row = self.slot_rect.get().unwrap_or(parts.hints);
                line.render(frame, row, theme);
            }
            Some(modal) => modal.render(frame, area, theme),
            None => {}
        }
        self.render_split_overlay(frame, area, theme);
    }

    fn render_split_overlay(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        if let Some(setup) = &self.split.setup {
            setup.screen.render(frame, theme, self.ctx.icons);
        } else if let Some(super::split_flow::Intent::TeachBulk { threads, .. }) =
            &self.split.intent
        {
            super::splits::draw_opening_bulk(frame, area, theme, threads.len());
        } else if let Some(opening) = &self.split.opening_teach {
            let indexing = self.split.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.service_status.pause_reason
                    == Some(rail_core::ops::splits::SplitPauseReason::ReconcilePending)
            });
            opening.render(frame, area, theme, indexing);
        } else if let Some((_, manager)) = &self.split.manager {
            manager.view_at(
                frame,
                area,
                theme,
                self.ctx.icons,
                &self.ctx.clock,
                self.teach_undo_state(),
            );
        }
    }

    /// The rows the list has: inside its box in split mode.
    fn list_rows(parts: &layout::Areas, boxed: bool) -> u16 {
        if boxed && layout::fits_border(parts.list) {
            parts.list.height - 2
        } else {
            parts.list.height
        }
    }

    /// Box `area` in split mode (when it is big enough) and give back the inside.
    fn boxed(
        &self,
        frame: &mut Frame,
        area: Rect,
        boxed: bool,
        focused: bool,
        theme: &Theme,
    ) -> Rect {
        if !boxed || !layout::fits_border(area) {
            return area;
        }
        let block = layout::pane_block(theme, self.ctx.icons, focused);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    }

    /// The sidebar and the list, each boxed in split mode.
    fn render_browse(
        &self,
        frame: &mut Frame,
        parts: &layout::Areas,
        boxed: bool,
        theme: &Theme,
        glyphs: &Glyphs,
    ) {
        if let Some(side) = parts.sidebar {
            let focused = self.focus == Focus::Sidebar;
            let inner = self.boxed(frame, side, boxed, focused, theme);
            self.render_sidebar(frame, inner, boxed, theme, glyphs);
        }
        let inner = self.boxed(frame, parts.list, boxed, self.focus == Focus::List, theme);
        self.render_list(frame, inner, theme, glyphs);
    }

    pub(super) fn scope_title(&self) -> String {
        let name = |i: usize| {
            self.accounts
                .get(i)
                .map_or("?".to_string(), |a| escape(&a.label))
        };
        match &self.scope {
            ScopeChoice::Account(i) => format!("{} · Inbox", name(*i)),
            ScopeChoice::Folder {
                account,
                name: folder,
                ..
            } => format!("{} · {}", name(*account), escape(folder)),
            // Named here rather than in `header.rs`: `scope_left` only joins what this
            // returns, and the `merged` arm below would give a saved search an empty title.
            ScopeChoice::Saved { name, .. } => format!("Search: {}", escape(name)),
            ScopeChoice::Split { name, .. } => escape(name),
            merged => merged.unified_name().unwrap_or_default().to_string(),
        }
    }

    /// The thread rows in their date groups. The threads drawn are what a page moves by, kept in
    /// `size` for the keys.
    fn render_list(&self, frame: &mut Frame, area: Rect, theme: &Theme, glyphs: &Glyphs) {
        if self.in_drafts() {
            self.render_drafts(frame, area, theme, glyphs);
            return;
        }
        if let Some(lines) = self.list_message(theme) {
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
            return;
        }
        let height = usize::from(area.height);
        self.list_rows.set(height);
        let groups = self.list_groups.groups(&self.list, &self.ctx.clock);
        let shown = frame_lines(
            &list_lines(&groups),
            self.list.offset(),
            self.list.selected_index(),
            height,
        );
        let threads = shown
            .iter()
            .filter(|line| matches!(line, ListLine::Thread(_)))
            .count();
        let fits = u16::try_from(threads.max(1)).unwrap_or(u16::MAX);
        self.size.set((fits, self.size.get().1));
        self.drawn_top.set(shown.iter().find_map(|line| match line {
            ListLine::Thread(index) => Some(*index),
            ListLine::Group(_) => None,
        }));
        let heading = theme.muted.add_modifier(Modifier::BOLD);
        let rows: Vec<Line> = shown
            .iter()
            .map(|line| match *line {
                ListLine::Group(group) => Line::styled(group.name(), heading),
                ListLine::Thread(index) => {
                    self.thread_row(index, groups[index], area.width, theme, glyphs)
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(rows), area);
    }

    fn list_message(&self, theme: &Theme) -> Option<Vec<Line<'static>>> {
        let lines = match &self.store_state {
            StoreState::Loading => vec![Line::styled("Loading…", theme.muted)],
            StoreState::NotSetUp => vec![
                Line::styled("No mail here yet: the store is not set up.", theme.text),
                Line::styled(
                    "Run `rail sync` to fetch your mail; this list fills in as it arrives.",
                    theme.muted,
                ),
            ],
            StoreState::Failed(error) => {
                let mut lines = vec![Line::styled(
                    format!("The store could not be read: {}", escape(&error.message)),
                    theme.error,
                )];
                if let Some(detail) = &error.detail {
                    lines.push(Line::styled(outside(detail.get()), theme.muted));
                }
                if let Some(hint) = &error.hint {
                    lines.push(Line::styled(format!("hint: {}", escape(hint)), theme.muted));
                }
                lines
            }
            StoreState::Ready if self.list.rows().is_empty() => {
                let text = if !self.filter.is_empty() {
                    "No threads match the filter."
                } else if self.scope == ScopeChoice::Snoozed {
                    "Nothing is snoozed."
                } else {
                    "No threads here."
                };
                vec![Line::styled(text, theme.muted)]
            }
            StoreState::Ready => return None,
        };
        Some(lines)
    }

    /// The split layout's pane before a thread is open.
    fn render_pane(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let key = self.ctx.keymap.label(Action::ListOpen);
        let hint = if self.in_drafts() {
            format!("Open a draft with {key}; its review takes the screen.")
        } else {
            format!("Open a thread with {key}; it shows here.")
        };
        frame.render_widget(Paragraph::new(Line::styled(hint, theme.muted)), area);
    }
}
