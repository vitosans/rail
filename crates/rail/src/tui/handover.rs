//! Handing the terminal to a child process (the editor) and taking it back: the event stream
//! is dropped before and made again after, so its reader thread cannot race the child for the
//! tty, and Ctrl-C meant for the child cannot kill Rail.

use std::io::{self, Write};
use std::path::Path;

use crossterm::event::Event as TermEvent;
use futures_util::{Stream, StreamExt};

use super::classic_kitty::Placement;
use super::editor;
use super::terminal;

/// How the loop leaves the terminal to a child process and takes it back.
pub trait Suspend {
    /// Update images after the text frame is flushed. Memory backends have no image layer.
    fn draw_classic(&mut self, _placements: &[Placement]) -> io::Result<()> {
        Ok(())
    }

    /// The screen was cleared: the images it showed must be placed again.
    fn invalidate_classic(&mut self) {}

    /// Change literal paste mode before drawing the screen that handles it.
    fn set_bracketed_paste(&mut self, enabled: bool) -> io::Result<()>;
    /// Give the terminal to the user.
    fn suspend(&mut self) -> io::Result<()>;
    /// Take it back.
    fn resume(&mut self) -> io::Result<()>;
    /// True once after each `resume`: the loop then repaints the whole screen.
    fn take_returned(&mut self) -> bool;
}

/// How `Handover` gives the terminal away or takes it back.
type TerminalStep = fn() -> io::Result<()>;

/// The real terminal's hand-over; the guard in `terminal::enter` still restores it once.
pub struct Handover {
    restored: terminal::Restored,
    picture_output: Box<dyn Write + Send>,
    returned: bool,
    paste_enabled: Option<bool>,
    paste: fn(bool) -> io::Result<()>,
    give: TerminalStep,
    take_back: TerminalStep,
}

impl Handover {
    pub(super) fn for_terminal(
        restored: terminal::Restored,
        out: impl Write + Send + 'static,
    ) -> Self {
        Self {
            restored,
            picture_output: Box::new(out),
            returned: false,
            paste_enabled: Some(false),
            paste: terminal::set_bracketed_paste,
            give: terminal::suspend,
            take_back: terminal::resume,
        }
    }
}

#[cfg(test)]
impl Handover {
    /// A hand-over through `give` and `take_back` instead of the real terminal.
    pub(crate) fn with(give: TerminalStep, take_back: TerminalStep) -> Self {
        Self::for_terminal(terminal::Restored::default(), io::sink()).with_steps(give, take_back)
    }

    pub(super) fn with_steps(mut self, give: TerminalStep, take_back: TerminalStep) -> Self {
        self.paste = |_| Ok(());
        self.give = give;
        self.take_back = take_back;
        self
    }

    pub(crate) fn recording_paste(mut self, paste: fn(bool) -> io::Result<()>) -> Self {
        self.paste = paste;
        self
    }
}

impl Suspend for Handover {
    fn draw_classic(&mut self, placements: &[Placement]) -> io::Result<()> {
        self.restored
            .draw_classic(&mut self.picture_output, placements)
    }

    fn invalidate_classic(&mut self) {
        self.restored.invalidate_classic();
    }

    fn set_bracketed_paste(&mut self, enabled: bool) -> io::Result<()> {
        if self.paste_enabled != Some(enabled) {
            // A failed write may still have changed the terminal. Force the next
            // transition (especially cleanup) to establish a known state.
            self.paste_enabled = None;
            (self.paste)(enabled)?;
            self.paste_enabled = Some(enabled);
        }
        Ok(())
    }

    fn suspend(&mut self) -> io::Result<()> {
        self.draw_classic(&[])?;
        self.set_bracketed_paste(false)?;
        (self.give)()
    }

    fn resume(&mut self) -> io::Result<()> {
        // The editor drew on the screen: repaint it whole even if taking it back fails.
        self.returned = true;
        self.paste_enabled = None;
        let result = (self.take_back)();
        if result.is_ok() {
            self.paste_enabled = Some(false);
        }
        result
    }

    fn take_returned(&mut self) -> bool {
        std::mem::take(&mut self.returned)
    }
}

/// No terminal to hand over (tests with a `TestBackend` that never run an editor).
impl Suspend for () {
    fn set_bracketed_paste(&mut self, _: bool) -> io::Result<()> {
        Ok(())
    }

