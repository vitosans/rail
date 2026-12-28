//! Prompt for a password without terminal echo, falling back to stdin when piped.

use std::io::{self, BufRead, Write};

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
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
        match read()? {
            Event::Key(key_event) if key_event.kind != KeyEventKind::Release => {
                let ctrl = key_event.modifiers.contains(KeyModifiers::CONTROL);
                let alt = key_event.modifiers.contains(KeyModifiers::ALT);
                match key_event.code {
                    KeyCode::Enter => return Ok(password),
                    KeyCode::Esc => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    KeyCode::Char('c' | 'd') if ctrl => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    KeyCode::Char(c) if !ctrl && !alt => password.push(c),
                    KeyCode::Backspace => {
                        password.pop();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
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
