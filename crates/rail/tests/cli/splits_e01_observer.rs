//! Finite xterm-style observation model, not a universal terminal emulator.
//! No grid implements Debug: failures must not disclose synthetic protected text.
//! A match is an observed state after an entire available batch, never a draw commit.

use unicode_width::UnicodeWidthChar;

#[path = "splits_e01_terminal/observer_driver.rs"]
mod driver;
#[path = "splits_e01_paint.rs"]
mod paint;
pub use driver::NavigationKey;
pub use paint::PaintScope;
#[path = "splits_e01_observer_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Bounds,
    Unsupported,
    Unicode,
    Incomplete,
    Identity,
    Offset,
    State,
    Busy,
    Write,
    Read,
    Timeout,
    Exit,
    Capacity,
    Privacy,
    Geometry,
    Poisoned,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    /// bold, dim, italic, underline, slow/rapid blink, reverse, hidden, strike.
    pub flags: u16,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub continuation: bool,
    pub style: Style,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub col: usize,
    pub row: usize,
    pub visible: bool,
    pub wrap_pending: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Cell>,
    pub cursor: Cursor,
    pub alternate: bool,
    pub pen: Style,
    pub autowrap: bool,
}

impl Frame {
    pub fn private(&self, secrets: &[String]) -> Result<(), Fault> {
        let mut text = String::new();
        for row in self.cells.chunks(self.cols) {
            for cell in row {
                if !cell.continuation {
                    text.push_str(&cell.text);
                }
            }
            text.push('\n');
        }
        if secrets
            .iter()
            .any(|secret| secret.is_empty() || text.contains(secret))
        {
            return Err(Fault::Privacy);
        }
        Ok(())
    }

    pub fn blank(cols: usize, rows: usize) -> Result<Self, Fault> {
        if !(1..=240).contains(&cols) || !(1..=80).contains(&rows) {
            return Err(Fault::Bounds);
        }
        Ok(Self {
            cols,
            rows,
            cells: vec![
                Cell {
                    text: " ".into(),
                    continuation: false,
                    style: Style::default()
                };
                cols * rows
            ],
            cursor: Cursor {
                col: 0,
                row: 0,
                visible: true,
                wrap_pending: false,
            },
            alternate: false,
            pen: Style::default(),
            autowrap: true,
        })
    }

    pub fn validate(&self) -> Result<(), Fault> {
        if !(1..=240).contains(&self.cols) || !(1..=80).contains(&self.rows) {
            return Err(Fault::Bounds);
        }
        if self.cells.len() != self.cols * self.rows
            || self.cursor.col >= self.cols
            || self.cursor.row >= self.rows
            || self.pen.flags & !511 != 0
            || (self.cursor.wrap_pending && (!self.autowrap || self.cursor.col + 1 != self.cols))
        {
            return Err(Fault::Bounds);
        }
        for (index, cell) in self.cells.iter().enumerate() {
            if cell.style.flags & !511 != 0 {
                return Err(Fault::Unsupported);
            }
            if cell.continuation {
                if !cell.text.is_empty()
                    || index % self.cols == 0
                    || glyph_width(&self.cells[index - 1].text)? != 2
                    || self.cells[index - 1].style != cell.style
                {
                    return Err(Fault::State);
                }
            } else if glyph_width(&cell.text)? == 2
                && (index % self.cols + 1 == self.cols || !self.cells[index + 1].continuation)
            {
                return Err(Fault::State);
            }
        }
        Ok(())
    }

    fn blank_cell(&self) -> Cell {
        Cell {
            text: " ".into(),
            continuation: false,
            style: self.pen,
        }
    }

    fn erase_cell(&mut self, index: usize) {
        let lead = if self.cells[index].continuation {
            index - 1
        } else {
            index
        };
        let wide = lead + 1 < self.cells.len() && self.cells[lead + 1].continuation;
        self.cells[lead] = self.blank_cell();
        if wide {
            self.cells[lead + 1] = self.blank_cell();
        }
    }

