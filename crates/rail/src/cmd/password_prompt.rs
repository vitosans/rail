//! Prompt for a password without terminal echo, falling back to stdin when piped.

use std::io::{self, BufRead, Write};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, read};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

/// Maximum bytes accepted for a single password line read from piped stdin.
const MAX_PASSWORD_BYTES: u64 = 4096;

/// Ensures terminal raw mode is restored even if reading or printing unwinds.
struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

/// Read a password without echo on a terminal, or read a line from stdin when piped.
pub fn read_password(prompt: &str) -> io::Result<String> {
    if !rustix::termios::isatty(rustix::stdio::stdin()) {
        return read_password_from(prompt, io::stdin().lock());
    }

    eprint!("{prompt}");
    io::stderr().flush()?;

    let res = {
        let _guard = RawModeGuard::enter()?;
        read_tty_password()
    };
    eprintln!();
    res
}

fn read_tty_password() -> io::Result<String> {
    let mut password = String::new();
    loop {
        let Event::Key(key) = read()? else { continue };
        match type_key(&mut password, &key) {
            Typed::More => {}
            Typed::Done => return Ok(password),
            Typed::Cancelled => {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
        }
    }
}

/// What one key did to the line being typed.
#[derive(Debug, PartialEq, Eq)]
enum Typed {
    More,
    Done,
    Cancelled,
}

/// One key of the prompt, as a shell's own password prompt takes it: Enter or Ctrl-J ends the
/// line, Ctrl-U clears it, Backspace takes one character back, Esc, Ctrl-C and Ctrl-D cancel.
/// Any other control key, and a control character however the terminal reports it, is
/// ignored: only what was typed as text is appended. Nothing here echoes or logs the line.
fn type_key(password: &mut String, key: &KeyEvent) -> Typed {
    if key.kind == KeyEventKind::Release {
        return Typed::More;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Enter | KeyCode::Char('\n' | '\r') => return Typed::Done,
        KeyCode::Char('j') if ctrl => return Typed::Done,
        KeyCode::Esc | KeyCode::Char('\u{3}' | '\u{4}') => return Typed::Cancelled,
        KeyCode::Char('c' | 'd') if ctrl => return Typed::Cancelled,
        KeyCode::Char('\u{15}') => password.clear(),
        KeyCode::Char('u') if ctrl => password.clear(),
        KeyCode::Backspace => {
            password.pop();
        }
        KeyCode::Char(c) if !ctrl && !alt && !c.is_control() => password.push(c),
        _ => {}
    }
    Typed::More
}

/// Read a bounded line from a reader, trimming trailing newline.
pub fn read_password_from<R: BufRead>(prompt: &str, reader: R) -> io::Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;

    let mut line = String::new();
    let mut capped = reader.take(MAX_PASSWORD_BYTES);
    let read_bytes = capped.read_line(&mut line)?;
    if read_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "no password provided on stdin",
        ));
    }
    if !line.ends_with('\n') && capped.limit() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "password exceeds maximum length",
        ));
    }
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// The line after `keys`, and what the last key did.
    fn typed(keys: &[(KeyCode, KeyModifiers)]) -> (String, Typed) {
        let mut password = String::new();
        let mut last = Typed::More;
        for (code, modifiers) in keys {
            last = type_key(&mut password, &KeyEvent::new(*code, *modifiers));
        }
        (password, last)
    }

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;

    /// Issue #291: Ctrl-J ends the line as Enter does, in either form a terminal reports it.
    #[test]
    fn ctrl_j_ends_the_line_like_enter() {
        for end in [
            (KeyCode::Enter, NONE),
            (KeyCode::Char('j'), CTRL),
            (KeyCode::Char('\n'), NONE),
        ] {
            let (password, last) = typed(&[(KeyCode::Char('p'), NONE), end]);
            assert_eq!((password.as_str(), last), ("p", Typed::Done), "{end:?}");
        }
    }

    #[test]
    fn ctrl_u_clears_the_line_and_typing_goes_on() {
        for clear in [(KeyCode::Char('u'), CTRL), (KeyCode::Char('\u{15}'), NONE)] {
            let keys = [
                (KeyCode::Char('o'), NONE),
                (KeyCode::Char('l'), NONE),
                clear,
                (KeyCode::Char('n'), NONE),
            ];
            assert_eq!(typed(&keys), ("n".to_string(), Typed::More), "{clear:?}");
        }
    }

    #[test]
    fn other_control_keys_are_ignored_and_never_appended() {
        let keys = [
            (KeyCode::Char('a'), NONE),
            (KeyCode::Char('w'), CTRL),
            (KeyCode::Char('a'), CTRL),
            (KeyCode::Char('x'), KeyModifiers::ALT),
            (KeyCode::Char('\u{17}'), NONE),
            (KeyCode::Char('\u{1b}'), CTRL),
            (KeyCode::Tab, NONE),
            (KeyCode::Left, NONE),
            (KeyCode::Char('É'), KeyModifiers::SHIFT),
            (KeyCode::Char('b'), NONE),
            (KeyCode::Char('z'), NONE),
            (KeyCode::Backspace, NONE),
        ];
        assert_eq!(typed(&keys), ("aÉb".to_string(), Typed::More));
    }

    #[test]
    fn escape_ctrl_c_and_ctrl_d_cancel_and_a_key_release_does_nothing() {
        for cancel in [
            (KeyCode::Esc, NONE),
            (KeyCode::Char('c'), CTRL),
            (KeyCode::Char('d'), CTRL),
        ] {
            assert_eq!(typed(&[cancel]).1, Typed::Cancelled, "{cancel:?}");
        }
        let mut password = String::new();
        let release = KeyEvent::new_with_kind(KeyCode::Enter, NONE, KeyEventKind::Release);
        assert_eq!(type_key(&mut password, &release), Typed::More);
    }

    #[test]
    fn non_tty_stdin_reads_line() {
        let cursor = Cursor::new(b"secret_password\n");
        let result = read_password_from("Password: ", cursor).unwrap();
        assert_eq!(result, "secret_password");
    }

    #[test]
    fn non_tty_stdin_rejects_eof_and_oversized_input() {
        let eof = read_password_from("Password: ", Cursor::new(b"")).unwrap_err();
        assert_eq!(eof.kind(), io::ErrorKind::UnexpectedEof);

        let huge = vec![b'a'; (MAX_PASSWORD_BYTES as usize) + 16];
        let err = read_password_from("Password: ", Cursor::new(huge)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
