//! Decode the actual terminal byte stream; no product render function is called.

use std::sync::OnceLock;
use unicode_width::UnicodeWidthChar;

#[test]
fn split_pty_screen_handles_fragmented_controls_and_unicode() {
    let stream = b"old\x1b[2J\x1b[1;1H\x1b]0;title\x1b\\\x1b]title2\x07\x1b[32m\xe7\x95\x8c!\r\nleft\x1b[2D\x1b[K\xff";
    for step in 1..=stream.len() {
        let mut decoder = Screen::new(6, 2);
        for end in (0..stream.len()).step_by(step) {
            decoder.update(&stream[..end]);
            let _ = decoder.text();
        }
        decoder.update(stream);
        assert_eq!(decoder.text(), "界!\nle�", "chunk size {step}");
    }
}

#[test]
fn split_pty_screen_waits_for_the_rest_of_a_character() {
    let mut decoder = Screen::new(5, 1);
    decoder.update(b"a\xf0\x9f");
    assert_eq!(decoder.text(), "a");
    decoder.update(b"a\xf0\x9f\x98\x80z");
    assert_eq!(decoder.text(), "a😀z");
    assert_eq!(screen(b"a\xf0\x9f", 5, 1), "a�");
}

#[test]
fn split_pty_screen_replays_once_at_the_new_viewport_size() {
    let capture = b"\x1b[2;4Habc\x1b[1;1Hheader";
    let small = Screen::replay(capture, 4, 2);
    assert_eq!(small.text(), "head\n   a");
    let mut large = Screen::replay(capture, 6, 2);
    assert_eq!(large.text(), "header\n   abc");
    let appended = [capture.as_slice(), b"\x1b[2;1Hz"].concat();
    large.update(&appended);
    assert_eq!(large.text(), "header\nz  abc");
}

pub(super) fn screen(bytes: &[u8], cols: usize, rows: usize) -> String {
    let mut screen = Screen::replay(bytes, cols, rows);
    if screen.offset < bytes.len() {
        // A standalone capture ends here. A live screen can still receive the rest.
        screen.parse("�");
    }
    screen.text().to_owned()
}

enum State {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

pub(super) struct Screen {
    grid: Grid,
    state: State,
    parameters: String,
    offset: usize,
    text: OnceLock<String>,
}

impl Screen {
    pub(super) fn new(cols: usize, rows: usize) -> Self {
        Self {
            grid: Grid {
                cells: vec![vec![' '; cols]; rows],
                row: 0,
                col: 0,
                draw_finished: false,
            },
            state: State::Ground,
            parameters: String::new(),
            offset: 0,
            text: OnceLock::new(),
        }
    }

    pub(super) fn replay(bytes: &[u8], cols: usize, rows: usize) -> Self {
        let mut screen = Self::new(cols, rows);
        screen.update(bytes);
        screen
    }

    // Read the appended suffix and keep incomplete UTF-8 in the original capture.
    pub(super) fn update(&mut self, capture: &[u8]) {
        let mut remaining = &capture[self.offset..];
        while !remaining.is_empty() {
            match std::str::from_utf8(remaining) {
                Ok(text) => {
                    self.parse(text);
                    self.offset += remaining.len();
                    return;
                }
                Err(error) => {
                    let (valid, rest) = remaining.split_at(error.valid_up_to());
                    self.parse(std::str::from_utf8(valid).unwrap());
                    self.offset += valid.len();
                    let Some(invalid) = error.error_len() else {
                        return;
                    };
                    self.parse("�");
                    self.offset += invalid;
                    remaining = &rest[invalid..];
                }
            }
        }
    }

    fn parse(&mut self, text: &str) {
        use State::*;
        if text.is_empty() {
            return;
        }
        self.text.take();
        for ch in text.chars() {
            self.state = match (&self.state, ch) {
                (Ground, '\x1b') => Escape,
                (Ground, _) => {
                    self.grid.write(ch);
                    Ground
                }
                (Escape, '[') => Csi,
                (Escape, ']') => Osc,
                (Escape, _) | (OscEscape, '\\') | (Osc | OscEscape, '\x07') => Ground,
                (Osc | OscEscape, '\x1b') => OscEscape,
                (Osc | OscEscape, _) => Osc,
                (Csi, '@'..='~') => {
                    self.grid.command(ch, &self.parameters);
                    self.parameters.clear();
                    Ground
                }
                (Csi, _) => {
                    self.parameters.push(ch);
                    Csi
                }
            };
        }
    }

    pub(super) fn drawn_text(&self) -> Option<&str> {
        self.grid.draw_finished.then(|| self.text())
    }

    pub(super) fn text(&self) -> &str {
        self.text.get_or_init(|| {
            self.grid
                .cells
                .iter()
                .map(|row| {
                    row.iter()
                        .copied()
                        .filter(|character| *character != '\0')
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    }
}

struct Grid {
    cells: Vec<Vec<char>>,
    row: usize,
    col: usize,
    draw_finished: bool,
}

impl Grid {
    fn command(&mut self, command: char, parameters: &str) {
        let values: Vec<usize> = parameters
            .split(';')
            .map(|part| part.parse().unwrap_or(0))
            .collect();
        let first = values.first().copied().unwrap_or(0);
        let amount = first.max(1);
        match command {
            // Ratatui flushes the cell diff before showing or hiding the cursor on every draw.
            'h' | 'l' if parameters == "?25" => self.draw_finished = true,
            'H' | 'f' => {
                self.row = amount - 1;
                self.col = values.get(1).copied().unwrap_or(1).max(1) - 1;
            }
            'A' => self.row = self.row.saturating_sub(amount),
            'B' => self.row = self.row.saturating_add(amount),
            'C' => self.col = self.col.saturating_add(amount),
            'D' => self.col = self.col.saturating_sub(amount),
            'G' => self.col = amount - 1,
            'd' => self.row = amount - 1,
            'J' if first == 2 || first == 3 => self.clear(),
            'h' if parameters == "?1049" => {
                self.clear();
                self.row = 0;
                self.col = 0;
            }
            'K' => self.clear_line(first),
            _ => {}
        }
    }

    fn clear(&mut self) {
        self.draw_finished = false;
        self.cells.iter_mut().for_each(|row| row.fill(' '));
    }

    fn clear_line(&mut self, mode: usize) {
        self.draw_finished = false;
        if let Some(row) = self.cells.get_mut(self.row) {
            let end = row.len();
            let range = match mode {
                1 => 0..self.col.saturating_add(1).min(end),
                2 => 0..end,
                _ => self.col.min(end)..end,
            };
            row[range].fill(' ');
        }
    }

    fn write(&mut self, character: char) {
        match character {
            '\r' => {
                self.col = 0;
                return;
            }
            '\n' => {
                self.row = self.row.saturating_add(1);
                return;
            }
            '\x08' => {
                self.col = self.col.saturating_sub(1);
                return;
            }
            _ => {}
        }
        let width = character.width().unwrap_or(0);
        if width == 0 {
            return;
        }
        self.draw_finished = false;
        if let Some(row) = self.cells.get_mut(self.row) {
            if let Some(cell) = row.get_mut(self.col) {
                *cell = character;
            }
            if width == 2
                && let Some(cell) = row.get_mut(self.col.saturating_add(1))
            {
                *cell = '\0';
            }
        }
        self.col = self.col.saturating_add(width);
    }
}
