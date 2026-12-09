//! The calendar screen: mail's header and hint bar around one body pane, the calendar sync
//! state of each account, and the palette, help and undo keys. The palette turns an account's
//! calendar on (a sign-in box) or off (a question first). `C` (`calendar.switch`) goes back to
//! mail through the session, which also hands it the daemon's statuses.

mod access;
mod agenda;
mod answer;
mod cell;
mod choice;
mod dates;
mod day;
mod day_list;
mod delete;
mod details;
mod edit;
mod editing;
mod frame;
mod free;
mod glyphs;
mod inspector;
mod join;
mod layout;
mod list_keys;
mod month;
mod nav;
mod new_event;
mod note_answers;
mod note_choice_flow;
mod note_read;
mod note_rows;
mod note_undo;
mod notes;
mod palette;
mod place;
mod read;
mod reopen;
mod save;
mod status;
mod undo;
mod week;
mod writes;

use std::sync::Arc;

use crossterm::event::KeyEvent;
use rail_core::config::{FieldKeys, Icons, TimeFormat};
use rail_core::ops::WriteScope;
use rail_core::paths::Paths;

pub(in crate::tui::screens) use self::answer::{done, note_prompt, verb};
pub(in crate::tui::screens) use self::details::{DATE, NO_TITLE, when_words};

use self::answer::Answers;
use self::choice::{Choice, is_choice_key};
use self::editing::Editing;
use self::frame::Body;
use self::nav::{Nav, is_grid_key};
use self::notes::{EditorFor, NoteFlow};
use self::read::Reads;
use self::writes::Writes;
use crate::tui::app::{Effect, Msg, SessionAsk, TaskResult};
use crate::tui::clock::Clock;
use crate::tui::data::{CalendarLink, DaemonEvent};
use crate::tui::effects::Opener;
use crate::tui::keys::{Action, Chord, Keymap, Resolved};
use crate::tui::modals::{Command, Help, Modal, ModalOutcome, Palette, SignIn};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::{AccountEntry, DaemonState, StatusBar};
use crate::tui::text::escape;
use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

/// The mail screen's display settings and field keys, which the calendar follows each time it
/// is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presentation {
    pub hints: bool,
    pub show_clock: bool,
    pub time: TimeFormat,
    pub field_keys: FieldKeys,
}

/// What the calendar screen is built with.
pub struct CalendarContext {
    pub keymap: Arc<Keymap>,
    pub clock: Clock,
    pub icons: Icons,
    pub hints: bool,
    pub show_clock: bool,
    /// Mail's `split_threshold`: the calendar boxes its frame from the same width.
    pub split_threshold: u16,
    pub link: CalendarLink,
    /// The terminal's colours: a calendar's own `#rrggbb` shows only with 24-bit colour.
    pub depth: ColorDepth,
    /// `general.field_keys`: how the palette's and the go-to prompt's lines edit.
    pub field_keys: FieldKeys,
    /// Mail's browser opener: a join link goes to it once `y` answers "Open this link?".
    pub opener: Opener,
    /// Mail's editor command: a new event's file opens in it.
    pub editor: Vec<String>,
    /// Where a new event's file is written (`events_dir`).
    pub paths: Paths,
}

pub struct CalendarScreen {
    ctx: CalendarContext,
    accounts: Vec<AccountEntry>,
    status: StatusBar,
    /// The daemon has sent its statuses once: until then the body says `Loading…`.
    read: bool,
    modal: Option<Modal>,
    /// A sign-in the daemon waits on; drawn over everything and given every key.
    sign_in: Option<SignIn>,
    chord: Chord,
    tick: usize,
    nav: Nav,
    reads: Reads,
    notes: note_read::NotesReads,
    choice: Choice,
    writes: Writes,
    answers: Answers,
    /// A new event on its way: in the editor, asked about, reviewed or being saved.
    editing: Editing,
    /// A note on its way: read, then in the editor.
    note_flow: NoteFlow,
    /// The flow whose file the editor has open, which gets its exit.
    editor_for: Option<EditorFor>,
}