    fn suspend(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn resume(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn take_returned(&mut self) -> bool {
        false
    }
}

/// The terminal events, from a stream the loop can drop and make again: while the editor runs
/// no reader of the tty may exist, or it would take bytes meant for the editor.
pub struct Input<E, F> {
    stream: Option<E>,
    make: F,
}

impl<E, F> Input<E, F>
where
    E: Stream<Item = io::Result<TermEvent>> + Unpin,
    F: FnMut() -> E,
{
    /// An input reading from the stream `make` builds now (and builds again after an editor).
    pub fn new(mut make: F) -> Self {
        Self {
            stream: Some(make()),
            make,
        }
    }

    /// The next terminal event; `None` when the stream ended.
    pub async fn next(&mut self) -> Option<io::Result<TermEvent>> {
        self.stream.as_mut()?.next().await
    }
}

/// What `apply` needs to run an editor.
pub trait Hand {
    /// Run `command` on `path` with the terminal handed over; its exit code or why not.
    fn run_editor(&mut self, command: &[String], path: &Path) -> Result<i32, String>;
}

/// No editor in tests that never run one.
impl Hand for () {
    fn run_editor(&mut self, _: &[String], _: &Path) -> Result<i32, String> {
        Err("no editor here".to_string())
    }
}

/// The loop's hands: the terminal's hand-over and the event input.
pub struct Hands<'a, X, E, F> {
    pub suspend: &'a mut X,
    pub input: &'a mut Input<E, F>,
}

impl<X, E, F> Hand for Hands<'_, X, E, F>
where
    X: Suspend,
    E: Stream<Item = io::Result<TermEvent>> + Unpin,
    F: FnMut() -> E,
{
    fn run_editor(&mut self, command: &[String], path: &Path) -> Result<i32, String> {
        // Nothing reads the tty but the editor while it runs.
        self.input.stream = None;
        let result = run_editor_blocking(self.suspend, command, path);
        self.input.stream = Some((self.input.make)());
        result
    }
}

/// Hand the terminal to the editor, wait for it, take the terminal back. A failed hand-over
/// still tries to take the terminal back, and says so. Once the editor ran its exit code is
/// the answer: a failure to take the terminal back is logged, and the next frame repaints the
/// whole screen (`resume` marks the return before it tries), so what the editor wrote is still
/// read.
pub fn run_editor_blocking(
    suspend: &mut impl Suspend,
    command: &[String],
    path: &Path,
) -> Result<i32, String> {
    let _quiet = interrupts::Quiet::new()
        .map_err(|error| format!("cannot shield the editor's interrupts: {error}"))?;
    if let Err(left) = suspend.suspend() {
        let back = suspend.resume();
        let mut text = format!("cannot leave the terminal for the editor: {left}");
        if let Err(error) = back {
            text.push_str(&format!("; and cannot take it back: {error}"));
        }
        return Err(text);
    }
    // The editor's blocking wait defers a SIGTERM sent to Rail until the editor exits.
    let ran = block_here(|| editor::run(command, path));
    if let Err(error) = suspend.resume() {
        tracing::warn!(error = %error, "could not take the terminal back from the editor");
    }
    ran
}

/// Run blocking `work` without starving the runtime's other threads. A current-thread runtime
/// (the tests') has no other threads to keep alive, so the work simply runs.
fn block_here<T>(work: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// While an editor runs, SIGINT and SIGQUIT (Ctrl-C and Ctrl-\ from an editor that leaves the
/// tty's signals on reach the whole foreground group) are swallowed by Rail; the editor handles
/// its own. An active run keeps SIGINT graceful through its terminal and screen cleanup.
#[cfg(unix)]
pub(super) mod interrupts {
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    struct State {
        default_interrupt: Arc<AtomicBool>,
        default_quit: Arc<AtomicBool>,
        default_termination: Arc<AtomicBool>,
        pending: Arc<AtomicBool>,
        pending_termination: Arc<AtomicBool>,
        owners: usize,
        quiet: usize,
        pending_before_editor: bool,
    }

    static STATE: Mutex<Option<Arc<Mutex<State>>>> = Mutex::new(None);

    impl State {
        fn unregistered() -> Self {
            Self {
                default_interrupt: Arc::new(AtomicBool::new(true)),
                default_quit: Arc::new(AtomicBool::new(true)),
                default_termination: Arc::new(AtomicBool::new(true)),
                pending: Arc::new(AtomicBool::new(false)),
                pending_termination: Arc::new(AtomicBool::new(false)),
                owners: 0,
                quiet: 0,
                pending_before_editor: false,
            }
        }

        fn registered() -> io::Result<Self> {
            use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
            let state = Self::unregistered();
            let mut registrations = Vec::new();
            for (signal, flag, default) in [
                (SIGINT, state.pending.clone(), false),
                (SIGINT, state.default_interrupt.clone(), true),
                (SIGQUIT, state.default_quit.clone(), true),
                (SIGHUP, state.pending_termination.clone(), false),
                (SIGHUP, state.default_termination.clone(), true),
                (SIGTERM, state.pending_termination.clone(), false),
                (SIGTERM, state.default_termination.clone(), true),
            ] {
                let registered = if default {
                    signal_hook::flag::register_conditional_default(signal, flag)
                } else {
                    signal_hook::flag::register(signal, flag)
                };
                match registered {
                    Ok(id) => registrations.push(id),
                    Err(error) => {
                        for id in registrations {
                            signal_hook::low_level::unregister(id);
                        }
                        return Err(error);
                    }
                }
            }
            Ok(state)
        }

        fn refresh_defaults(&self) {
            self.default_interrupt
                .store(self.owners == 0 && self.quiet == 0, Ordering::SeqCst);
            self.default_quit.store(self.quiet == 0, Ordering::SeqCst);
            self.default_termination
                .store(self.owners == 0, Ordering::SeqCst);
        }
    }

    fn shared() -> io::Result<Arc<Mutex<State>>> {
        let mut slot = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(Arc::new(Mutex::new(State::registered()?)));
        }
        Ok(slot.as_ref().expect("initialized signal state").clone())
    }

    /// One non-cloneable owner. Dropping it cannot release another run's cleanup.
    pub struct Run {
        state: Arc<Mutex<State>>,
    }

    impl Run {
        pub fn begin() -> io::Result<Self> {
            Ok(Self::acquire(shared()?))
        }

        fn acquire(state: Arc<Mutex<State>>) -> Self {
            {
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                state.owners += 1;
                state.refresh_defaults();
            }
            Self { state }
        }

        pub fn should_quit(&self) -> bool {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.pending_termination.load(Ordering::SeqCst)
                || (state.quiet == 0 && state.pending.swap(false, Ordering::SeqCst))
        }

        #[cfg(test)]
        pub fn isolated() -> (Self, Arc<AtomicBool>) {
            let state = Arc::new(Mutex::new(State::unregistered()));
            let flag = state.lock().unwrap().default_interrupt.clone();
            (Self::acquire(state), flag)
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.owners -= 1;
            state.refresh_defaults();
            if state.owners == 0 {
                // Clear the finished run's signals after restoring default dispositions.
                state.pending.store(false, Ordering::SeqCst);
                state.pending_before_editor = false;
                state.pending_termination.store(false, Ordering::SeqCst);
            }
        }
    }

    pub struct Quiet {
        state: Arc<Mutex<State>>,
    }

    impl Quiet {
        pub fn new() -> io::Result<Self> {
            Ok(Self::acquire(shared()?))
        }

        fn acquire(state: Arc<Mutex<State>>) -> Self {
            {
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.quiet == 0 {
                    state.pending_before_editor = state.pending.swap(false, Ordering::SeqCst);
                }
                state.quiet += 1;
                state.refresh_defaults();
            }
            Self { state }
        }
    }

    impl Drop for Quiet {
        fn drop(&mut self) {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.quiet -= 1;
            if state.quiet == 0 {
                // Tokio may deliver its wake later; only the signal-time flag is authoritative.
                state
                    .pending
                    .store(state.pending_before_editor, Ordering::SeqCst);
                state.pending_before_editor = false;
            }
            state.refresh_defaults();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn state() -> Arc<Mutex<State>> {
            let state = State::unregistered();
            state.refresh_defaults();
            Arc::new(Mutex::new(state))
        }

        fn defaults(state: &Arc<Mutex<State>>, interrupt: bool, quit: bool, termination: bool) {
            let state = state.lock().unwrap();
            assert_eq!(state.default_interrupt.load(Ordering::SeqCst), interrupt);
            assert_eq!(state.default_quit.load(Ordering::SeqCst), quit);
            assert_eq!(
                state.default_termination.load(Ordering::SeqCst),
                termination
            );
        }

        #[test]
        fn signal_cleanup_two_runs_finish_in_either_order_without_rearming_the_other() {
            for reverse in [false, true] {
                let state = state();
                let mut completions = [
                    Some(Run::acquire(state.clone())),
                    Some(Run::acquire(state.clone())),
                ];
                let loops = [Run::acquire(state.clone()), Run::acquire(state.clone())];
                defaults(&state, false, true, false);
                drop(loops);
                defaults(&state, false, true, false);
                let first = usize::from(reverse);
                drop(completions[first].take());
                defaults(&state, false, true, false);
                drop(completions[1 - first].take());
                defaults(&state, true, true, true);
            }
        }

        #[test]
        fn signal_cleanup_preserves_interrupt_between_registration_and_first_owner() {
            let state = Arc::new(Mutex::new(State::unregistered()));
            state.lock().unwrap().pending.store(true, Ordering::SeqCst);
            let run = Run::acquire(state);
            assert!(run.should_quit());
        }

        #[test]
        fn signal_cleanup_keeps_early_termination_through_editor_and_clears_it_on_finish() {
            let state = state();
            let owner = Run::acquire(state.clone());
            let editor = Quiet::acquire(state.clone());
            state
                .lock()
                .unwrap()
                .pending_termination
                .store(true, Ordering::SeqCst);
            drop(editor);
            let event_loop = Run::acquire(state.clone());
            assert!(event_loop.should_quit());
            drop(event_loop);
            assert!(owner.should_quit());
            drop(owner);
            assert!(!Run::acquire(state).should_quit());
        }

        #[test]
        fn signal_cleanup_headless_loop_releases_itself_and_next_run_has_no_stale_interrupt() {
            let state = state();
            let run = Run::acquire(state.clone());
            state.lock().unwrap().pending.store(true, Ordering::SeqCst);
            drop(run);
            defaults(&state, true, true, true);
            let next = Run::acquire(state.clone());
            assert!(!next.should_quit());
            drop(next);
            defaults(&state, true, true, true);
        }

        #[test]
        fn signal_cleanup_nested_editors_preserve_only_the_preexisting_interrupt() {
            let state = state();
            let run = Run::acquire(state.clone());
            state.lock().unwrap().pending.store(true, Ordering::SeqCst);
            let outer = Quiet::acquire(state.clone());
            let inner = Quiet::acquire(state.clone());
            state.lock().unwrap().pending.store(true, Ordering::SeqCst);
            assert!(!run.should_quit());
            drop(inner);
            defaults(&state, false, false, false);
            assert!(!run.should_quit());
            drop(outer);
            defaults(&state, false, true, false);
            assert!(run.should_quit(), "the pre-editor signal remains owed");
            assert!(!run.should_quit(), "one signal is consumed once");
            drop(run);
            defaults(&state, true, true, true);
        }

        #[test]
        fn signal_cleanup_editor_time_interrupt_cannot_quit_the_resumed_run() {
            let state = state();
            let run = Run::acquire(state.clone());
            let editor = Quiet::acquire(state.clone());
            state.lock().unwrap().pending.store(true, Ordering::SeqCst);
            drop(editor);
            assert!(
                !run.should_quit(),
                "a delayed Tokio wake has no signal-time debt"
            );
            state.lock().unwrap().pending.store(true, Ordering::SeqCst);
            assert!(run.should_quit(), "a fresh post-editor interrupt must quit");
            defaults(&state, false, true, false);
        }

        #[test]
        fn signal_cleanup_standalone_editor_restores_defaults_after_its_final_guard() {
            let state = state();
            let editor = Quiet::acquire(state.clone());
            defaults(&state, false, false, true);
            drop(editor);
            defaults(&state, true, true, true);
        }

        #[test]
        fn signal_cleanup_failed_start_releases_only_its_own_guards() {
            let state = state();
            let existing = Run::acquire(state.clone());
            for fail_after_loop_creation in [false, true] {
                let failed: io::Result<()> = {
                    let _completion = Run::acquire(state.clone());
                    let _loop = fail_after_loop_creation.then(|| Run::acquire(state.clone()));
                    Err(io::Error::other(
                        "synthetic terminal/listener constructor failure",
                    ))
                };
                assert!(failed.is_err());
                assert_eq!(state.lock().unwrap().owners, 1);
                defaults(&state, false, true, false);
            }
            drop(existing);
            defaults(&state, true, true, true);
        }

        #[tokio::test]
        async fn signal_cleanup_cancellation_keeps_defaults_off_through_screen_and_terminal_drop() {
            struct Cleanup {
                label: &'static str,
                state: Arc<Mutex<State>>,
                observed: Arc<Mutex<Vec<&'static str>>>,
            }
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    defaults(&self.state, false, true, false);
                    self.observed.lock().unwrap().push(self.label);
                }
            }

            let state = state();
            let observed = Arc::new(Mutex::new(Vec::new()));
            let state_in_run = state.clone();
            let observed_in_run = observed.clone();
            let mut future = Box::pin(async move {
                let _completion = Run::acquire(state_in_run.clone());
                let _terminal = Cleanup {
                    label: "terminal",
                    state: state_in_run.clone(),
                    observed: observed_in_run.clone(),
                };
                let _screen = Cleanup {
                    label: "screen",
                    state: state_in_run.clone(),
                    observed: observed_in_run,
                };
                let _loop = Run::acquire(state_in_run);
                std::future::pending::<()>().await;
            });
            assert!(futures_util::poll!(&mut future).is_pending());
            defaults(&state, false, true, false);
            drop(future);
            assert_eq!(*observed.lock().unwrap(), ["screen", "terminal"]);
            defaults(&state, true, true, true);
        }
    }
}

#[cfg(not(unix))]
pub(super) mod interrupts {
    pub struct Run;

    impl Run {
        pub fn begin() -> std::io::Result<Self> {
            Ok(Self)
        }

        pub fn should_quit(&self) -> bool {
            false
        }
    }

    pub struct Quiet;

    impl Quiet {
        pub fn new() -> std::io::Result<Self> {
            Ok(Self)
        }
    }
}
