//! The session: the mail screen and the calendar screen behind one `Screen`, one shown at a
//! time. `C` switches; the shown screen gets the keys, both get the clock and the size, and the
//! calendar also reads the daemon statuses mail's one subscription brings. The calendar starts
//! on its first showing.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

use crate::tui::app::{Effect, Msg, SessionAsk, TaskResult};
use crate::tui::classic_kitty::Placement;
use crate::tui::data::{DaemonEvent, MailEvent};
use crate::tui::keys::{Action, Chord, Resolved, View};
use crate::tui::screen::Screen;
use crate::tui::screens::calendar::CalendarScreen;
use crate::tui::screens::mail::MailScreen;
use crate::tui::theme::Theme;

/// Which screen has the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Mail,
    Calendar,
}

pub struct Session {
    mail: MailScreen,
    calendar: CalendarScreen,
    shown: Shown,
    calendar_started: bool,
}

impl Session {
    /// Mail shown first; the calendar waits for its first showing.
    pub fn new(mail: MailScreen, calendar: CalendarScreen) -> Self {
        Self {
            mail,
            calendar,
            shown: Shown::Mail,
            calendar_started: false,
        }
    }

    /// The calendar screen (tests).
    #[cfg(test)]
    pub(crate) fn calendar(&self) -> &CalendarScreen {
        &self.calendar
    }

    /// Which screen is shown (tests).
    #[cfg(test)]
    pub(crate) fn shown(&self) -> Shown {
        self.shown
    }

    fn shown_screen(&self) -> &dyn Screen {
        match self.shown {
            Shown::Mail => &self.mail,
            Shown::Calendar => &self.calendar,
        }
    }

    fn switch(&mut self) -> Vec<Effect> {
        match self.shown {
            Shown::Mail => self.show_calendar(),
            Shown::Calendar => {
                self.shown = Shown::Mail;
                self.calendar.hidden();
                Vec::new()
            }
        }
    }

    /// The calendar takes mail's display settings each time; it starts the first time, and
    /// later reads what changed while it was hidden.
    fn show_calendar(&mut self) -> Vec<Effect> {
        self.shown = Shown::Calendar;
        self.calendar.follow(self.mail.presentation());
        let effects = if self.calendar_started {
            self.calendar.showing()
        } else {
            self.calendar_started = true;
            self.calendar.start()
        };
        self.after_calendar(effects)
    }

    /// Mail's effects: its session asks done here, a new keymap handed to the calendar too.
    fn after_mail(&mut self, effects: Vec<Effect>) -> Vec<Effect> {
        let mut out = Vec::new();
        for effect in effects {
            match effect {
                Effect::Session(ask) => out.extend(self.ask(ask)),
                Effect::Keymap(keymap) => {
                    self.calendar.set_keymap(keymap.clone());
                    out.push(Effect::Keymap(keymap));
                }
                other => out.push(other),
            }
        }
        out
    }

    /// The calendar's effects, with its session asks done here.
    fn after_calendar(&mut self, effects: Vec<Effect>) -> Vec<Effect> {
        let mut out = Vec::new();
        for effect in effects {
            match effect {
                Effect::Session(ask) => out.extend(self.ask(ask)),
                other => out.push(other),
            }
        }
        out
    }

    /// `Refresh` is mail's `Ctrl-r`: one sync or reconnect serves both screens.
    fn ask(&mut self, ask: SessionAsk) -> Vec<Effect> {
        match ask {
            SessionAsk::Switch => self.switch(),
            SessionAsk::Refresh => {
                let effects = self.mail.act(Action::ListRefresh);
                self.after_mail(effects)
            }
        }
    }

    /// The message for the shown screen.
    fn send_shown(&mut self, msg: Msg) -> Vec<Effect> {
        match self.shown {
            Shown::Mail => {
                let effects = self.mail.update(msg);
                self.after_mail(effects)
            }
            Shown::Calendar => {
                let effects = self.calendar.update(msg);
                self.after_calendar(effects)
            }
        }
    }

    /// A quit key while only the hidden screen defers quitting: that screen is shown first,
    /// so what it asks is seen.
    fn key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let hidden_defers = match self.shown {
            Shown::Mail => self.calendar.defers_quit(),
            Shown::Calendar => self.mail.defers_quit(),
        };
        let mut effects = Vec::new();
        if hidden_defers && !self.shown_screen().defers_quit() && self.quits(key) {
            effects = self.switch();
        }
        effects.extend(self.send_shown(Msg::Key(key)));
        effects
    }

    fn quits(&self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }
        let mut chord = Chord::default();
        self.calendar
            .keymap()
            .resolve(&[View::Global], &mut chord, key)
            == Resolved::Action(Action::GlobalQuit)
    }

    /// The same message to both screens, mail's effects first.
    fn send_both(&mut self, for_mail: Msg, for_calendar: Msg) -> Vec<Effect> {
        let mail = self.mail.update(for_mail);
        let mut effects = self.after_mail(mail);
        let calendar = self.calendar.update(for_calendar);
        effects.extend(self.after_calendar(calendar));
        effects
    }
}

impl Screen for Session {
    fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Key(key) => self.key(key),
            Msg::Tick => self.send_both(Msg::Tick, Msg::Tick),
            Msg::Resize(w, h) => self.send_both(Msg::Resize(w, h), Msg::Resize(w, h)),
            Msg::Task(TaskResult::Mail(event)) => {
                let mut calendar = Vec::new();
                if let MailEvent::Daemon(
                    daemon @ (DaemonEvent::Connected(_)
                    | DaemonEvent::Progress(_)
                    | DaemonEvent::Lost(_)),
                ) = &event
                {
                    calendar = self.calendar.daemon(daemon);
                    let calendar_shown = self.shown == Shown::Calendar;
                    self.mail.calendar_writes(daemon, calendar_shown);
                }
                let effects = self.mail.update(Msg::Task(TaskResult::Mail(event)));
                let mut effects = self.after_mail(effects);
                effects.extend(self.after_calendar(calendar));
                effects
            }
            // A sign-in's or disable's answer is the calendar's, shown or not.
            Msg::Task(TaskResult::Calendar(event)) => {
                let effects = self.calendar.update(Msg::Task(TaskResult::Calendar(event)));
                self.after_calendar(effects)
            }
            other => self.send_shown(other),
        }
    }

    fn view(&self, frame: &mut Frame, theme: &Theme) {
        self.shown_screen().view(frame, theme);
    }

    fn classic_placements(&self) -> Vec<Placement> {
        self.shown_screen().classic_placements()
    }

    /// Mail only: the calendar starts on its first showing.
    fn start(&mut self) -> Vec<Effect> {
        let effects = self.mail.start();
        self.after_mail(effects)
    }

    fn captures_text(&self) -> bool {
        self.shown_screen().captures_text()
    }

    fn bracketed_paste(&self) -> bool {
        self.shown_screen().bracketed_paste()
    }

    fn defers_quit(&self) -> bool {
        self.mail.defers_quit() || self.calendar.defers_quit()
    }

    fn claims_key(&self, key: KeyEvent) -> bool {
        self.shown_screen().claims_key(key)
    }
}