    fn linefeed(&mut self) {
        if self.cursor.row + 1 == self.rows {
            self.cells.rotate_left(self.cols);
            let start = self.cells.len() - self.cols;
            let blank = self.blank_cell();
            self.cells[start..].fill(blank);
        } else {
            self.cursor.row += 1;
        }
        self.cursor.wrap_pending = false;
    }
}

// Explicit finite repertoire: independent-width Latin/Greek/Cyrillic, punctuation,
// box/block symbols and basic CJK; only U+0300..036F combining marks are supported.
// The single-scalar icons below are the stock mail UI repertoire. Joined emoji,
// explicit presentation variants, controls and other unsupported forms fail closed.
fn base_width(character: char) -> Result<usize, Fault> {
    let supported = matches!(character, ' '..='~' | '\u{a0}'..='\u{2af}'
        | '\u{370}'..='\u{52f}' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}'
        | '\u{2190}'..='\u{23ff}' | '\u{2500}'..='\u{259f}' | '\u{25a0}'..='\u{25ff}'
        | '\u{3000}'..='\u{303f}' | '\u{4e00}'..='\u{9fff}'
        | '🔍' | '📁' | '📎' | '★' | '✉' | '✎' | '➤' | '✕' | '✓' | '⟳');
    match (supported, character.width()) {
        (true, Some(width @ (1 | 2))) => Ok(width),
        _ => Err(Fault::Unicode),
    }
}