impl CalendarScreen {
    pub fn new(ctx: CalendarContext, accounts: Vec<AccountEntry>) -> Self {
        Self {
            ctx,
            accounts,
            status: StatusBar::default(),
            read: false,
            modal: None,
            sign_in: None,
            chord: Chord::default(),
            tick: 0,
            nav: Nav::default(),
            reads: Reads::default(),
            notes: note_read::NotesReads::default(),
            choice: Choice::default(),
            writes: Writes::default(),
            answers: Answers::default(),
            editing: Editing::default(),
            note_flow: NoteFlow::default(),
            editor_for: None,
        }
    }

    /// Take the mail screen's hints, clock, time format and field keys.
    pub fn follow(&mut self, shown: Presentation) {
        self.ctx.hints = shown.hints;
        self.ctx.show_clock = shown.show_clock;
        self.ctx.clock.set_format(shown.time);
        self.ctx.field_keys = shown.field_keys;
    }

    /// The keys it reads now.
    pub fn keymap(&self) -> &Keymap {
        &self.ctx.keymap
    }

    /// The keymap `:keymap` switched to.
    pub fn set_keymap(&mut self, keymap: Arc<Keymap>) {
        self.ctx.keymap = keymap;
    }

    /// The daemon's statuses and its link, as the mail screen gets them; a calendar pass that
    /// completed, or a change in the changes waiting to be sent, reads the shown range again,
    /// and a status asks for the waiting changes while a failed one may not be listed.
    pub fn daemon(&mut self, event: &DaemonEvent) -> Vec<Effect> {
        let status = match event {
            DaemonEvent::Connected(statuses) => {
                self.status.connected(statuses.clone());
                self.read = true;
                true
            }
            DaemonEvent::Progress(status) => {
                self.status.progress(status.as_ref().clone());
                true
            }
            DaemonEvent::Lost(error) => {
                self.status.lost(error, self.ctx.clock.now(), self.tick);
                false
            }
            DaemonEvent::Refreshed(_)
            | DaemonEvent::Woke(_)
            | DaemonEvent::SplitChanged(_)
            | DaemonEvent::SplitStatus(_)
            | DaemonEvent::SplitTraining(_) => false,
        };
        let writes_changed = self.writes_seen(matches!(event, DaemonEvent::Connected(_)));
        let mut effects = self.passes_seen(writes_changed);
        if status {
            effects.extend(self.ask_writes());
        }
        effects
    }

    fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.sign_in.is_some() {
            return self.sign_in_key(key);
        }
        if self.editing.reviewing() {
            return self.review_key(key);
        }
        if let Some(modal) = self.modal.as_mut() {
            modal.use_field_keys(self.ctx.field_keys);
            let outcome = modal.key(key);
            return self.modal_outcome(outcome);
        }
        let views = self.views();
        match self.ctx.keymap.resolve(&views, &mut self.chord, key) {
            Resolved::Action(action) => self.act(action),
            Resolved::Pending | Resolved::Unbound => Vec::new(),
        }
    }

    fn act(&mut self, action: Action) -> Vec<Effect> {
        match action {
            // The shell quits on its own key; this is `q` read after a chord's first key.
            Action::GlobalQuit => vec![Effect::Quit],
            Action::GlobalPalette => {
                self.modal = Some(Modal::Palette(Palette::new(self.palette_entries())));
                Vec::new()
            }
            Action::GlobalHelp => {
                let help = Help::new(&self.ctx.keymap, &self.views(), self.ctx.icons);
                self.modal = Some(Modal::Help(help));
                Vec::new()
            }
            Action::GlobalUndo => self.undo(),
            Action::CalendarSwitch => vec![Effect::Session(SessionAsk::Switch)],
            Action::ListRefresh => self.refresh(),
            // The grid's keys wait for the grid: over any other `Body` they would move a cursor
            // nobody sees.
            grid if is_grid_key(grid) && self.body() == Body::Events => self.navigate(grid),
            choice if is_choice_key(choice) && self.body() == Body::Events => self.choose(choice),
            held if self.holds_for_save(held) => self.finish_save_first(),
            Action::CalendarJoin if self.body() == Body::Events => {
                self.join();
                Vec::new()
            }
            Action::CalendarAnswer if self.body() == Body::Events => {
                self.answer();
                Vec::new()
            }
            Action::CalendarNew if self.body() == Body::Events => self.new_event(),
            Action::CalendarEdit if self.body() == Body::Events => self.edit_event(),
            Action::CalendarDelete if self.body() == Body::Events => self.delete_event(),
            Action::CalendarNote if self.body() == Body::Events => self.write_note(),
            _ => Vec::new(),
        }
    }

    /// `Ctrl-r`: the session asks mail to sync now or reconnect, which serves both screens.
    /// A lost link says it is connecting here too, as mail's header does.
    fn refresh(&mut self) -> Vec<Effect> {
        if matches!(
            self.status.daemon,
            DaemonState::Unreachable | DaemonState::Reachable
        ) {
            self.status.connecting();
        }
        vec![Effect::Session(SessionAsk::Refresh)]
    }

    fn modal_outcome(&mut self, outcome: ModalOutcome) -> Vec<Effect> {
        match outcome {
            ModalOutcome::Stay | ModalOutcome::Typed(_) | ModalOutcome::Preview(_) => Vec::new(),
            ModalOutcome::Close => {
                self.close_modal();
                Vec::new()
            }
            ModalOutcome::Run(command) => {
                self.modal = None;
                match command {
                    Command::Palette(target) => self.run_palette(target),
                    Command::CalendarOff { account } => self.turn_off(account),
                    Command::CalendarGoTo { text } => self.go_to_typed(&text),
                    Command::OpenLink(url) => {
                        self.open_link(&url);
                        Vec::new()
                    }
                    Command::Retry(row) => self.retry_write(row),
                    Command::Answer {
                        answer,
                        series,
                        note,
                    } => self.send_answer(answer, series, note),
                    Command::AnswerNote { answer, series } => {
                        self.ask_note(answer, series);
                        Vec::new()
                    }
                    Command::NewEventIn(index) => self.new_event_in(index),
                    Command::KeepText => self.keep_text(),
                    Command::EditScope(scope) => self.edit_scope(scope),
                    Command::DeleteEvent(scope) => self.delete_chosen(scope),
                    Command::RemoveNew => self.delete_chosen(WriteScope::One),
                    Command::EditChange(_) if self.saving_note() => self.finish_save_first(),
                    Command::EditChange(row) => self.edit_change(row),
                    Command::Note(answer) => self.note_answer(answer),
                    // Mail's questions and pickers: the calendar opens none of them.
                    _ => Vec::new(),
                }
            }
        }
    }

    /// The box closes with no answer, and each flow takes its own question's no.
    fn close_modal(&mut self) {
        self.modal = None;
        self.note_modal_closed();
        self.event_modal_closed();
    }

    fn on_task(&mut self, result: TaskResult) -> Vec<Effect> {
        match result {
            TaskResult::Calendar(event) => return self.calendar_event(event),
            TaskResult::Copied(result) => self.copied(result),
            TaskResult::JobPanicked(message) => {
                let text = format!("internal error: {}; see rail.log", escape(&message));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
            TaskResult::EditorDone(result) => return self.editor_exited(result),
            // Mail's and the wizard's: the session gives them to their screens.
            TaskResult::Wizard(_) | TaskResult::Mail(_) => {}
        }
        Vec::new()
    }
}

