//! The calendar screen: mail's header and hint bar around one body pane, the calendar sync
//! state of each account, and the palette, help and undo keys. The palette turns an account's
//! calendar on (a sign-in box) or off (a question first). `C` (`calendar.switch`) goes back to
//! mail through the session, which also hands it the daemon's statuses.

mod access;
mod frame;
mod palette;
mod status;

use std::sync::Arc;

use crossterm::event::KeyEvent;
use rail_core::config::{Icons, TimeFormat};

use crate::tui::app::{Effect, Msg, SessionAsk, TaskResult};
use crate::tui::clock::Clock;
use crate::tui::data::{CalendarLink, DaemonEvent};
use crate::tui::keys::{Action, Chord, Keymap, Resolved, View};
use crate::tui::modals::{Command, Help, Modal, ModalOutcome, Palette, SignIn};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::{AccountEntry, DaemonState, StatusBar};
use crate::tui::text::escape;
use crate::tui::theme::Theme;

/// The keys the calendar reads, its own view's first.
const VIEWS: [View; 2] = [View::Calendar, View::Global];

/// What `z` says until the calendar has something to undo.
const NOTHING_TO_UNDO: &str = "Nothing to undo";

/// The mail screen's display settings, which the calendar follows each time it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presentation {
    pub hints: bool,
    pub show_clock: bool,
    pub time: TimeFormat,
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
        }
    }

    /// Take the mail screen's hints, clock and time format.
    pub fn follow(&mut self, shown: Presentation) {
        self.ctx.hints = shown.hints;
        self.ctx.show_clock = shown.show_clock;
        self.ctx.clock.set_format(shown.time);
    }

    /// The keys it reads now.
    pub fn keymap(&self) -> &Keymap {
        &self.ctx.keymap
    }

    /// The keymap `:keymap` switched to.
    pub fn set_keymap(&mut self, keymap: Arc<Keymap>) {
        self.ctx.keymap = keymap;
    }

    /// The daemon's statuses and its link, as the mail screen gets them.
    pub fn daemon(&mut self, event: &DaemonEvent) {
        match event {
            DaemonEvent::Connected(statuses) => {
                self.status.connected(statuses.clone());
                self.read = true;
            }
            DaemonEvent::Progress(status) => self.status.progress(status.as_ref().clone()),
            DaemonEvent::Lost(error) => {
                self.status.lost(error, self.ctx.clock.now(), self.tick);
            }
            DaemonEvent::Refreshed(_) | DaemonEvent::Woke(_) => {}
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.sign_in.is_some() {
            return self.sign_in_key(key);
        }
        if let Some(modal) = self.modal.as_mut() {
            let outcome = modal.key(key);
            return self.modal_outcome(outcome);
        }
        match self.ctx.keymap.resolve(&VIEWS, &mut self.chord, key) {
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
                let help = Help::new(&self.ctx.keymap, &VIEWS, self.ctx.icons);
                self.modal = Some(Modal::Help(help));
                Vec::new()
            }
            Action::GlobalUndo => {
                self.status.notify(NOTHING_TO_UNDO, self.tick);
                Vec::new()
            }
            Action::CalendarSwitch => vec![Effect::Session(SessionAsk::Switch)],
            Action::ListRefresh => self.refresh(),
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
                self.modal = None;
                Vec::new()
            }
            ModalOutcome::Run(command) => {
                self.modal = None;
                match command {
                    Command::Palette(target) => self.run_palette(target),
                    Command::CalendarOff { account } => self.turn_off(account),
                    // Mail's questions and pickers: the calendar opens none of them.
                    _ => Vec::new(),
                }
            }
        }
    }

    fn on_task(&mut self, result: TaskResult) -> Vec<Effect> {
        match result {
            TaskResult::Calendar(event) => return self.calendar_event(event),
            TaskResult::Copied(result) => self.copied(result),
            TaskResult::JobPanicked(message) => {
                let text = format!("internal error: {}; see rail.log", escape(&message));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
            // Mail's, the wizard's and the editor's: the session gives them to their screens.
            TaskResult::Wizard(_) | TaskResult::Mail(_) | TaskResult::EditorDone(_) => {}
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
            Msg::Paste(_) | Msg::Resize(..) => Vec::new(),
        }
    }

    fn view(&self, frame: &mut ratatui::Frame, theme: &Theme) {
        self.render(frame, theme);
    }

    /// Nothing to read yet: 08 reads the shown range here, on the calendar's first showing.
    fn start(&mut self) -> Vec<Effect> {
        Vec::new()
    }

    fn captures_text(&self) -> bool {
        self.modal.as_ref().is_some_and(Modal::captures_text)
    }

    /// The sign-in box, an open modal, a waiting chord and the calendar view's own keys are the
    /// screen's.
    fn claims_key(&self, key: KeyEvent) -> bool {
        if self.sign_in.is_some() || self.modal.is_some() || self.chord.is_pending() {
            return true;
        }
        let mut chord = self.chord;
        !matches!(
            self.ctx.keymap.resolve(&[View::Calendar], &mut chord, key),
            Resolved::Unbound
        )
    }
}

#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod view_tests;