fn glyph_width(text: &str) -> Result<usize, Fault> {
    let mut chars = text.chars();
    let width = base_width(chars.next().ok_or(Fault::Unicode)?)?;
    let marks: Vec<char> = chars.collect();
    if marks.len() > 8 || marks.iter().any(|c| !('\u{300}'..='\u{36f}').contains(c)) {
        return Err(Fault::Unicode);
    }
    Ok(width)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseState {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
    Utf8(usize),
}

pub struct Parser {
    pub frame: Frame,
    state: ParseState,
    pending: Vec<u8>,
    offset: usize,
    failed: bool,
    last_cell: Option<usize>,
    main: Option<Frame>,
    saved_cursor: Option<(Cursor, Style, bool)>,
}

impl Parser {
    pub fn new(cols: usize, rows: usize) -> Result<Self, Fault> {
        Ok(Self {
            frame: Frame::blank(cols, rows)?,
            state: ParseState::Ground,
            pending: Vec::new(),
            offset: 0,
            failed: false,
            last_cell: None,
            main: None,
            saved_cursor: None,
        })
    }

    pub fn complete(&self) -> bool {
        !self.failed && self.state == ParseState::Ground && self.pending.is_empty()
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        if self.failed {
            return Err(Fault::Poisoned);
        }
        if bytes.len() > super::MAX_OUTPUT.saturating_sub(self.offset) {
            self.failed = true;
            return Err(Fault::Capacity);
        }
        for &byte in bytes {
            self.offset += 1;
            if let Err(error) = self.byte(byte) {
                self.failed = true;
                return Err(error);
            }
        }
        Ok(())
    }

    fn byte(&mut self, byte: u8) -> Result<(), Fault> {
        match self.state {
            ParseState::Ground => self.ground(byte),
            ParseState::Escape => self.escape(byte),
            ParseState::Csi if (0x40..=0x7e).contains(&byte) => {
                let parameters = std::mem::take(&mut self.pending);
                self.state = ParseState::Ground;
                self.command(byte, &parameters)
            }
            ParseState::Csi if byte.is_ascii_digit() || matches!(byte, b';' | b'?') => {
                self.append(byte, 128)
            }
            ParseState::Osc if byte == 7 => self.end_title(),
            ParseState::Osc if byte == 27 => {
                self.state = ParseState::OscEscape;
                Ok(())
            }
            ParseState::Osc => self.append(byte, 256),
            ParseState::OscEscape if byte == b'\\' => self.end_title(),
            ParseState::Utf8(length) => {
                self.append(byte, 4)?;
                if self.pending.len() == length {
                    let bytes = std::mem::take(&mut self.pending);
                    let text = std::str::from_utf8(&bytes).map_err(|_| Fault::Unicode)?;
                    self.state = ParseState::Ground;
                    self.print(text.chars().next().ok_or(Fault::Unicode)?)?;
                }
                Ok(())
            }
            _ => Err(Fault::Unsupported),
        }
    }

    fn append(&mut self, byte: u8, limit: usize) -> Result<(), Fault> {
        if self.pending.len() >= limit {
            return Err(Fault::Capacity);
        }
        self.pending.push(byte);
        Ok(())
    }

    fn ground(&mut self, byte: u8) -> Result<(), Fault> {
        match byte {
            27 => self.state = ParseState::Escape,
            b' '..=b'~' => return self.print(char::from(byte)),
            7 => {}
            b'\r' => {
                self.frame.cursor.col = 0;
                self.motion();
            }
            b'\n' => {
                self.frame.linefeed();
                self.motion();
            }
            8 => {
                self.frame.cursor.col = self.frame.cursor.col.saturating_sub(1);
                self.motion();
            }
            b'\t' => {
                self.frame.cursor.col =
                    ((self.frame.cursor.col / 8 + 1) * 8).min(self.frame.cols - 1);
                self.motion();
            }
            0xc2..=0xdf => {
                self.state = ParseState::Utf8(2);
                self.pending.push(byte);
            }
            0xe0..=0xef => {
                self.state = ParseState::Utf8(3);
                self.pending.push(byte);
            }
            0xf0..=0xf4 => {
                self.state = ParseState::Utf8(4);
                self.pending.push(byte);
            }
            _ => return Err(Fault::Unicode),
        }
        Ok(())
    }

    fn escape(&mut self, byte: u8) -> Result<(), Fault> {
        self.state = ParseState::Ground;
        match byte {
            b'[' => self.state = ParseState::Csi,
            b']' => self.state = ParseState::Osc,
            b'c' => {
                self.frame = Frame::blank(self.frame.cols, self.frame.rows)?;
                self.main = None;
                self.saved_cursor = None;
                self.last_cell = None;
            }
            b'7' => {
                self.saved_cursor = Some((self.frame.cursor, self.frame.pen, self.frame.autowrap))
            }
            b'8' => {
                let (cursor, pen, autowrap) = self.saved_cursor.ok_or(Fault::State)?;
                self.frame.cursor = cursor;
                self.frame.pen = pen;
                self.frame.autowrap = autowrap;
                self.last_cell = None;
            }
            _ => return Err(Fault::Unsupported),
        }
        Ok(())
    }

    fn end_title(&mut self) -> Result<(), Fault> {
        let title = std::str::from_utf8(&self.pending).map_err(|_| Fault::Unicode)?;
        if !(title.starts_with("0;") || title.starts_with("2;"))
            || title.chars().any(char::is_control)
        {
            return Err(Fault::Unsupported);
        }
        self.pending.clear();
        self.state = ParseState::Ground;
        Ok(())
    }

    fn print(&mut self, character: char) -> Result<(), Fault> {
        if ('\u{300}'..='\u{36f}').contains(&character) {
            let index = self.last_cell.ok_or(Fault::Unicode)?;
            if self.frame.cells[index].text.chars().count() >= 9 {
                return Err(Fault::Capacity);
            }
            self.frame.cells[index].text.push(character);
            return Ok(());
        }
        let width = base_width(character)?;
        if width > self.frame.cols {
            return Err(Fault::Bounds);
        }
        if self.frame.cursor.wrap_pending || self.frame.cursor.col + width > self.frame.cols {
            if !self.frame.autowrap {
                return Err(Fault::Unsupported);
            }
            self.frame.cursor.col = 0;
            self.frame.linefeed();
        }
        let index = self.frame.cursor.row * self.frame.cols + self.frame.cursor.col;
        self.frame.erase_cell(index);
        if width == 2 {
            self.frame.erase_cell(index + 1);
        }
        self.frame.cells[index] = Cell {
            text: character.into(),
            continuation: false,
            style: self.frame.pen,
        };
        if width == 2 {
            self.frame.cells[index + 1] = Cell {
                text: String::new(),
                continuation: true,
                style: self.frame.pen,
            };
        }
        self.last_cell = Some(index);
        let end = self.frame.cursor.col + width;
        self.frame.cursor.col = end.min(self.frame.cols - 1);
        self.frame.cursor.wrap_pending = end == self.frame.cols && self.frame.autowrap;
        Ok(())
    }

    fn motion(&mut self) {
        self.last_cell = None;
        self.frame.cursor.wrap_pending = false;
    }

    fn command(&mut self, command: u8, bytes: &[u8]) -> Result<(), Fault> {
        let private = bytes.first() == Some(&b'?');
        let bytes = if private { &bytes[1..] } else { bytes };
        let text = std::str::from_utf8(bytes).map_err(|_| Fault::Unsupported)?;
        let parameters: Result<Vec<u16>, _> = text
            .split(';')
            .map(|value| {
                if value.is_empty() {
                    Ok(0)
                } else {
                    value.parse()
                }
            })
            .collect();
        let values = parameters.map_err(|_| Fault::Bounds)?;
        if values.len() > 16 {
            return Err(Fault::Capacity);
        }
        if private {
            if values.len() != 1 || !matches!(command, b'h' | b'l') {
                return Err(Fault::Unsupported);
            }
            return self.mode(values[0], command == b'h');
        }
        match command {
            b'm' => self.sgr(&values),
            b'J' | b'K' | b'X' if values.len() == 1 => self.erase(command, values[0]),
            _ => self.cursor(command, &values),
        }
    }

    fn cursor(&mut self, command: u8, values: &[u16]) -> Result<(), Fault> {
        let amount = usize::from(values[0].max(1));
        if matches!(command, b'H' | b'f') && values.len() <= 2 {
            let col = usize::from(values.get(1).copied().unwrap_or(1).max(1));
            if amount > self.frame.rows || col > self.frame.cols {
                return Err(Fault::Bounds);
            }
            self.frame.cursor.row = amount - 1;
            self.frame.cursor.col = col - 1;
        } else if values.len() == 1 {
            let cursor = &mut self.frame.cursor;
            match command {
                b'A' => cursor.row = cursor.row.saturating_sub(amount),
                b'B' => cursor.row = (cursor.row + amount).min(self.frame.rows - 1),
                b'C' => cursor.col = (cursor.col + amount).min(self.frame.cols - 1),
                b'D' => cursor.col = cursor.col.saturating_sub(amount),
                b'G' if amount <= self.frame.cols => cursor.col = amount - 1,
                b'd' if amount <= self.frame.rows => cursor.row = amount - 1,
                _ => return Err(Fault::Unsupported),
            }
        } else {
            return Err(Fault::Unsupported);
        }
        self.motion();
        Ok(())
    }

    fn erase(&mut self, command: u8, amount: u16) -> Result<(), Fault> {
        let position = self.frame.cursor.row * self.frame.cols + self.frame.cursor.col;
        let row_start = self.frame.cursor.row * self.frame.cols;
        let range = match (command, amount) {
            (b'J', 0) => position..self.frame.cells.len(),
            (b'J', 1) => 0..position + 1,
            (b'J', 2) => 0..self.frame.cells.len(),
            (b'K', 0) => position..row_start + self.frame.cols,
            (b'K', 1) => row_start..position + 1,
            (b'K', 2) => row_start..row_start + self.frame.cols,
            (b'X', count) => {
                position..(position + usize::from(count.max(1))).min(row_start + self.frame.cols)
            }
            _ => return Err(Fault::Unsupported),
        };
        for index in range {
            self.frame.erase_cell(index);
        }
        self.last_cell = None;
        Ok(())
    }

    fn mode(&mut self, mode: u16, enabled: bool) -> Result<(), Fault> {
        match mode {
            25 => self.frame.cursor.visible = enabled,
            7 => {
                self.frame.autowrap = enabled;
                self.motion();
            }
            1049 if enabled && !self.frame.alternate => {
                let mut alternate = Frame::blank(self.frame.cols, self.frame.rows)?;
                alternate.cursor = self.frame.cursor;
                alternate.pen = self.frame.pen;
                alternate.autowrap = self.frame.autowrap;
                alternate.alternate = true;
                self.main = Some(std::mem::replace(&mut self.frame, alternate));
                self.last_cell = None;
            }
            1049 if !enabled && self.frame.alternate => {
                self.frame = self.main.take().ok_or(Fault::State)?;
                self.last_cell = None;
            }
            // Input-only modes do not change the modeled display or its rendition.
            1000 | 1002 | 1003 | 1004 | 1006 | 2004 => {}
            _ => return Err(Fault::Unsupported),
        }
        Ok(())
    }

    fn sgr(&mut self, values: &[u16]) -> Result<(), Fault> {
        let mut index = 0;
        while index < values.len() {
            match values[index] {
                0 => self.frame.pen = Style::default(),
                5 => self.frame.pen.flags = (self.frame.pen.flags & !32) | 16,
                6 => self.frame.pen.flags = (self.frame.pen.flags & !16) | 32,
                value @ 1..=9 => self.frame.pen.flags |= 1 << (value - 1),
                22 => self.frame.pen.flags &= !3,
                23 => self.frame.pen.flags &= !4,
                24 => self.frame.pen.flags &= !8,
                25 => self.frame.pen.flags &= !48,
                27 => self.frame.pen.flags &= !64,
                28 => self.frame.pen.flags &= !128,
                29 => self.frame.pen.flags &= !256,
                // Crossterm resets underline color on each flush. SGR 58 is unsupported,
                // so every accepted stream already has the default underline color.
                59 => {}
                30..=37 | 90..=97 | 39 => self.frame.pen.fg = basic_color(values[index])?,
                40..=47 | 100..=107 | 49 => self.frame.pen.bg = basic_color(values[index] - 10)?,
                38 | 48 => {
                    let foreground = values[index] == 38;
                    let color = extended_color(values, &mut index)?;
                    if foreground {
                        self.frame.pen.fg = color;
                    } else {
                        self.frame.pen.bg = color;
                    }
                }
                _ => return Err(Fault::Unsupported),
            }
            index += 1;
        }
        Ok(())
    }
}

fn basic_color(value: u16) -> Result<Color, Fault> {
    match value {
        39 => Ok(Color::Default),
        30..=37 => Ok(Color::Indexed(
            u8::try_from(value - 30).map_err(|_| Fault::Bounds)?,
        )),
        90..=97 => Ok(Color::Indexed(
            u8::try_from(value - 82).map_err(|_| Fault::Bounds)?,
        )),
        _ => Err(Fault::Unsupported),
    }
}

fn extended_color(values: &[u16], index: &mut usize) -> Result<Color, Fault> {
    let byte = |offset| {
        values
            .get(*index + offset)
            .copied()
            .ok_or(Fault::Incomplete)
            .and_then(|value| u8::try_from(value).map_err(|_| Fault::Bounds))
    };
    let (color, consumed) = match byte(1)? {
        5 => (Color::Indexed(byte(2)?), 2),
        2 => (Color::Rgb(byte(2)?, byte(3)?, byte(4)?), 4),
        _ => return Err(Fault::Unsupported),
    };
    *index += consumed;
    Ok(color)
}