impl Screen for CalendarScreen {
    fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Key(key) => self.on_key(key),
            Msg::Tick => {
                self.tick += 1;
                self.status.tick(self.tick);
                Vec::new()
            }
            Msg::Task(result) => self.on_task(result),
            Msg::Resize(width, _) => self.resized(width),
            // Only a prompt takes a paste; the other modals that take text drop it.
            Msg::Paste(text) => {
                if let Some(Modal::Prompt(prompt)) = self.modal.as_mut() {
                    prompt.paste(text.as_str());
                }
                Vec::new()
            }
        }
    }

    fn view(&self, frame: &mut ratatui::Frame, theme: &Theme) {
        self.render(frame, theme);
    }

    /// The first showing: the cursor starts on today, and the reads begin.
    fn start(&mut self) -> Vec<Effect> {
        self.cursor_to_today();
        self.showing()
    }

    fn captures_text(&self) -> bool {
        self.modal.as_ref().is_some_and(Modal::captures_text)
    }

    /// While a modal takes text the terminal pastes as one paste, so a pasted line break is
    /// not read as `Enter`.
    fn bracketed_paste(&self) -> bool {
        self.captures_text()
    }

    /// The sign-in box, the review box, an open modal, a waiting chord and the focused view's
    /// own keys are the screen's: in the inspector that holds `q`, which goes back to the grid.
    fn claims_key(&self, key: KeyEvent) -> bool {
        let boxed = self.sign_in.is_some() || self.editing.reviewing() || self.modal.is_some();
        if boxed || self.chord.is_pending() {
            return true;
        }
        let mut chord = self.chord;
        let [focused, _] = self.views();
        !matches!(
            self.ctx.keymap.resolve(&[focused], &mut chord, key),
            Resolved::Unbound
        )
    }
}

#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod agenda_notes_tests;
#[cfg(test)]
mod agenda_tests;
#[cfg(test)]
mod answer_tests;
#[cfg(test)]
mod cell_tests;
#[cfg(test)]
mod change_snapshot_tests;
#[cfg(test)]
mod choice_tests;
#[cfg(test)]
mod dates_tests;
#[cfg(test)]
mod day_list_tests;
#[cfg(test)]
mod day_tests;
#[cfg(test)]
mod delete_tests;
#[cfg(test)]
mod details_body_tests;
#[cfg(test)]
mod details_mark_tests;
#[cfg(test)]
mod details_tests;
#[cfg(test)]
mod edit_checks_tests;
#[cfg(test)]
mod edit_ends_tests;
#[cfg(test)]
mod edit_tests;
#[cfg(test)]
mod edit_words_tests;
#[cfg(test)]
pub(in crate::tui::screens) mod fixtures;
#[cfg(test)]
mod free_tests;
#[cfg(test)]
mod glyphs_tests;
#[cfg(test)]
mod grid_tests;
#[cfg(test)]
mod inspector_fixtures;
#[cfg(test)]
mod inspector_states_tests;
#[cfg(test)]
mod inspector_tests;
#[cfg(test)]
mod join_tests;
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod list_draw_tests;
#[cfg(test)]
mod list_keys_tests;
#[cfg(test)]
mod list_snapshot_tests;
#[cfg(test)]
mod list_view_tests;
#[cfg(test)]
mod month_tests;
#[cfg(test)]
mod nav_tests;
#[cfg(test)]
mod new_event_context_tests;
#[cfg(test)]
mod new_event_ends_tests;
#[cfg(test)]
mod new_event_snapshot_tests;
#[cfg(test)]
mod new_event_tests;
#[cfg(test)]
mod note_box_tests;
#[cfg(test)]
mod note_details_tests;
#[cfg(test)]
mod note_edit_tests;
#[cfg(test)]
mod note_kept_tests;
#[cfg(test)]
mod note_keys_tests;
#[cfg(test)]
mod note_order_tests;
#[cfg(test)]
mod note_outcome_tests;
#[cfg(test)]
mod note_reads_tests;
#[cfg(test)]
mod note_save_tests;
#[cfg(test)]
mod note_stale_tests;
#[cfg(test)]
mod note_undo_tests;
#[cfg(test)]
mod notes_tests;
#[cfg(test)]
mod place_tests;
#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod reopen_tests;
#[cfg(test)]
mod undo_tests;
#[cfg(test)]
mod view_tests;
#[cfg(test)]
mod week_tests;
#[cfg(test)]
mod writes_edit_tests;
#[cfg(test)]
mod writes_listed_tests;
#[cfg(test)]
mod writes_tests;
