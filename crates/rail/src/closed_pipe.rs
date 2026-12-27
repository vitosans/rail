//! A reader that closes stdout or stderr (`rail doctor | head`) ends `rail` the way it ends any
//! Unix filter: by SIGPIPE, with no message.
//!
//! Rust ignores SIGPIPE at startup, so `println!` on a closed pipe panics with "failed printing
//! to stdout: Broken pipe". The panic hook here recognises exactly that panic, from any command,
//! and gives the signal its default action instead of reporting a crash. Nothing else changes:
//! a socket whose other end left still answers with an error, never a signal. `rail daemon run`
//! does not install the hook (`Cli::quits_on_a_closed_pipe`).

use std::io;

use signal_hook::consts::SIGPIPE;

/// What a shell reports for a command SIGPIPE ended; used only if the signal cannot be raised.
const SIGPIPE_EXIT_CODE: i32 = 128 + SIGPIPE;

/// Puts the closed-pipe check in front of the panic hook installed so far.
pub fn quit_quietly() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // `print!` panics with a formatted message, so its payload is a `String`.
        let message = info.payload().downcast_ref::<String>();
        if message.is_some_and(|message| is_closed_pipe(message)) {
            // Either line ends the process; the log file's last lines may be lost with it.
            let _ = signal_hook::low_level::emulate_default_handler(SIGPIPE);
            std::process::exit(SIGPIPE_EXIT_CODE);
        }
        previous(info);
    }));
}

/// Whether `message` is the panic `print!` and `eprint!` raise when the reader has left.
fn is_closed_pipe(message: &str) -> bool {
    let broken_pipe = io::Error::from_raw_os_error(rustix::io::Errno::PIPE.raw_os_error());
    ["stdout", "stderr"]
        .iter()
        .any(|stream| message == format!("failed printing to {stream}: {broken_pipe}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_print_to_a_closed_pipe_is_recognised() {
        assert!(is_closed_pipe(
            "failed printing to stdout: Broken pipe (os error 32)"
        ));
        assert!(is_closed_pipe(
            "failed printing to stderr: Broken pipe (os error 32)"
        ));
        for other in [
            "failed printing to stdout: No space left on device (os error 28)",
            "Broken pipe (os error 32)",
            "index out of bounds",
            "",
        ] {
            assert!(!is_closed_pipe(other), "{other}");
        }
    }
}
